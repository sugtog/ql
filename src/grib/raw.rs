//! ecCodes の既定コンテキストと multi-field の状態を読み取りごとに分離する。
use anyhow::{Context, Result, bail, ensure};
use libc::{FILE, off_t};
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_long, c_void},
    fs,
    os::{fd::IntoRawFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::{Mutex, OnceLock},
};

type Ptr = *mut c_void;
type Key = *const c_char;

// eccodes.h の C API。本体を閉じるまで _lib を保持して関数ポインターを有効にする。
macro_rules! api {
    ($($name:ident($($arg:ty),*) -> $value:ty;)+) => {
        struct Api {
            _lib: Library,
            path: PathBuf,
            definitions: Option<CString>,
            $($name: unsafe extern "C" fn($($arg),*) -> $value,)+
        }
        impl Api {
            fn bind(lib: Library, path: PathBuf) -> Result<Self> {
                Ok(Self {
                    $($name: unsafe { *lib.get(concat!(stringify!($name), "\0").as_bytes())? },)+
                    _lib: lib,
                    path,
                    definitions: None,
                })
            }
        }
    }
}
api! {
    codes_get_api_version() -> c_long;
    codes_context_get_default() -> Ptr;
    codes_context_set_definitions_path(Ptr, Key) -> ();
    codes_grib_multi_support_on(Ptr) -> ();
    codes_grib_multi_support_reset_file(Ptr, *mut FILE) -> ();
    codes_grib_handle_new_from_file(Ptr, *mut FILE, *mut c_int) -> Ptr;
    codes_handle_delete(Ptr) -> c_int;
    codes_get_message_offset(Ptr, *mut off_t) -> c_int;
    codes_get_error_message(c_int) -> Key;
    codes_is_defined(Ptr, Key) -> c_int;
    codes_get_long(Ptr, Key, *mut c_long) -> c_int;
    codes_get_double(Ptr, Key, *mut f64) -> c_int;
    codes_get_string(Ptr, Key, *mut c_char, *mut usize) -> c_int;
    codes_get_double_array(Ptr, Key, *mut f64, *mut usize) -> c_int;
    codes_set_long(Ptr, Key, c_long) -> c_int;
    codes_set_double(Ptr, Key, f64) -> c_int;
    codes_get_gaussian_latitudes(c_long, *mut f64) -> c_int;
}

fn candidates(
    explicit: Option<PathBuf>,
    active: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Vec<PathBuf> {
    if let Some(path) = explicit {
        return vec![path];
    }
    let soname = libloading::library_filename("eccodes");
    let mut names = vec![PathBuf::from(&soname)];
    if cfg!(target_os = "macos") {
        for root in ["/opt/homebrew", "/usr/local"] {
            names.push(Path::new(root).join("opt/eccodes/lib").join(&soname));
        }
    } else {
        names.push("libeccodes.so.0".into());
    }
    let mut add = |prefix: PathBuf| {
        let path = prefix.join("lib").join(&soname);
        if !names.contains(&path) {
            names.push(path)
        }
    };
    if let Some(prefix) = active.filter(|p| p.is_absolute()) {
        add(prefix)
    }
    if let Some(home) = home.filter(|p| p.is_absolute()) {
        // シェルから環境を有効化していなくても、既知の場所だけを順に調べる。
        for root in ["miniforge3", "miniconda3", "anaconda3", "mambaforge"] {
            let root = home.join(root);
            add(root.join("envs/latest"));
            add(root);
        }
        add(home.join(".conda/envs/latest"));
    }
    names
}

fn load() -> Result<Api> {
    let path = |name| std::env::var_os(name).map(PathBuf::from);
    let explicit = path("VILOKA_ECCODES_LIB");
    let only = explicit.is_some();
    let mut errors = vec![];
    for path in candidates(explicit, path("CONDA_PREFIX"), path("HOME")) {
        if !only && path.is_absolute() && !path.is_file() {
            continue;
        }
        match Api::open(path) {
            Ok(api) => return Ok(api),
            Err(e) => errors.push(e.to_string()),
        }
    }
    bail!(
        "ecCodes を読み込めません。VILOKA_ECCODES_LIB でライブラリを指定できます。{}",
        errors.join("\n")
    )
}

pub(super) fn version() -> Result<(c_long, &'static Path)> {
    let api = Api::get()?;
    Ok((unsafe { (api.codes_get_api_version)() }, &api.path))
}
impl Api {
    fn open(path: PathBuf) -> Result<Self> {
        // Library::new は Unix で RTLD_LOCAL。ほかの形式のライブラリ探索パスは変えない。
        let lib = unsafe { Library::new(&path) }?;
        let mut api = Self::bind(lib, path)?;
        if std::env::var_os("ECCODES_DEFINITION_PATH").is_none()
            && std::env::var_os("GRIB_DEFINITION_PATH").is_none()
            && let Some(prefix) = api.path.parent().and_then(Path::parent)
            && prefix.join("conda-meta").is_dir()
        {
            // 移設した conda 環境でも、読み込む版と対応する定義表を同じ接頭辞から使う。
            let dir = prefix.join("share/eccodes/definitions");
            if dir.join("boot.def").is_file() {
                let defs = CString::new(dir.as_os_str().as_encoded_bytes())?;
                let ctx = unsafe { (api.codes_context_get_default)() };
                ensure!(!ctx.is_null(), "ecCodes context");
                unsafe { (api.codes_context_set_definitions_path)(ctx, defs.as_ptr()) };
                api.definitions = Some(defs);
            }
        }
        unsafe { (api.codes_grib_multi_support_on)(null_mut()) };
        Ok(api)
    }
    fn get() -> Result<&'static Self> {
        static LIB: OnceLock<Result<Api, String>> = OnceLock::new();
        LIB.get_or_init(|| load().map_err(|e| format!("{e:#}")))
            .as_ref()
            .map_err(|s| anyhow::anyhow!(s.clone()))
    }
    fn check(&self, code: c_int, key: &CStr) -> Result<()> {
        if code != 0 {
            let reason = unsafe { CStr::from_ptr((self.codes_get_error_message)(code)) };
            bail!(
                "ecCodes {} ({code}) {}",
                key.to_string_lossy(),
                reason.to_string_lossy()
            );
        }
        Ok(())
    }
}

// 複数年分のファイルがあっても、必要なメッセージの読み取り中だけ開く。
#[derive(Clone, Hash)]
pub(super) struct File {
    path: PathBuf,
    id: (u64, u64, u64, i64, i64, i64, i64),
}
fn identity(m: &fs::Metadata) -> (u64, u64, u64, i64, i64, i64, i64) {
    (
        m.dev(),
        m.ino(),
        m.size(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    )
}

impl File {
    pub fn new(path: &Path) -> Result<Self> {
        let m = path.metadata()?;
        ensure!(
            m.is_file(),
            "{} は通常のファイルではありません",
            path.display()
        );
        Ok(Self {
            path: path.into(),
            id: identity(&m),
        })
    }

    pub fn at<T>(&self, offset: i64, read: impl FnOnce(&mut Stream) -> Result<T>) -> Result<T> {
        static LOCK: Mutex<()> = Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let api = Api::get()?;
        let file = fs::File::open(&self.path)?;
        ensure!(
            identity(&file.metadata()?) == self.id,
            "{} が更新されました。開き直してください",
            self.path.display()
        );
        let fd = file.into_raw_fd();
        let fp = unsafe { libc::fdopen(fd, c"rb".as_ptr()) };
        if fp.is_null() {
            let e = std::io::Error::last_os_error();
            unsafe {
                libc::close(fd);
            }
            return Err(e.into());
        }
        // fdopen 成功後は Stream が記述子を所有する。
        let mut stream = Stream { fp, api };
        if offset != 0 && unsafe { libc::fseeko(fp, offset, libc::SEEK_SET) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        read(&mut stream).with_context(|| format!("{} @ {offset}", self.path.display()))
    }
}

pub(super) struct Stream {
    fp: *mut FILE,
    api: &'static Api,
}
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            (self.api.codes_grib_multi_support_reset_file)(null_mut(), self.fp);
            libc::fclose(self.fp);
        }
    }
}
impl Stream {
    pub fn next(&mut self) -> Result<Option<Handle<'_>>> {
        let mut code = 0;
        let p =
            unsafe { (self.api.codes_grib_handle_new_from_file)(null_mut(), self.fp, &mut code) };
        if p.is_null() {
            self.api.check(code, c"GRIB")?;
            return Ok(None);
        }
        Ok(Some(Handle { api: self.api, p }))
    }
}

pub(super) struct Handle<'a> {
    api: &'a Api,
    p: Ptr,
}
impl Drop for Handle<'_> {
    fn drop(&mut self) {
        unsafe {
            (self.api.codes_handle_delete)(self.p);
        }
    }
}

impl Handle<'_> {
    pub fn offset(&self) -> Result<off_t> {
        let mut n = 0;
        self.api.check(
            unsafe { (self.api.codes_get_message_offset)(self.p, &mut n) },
            c"offset",
        )?;
        Ok(n)
    }
    pub fn long(&self, k: &CStr) -> Result<c_long> {
        let mut n = 0;
        self.api.check(
            unsafe { (self.api.codes_get_long)(self.p, k.as_ptr(), &mut n) },
            k,
        )?;
        Ok(n)
    }
    pub fn double(&self, k: &CStr) -> Result<f64> {
        let mut x = 0.;
        self.api.check(
            unsafe { (self.api.codes_get_double)(self.p, k.as_ptr(), &mut x) },
            k,
        )?;
        Ok(x)
    }
    pub fn has(&self, k: &CStr) -> bool {
        unsafe { (self.api.codes_is_defined)(self.p, k.as_ptr()) != 0 }
    }
    pub fn text(&self, k: &CStr) -> Result<String> {
        let mut buf = [0_u8; 1024];
        let mut len = buf.len();
        self.api.check(
            unsafe {
                (self.api.codes_get_string)(self.p, k.as_ptr(), buf.as_mut_ptr().cast(), &mut len)
            },
            k,
        )?;
        Ok(CStr::from_bytes_until_nul(&buf)?
            .to_string_lossy()
            .into_owned())
    }
    pub fn step_unit(&mut self, unit: c_long) -> Result<()> {
        let key = c"stepUnits";
        self.api.check(
            unsafe { (self.api.codes_set_long)(self.p, key.as_ptr(), unit) },
            key,
        )
    }
    pub fn gaussian(&self) -> Result<Vec<f64>> {
        let n = self.long(c"N")?;
        ensure!(n > 0 && n < i32::MAX as c_long / 2, "GRIB N={n}");
        let mut lat = vec![0.; 2 * n as usize];
        self.api.check(
            unsafe { (self.api.codes_get_gaussian_latitudes)(n, lat.as_mut_ptr()) },
            c"N",
        )?;
        Ok(lat)
    }
    pub fn values(&mut self, mut n: usize) -> Result<Vec<f64>> {
        // 既定の欠測表現 9999 は物理量の実値にもなりうる。ビットマップを展開する前に変更する。
        let missing = c"missingValue";
        self.api.check(
            unsafe { (self.api.codes_set_double)(self.p, missing.as_ptr(), f64::MAX) },
            missing,
        )?;
        let k = c"values";
        let mut out = vec![0.; n];
        self.api.check(
            unsafe {
                (self.api.codes_get_double_array)(self.p, k.as_ptr(), out.as_mut_ptr(), &mut n)
            },
            k,
        )?;
        ensure!(n == out.len(), "GRIB values={n}, expected {}", out.len());
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn library_search_order() {
        let soname = libloading::library_filename("eccodes");
        let home = PathBuf::from("/home/test");
        let active = home.join("work");
        let options = candidates(None, Some(active.clone()), Some(home.clone()));
        let i = options
            .iter()
            .position(|n| *n == active.join("lib").join(&soname))
            .unwrap();
        assert!(i > 0);
        assert_eq!(
            options[i + 1],
            home.join("miniforge3/envs/latest/lib").join(&soname)
        );
        let explicit = PathBuf::from("/shared/lib/my-codes");
        assert_eq!(
            candidates(Some(explicit.clone()), Some(active), Some(home)),
            [explicit]
        );
    }
}
