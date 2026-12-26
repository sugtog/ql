//! ARCO の圧縮データを取得側で共有する。mtime は取得時刻、atime は利用時刻。
mod changes;
use std::{
    collections::{BTreeSet, HashMap},
    ffi::OsStr,
    fs,
    io::{Read, Write},
    os::fd::AsRawFd,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(super) const DEFAULT_MIB: u64 = 2048;
const MAX_FILES: usize = 16_384;
const METADATA_TTL: Duration = Duration::from_secs(600);
const FIELD_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
const MIB: u64 = 1024 * 1024;

fn positive_mib(value: Option<&OsStr>) -> Option<u64> {
    let n = value?.to_str()?.trim().parse::<u64>().ok()?;
    (n > 0 && n <= u64::MAX / MIB).then_some(n)
}

pub(crate) fn effective_mib(configured_mib: u64) -> u64 {
    if std::env::var_os("VILOKA_ERA5_CACHE").as_deref() == Some(OsStr::new("off")) {
        return 0;
    }
    let configured = if configured_mib == 0 && super::http::offline() {
        DEFAULT_MIB
    } else {
        configured_mib
    };
    positive_mib(std::env::var_os("VILOKA_ERA5_CACHE_MIB").as_deref()).unwrap_or(configured)
}

/// 初回登録では一覧を走査しない。無効化でも保存済みのデータは残す。
pub(crate) fn set_limit_mib(root: Option<&Path>, mib: u64) {
    let Some(root) = root else { return };
    let dir = root.join("arco-v1");
    let cache = cache_state(&dir, Some(mib));
    let bytes = mib.saturating_mul(MIB);
    let old = cache.limit.swap(bytes, Ordering::Relaxed);
    if old != bytes && bytes > 0 && !super::http::offline() && dir.is_dir() {
        cache.update(&dir, |_, _| {});
    }
}

struct Cache {
    limit: AtomicU64,
    state: Mutex<CacheState>,
}

fn cache_state(dir: &Path, initial: Option<u64>) -> Arc<Cache> {
    static STATES: OnceLock<Mutex<HashMap<PathBuf, Arc<Cache>>>> = OnceLock::new();
    let mut states = STATES.get_or_init(Default::default).lock().unwrap();
    if let Some(cache) = states.get(dir) {
        return cache.clone();
    }
    let cache = Arc::new(Cache {
        limit: AtomicU64::new(
            initial
                .unwrap_or_else(|| effective_mib(DEFAULT_MIB))
                .saturating_mul(MIB),
        ),
        state: Mutex::default(),
    });
    states.insert(dir.to_owned(), cache.clone());
    cache
}

#[derive(Default)]
struct CacheState {
    files: HashMap<PathBuf, FileInfo>,
    lru: BTreeSet<(SystemTime, PathBuf)>,
    bytes: u64,
    modified: Option<SystemTime>,
    mutations: Vec<String>,
    share_left: usize,
}

struct FileInfo {
    accessed: SystemTime,
    bytes: u64,
}

struct CacheLock(fs::File);

impl Drop for CacheLock {
    fn drop(&mut self) {
        // SAFETY: the descriptor remains open for the duration of the lock.
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

impl CacheLock {
    fn open(root: &Path) -> Option<Self> {
        private_dir(root).ok()?;
        let file = fs::OpenOptions::new()
            .read(true)
            // Lock the cache directory itself.  This leaves no lock sidecar
            // for eviction and avoids following a cache-root symlink.
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(root)
            .ok()?;
        // SAFETY: `file` is an open directory and stays alive in `Self`.
        let status = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        (status == 0).then_some(Self(file))
    }

    fn available(&self) -> Option<u64> {
        let mut space = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: ディレクトリは開いたまま。成功時のみ、カーネルが埋めた値を使う。
        if unsafe { libc::fstatvfs(self.0.as_raw_fd(), space.as_mut_ptr()) } != 0 {
            return None;
        }
        let space = unsafe { space.assume_init() };
        let block = if space.f_frsize == 0 {
            space.f_bsize
        } else {
            space.f_frsize
        };
        // fsblkcnt_t と c_ulong の幅はプラットフォームにより異なる。
        #[allow(clippy::unnecessary_cast)]
        (space.f_bavail as u64).checked_mul(block as u64)
    }
}

pub(super) struct Entry {
    path: PathBuf,
    range_len: Option<u64>,
    cache: Arc<Cache>,
}

fn checksum(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}

impl Entry {
    pub(super) fn new(root: Option<&Path>, url: &str, range: Option<(u64, u64)>) -> Option<Self> {
        // ミラーと公式データを混ぜない。相対名は既知の配列と整数だけから作る。
        let path = url.strip_prefix(super::BASE_URL)?.strip_prefix('/')?;
        let dir = root?.join("arco-v1");
        let cache = cache_state(&dir, None);
        if cache.limit.load(Ordering::Relaxed) == 0 {
            return None;
        }
        let name = path.replace('/', "_");
        let (key, range_len) = match range {
            Some((a, b)) => (
                format!("arco-{name}-{a}-{b}.vlc"),
                Some(b.checked_sub(a)?.checked_add(1)?),
            ),
            None => (format!("arco-{name}.vlc"), None),
        };
        Some(Self {
            path: dir.join(key),
            cache,
            range_len,
        })
    }

    /// Separate provisional ERA5T responses from a later finalized dataset.
    /// `None` deliberately retains the v1 key layout for ordinary ERA5.
    pub(super) fn epoch(mut self, epoch: Option<u64>) -> Self {
        if let Some(epoch) = epoch
            && let Some(name) = self.path.file_name().and_then(|name| name.to_str())
            && let Some(stem) = name.strip_suffix(".vlc")
        {
            self.path.set_file_name(format!("{stem}-e{epoch}.vlc"));
        }
        self
    }

    fn valid_len(&self, info: &fs::Metadata, max: usize, offline: bool) -> Option<usize> {
        let ttl = if self.range_len.is_some() {
            FIELD_TTL
        } else {
            METADATA_TTL
        };
        if !info.is_file()
            || self.cache.limit.load(Ordering::Relaxed) == 0
            || (!offline && info.modified().ok()?.elapsed().ok()? >= ttl)
        {
            return None;
        }
        let n = usize::try_from(info.len()).ok()?.checked_sub(4)?;
        (n > 0 && n <= max && self.range_len.is_none_or(|len| len == n as u64)).then_some(n)
    }

    /// 先読みの有無を調べるだけでは LRU 順を変更しない。
    pub(super) fn payload_len(&self, max: usize, offline: bool) -> Option<usize> {
        self.valid_len(&self.path.symlink_metadata().ok()?, max, offline)
    }

    pub(super) fn read(&self, max: usize, offline: bool) -> Option<Vec<u8>> {
        let file = fs::File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.path)
            .ok()?;
        let info = file.metadata().ok()?;
        let n = self.valid_len(&info, max, offline)?;
        let mut data = Vec::with_capacity(n + 4);
        if (&file).take(info.len()).read_to_end(&mut data).ok() != Some(n + 4)
            || checksum(&data[..n]).to_le_bytes() != data[n..]
        {
            if !offline && let Ok(before) = info.accessed() {
                let _ = file.set_times(fs::FileTimes::new().set_accessed(before));
            }
            return None;
        }
        data.truncate(n);
        if offline {
            return Some(data);
        }
        // relatime・noatime でも実際に使った時刻が残るよう、CRC 確認後に明示する。
        // 開いたファイルにだけ適用し、別の Viloka が新しく取得した同名のファイルには触らない。
        let used = SystemTime::now();
        let _ = file.set_times(fs::FileTimes::new().set_accessed(used));
        if let Ok(mut state) = self.cache.state.try_lock() {
            state.touch(&self.path, used);
        }
        Some(data)
    }

    pub(super) fn save(&self, data: &[u8]) {
        let Some(dir) = self.path.parent() else {
            return;
        };
        if super::http::offline() {
            return;
        }
        let bytes = data.len() as u64 + 4;
        if data.is_empty()
            || self.range_len.is_some_and(|len| len != data.len() as u64)
            || bytes > self.cache.limit.load(Ordering::Relaxed)
        {
            return;
        }
        self.cache.update(dir, |state, limit| {
            if bytes <= limit && write_cache_file(dir, &self.path, data).is_ok() {
                state.record(&self.path);
            }
        });
    }
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

fn write_cache_file(dir: &Path, path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(data)?;
    file.write_all(&checksum(data).to_le_bytes())?;
    file.flush()?;
    // 連続保存で OS が同一の時刻を付けても、直前に読んだデータと新着の順序を保つ。
    let now = SystemTime::now();
    let _ = file
        .as_file()
        .set_times(fs::FileTimes::new().set_modified(now).set_accessed(now));
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// 空きと現在の保有分の合計から最大1 GiB、容量が小さいときは半分を空ける。
fn budgets(limit: u64, free: u64, held: u64) -> (u64, u64) {
    let space = free.saturating_add(held);
    let budget = limit.min(space - (1024 * MIB).min(space / 2));
    // 置換用一時ファイルを書いても、空きを最低16 MiB残せる場合だけ新規保存する。
    (budget, budget.min(free.saturating_sub(16 * MIB)))
}

impl Cache {
    fn update(&self, dir: &Path, operation: impl FnOnce(&mut CacheState, u64)) {
        let mut state = self.state.lock().unwrap();
        let limit = self.limit.load(Ordering::Relaxed);
        if limit == 0 {
            return;
        }
        let Some(lock) = CacheLock::open(dir) else {
            return;
        };
        let modified = || lock.0.metadata().ok()?.modified().ok();
        let before = modified();
        let changes = state.prepare_changes(dir, before);
        if state.modified.is_none() && !state.rebuild(dir) {
            return;
        }
        state.with_budget(limit, lock.available(), operation);
        state.modified = modified();
        // Linux の粗いクロックで異なる書き込みに同一の時刻が付く場合がある。
        if !state.mutations.is_empty()
            && state.modified <= before
            && let Some(next) = before.and_then(|t| t.checked_add(Duration::from_nanos(1)))
        {
            let _ = lock.0.set_modified(SystemTime::now().max(next));
            state.modified = modified();
        }
        if let Some(c) = changes {
            let _ = c.save(
                dir,
                before,
                state.modified,
                std::mem::take(&mut state.mutations),
            );
        }
    }
}

impl CacheState {
    fn with_budget(
        &mut self,
        limit: u64,
        free: Option<u64>,
        operation: impl FnOnce(&mut Self, u64),
    ) {
        let (budget, writable) = free.map_or((limit, 0), |free| budgets(limit, free, self.bytes));
        operation(self, writable);
        self.trim(budget, MAX_FILES);
    }

    fn rebuild(&mut self, dir: &Path) -> bool {
        let Ok(entries) = fs::read_dir(dir) else {
            return false;
        };
        self.bytes = 0;
        self.files.clear();
        self.lru.clear();
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(info) = file_info(&path) {
                self.record_info(path, info);
            }
        }
        true
    }

    fn touch(&mut self, path: &Path, used: SystemTime) {
        if let Some(info) = self.files.get_mut(path)
            && used > info.accessed
        {
            self.lru.remove(&(info.accessed, path.to_owned()));
            info.accessed = used;
            self.lru.insert((used, path.to_owned()));
        }
    }

    fn record_info(&mut self, path: PathBuf, info: FileInfo) {
        if let Some(prev) = self.files.get(&path) {
            self.lru.remove(&(prev.accessed, path.clone()));
            self.bytes -= prev.bytes;
        }
        self.bytes = self.bytes.saturating_add(info.bytes);
        self.lru.insert((info.accessed, path.clone()));
        self.files.insert(path, info);
    }

    fn record(&mut self, path: &Path) {
        if let Some(info) = file_info(path) {
            self.record_info(path.to_owned(), info);
            self.mark_changed(path);
        }
    }

    fn trim(&mut self, budget: u64, limit: usize) {
        let mut blocked = Vec::new();
        while self.bytes > budget || self.files.len() > limit {
            let Some((used, path)) = self.lru.pop_first() else {
                break;
            };
            // 他プロセスが読んでもディレクトリの mtime は変わらない。
            // 削除候補の再確認だけで、他のファイルを毎回調べ直さずに済む。
            if let Some(now) = file_info(&path) {
                if now.accessed > used {
                    self.record_info(path, now);
                    continue;
                }
                if let Err(e) = fs::remove_file(&path)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    blocked.push((used, path));
                    continue;
                }
            }
            if let Some(info) = self.files.remove(&path) {
                self.bytes -= info.bytes;
                self.mark_changed(&path);
            }
        }
        self.lru.extend(blocked);
    }
}

fn file_info(path: &Path) -> Option<FileInfo> {
    let name = path.file_name()?.to_str()?;
    if !name.starts_with("arco-") || !name.ends_with(".vlc") {
        return None;
    }
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let created = metadata.modified().unwrap_or(UNIX_EPOCH);
    Some(FileInfo {
        accessed: metadata.accessed().unwrap_or(created).max(created),
        bytes: metadata.len(),
    })
}

#[cfg(test)]
mod tests;
