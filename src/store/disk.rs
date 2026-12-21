//! 月ごとの入力ファイルと変数に対応する統計。中断された未読の面は記録しない。
use super::{Meta, Stats};
use anyhow::{Result, ensure};
use bincode::Options;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

const VERSION: u64 = 3;
pub(super) type Key = (i64, u64);
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(super) struct Record {
    pub stats: Stats,
    /// 自動階級を計算済みの面だけ、その上下限も残す。生の極値と区別する。
    pub color: Option<[f32; 2]>,
}
type Values = HashMap<Key, Record>;

fn hash(value: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

pub(crate) fn signature(path: &Path) -> std::io::Result<u64> {
    let m = fs::metadata(path)?;
    Ok(hash((
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    )))
}

struct Archive {
    dir: PathBuf,
    field: u64,
    files: HashMap<PathBuf, u64>,
}

impl Archive {
    fn check(&self, inputs: &[PathBuf]) -> Result<()> {
        for p in inputs {
            ensure!(
                self.files
                    .get(p)
                    .is_some_and(|id| signature(p).ok() == Some(*id)),
                "入力が変更されたため統計を保存できません。開き直してください。{}",
                p.display()
            );
        }
        Ok(())
    }
}

pub(super) struct Index {
    archive: Option<Archive>,
    parts: HashMap<Vec<PathBuf>, Part>,
    cells: u64,
    reset: bool,
    pub warning: Option<String>,
}

pub(super) struct Part {
    file: Option<(PathBuf, u64)>,
    generation: u64,
    pub values: Values,
    pub dirty: bool,
}

impl Index {
    pub fn new(m: &Meta, paths: &[PathBuf], cache: Option<PathBuf>) -> Self {
        let archive = cache.filter(|_| !paths.is_empty()).and_then(|dir| {
            let files = paths
                .iter()
                .map(|p| Some((p.clone(), signature(p).ok()?)))
                .collect::<Option<HashMap<_, _>>>()?;
            let field = hash(
                bincode::serialize(&(
                    VERSION,
                    &m.name,
                    &m.long_name,
                    &m.standard_name,
                    &m.variant,
                    &m.units,
                    &m.cell_methods,
                    m.calendar,
                    m.cyclic,
                    &m.z_unit,
                    m.z_down,
                    &m.lon,
                    &m.lat,
                    &m.bounds_lon,
                    &m.bounds_lat,
                ))
                .ok()?,
            );
            Some(Archive { dir, field, files })
        });
        Self {
            archive,
            parts: HashMap::new(),
            cells: m.nx().saturating_mul(m.ny()) as u64,
            reset: false,
            warning: None,
        }
    }

    pub fn reset(&mut self) {
        self.parts.clear();
        self.reset = true;
    }

    pub fn part(&mut self, paths: &[PathBuf], all: &[PathBuf]) -> &mut Part {
        if !self.parts.contains_key(paths) {
            let file = self.archive.as_ref().and_then(|a| {
                let sources = if paths.is_empty() { all } else { paths };
                // 実パスが必要なのは、その月の統計キーを初めて作るときだけ。
                let stamps = sources
                    .iter()
                    .map(|p| Some((p.canonicalize().ok()?, *a.files.get(p)?)))
                    .collect::<Option<Vec<_>>>()?;
                let key = hash((a.field, stamps.iter().map(|x| &x.0).collect::<Vec<_>>()));
                Some((
                    a.dir.join(format!("{key:016x}.stats")),
                    hash((a.field, stamps)),
                ))
            });
            let (generation, values) = if self.reset || self.warning.is_some() {
                (0, Values::new())
            } else {
                file.as_ref()
                    .and_then(|(path, id)| load(path, *id, self.cells))
                    .unwrap_or_default()
            };
            self.parts.insert(
                paths.to_vec(),
                Part {
                    file,
                    generation,
                    values,
                    dirty: self.reset,
                },
            );
        }
        self.parts.get_mut(paths).unwrap()
    }

    pub fn flush(&mut self, all: &[PathBuf]) -> Result<()> {
        let Some(archive) = &self.archive else {
            return Ok(());
        };
        if !self.parts.values().any(|p| p.dirty) {
            return Ok(());
        }
        archive.check(all)?;
        if self.warning.is_none()
            && let Err(e) = archive.persist(all, &mut self.parts, self.cells, self.reset)
        {
            if !e.is::<std::io::Error>() {
                return Err(e);
            }
            // 読み取り専用環境でも図は開けるようにする。入力変更時はここで続行しない。
            archive.check(all)?;
            self.warning = Some(format!(
                "統計はメモリ内だけに保持します。{} を使用できません。{e}",
                archive.dir.display()
            ));
        }
        for part in self.parts.values_mut() {
            part.dirty = false;
        }
        self.reset = false;
        Ok(())
    }
}

impl Archive {
    fn persist(
        &self,
        all: &[PathBuf],
        parts: &mut HashMap<Vec<PathBuf>, Part>,
        cells: u64,
        reset: bool,
    ) -> Result<()> {
        fs::create_dir_all(&self.dir)?;
        // 2端末から異なる層を集計しても、確定済みの面が欠落しないよう排他して統合する。
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.dir.join("stats.lock"))?;
        lock.lock()?;
        for (paths, part) in parts.iter_mut().filter(|(_, p)| p.dirty) {
            let Some((path, id)) = &part.file else {
                continue;
            };
            let saved = load(path, *id, cells);
            if reset {
                part.generation = saved.map_or(1, |(n, _)| n.wrapping_add(1));
            } else if let Some((generation, previous)) = saved {
                // 別の端末で手動再集計した後に、古い極値を復元しない。
                ensure!(
                    generation == part.generation,
                    "別の端末で統計が再構築されました。データを開き直してください。"
                );
                for (k, s) in previous {
                    let current = part.values.entry(k).or_insert(s);
                    if current.stats == s.stats && current.color.is_none() {
                        current.color = s.color;
                    }
                }
            }
            let bytes = bincode::serialize(&(id, part.generation, &part.values))?;
            let mut tmp = NamedTempFile::new_in(&self.dir)?;
            tmp.write_all(&hash(&bytes).to_le_bytes())?;
            tmp.write_all(&bytes)?;
            let inputs = if paths.is_empty() { all } else { paths };
            self.check(inputs)?;
            tmp.persist(path).map_err(|e| e.error)?;
            part.dirty = false;
        }
        Ok(())
    }
}

fn load(path: &Path, expected: u64, cells: u64) -> Option<(u64, Values)> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > 128 * 1024 * 1024 {
        return None;
    }
    let mut bytes = vec![0; meta.len() as usize];
    file.take(meta.len()).read_exact(&mut bytes).ok()?;
    let (check, data) = bytes.split_at_checked(8)?;
    if check != hash(data).to_le_bytes() {
        return None;
    }
    let (id, generation, values): (u64, u64, Values) = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(meta.len())
        .deserialize(data)
        .ok()?;
    if id != expected
        || values.values().any(|entry| {
            let s = entry.stats;
            if s.count == 0 {
                return s != Stats::default() || entry.color.is_some();
            }
            s.count > cells
                || !s.min.is_finite()
                || !s.max.is_finite()
                || s.min > s.max
                || entry.color.is_some_and(|[lo, hi]| {
                    !(s.min <= f64::from(lo) && lo <= hi && f64::from(hi) <= s.max)
                })
        })
    {
        return None;
    }
    Some((generation, values))
}
