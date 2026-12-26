//! netCDF-C の動的読み込みと、ファイル共有時の排他制御。
use anyhow::{Context, Result, bail, ensure};
use libloading::Library;
use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, CString, c_char, c_int};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

type Id = c_int;
const NC_CHAR: Id = 2;
const NC_FLOAT: Id = 5;
const NC_STRING: Id = 12;
const NC_MAX_NAME: usize = 256;

// netcdf.h と同じ ABI。関数ポインタの寿命は _library が保証する。
macro_rules! api {
    ($($name:ident($($param:ty),*) -> $result:ty;)+) => {
        struct Api {
            _library: Library,
            chunking: Option<unsafe extern "C" fn(Id, Id, *mut Id, *mut usize) -> Id>,
            set_cache: Option<unsafe extern "C" fn(Id, Id, usize, usize, f32) -> Id>,
            $($name: unsafe extern "C" fn($($param),*) -> $result,)+
        }
        impl Api {
            fn load(lib: Library) -> Result<Self> {
                Ok(Self {
                    $($name: unsafe { *lib.get(concat!(stringify!($name), "\0").as_bytes())? },)+
                    chunking: unsafe { lib.get(b"nc_inq_var_chunking\0").ok().map(|f| *f) },
                    set_cache: unsafe { lib.get(b"nc_set_var_chunk_cache\0").ok().map(|f| *f) },
                    _library: lib,
                })
            }
        }
    }
}
api! {
    nc_open(*const c_char, Id, *mut Id) -> Id;
    nc_close(Id) -> Id;
    nc_strerror(Id) -> *const c_char;
    nc_inq_grps(Id, *mut Id, *mut Id) -> Id;
    nc_inq_grpname(Id, *mut c_char) -> Id;
    nc_inq_grp_full_ncid(Id, *const c_char, *mut Id) -> Id;
    nc_inq_nvars(Id, *mut Id) -> Id;
    nc_inq_var(Id, Id, *mut c_char, *mut Id, *mut Id, *mut Id, *mut Id) -> Id;
    nc_inq_vardimid(Id, Id, *mut Id) -> Id;
    nc_inq_varndims(Id, Id, *mut Id) -> Id;
    nc_inq_dim(Id, Id, *mut c_char, *mut usize) -> Id;
    nc_inq_attname(Id, Id, Id, *mut c_char) -> Id;
    nc_inq_att(Id, Id, *const c_char, *mut Id, *mut usize) -> Id;
    nc_get_att_text(Id, Id, *const c_char, *mut c_char) -> Id;
    nc_get_att_string(Id, Id, *const c_char, *mut *mut c_char) -> Id;
    nc_free_string(usize, *mut *mut c_char) -> Id;
    nc_get_att_double(Id, Id, *const c_char, *mut f64) -> Id;
    nc_get_vara_double(Id, Id, *const usize, *const usize, *mut f64) -> Id;
    nc_get_vara_float(Id, Id, *const usize, *const usize, *mut f32) -> Id;
    nc_get_vara_text(Id, Id, *const usize, *const usize, *mut c_char) -> Id;
    nc_get_vara_string(Id, Id, *const usize, *const usize, *mut *mut c_char) -> Id;
}

fn load() -> Result<Api> {
    let names = if let Some(path) = std::env::var_os("VILOKA_NETCDF_LIB") {
        vec![PathBuf::from(path)]
    } else if cfg!(target_os = "macos") {
        vec![
            "libnetcdf.dylib".into(),
            "/opt/homebrew/opt/netcdf/lib/libnetcdf.dylib".into(),
            "/usr/local/opt/netcdf/lib/libnetcdf.dylib".into(),
        ]
    } else {
        [
            "libnetcdf.so",
            "libnetcdf.so.22",
            "libnetcdf.so.21",
            "libnetcdf.so.19",
            "libnetcdf.so.18",
        ]
        .map(PathBuf::from)
        .to_vec()
    };
    let mut errors = Vec::new();
    for name in names {
        // 指定した netCDF-C ライブラリのみロードする。
        match unsafe { Library::new(&name) } {
            Ok(lib) => return Api::load(lib),
            Err(e) => errors.push(e.to_string()),
        }
    }
    bail!(
        "netCDF-C を読み込めません。VILOKA_NETCDF_LIB でライブラリを指定できます。{}",
        errors.join("\n")
    )
}

impl Api {
    fn check(&self, code: Id) -> Result<()> {
        if code != 0 {
            // nc_strerror はライブラリが所有する NUL 終端文字列を返す。
            let reason = unsafe { CStr::from_ptr((self.nc_strerror)(code)) };
            bail!("netCDF-C ({code}) {}", reason.to_string_lossy());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct File {
    pub(super) path: PathBuf,
    id: (u64, u64, i64, i64, i64, i64, u64),
}

pub(super) struct Handle {
    api: &'static Api,
    root: Id,
    tuned: std::cell::RefCell<std::collections::HashSet<(Id, Id)>>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        // ハンドルは共有キャッシュ内に限り所有し、排他ロック中に破棄する。
        unsafe {
            (self.api.nc_close)(self.root);
        }
    }
}

impl File {
    pub(super) fn new(path: &Path) -> Result<Self> {
        let m = path.metadata()?;
        ensure!(
            m.is_file(),
            "{} は通常のファイルではありません",
            path.display()
        );
        Ok(Self {
            path: path.into(),
            id: (
                m.dev(),
                m.ino(),
                m.mtime(),
                m.mtime_nsec(),
                m.ctime(),
                m.ctime_nsec(),
                m.size(),
            ),
        })
    }

    /// C ライブラリには1度に1スレッドだけが入る。多数の月別ファイルを開いても
    /// ファイル記述子と HDF5 のチャンクキャッシュを直近8件までに抑える。
    pub(super) fn with<T>(&self, run: impl FnOnce(&Handle) -> Result<T>) -> Result<T> {
        static API: OnceLock<Result<Api, String>> = OnceLock::new();
        static FILES: Mutex<VecDeque<(File, Handle)>> = Mutex::new(VecDeque::new());
        let api = API
            .get_or_init(|| load().map_err(|e| e.to_string()))
            .as_ref()
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut files = FILES
            .lock()
            .map_err(|_| anyhow::anyhow!("netCDF の読み取りが中断されました"))?;
        let entry = if let Some(i) = files.iter().position(|(f, _)| f == self) {
            files.remove(i).unwrap()
        } else {
            files.retain(|(old, _)| old.path != self.path);
            let path = CString::new(self.path.as_os_str().as_encoded_bytes())?;
            let mut root = 0;
            api.check(unsafe { (api.nc_open)(path.as_ptr(), 0, &mut root) })?;
            let handle = Handle {
                api,
                root,
                tuned: Default::default(),
            };
            ensure!(
                *self == File::new(&self.path)?,
                "{} が更新されました。開き直してください",
                self.path.display()
            );
            (self.clone(), handle)
        };
        files.push_front(entry);
        files.truncate(8);
        run(&files[0].1)
    }
}

#[derive(Debug, Clone)]
pub(super) struct Dim {
    pub id: Id,
    pub name: String,
    pub len: usize,
}

#[derive(Debug, Clone)]
pub(super) struct Var {
    id: Id,
    pub group: String,
    pub name: String,
    pub dims: Vec<Dim>,
    pub dtype: Id,
    pub strings: HashMap<String, String>,
    pub numbers: HashMap<String, Vec<f64>>,
}

impl Var {
    pub fn path(&self) -> String {
        format!("{}{}", self.group, self.name)
    }
    pub fn attr(&self, key: &str) -> &str {
        self.strings.get(key).map(String::as_str).unwrap_or("")
    }
    pub fn numeric(&self) -> bool {
        self.dtype == 1 || (3..=11).contains(&self.dtype)
    }
    pub fn single_precision(&self) -> bool {
        self.dtype == NC_FLOAT
    }
    pub fn fixed_chars(&self) -> bool {
        self.dtype == NC_CHAR
    }
    pub fn shape(&self) -> Vec<usize> {
        self.dims.iter().map(|d| d.len).collect()
    }
}

fn name_of(f: impl FnOnce(*mut c_char) -> Id, api: &Api) -> Result<String> {
    let mut name = [0 as c_char; NC_MAX_NAME + 1];
    api.check(f(name.as_mut_ptr()))?;
    // nc_inq_*name の出力は NC_MAX_NAME 文字以下で、末尾に NUL を持つ。
    Ok(unsafe { CStr::from_ptr(name.as_ptr()) }
        .to_str()?
        .to_owned())
}

fn buffer<T: Default + Clone>(n: usize) -> Result<Vec<T>> {
    let mut result = Vec::new();
    result.try_reserve_exact(n)?;
    result.resize(n, T::default());
    Ok(result)
}

impl Handle {
    pub fn variables(&self) -> Result<Vec<Var>> {
        let mut vars = vec![];
        self.visit(self.root, "", &mut vars)?;
        Ok(vars)
    }

    fn visit(&self, group: Id, prefix: &str, vars: &mut Vec<Var>) -> Result<()> {
        let api = self.api;
        let mut n = 0;
        api.check(unsafe { (api.nc_inq_nvars)(group, &mut n) })?;
        for id in 0..n {
            let (mut dtype, mut rank, mut natts) = (0, 0, 0);
            let name = name_of(
                |p| unsafe {
                    (api.nc_inq_var)(group, id, p, &mut dtype, &mut rank, null_mut(), &mut natts)
                },
                api,
            )?;
            let mut dim_ids = buffer(rank.try_into()?)?;
            if rank > 0 {
                api.check(unsafe { (api.nc_inq_vardimid)(group, id, dim_ids.as_mut_ptr()) })?;
            }
            let mut dims = Vec::new();
            for dim in dim_ids {
                let mut len = 0;
                let name = name_of(
                    |p| unsafe { (api.nc_inq_dim)(group, dim, p, &mut len) },
                    api,
                )?;
                dims.push(Dim { id: dim, name, len });
            }
            let mut var = Var {
                id,
                group: prefix.to_owned(),
                name,
                dtype,
                dims,
                strings: HashMap::new(),
                numbers: HashMap::new(),
            };
            for index in 0..natts {
                self.attribute(group, &mut var, index)?;
            }
            vars.push(var);
        }
        let status = unsafe { (api.nc_inq_grps)(group, &mut n, null_mut()) };
        if status == -111 {
            return Ok(());
        } // NC_ENOTNC4
        api.check(status)?;
        if n > 0 {
            let mut groups = buffer(n.try_into()?)?;
            api.check(unsafe { (api.nc_inq_grps)(group, null_mut(), groups.as_mut_ptr()) })?;
            for id in groups {
                let name = name_of(|p| unsafe { (api.nc_inq_grpname)(id, p) }, api)?;
                self.visit(id, &format!("{prefix}{name}/"), vars)?;
            }
        }
        Ok(())
    }

    fn attribute(&self, group: Id, var: &mut Var, index: Id) -> Result<()> {
        let api = self.api;
        let key = name_of(
            |p| unsafe { (api.nc_inq_attname)(group, var.id, index, p) },
            api,
        )?;
        if !matches!(
            key.as_str(),
            "long_name"
                | "standard_name"
                | "units"
                | "calendar"
                | "positive"
                | "axis"
                | "coordinates"
                | "cell_methods"
                | "cell_measures"
                | "bounds"
                | "climatology"
                | "ancillary_variables"
                | "grid_mapping"
                | "grid_mapping_name"
                | "formula_terms"
                | "flag_values"
                | "flag_meanings"
                | "flag_masks"
                | "_Unsigned"
                | "_FillValue"
                | "missing_value"
                | "valid_range"
                | "valid_min"
                | "valid_max"
                | "scale_factor"
                | "add_offset"
        ) {
            return Ok(());
        }
        let attr = CString::new(key.as_str())?;
        let p = attr.as_ptr();
        let (mut kind, mut n) = (0, 0);
        api.check(unsafe { (api.nc_inq_att)(group, var.id, p, &mut kind, &mut n) })?;
        if n == 0 {
            return Ok(());
        }
        // nc_inq_att が報告した型・要素数の領域を確保してから値を取得する。
        let text = match kind {
            NC_CHAR => {
                let mut b = buffer::<u8>(n)?;
                api.check(unsafe {
                    (api.nc_get_att_text)(group, var.id, p, b.as_mut_ptr().cast())
                })?;
                String::from_utf8_lossy(&b)
                    .trim_matches('\0')
                    .trim()
                    .to_owned()
            }
            NC_STRING => {
                let mut b = buffer::<*mut c_char>(n)?;
                api.check(unsafe { (api.nc_get_att_string)(group, var.id, p, b.as_mut_ptr()) })?;
                let text = b
                    .iter()
                    .filter(|s| !s.is_null())
                    .map(|&s| unsafe { CStr::from_ptr(s) }.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(" ");
                api.check(unsafe { (api.nc_free_string)(n, b.as_mut_ptr()) })?;
                text.trim_matches('\0').trim().to_owned()
            }
            1..=11 => {
                let mut values = buffer::<f64>(n)?;
                api.check(unsafe {
                    (api.nc_get_att_double)(group, var.id, p, values.as_mut_ptr())
                })?;
                var.numbers.insert(key, values);
                return Ok(());
            }
            _ => return Ok(()),
        };
        var.strings.insert(key, text);
        Ok(())
    }

    fn selection(&self, var: &Var, start: &[usize], count: &[usize]) -> Result<(Id, usize)> {
        ensure!(
            var.dims.len() == count.len() && count.len() == start.len(),
            "次元数が一致しません"
        );
        let mut group = self.root;
        if !var.group.is_empty() {
            let path = CString::new(format!("/{}", var.group.trim_end_matches('/')))?;
            self.api.check(unsafe {
                (self.api.nc_inq_grp_full_ncid)(self.root, path.as_ptr(), &mut group)
            })?;
        }
        // 再オープンしたファイルで変数の次元数が変わっても、C に
        // start/count の長さを超えて読み込ませない。
        let mut rank = 0;
        self.api
            .check(unsafe { (self.api.nc_inq_varndims)(group, var.id, &mut rank) })?;
        ensure!(
            rank as usize == count.len(),
            "{} の次元数が変わりました",
            var.path()
        );
        let mut n = 1_usize;
        for ((d, &i), &k) in var.dims.iter().zip(start).zip(count) {
            ensure!(i < d.len && k <= d.len - i, "{} の位置が範囲外です", d.name);
            n = n.checked_mul(k).context("配列が大きすぎます")?;
        }
        // 各チャンクを1面で読み切れる場合は、Viloka 側が既にその面を保持する。
        // 複数時刻・層を含むチャンクには HDF5 の既定キャッシュを残す。
        if n >= 16_384 && rank >= 2 {
            self.tune_cache(group, var, |chunks| {
                chunks.iter().zip(count).all(|(&c, &k)| c <= k)
            });
        }
        Ok((group, n))
    }

    // 1時刻で読み切るチャンクを、地点ごとに各ワーカーの全ファイルに残さない。
    pub(super) fn point_cache(
        &self,
        var: &Var,
        start: &[usize],
        count: &[usize],
        time: usize,
    ) -> Result<()> {
        let (group, _) = self.selection(var, start, count)?;
        self.tune_cache(group, var, |chunks| chunks[time] == 1);
        Ok(())
    }

    fn tune_cache(&self, group: Id, var: &Var, once: impl FnOnce(&[usize]) -> bool) {
        if let (Some(chunking), Some(set_cache)) = (self.api.chunking, self.api.set_cache)
            && self.tuned.borrow_mut().insert((group, var.id))
        {
            let mut storage = -1;
            let mut chunks = vec![0; var.dims.len()];
            // SAFETY: rank は直前に検査し、ハンドルのロック中に1回だけ設定。
            if unsafe { chunking(group, var.id, &mut storage, chunks.as_mut_ptr()) } == 0
                && storage == 0
                && once(&chunks)
            {
                unsafe {
                    set_cache(group, var.id, 2 * 1024 * 1024, 127, 1.);
                }
            }
        }
    }

    pub fn read(&self, var: &Var, start: &[usize], count: &[usize]) -> Result<Vec<f64>> {
        let (group, n) = self.selection(var, start, count)?;
        let mut values = buffer(n)?;
        // start と count は対象変数の次元数、values は count の積に合わせる。
        self.api.check(unsafe {
            (self.api.nc_get_vara_double)(
                group,
                var.id,
                start.as_ptr(),
                count.as_ptr(),
                values.as_mut_ptr(),
            )
        })?;
        Ok(values)
    }

    pub fn read_float(&self, var: &Var, start: &[usize], count: &[usize]) -> Result<Vec<f32>> {
        let (group, n) = self.selection(var, start, count)?;
        let mut values = buffer(n)?;
        self.api.check(unsafe {
            (self.api.nc_get_vara_float)(
                group,
                var.id,
                start.as_ptr(),
                count.as_ptr(),
                values.as_mut_ptr(),
            )
        })?;
        Ok(values)
    }

    /// メンバー番号などの文字列座標。NC_CHAR では末尾の次元が文字列長を表す。
    pub fn labels(&self, var: &Var, count: usize) -> Result<Vec<String>> {
        if var.numeric() {
            return Ok(var.values(self)?.iter().map(ToString::to_string).collect());
        }
        let start = vec![0; var.dims.len()];
        let shape = var.shape();
        let (group, n) = self.selection(var, &start, &shape)?;
        let labels = if var.fixed_chars() {
            ensure!(
                n.is_multiple_of(count),
                "{} の文字列長が不正です",
                var.path()
            );
            let mut data = buffer::<u8>(n)?;
            self.api.check(unsafe {
                (self.api.nc_get_vara_text)(
                    group,
                    var.id,
                    start.as_ptr(),
                    shape.as_ptr(),
                    data.as_mut_ptr().cast(),
                )
            })?;
            data.chunks_exact(n / count)
                .map(|s| {
                    Ok(std::str::from_utf8(s)?
                        .trim_end_matches(['\0', ' '])
                        .to_owned())
                })
                .collect::<Result<Vec<_>>>()?
        } else {
            ensure!(
                var.dtype == NC_STRING && n == count,
                "{} の文字列座標を読めません",
                var.path()
            );
            let mut data = buffer::<*mut c_char>(n)?;
            self.api.check(unsafe {
                (self.api.nc_get_vara_string)(
                    group,
                    var.id,
                    start.as_ptr(),
                    shape.as_ptr(),
                    data.as_mut_ptr(),
                )
            })?;
            // 不正な UTF-8 などで変換に失敗したときも全ポインタを解放する。
            let labels = data
                .iter()
                .map(|&p| {
                    ensure!(!p.is_null(), "{} の文字列座標が欠測です", var.path());
                    Ok(unsafe { CStr::from_ptr(p) }.to_str()?.to_owned())
                })
                .collect::<Result<Vec<_>>>();
            self.api
                .check(unsafe { (self.api.nc_free_string)(n, data.as_mut_ptr()) })?;
            labels?
        };
        ensure!(
            labels.iter().all(|s| !s.is_empty()),
            "{} の文字列座標が空です",
            var.path()
        );
        Ok(labels)
    }
}
