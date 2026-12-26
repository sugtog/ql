//! Dynamic libcurl-multi backend. One worker owns the multi handle and its
//! persistent connection cache across independent range requests.
use anyhow::{Context, Result, anyhow, bail, ensure};
use crossbeam_channel::{Receiver, Sender, bounded};
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_void},
    fmt, io,
    os::{fd::AsRawFd, unix::net::UnixDatagram},
    slice,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

const MAX_RESPONSE: usize = 32 * 1024 * 1024;
const MAX_ACTIVE: usize = 9;
const QUEUE_CAPACITY: usize = MAX_ACTIVE * 2;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_HEADER_LINE: usize = 16 * 1024;
const CURL_ERROR_SIZE: usize = 256;

const CURLOPT_WRITEDATA: c_int = 10001;
const CURLOPT_URL: c_int = 10002;
const CURLOPT_ERRORBUFFER: c_int = 10010;
const CURLOPT_RANGE: c_int = 10007;
const CURLOPT_HEADERDATA: c_int = 10029;
const CURLOPT_WRITEFUNCTION: c_int = 20011;
const CURLOPT_HEADERFUNCTION: c_int = 20079;
const CURLOPT_TIMEOUT: c_int = 13;
const CURLOPT_FOLLOWLOCATION: c_int = 52;
const CURLOPT_MAXREDIRS: c_int = 68;
const CURLOPT_CONNECTTIMEOUT: c_int = 78;
const CURLOPT_SSL_VERIFYPEER: c_int = 64;
const CURLOPT_SSL_VERIFYHOST: c_int = 81;
const CURLOPT_NOSIGNAL: c_int = 99;
const CURLOPT_PROTOCOLS: c_int = 181;
const CURLOPT_REDIR_PROTOCOLS: c_int = 182;
const CURLPROTO_HTTP: c_long = 1;
const CURLPROTO_HTTPS: c_long = 1 << 1;
const CURLINFO_RESPONSE_CODE: c_int = 0x200002;
const CURLMOPT_MAXCONNECTS: c_int = 6;
const CURLM_CALL_MULTI_PERFORM: c_int = -1;
const CURLM_OK: c_int = 0;
const CURLMSG_DONE: c_int = 1;
const CURL_WAIT_POLLIN: libc::c_short = 1;
const MULTI_WAIT_MS: c_int = 40;

type EasySetopt = unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int;
type EasyGetinfo = unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int;
type MultiSetopt = unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int;
type WriteCallback = unsafe extern "C" fn(*mut c_char, usize, usize, *mut c_void) -> usize;
type GlobalInit = unsafe extern "C" fn(c_long) -> c_int;
type EasyInit = unsafe extern "C" fn() -> *mut c_void;
type EasyCleanup = unsafe extern "C" fn(*mut c_void);
type EasyStrerror = unsafe extern "C" fn(c_int) -> *const c_char;
type MultiInit = unsafe extern "C" fn() -> *mut c_void;
type MultiAdd = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
type MultiRemove = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
type MultiPerform = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;
type MultiWait = unsafe extern "C" fn(*mut c_void, *mut c_void, c_uint, c_int, *mut c_int) -> c_int;
type MultiInfoRead = unsafe extern "C" fn(*mut c_void, *mut c_int) -> *mut CurlMsg;
type MultiCleanup = unsafe extern "C" fn(*mut c_void) -> c_int;

#[repr(C)]
struct CurlWaitFd {
    fd: libc::c_int,
    events: libc::c_short,
    revents: libc::c_short,
}

#[repr(C)]
struct CurlMsg {
    kind: c_int,
    easy: *mut c_void,
    data: CurlMsgData,
}

#[repr(C)]
union CurlMsgData {
    result: c_int,
    pointer: *mut c_void,
}

struct CurlApi {
    _library: Library,
    global_init: GlobalInit,
    easy_init: EasyInit,
    easy_setopt: EasySetopt,
    easy_getinfo: EasyGetinfo,
    easy_cleanup: EasyCleanup,
    easy_strerror: EasyStrerror,
    multi_init: MultiInit,
    multi_setopt: MultiSetopt,
    multi_add: MultiAdd,
    multi_remove: MultiRemove,
    multi_perform: MultiPerform,
    multi_wait: MultiWait,
    multi_info_read: MultiInfoRead,
    multi_cleanup: MultiCleanup,
}

impl CurlApi {
    fn load() -> Option<Self> {
        let mut names = vec![libloading::library_filename("curl")];
        #[cfg(target_os = "macos")]
        names.extend(["libcurl.4.dylib".into(), "/usr/lib/libcurl.4.dylib".into()]);
        #[cfg(target_os = "linux")]
        names.extend(["libcurl.so.4".into(), "libcurl.so".into()]);
        for name in names {
            // SAFETY: the library stays alive in CurlApi and symbols are called
            // using libcurl's stable C interface.
            let Ok(library) = (unsafe { Library::new(name) }) else {
                continue;
            };
            let loaded = unsafe {
                (|| -> Option<Self> {
                    Some(Self {
                        global_init: *library.get(b"curl_global_init\0").ok()?,
                        easy_init: *library.get(b"curl_easy_init\0").ok()?,
                        easy_setopt: *library.get(b"curl_easy_setopt\0").ok()?,
                        easy_getinfo: *library.get(b"curl_easy_getinfo\0").ok()?,
                        easy_cleanup: *library.get(b"curl_easy_cleanup\0").ok()?,
                        easy_strerror: *library.get(b"curl_easy_strerror\0").ok()?,
                        multi_init: *library.get(b"curl_multi_init\0").ok()?,
                        multi_setopt: *library.get(b"curl_multi_setopt\0").ok()?,
                        multi_add: *library.get(b"curl_multi_add_handle\0").ok()?,
                        multi_remove: *library.get(b"curl_multi_remove_handle\0").ok()?,
                        multi_perform: *library.get(b"curl_multi_perform\0").ok()?,
                        multi_wait: *library.get(b"curl_multi_wait\0").ok()?,
                        multi_info_read: *library.get(b"curl_multi_info_read\0").ok()?,
                        multi_cleanup: *library.get(b"curl_multi_cleanup\0").ok()?,
                        _library: library,
                    })
                })()
            };
            if loaded.is_some() {
                return loaded;
            }
        }
        None
    }
}

struct CurlMulti {
    api: CurlApi,
    handle: *mut c_void,
}

impl CurlMulti {
    fn new(api: CurlApi) -> Result<Self> {
        // SAFETY: global init precedes all easy and multi handles.
        let code = unsafe { (api.global_init)(3) };
        ensure!(code == 0, "libcurl の初期化に失敗しました ({code})");
        // SAFETY: initialized libcurl returns a valid handle or null.
        let handle = unsafe { (api.multi_init)() };
        ensure!(!handle.is_null(), "libcurl multi の初期化に失敗しました");
        // 最大9件の応答と、完了後の keep-alive 接続を multi handle 内で保持する。
        let code =
            unsafe { (api.multi_setopt)(handle, CURLMOPT_MAXCONNECTS, MAX_ACTIVE as c_long) };
        if code != CURLM_OK {
            unsafe { (api.multi_cleanup)(handle) };
            bail!("libcurl multi の接続上限を設定できません ({code})");
        }
        Ok(Self { api, handle })
    }
}

impl Drop for CurlMulti {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: worker removes all easy handles before this drop.
            unsafe { (self.api.multi_cleanup)(self.handle) };
        }
    }
}

struct Request {
    url: String,
    range: Option<HttpRange>,
    max: usize,
    generation: Option<Arc<AtomicU64>>,
    id: u64,
    cancelled: Arc<AtomicBool>,
    reply: Sender<Result<ResponseBody>>,
}

#[derive(Clone, Copy)]
enum HttpRange {
    Closed { start: u64, end: u64 },
    Suffix { count: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ContentRange {
    start: u64,
    end: u64,
    total: Option<u64>,
}

struct ResponseBody {
    total: Option<u64>,
    bytes: Vec<u8>,
}

#[derive(Debug)]
pub(super) struct Rejected {
    pub status: u16,
    pub retry_seconds: Option<u64>,
}

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ERA5 の公開データが HTTP {} を返しました", self.status)
    }
}

impl std::error::Error for Rejected {}

impl Request {
    fn current(&self) -> bool {
        is_current(&self.cancelled, &self.generation, self.id)
    }
}

struct Response {
    bytes: Vec<u8>,
    max: usize,
    range: Option<HttpRange>,
    status: Option<u16>,
    content_range: Option<ContentRange>,
    content_length: Option<u64>,
    retry_seconds: Option<u64>,
    headers_seen: usize,
    header_error: Option<String>,
    body_error: Option<String>,
    error_buffer: [c_char; CURL_ERROR_SIZE],
}

impl Response {
    fn new(max: usize, range: Option<HttpRange>) -> Self {
        Self {
            bytes: Vec::with_capacity(match range {
                Some(HttpRange::Closed { .. }) => max,
                Some(HttpRange::Suffix { .. }) => 0,
                None => max.min(64 * 1024),
            }),
            max,
            range,
            status: None,
            content_range: None,
            content_length: None,
            retry_seconds: None,
            headers_seen: 0,
            header_error: None,
            body_error: None,
            error_buffer: [0; CURL_ERROR_SIZE],
        }
    }

    fn feed_header(&mut self, bytes: &[u8]) -> Result<()> {
        self.headers_seen = self
            .headers_seen
            .checked_add(bytes.len())
            .context("HTTP header size overflow")?;
        ensure!(
            self.headers_seen <= MAX_HEADER_BYTES,
            "HTTP headers exceed limit"
        );
        ensure!(
            bytes.len() <= MAX_HEADER_LINE,
            "HTTP header line exceeds limit"
        );
        let line = std::str::from_utf8(bytes).context("HTTP response header is not UTF-8")?;
        if let Some(status) = line.strip_prefix("HTTP/") {
            self.status = Some(
                status
                    .split_ascii_whitespace()
                    .nth(1)
                    .context("invalid HTTP status line")?
                    .parse()
                    .context("invalid HTTP status code")?,
            );
            self.content_range = None;
            self.content_length = None;
            self.retry_seconds = None;
            return Ok(());
        }
        let Some((name, value)) = line.trim_end_matches(['\r', '\n']).split_once(':') else {
            return Ok(());
        };
        if name.eq_ignore_ascii_case("content-range") {
            ensure!(
                self.content_range.is_none(),
                "duplicate Content-Range header"
            );
            let content_range = parse_content_range(value.trim())?;
            if let Some(HttpRange::Suffix { count }) = self.range {
                let total = content_range
                    .total
                    .context("suffix Content-Range needs a total")?;
                let length = usize::try_from((count as u64).min(total))
                    .context("suffix Content-Range length is too large")?;
                self.bytes.reserve_exact(length);
            }
            self.content_range = Some(content_range);
        } else if name.eq_ignore_ascii_case("content-length") {
            ensure!(
                self.content_length.is_none(),
                "duplicate Content-Length header"
            );
            self.content_length = Some(value.trim().parse().context("invalid Content-Length")?);
        } else if name.eq_ignore_ascii_case("retry-after") {
            let value = value.trim();
            self.retry_seconds = value.parse().ok().or_else(|| {
                let date = httpdate::parse_http_date(value).ok()?;
                // HTTP-date の丸めで、指定時刻より先にアクセスを再開しない。
                let wait = date.duration_since(std::time::SystemTime::now()).ok()?;
                Some(wait.as_secs() + u64::from(wait.subsec_nanos() != 0))
            });
        }
        Ok(())
    }

    fn validate(&self, status: u16) -> Result<Option<u64>> {
        if status >= 400 {
            return Err(Rejected {
                status,
                retry_seconds: self.retry_seconds,
            }
            .into());
        }
        let total = match self.range {
            None => {
                ensure!(status == 200, "HTTP GET が 200 以外を返しました ({status})");
                None
            }
            Some(HttpRange::Closed { start, end }) => {
                ensure!(
                    status == 206,
                    "HTTP Range GET が 206 以外を返しました ({status})"
                );
                let header = self
                    .content_range
                    .context("HTTP Content-Range is missing")?;
                ensure!(
                    (header.start, header.end) == (start, end),
                    "HTTP Content-Range が要求範囲と一致しません"
                );
                let expected = end
                    .checked_sub(start)
                    .and_then(|n| n.checked_add(1))
                    .context("invalid HTTP Range")?;
                ensure!(
                    self.bytes.len() as u64 == expected,
                    "ERA5 の Range GET が不完全です"
                );
                header.total
            }
            Some(HttpRange::Suffix { count }) => {
                ensure!(
                    status == 206,
                    "HTTP suffix Range GET が 206 以外を返しました ({status})"
                );
                let header = self
                    .content_range
                    .context("HTTP Content-Range is missing")?;
                let total = header.total.context("suffix Content-Range needs a total")?;
                let length = (count as u64).min(total);
                let start = total
                    .checked_sub(length)
                    .context("invalid suffix Content-Range")?;
                let end = total.checked_sub(1).context("empty suffix Content-Range")?;
                ensure!(
                    (header.start, header.end) == (start, end)
                        && header.end.checked_add(1) == Some(total),
                    "HTTP suffix Content-Range is inconsistent"
                );
                ensure!(
                    self.bytes.len() as u64 == length,
                    "HTTP suffix Range body has an invalid length"
                );
                Some(total)
            }
        };
        if let Some(length) = self.content_length {
            ensure!(
                length == self.bytes.len() as u64,
                "HTTP Content-Length が不一致です"
            );
        }
        Ok(total)
    }
}

pub(super) fn validate_external_response(
    stderr: &[u8],
    range: Option<(u64, u64)>,
    max: usize,
    body: &[u8],
) -> Result<()> {
    ensure!(
        max > 0 && max <= MAX_RESPONSE && body.len() <= max,
        "ERA5 の HTTP 応答上限が不正です"
    );
    let range = range.map(|(start, end)| HttpRange::Closed { start, end });
    let mut response = Response::new(max, range);
    response.bytes.extend_from_slice(body);
    let mut in_headers = false;
    for line in stderr.split_inclusive(|&byte| byte == b'\n') {
        if line.starts_with(b"HTTP/") {
            response.feed_header(line)?;
            in_headers = true;
        } else if in_headers {
            response.feed_header(line)?;
            if line == b"\r\n" || line == b"\n" {
                in_headers = false;
            }
        }
    }
    let status = response
        .status
        .context("HTTP response status header is missing")?;
    response.validate(status)?;
    Ok(())
}

fn parse_content_range(value: &str) -> Result<ContentRange> {
    let (unit, range) = value.split_once(' ').context("invalid Content-Range")?;
    ensure!(
        unit.eq_ignore_ascii_case("bytes"),
        "unsupported Content-Range unit"
    );
    let (range, total) = range.split_once('/').context("invalid Content-Range")?;
    let (start, end) = range.split_once('-').context("invalid Content-Range")?;
    let start = start.parse().context("invalid Content-Range start")?;
    let end = end.parse().context("invalid Content-Range end")?;
    ensure!(end >= start, "invalid Content-Range bounds");
    let total = if total != "*" {
        let total = total
            .parse::<u64>()
            .context("invalid Content-Range total")?;
        ensure!(total > end, "invalid Content-Range total");
        Some(total)
    } else {
        None
    };
    Ok(ContentRange { start, end, total })
}

#[derive(Clone)]
struct Pool {
    sender: Sender<Request>,
    wake: Arc<UnixDatagram>,
}

impl Pool {
    fn wake(&self) {
        // キュー投入とキャンセルを multi_wait に通知する。
        loop {
            match self.wake.send(&[1]) {
                Ok(_) => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                // An unread datagram already keeps curl_multi_wait awake.
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
    }
}

fn pool() -> Option<&'static Pool> {
    static POOL: OnceLock<Option<Pool>> = OnceLock::new();
    POOL.get_or_init(|| {
        let api = CurlApi::load()?;
        let (sender, receiver) = bounded(QUEUE_CAPACITY);
        let (wake, wake_receiver) = UnixDatagram::pair().ok()?;
        wake.set_nonblocking(true).ok()?;
        wake_receiver.set_nonblocking(true).ok()?;
        let (ready, started) = bounded(1);
        thread::Builder::new()
            .name("viloka-libcurl-multi".into())
            .spawn(move || match CurlMulti::new(api) {
                Ok(multi) => {
                    let _ = ready.send(true);
                    worker(multi, receiver, wake_receiver);
                }
                Err(_) => {
                    let _ = ready.send(false);
                }
            })
            .ok()?;
        if !started.recv().ok()? {
            return None;
        }
        Some(Pool {
            sender,
            wake: Arc::new(wake),
        })
    })
    .as_ref()
}

pub(super) fn get(
    url: &str,
    range: Option<(u64, u64)>,
    max: usize,
    generation: Option<Arc<AtomicU64>>,
    id: u64,
) -> Option<Result<Vec<u8>>> {
    Some(request(pool()?, url, range, max, generation, id))
}

pub(super) fn suffix(
    url: &str,
    count: usize,
    generation: Option<Arc<AtomicU64>>,
    id: u64,
) -> Option<Result<(u64, Vec<u8>)>> {
    Some(request_suffix(pool()?, url, count, generation, id))
}

fn request(
    pool: &Pool,
    url: &str,
    range: Option<(u64, u64)>,
    max: usize,
    generation: Option<Arc<AtomicU64>>,
    id: u64,
) -> Result<Vec<u8>> {
    request_range(
        pool,
        url,
        range.map(|(start, end)| HttpRange::Closed { start, end }),
        max,
        generation,
        id,
    )
    .map(|response| response.bytes)
}

fn request_suffix(
    pool: &Pool,
    url: &str,
    count: usize,
    generation: Option<Arc<AtomicU64>>,
    id: u64,
) -> Result<(u64, Vec<u8>)> {
    ensure!(
        count > 0 && count <= MAX_RESPONSE,
        "ERA5 の suffix Range size is invalid"
    );
    let response = request_range(
        pool,
        url,
        Some(HttpRange::Suffix { count }),
        count,
        generation,
        id,
    )?;
    Ok((
        response.total.context("suffix Range total is missing")?,
        response.bytes,
    ))
}

fn request_range(
    pool: &Pool,
    url: &str,
    range: Option<HttpRange>,
    max: usize,
    generation: Option<Arc<AtomicU64>>,
    id: u64,
) -> Result<ResponseBody> {
    ensure!(
        max > 0 && max <= MAX_RESPONSE,
        "ERA5 の HTTP 応答上限が不正です"
    );
    let (reply, receive) = bounded(1);
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut request = Request {
        url: url.to_owned(),
        range,
        max,
        generation: generation.clone(),
        id,
        cancelled: cancelled.clone(),
        reply,
    };
    loop {
        ensure!(request.current(), "中止しました");
        match pool
            .sender
            .send_timeout(request, Duration::from_millis(MULTI_WAIT_MS as u64))
        {
            Ok(()) => {
                pool.wake();
                break;
            }
            Err(crossbeam_channel::SendTimeoutError::Timeout(returned)) => request = returned,
            Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => {
                bail!("libcurl worker stopped")
            }
        }
    }
    loop {
        if !is_current(&cancelled, &generation, id) {
            cancelled.store(true, Ordering::Release);
            pool.wake();
            bail!("中止しました");
        }
        match receive.recv_timeout(Duration::from_millis(MULTI_WAIT_MS as u64)) {
            Ok(result) => return result,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                bail!("libcurl worker stopped")
            }
        }
    }
}

fn is_current(cancelled: &AtomicBool, generation: &Option<Arc<AtomicU64>>, id: u64) -> bool {
    !cancelled.load(Ordering::Acquire)
        && id != u64::MAX
        && generation
            .as_ref()
            .is_none_or(|n| n.load(Ordering::Acquire) == id)
}

unsafe extern "C" fn write_callback(
    data: *mut c_char,
    size: usize,
    count: usize,
    user: *mut c_void,
) -> usize {
    let Some(bytes) = size.checked_mul(count) else {
        return 0;
    };
    // SAFETY: user points to the stable Response box owned by Active.
    let response = unsafe { &mut *user.cast::<Response>() };
    if response
        .bytes
        .len()
        .checked_add(bytes)
        .is_none_or(|n| n > response.max)
    {
        response.body_error = Some("ERA5 の取得データが上限を超えました".into());
        return 0;
    }
    // SAFETY: libcurl supplies valid input bytes for this callback.
    response
        .bytes
        .extend_from_slice(unsafe { slice::from_raw_parts(data.cast(), bytes) });
    bytes
}

unsafe extern "C" fn header_callback(
    data: *mut c_char,
    size: usize,
    count: usize,
    user: *mut c_void,
) -> usize {
    let Some(bytes) = size.checked_mul(count) else {
        return 0;
    };
    // SAFETY: user points to the stable Response box owned by Active.
    let response = unsafe { &mut *user.cast::<Response>() };
    // SAFETY: libcurl supplies valid input bytes for this callback.
    let line = unsafe { slice::from_raw_parts(data.cast(), bytes) };
    match response.feed_header(line) {
        Ok(()) => bytes,
        Err(error) => {
            response.header_error = Some(error.to_string());
            0
        }
    }
}

fn configure(
    api: &CurlApi,
    request: &Request,
    response: &mut Box<Response>,
) -> Result<*mut c_void> {
    let url = CString::new(request.url.as_bytes()).context("HTTP URL contains NUL")?;
    // SAFETY: libcurl is initialized and returns an easy handle or null.
    let easy = unsafe { (api.easy_init)() };
    ensure!(!easy.is_null(), "libcurl easy の初期化に失敗しました");
    let result = (|| -> Result<()> {
        let response_ptr = (&mut **response as *mut Response).cast::<c_void>();
        set_ptr(api, easy, CURLOPT_URL, url.as_ptr().cast())?;
        set_ptr(api, easy, CURLOPT_WRITEDATA, response_ptr)?;
        set_ptr(api, easy, CURLOPT_HEADERDATA, response_ptr)?;
        set_ptr(
            api,
            easy,
            CURLOPT_ERRORBUFFER,
            response.error_buffer.as_mut_ptr().cast(),
        )?;
        set_fn(api, easy, CURLOPT_WRITEFUNCTION, write_callback)?;
        set_fn(api, easy, CURLOPT_HEADERFUNCTION, header_callback)?;
        set_long(api, easy, CURLOPT_CONNECTTIMEOUT, 10)?;
        set_long(api, easy, CURLOPT_TIMEOUT, 30)?;
        set_long(api, easy, CURLOPT_FOLLOWLOCATION, 1)?;
        set_long(api, easy, CURLOPT_MAXREDIRS, 10)?;
        set_long(api, easy, CURLOPT_NOSIGNAL, 1)?;
        set_long(api, easy, CURLOPT_SSL_VERIFYPEER, 1)?;
        set_long(api, easy, CURLOPT_SSL_VERIFYHOST, 2)?;
        // HTTPS から HTTP への redirect で TLS 保護を落とさない。
        let protocols = if request.url.starts_with("https://") {
            CURLPROTO_HTTPS
        } else if request.url.starts_with("http://") {
            CURLPROTO_HTTP
        } else {
            bail!("HTTP URL must use http or https")
        };
        set_long(api, easy, CURLOPT_PROTOCOLS, protocols)?;
        set_long(api, easy, CURLOPT_REDIR_PROTOCOLS, protocols)?;
        if let Some(range) = request.range {
            let range = CString::new(match range {
                HttpRange::Closed { start, end } => format!("{start}-{end}"),
                HttpRange::Suffix { count } => format!("-{count}"),
            })?;
            // libcurl copies string-valued setopt inputs.
            set_ptr(api, easy, CURLOPT_RANGE, range.as_ptr().cast())?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        // SAFETY: easy is valid and has not been added to a multi handle.
        unsafe { (api.easy_cleanup)(easy) };
        return Err(error);
    }
    Ok(easy)
}

fn set_long(api: &CurlApi, easy: *mut c_void, option: c_int, value: c_long) -> Result<()> {
    // SAFETY: these libcurl options take C long values.
    let code = unsafe { (api.easy_setopt)(easy, option, value) };
    ensure!(code == 0, "libcurl setopt {option} failed ({code})");
    Ok(())
}

fn set_ptr(api: &CurlApi, easy: *mut c_void, option: c_int, value: *const c_void) -> Result<()> {
    // SAFETY: these libcurl options take pointer values.
    let code = unsafe { (api.easy_setopt)(easy, option, value) };
    ensure!(code == 0, "libcurl setopt {option} failed ({code})");
    Ok(())
}

fn set_fn(api: &CurlApi, easy: *mut c_void, option: c_int, value: WriteCallback) -> Result<()> {
    // SAFETY: callback options take this exact C function-pointer type.
    let code = unsafe { (api.easy_setopt)(easy, option, value) };
    ensure!(code == 0, "libcurl setopt {option} failed ({code})");
    Ok(())
}

struct Active {
    easy: *mut c_void,
    response: Box<Response>,
    request: Request,
}

fn activate(multi: &mut CurlMulti, request: Request, active: &mut Vec<Active>) {
    if !request.current() {
        let _ = request.reply.send(Err(anyhow!("中止しました")));
        return;
    }
    let mut response = Box::new(Response::new(request.max, request.range));
    match configure(&multi.api, &request, &mut response) {
        Ok(easy) => {
            // SAFETY: handles are valid and easy is not already attached.
            let code = unsafe { (multi.api.multi_add)(multi.handle, easy) };
            if code == CURLM_OK {
                active.push(Active {
                    easy,
                    response,
                    request,
                });
            } else {
                unsafe { (multi.api.easy_cleanup)(easy) };
                let _ = request
                    .reply
                    .send(Err(anyhow!("libcurl multi add failed ({code})")));
            }
        }
        Err(error) => {
            let _ = request.reply.send(Err(error));
        }
    }
}

fn worker(mut multi: CurlMulti, receiver: Receiver<Request>, wake: UnixDatagram) {
    let mut active = Vec::with_capacity(MAX_ACTIVE);
    loop {
        while active.len() < MAX_ACTIVE {
            match receiver.try_recv() {
                Ok(request) => activate(&mut multi, request, &mut active),
                Err(_) => break,
            }
        }
        let mut index = 0;
        while index < active.len() {
            if active[index].request.current() {
                index += 1;
            } else {
                finish(&mut multi, &mut active, index, Err(anyhow!("中止しました")));
            }
        }
        if active.is_empty() {
            // 要求がない間は channel で待ち、定期ポーリングしない。
            match receiver.recv() {
                Ok(request) => activate(&mut multi, request, &mut active),
                Err(_) => break,
            }
        }
        if active.is_empty() {
            continue;
        }
        drain_wake(&wake);
        let mut running = 0;
        loop {
            // SAFETY: each easy handle belongs to this worker-owned multi.
            let code = unsafe { (multi.api.multi_perform)(multi.handle, &mut running) };
            if code == CURLM_CALL_MULTI_PERFORM {
                continue;
            }
            if code != CURLM_OK {
                while !active.is_empty() {
                    finish(
                        &mut multi,
                        &mut active,
                        0,
                        Err(anyhow!("libcurl multi perform failed ({code})")),
                    );
                }
            }
            break;
        }
        loop {
            let mut remaining = 0;
            // SAFETY: libcurl owns the returned message until the next multi call.
            let message = unsafe { (multi.api.multi_info_read)(multi.handle, &mut remaining) };
            if message.is_null() {
                break;
            }
            // SAFETY: message points to a libcurl CURLMsg.
            let message = unsafe { &*message };
            if message.kind != CURLMSG_DONE {
                continue;
            }
            // SAFETY: DONE messages store a CURLcode in the result union.
            let result = unsafe { message.data.result };
            if let Some(index) = active.iter().position(|item| item.easy == message.easy) {
                let response = completed(&multi.api, &mut active[index], result);
                finish(&mut multi, &mut active, index, response);
            }
        }
        if !active.is_empty() {
            let mut ready = 0;
            let mut wake_fd = CurlWaitFd {
                fd: wake.as_raw_fd(),
                events: CURL_WAIT_POLLIN,
                revents: 0,
            };
            // SAFETY: wake_fd and its descriptor stay valid for the whole call.
            let code = unsafe {
                (multi.api.multi_wait)(
                    multi.handle,
                    (&mut wake_fd as *mut CurlWaitFd).cast(),
                    1,
                    MULTI_WAIT_MS,
                    &mut ready,
                )
            };
            if code != CURLM_OK {
                while !active.is_empty() {
                    finish(
                        &mut multi,
                        &mut active,
                        0,
                        Err(anyhow!("libcurl multi wait failed ({code})")),
                    );
                }
            }
        }
    }
    while !active.is_empty() {
        finish(
            &mut multi,
            &mut active,
            0,
            Err(anyhow!("libcurl worker stopped")),
        );
    }
}

fn drain_wake(wake: &UnixDatagram) {
    // 古い通知をまとめて消し、multi_wait の連続復帰を防ぐ。
    let mut bytes = [0; 128];
    loop {
        match wake.recv(&mut bytes) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
            Err(_) => break,
        }
    }
}

fn completed(api: &CurlApi, active: &mut Active, result: c_int) -> Result<ResponseBody> {
    let response = &active.response;
    let mut status: c_long = 0;
    // SAFETY: CURLINFO_RESPONSE_CODE expects a pointer to C long.
    let code = unsafe {
        (api.easy_getinfo)(
            active.easy,
            CURLINFO_RESPONSE_CODE,
            &mut status as *mut c_long,
        )
    };
    ensure!(code == 0, "libcurl could not read HTTP status ({code})");
    let status = u16::try_from(status).context("libcurl HTTP status is out of range")?;
    if status >= 400 {
        return Err(Rejected {
            status,
            retry_seconds: response.retry_seconds,
        }
        .into());
    }
    if let Some(error) = &response.header_error {
        bail!("invalid HTTP headers: {error}");
    }
    if let Some(error) = &response.body_error {
        bail!("{error}");
    }
    if result != 0 {
        let detail = if response.error_buffer[0] != 0 {
            // SAFETY: libcurl writes a NUL-terminated error message.
            unsafe { CStr::from_ptr(response.error_buffer.as_ptr()) }
                .to_string_lossy()
                .into_owned()
        } else {
            // SAFETY: libcurl returns a static NUL-terminated error string.
            let message = unsafe { (api.easy_strerror)(result) };
            if message.is_null() {
                format!("error {result}")
            } else {
                unsafe { CStr::from_ptr(message) }
                    .to_string_lossy()
                    .into_owned()
            }
        };
        bail!("libcurl request failed: {detail}");
    }
    ensure!(
        response.status == Some(status),
        "HTTP status header is inconsistent"
    );
    let total = response.validate(status)?;
    ensure!(!response.bytes.is_empty(), "ERA5 の取得データが空です");
    Ok(ResponseBody {
        total,
        bytes: std::mem::take(&mut active.response.bytes),
    })
}

fn finish(
    multi: &mut CurlMulti,
    active: &mut Vec<Active>,
    index: usize,
    result: Result<ResponseBody>,
) {
    let item = active.remove(index);
    // SAFETY: handle belongs to this multi and is cleaned after detaching it.
    unsafe {
        (multi.api.multi_remove)(multi.handle, item.easy);
        (multi.api.easy_cleanup)(item.easy);
    }
    let result = result.and_then(|data| {
        ensure!(item.request.current(), "中止しました");
        Ok(data)
    });
    let _ = item.request.reply.send(result);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::atomic::AtomicUsize,
        time::Instant,
    };

    fn local_pool() -> Result<Option<(Pool, thread::JoinHandle<()>)>> {
        let Some(api) = CurlApi::load() else {
            return Ok(None);
        };
        let (sender, receiver) = bounded(QUEUE_CAPACITY);
        let (wake, wake_receiver) = UnixDatagram::pair()?;
        wake.set_nonblocking(true)?;
        wake_receiver.set_nonblocking(true)?;
        let (ready, started) = bounded(1);
        let worker = thread::spawn(move || match CurlMulti::new(api) {
            Ok(multi) => {
                let _ = ready.send(Ok(()));
                worker(multi, receiver, wake_receiver);
            }
            Err(error) => {
                let _ = ready.send(Err(error.to_string()));
            }
        });
        started
            .recv()
            .context("libcurl worker did not start")?
            .map_err(anyhow::Error::msg)?;
        Ok(Some((
            Pool {
                sender,
                wake: Arc::new(wake),
            },
            worker,
        )))
    }

    #[test]
    #[ignore = "requires localhost TCP bind"]
    fn multi_backend_reuses_keep_alive_and_checks_range_headers() -> Result<()> {
        let Some((pool, worker)) = local_pool()? else {
            return Ok(());
        };
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let accepts = Arc::new(AtomicUsize::new(0));
        let accepted = accepts.clone();
        let server = thread::spawn(move || -> Result<()> {
            let (stream, _) = listener.accept()?;
            accepted.fetch_add(1, Ordering::Relaxed);
            stream.set_read_timeout(Some(Duration::from_secs(2)))?;
            let mut reader = BufReader::new(stream);
            for _ in 0..2 {
                let mut request = Vec::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line)?;
                    if line.is_empty() {
                        bail!("client closed before headers completed");
                    }
                    request.extend_from_slice(line.as_bytes());
                    if line == "\r\n" {
                        break;
                    }
                }
                ensure!(
                    String::from_utf8_lossy(&request)
                        .to_ascii_lowercase()
                        .contains("range: bytes=2-4")
                );
                reader.get_mut().write_all(
                    b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-4/8\r\nContent-Length: 3\r\nConnection: keep-alive\r\n\r\nabc",
                )?;
                reader.get_mut().flush()?;
            }
            Ok(())
        });
        for _ in 0..2 {
            let bytes = request(
                &pool,
                &format!("http://{address}/array/chunk"),
                Some((2, 4)),
                3,
                None,
                0,
            )?;
            assert_eq!(bytes, b"abc");
        }
        server.join().unwrap()?;
        assert_eq!(accepts.load(Ordering::Relaxed), 1);
        drop(pool);
        worker.join().unwrap();
        Ok(())
    }

    #[test]
    #[ignore = "requires localhost TCP bind"]
    fn queued_range_wakes_multi_wait_while_first_request_is_held() -> Result<()> {
        let Some((pool, worker)) = local_pool()? else {
            return Ok(());
        };
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let (first_seen, wait_first) = bounded(1);
        let (second_accepted, wait_second) = bounded(1);
        let server = thread::spawn(move || -> Result<()> {
            let (first, _) = listener.accept()?;
            first.set_read_timeout(Some(Duration::from_secs(2)))?;
            let mut first = BufReader::new(first);
            let mut first_request = Vec::new();
            loop {
                let mut line = String::new();
                first.read_line(&mut line)?;
                ensure!(!line.is_empty(), "first request closed before its headers");
                first_request.extend_from_slice(line.as_bytes());
                if line == "\r\n" {
                    break;
                }
            }
            ensure!(
                String::from_utf8_lossy(&first_request)
                    .to_ascii_lowercase()
                    .contains("range: bytes=0-0")
            );
            first_seen.send(()).unwrap();

            let (second, _) = listener.accept()?;
            second_accepted.send(Instant::now()).unwrap();
            second.set_read_timeout(Some(Duration::from_secs(2)))?;
            let mut second = BufReader::new(second);
            let mut second_request = Vec::new();
            loop {
                let mut line = String::new();
                second.read_line(&mut line)?;
                ensure!(!line.is_empty(), "second request closed before its headers");
                second_request.extend_from_slice(line.as_bytes());
                if line == "\r\n" {
                    break;
                }
            }
            ensure!(
                String::from_utf8_lossy(&second_request)
                    .to_ascii_lowercase()
                    .contains("range: bytes=1-1")
            );
            second.get_mut().write_all(
                b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 1-1/2\r\nContent-Length: 1\r\n\r\nb",
            )?;
            first.get_mut().write_all(
                b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/2\r\nContent-Length: 1\r\n\r\na",
            )?;
            Ok(())
        });

        thread::scope(|scope| -> Result<()> {
            let first = scope.spawn(|| {
                request(
                    &pool,
                    &format!("http://{address}/chunk"),
                    Some((0, 0)),
                    1,
                    None,
                    0,
                )
            });
            wait_first
                .recv()
                .context("first Range request was not received")?;
            let (submitted, started) = bounded(1);
            let second_pool = pool.clone();
            let second_url = format!("http://{address}/chunk");
            let second = scope.spawn(move || {
                let _ = submitted.send(Instant::now());
                request(&second_pool, &second_url, Some((1, 1)), 1, None, 0)
            });
            let submitted = started.recv().context("second request did not start")?;
            let accepted = wait_second.recv_timeout(Duration::from_secs(2))?;
            let delay = accepted.duration_since(submitted);
            ensure!(
                delay < Duration::from_millis(35),
                "queued request was not woken promptly: {delay:?}"
            );
            assert_eq!(
                first
                    .join()
                    .map_err(|_| anyhow!("first request thread panicked"))??,
                b"a"
            );
            assert_eq!(
                second
                    .join()
                    .map_err(|_| anyhow!("second request thread panicked"))??,
                b"b"
            );
            Ok(())
        })?;
        server.join().unwrap()?;
        drop(pool);
        worker.join().unwrap();
        Ok(())
    }

    #[test]
    fn wrong_content_range_is_rejected() -> Result<()> {
        let mut response = Response::new(3, Some(HttpRange::Closed { start: 1, end: 3 }));
        response.bytes.extend_from_slice(b"abc");
        response.content_range = Some(ContentRange {
            start: 0,
            end: 2,
            total: Some(8),
        });
        assert!(response.validate(206).is_err());
        Ok(())
    }

    #[test]
    fn suffix_range_checks_total_bounds_and_short_objects() -> Result<()> {
        let mut response = Response::new(8, Some(HttpRange::Suffix { count: 8 }));
        response.feed_header(b"HTTP/2 206 Partial Content\r\n")?;
        response.feed_header(b"Content-Range: bytes 0-4/5\r\n")?;
        response.feed_header(b"Content-Length: 5\r\n")?;
        response.bytes.extend_from_slice(b"abcde");
        assert_eq!(response.validate(206)?, Some(5));
        assert!(response.bytes.capacity() >= 5);
        Ok(())
    }

    #[test]
    fn rejected_response_preserves_status_and_retry_after() -> Result<()> {
        let mut response = Response::new(1, None);
        response.feed_header(b"HTTP/2 429 Too Many Requests\r\n")?;
        response.feed_header(b"Retry-After: 17\r\n")?;
        let error = response.validate(429).unwrap_err();
        assert_eq!(
            error.to_string(),
            "ERA5 の公開データが HTTP 429 を返しました"
        );
        let rejected = error.downcast_ref::<Rejected>().unwrap();
        assert_eq!(rejected.status, 429);
        assert_eq!(rejected.retry_seconds, Some(17));

        let mut date_header = Response::new(1, None);
        date_header.feed_header(b"HTTP/1.1 503 Service Unavailable\r\n")?;
        date_header.feed_header(b"Retry-After: Sun, 06 Nov 1994 08:49:37 GMT\r\n")?;
        let error = date_header.validate(503).unwrap_err();
        let rejected = error.downcast_ref::<Rejected>().unwrap();
        assert_eq!(rejected.retry_seconds, None);

        // HTTP は秒数に加えて、再試行できる絶対時刻も返す。
        let mut until = Response::new(1, None);
        until.feed_header(b"HTTP/1.1 503 Service Unavailable\r\n")?;
        let future = std::time::SystemTime::now() + Duration::from_secs(120);
        let date = httpdate::fmt_http_date(future);
        until.feed_header(format!("Retry-After: {date}\r\n").as_bytes())?;
        assert!(matches!(until.retry_seconds, Some(119..=120)));
        Ok(())
    }

    #[test]
    fn external_headers_share_status_and_range_validation() -> Result<()> {
        let error = validate_external_response(
            b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 4\r\nContent-Length: 0\r\n\r\n",
            None,
            1,
            b"",
        )
        .unwrap_err();
        let rejected = error.downcast_ref::<Rejected>().unwrap();
        assert_eq!(rejected.status, 429);
        assert_eq!(rejected.retry_seconds, Some(4));

        assert!(
            validate_external_response(
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n",
                Some((0, 1)),
                2,
                b"xy",
            )
            .is_err()
        );
        assert!(
            validate_external_response(
                b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 1-2/8\r\nContent-Length: 2\r\n\r\n",
                Some((2, 3)),
                2,
                b"xy",
            )
            .is_err()
        );
        validate_external_response(
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-3/8\r\nContent-Length: 2\r\n\r\n",
            Some((2, 3)),
            2,
            b"xy",
        )?;
        Ok(())
    }

    #[test]
    #[ignore = "requires localhost TCP bind"]
    fn suffix_request_returns_total_and_validated_tail() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let server = thread::spawn(move || -> Result<()> {
            let (stream, _) = listener.accept()?;
            let mut reader = BufReader::new(stream);
            let mut request = Vec::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line)?;
                ensure!(!line.is_empty(), "suffix request closed before headers");
                request.extend_from_slice(line.as_bytes());
                if line == "\r\n" {
                    break;
                }
            }
            ensure!(
                String::from_utf8_lossy(&request)
                    .to_ascii_lowercase()
                    .contains("range: bytes=-4")
            );
            reader.get_mut().write_all(
                b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 6-9/10\r\nContent-Length: 4\r\n\r\nwxyz",
            )?;
            Ok(())
        });
        let (total, bytes) = suffix(&format!("http://{address}/chunk"), 4, None, 0)
            .context("libcurl is unavailable")??;
        assert_eq!(total, 10);
        assert_eq!(bytes, b"wxyz");
        server.join().unwrap()?;
        Ok(())
    }

    #[test]
    #[ignore = "requires localhost TCP bind"]
    fn rejected_status_is_preserved_when_error_body_exceeds_limit() -> Result<()> {
        let Some(pool) = pool() else {
            return Ok(());
        };
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let server = thread::spawn(move || -> Result<()> {
            let (stream, _) = listener.accept()?;
            let mut reader = BufReader::new(stream);
            loop {
                let mut line = String::new();
                reader.read_line(&mut line)?;
                ensure!(!line.is_empty(), "request closed before headers completed");
                if line == "\r\n" {
                    break;
                }
            }
            reader.get_mut().write_all(
                b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 23\r\nContent-Length: 12\r\nConnection: close\r\n\r\nrate limited",
            )?;
            Ok(())
        });
        let error =
            request(pool, &format!("http://{address}/chunk"), None, 1, None, 0).unwrap_err();
        server.join().unwrap()?;
        let rejected = error.downcast_ref::<Rejected>().unwrap();
        assert_eq!(rejected.status, 429);
        assert_eq!(rejected.retry_seconds, Some(23));
        Ok(())
    }
}
