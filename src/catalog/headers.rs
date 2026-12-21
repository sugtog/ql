//! netCDF の索引ヘッダを、入力ファイルごとの識別子付きで保存する。
//!
//! ここに保存するのは座標と変数属性を含む `Meta` だけで、物理量の面は含めない。
//! キャッシュは読めなくても索引作成を止めず、入力を開いて作り直す。

use crate::model::Meta;
use anyhow::{Result, ensure};
use bincode::Options;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::fs::OpenOptions;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const VERSION: u32 = 1;
const MAGIC: &[u8; 8] = b"QLNCHD01";
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// ファイル内容を特定するために使う、netCDF の物理ファイルの属性。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct Identity {
    pub(crate) dev: u64,
    pub(crate) ino: u64,
    pub(crate) mtime: i64,
    pub(crate) mtime_nsec: i64,
    pub(crate) ctime: i64,
    pub(crate) ctime_nsec: i64,
    pub(crate) size: u64,
}

#[derive(Debug, Deserialize, Serialize)]
struct Record {
    version: u32,
    path: PathBuf,
    identity: Identity,
    fields: Vec<Meta>,
}

fn hash(value: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

fn cache_file(canonical: &Path, dir: &Path) -> PathBuf {
    dir.join("netcdf")
        .join(format!("{:016x}.header", hash(canonical)))
}

fn options() -> impl Options {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(MAX_BYTES)
}

fn valid_meta(m: &Meta) -> bool {
    if m.nx() == 0
        || m.ny() == 0
        || !m
            .lon
            .iter()
            .chain(&m.lat)
            .chain(&m.levels)
            .chain(m.area.iter())
            .all(|v| v.is_finite())
    {
        return false;
    }
    let grid = match m.nx().checked_mul(m.ny()) {
        Some(n) => n,
        None => return false,
    };
    (m.area.is_empty() || m.area.len() == grid)
        && (m.bounds_lon.is_empty() || m.bounds_lon.len() == m.nx())
        && (m.bounds_lat.is_empty() || m.bounds_lat.len() == m.ny())
        && (m.bounds_z.is_empty() || m.bounds_z.len() == m.levels.len())
        && (m.bounds_time.is_empty() || m.bounds_time.len() == m.times.len())
        && (m.durations.is_empty() || m.durations.len() == m.times.len())
        && m.bounds_lon
            .iter()
            .chain(&m.bounds_lat)
            .chain(&m.bounds_z)
            .chain(&m.bounds_time)
            .flatten()
            .all(|v| v.is_finite())
        && m.area.iter().all(|v| *v > 0.)
        && m.durations.iter().all(|v| v.is_finite() && *v > 0.)
}

/// `None` は、キャッシュが無い・壊れている・入力が変わった場合を同じように表す。
pub(crate) fn load(path: &Path, identity: Identity, dir: &Path) -> Option<Vec<Meta>> {
    load_limited(path, identity, dir, MAX_BYTES)
}

pub(crate) fn load_limited(
    path: &Path,
    identity: Identity,
    dir: &Path,
    limit: u64,
) -> Option<Vec<Meta>> {
    let canonical = path.canonicalize().ok()?;
    let cache = cache_file(&canonical, dir);
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(cache)
        .ok()?;
    let size = file.metadata().ok()?.len();
    if !(MAGIC.len() as u64 + 8..=limit.min(MAX_BYTES)).contains(&size) {
        return None;
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(size).read_to_end(&mut bytes).ok()?;
    let (magic, rest) = bytes.split_at_checked(MAGIC.len())?;
    if magic != MAGIC {
        return None;
    }
    let (check, payload) = rest.split_at_checked(8)?;
    if check != hash(payload).to_le_bytes() {
        return None;
    }
    let record: Record = options().deserialize(payload).ok()?;
    if record.version != VERSION
        || record.path != canonical
        || record.identity != identity
        || record.fields.is_empty()
        || record.fields.iter().any(|m| !valid_meta(m))
    {
        return None;
    }
    Some(record.fields)
}

/// キャッシュ保存の失敗は入力の読み取り結果を変えないので呼び出し側で無視できる。
pub(crate) fn save(
    path: &Path,
    identity: Identity,
    fields: impl IntoIterator<Item = Meta>,
    dir: &Path,
) -> Result<()> {
    let canonical = path.canonicalize()?;
    let fields = fields.into_iter().collect::<Vec<_>>();
    ensure!(
        !fields.is_empty() && fields.iter().all(valid_meta),
        "netCDF ヘッダを検証できません"
    );
    let payload = options().serialize(&Record {
        version: VERSION,
        path: canonical.clone(),
        identity,
        fields,
    })?;
    ensure!(
        payload.len() as u64 <= MAX_BYTES - MAGIC.len() as u64 - 8,
        "netCDF ヘッダが大きすぎます"
    );
    let mut bytes = Vec::with_capacity(MAGIC.len() + 8 + payload.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&hash(&payload).to_le_bytes());
    bytes.extend_from_slice(&payload);
    let cache = cache_file(&canonical, dir);
    crate::config::write_private(&cache, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Calendar;
    use tempfile::tempdir;

    fn meta() -> Meta {
        Meta {
            name: "t".into(),
            units: "K".into(),
            lon: vec![0., 1.],
            lat: vec![-1., 1.],
            calendar: Calendar::Gregorian,
            ..Meta::default()
        }
    }

    #[test]
    fn cache_validates_path_identity_and_checksum() -> Result<()> {
        let files = tempdir()?;
        let cache = tempdir()?;
        let input = files.path().join("t.nc");
        std::fs::write(&input, b"input")?;
        let identity = Identity {
            dev: 1,
            ino: 2,
            mtime: 3,
            mtime_nsec: 4,
            ctime: 5,
            ctime_nsec: 6,
            size: 7,
        };
        save(&input, identity, [meta()], cache.path())?;
        assert_eq!(load(&input, identity, cache.path()).unwrap()[0].name, "t");
        assert!(load_limited(&input, identity, cache.path(), 16).is_none());
        assert!(
            load(
                &input,
                Identity {
                    size: 8,
                    ..identity
                },
                cache.path()
            )
            .is_none()
        );

        let cache_file = cache_file(&input.canonicalize()?, cache.path());
        let mut bytes = std::fs::read(&cache_file)?;
        *bytes.last_mut().unwrap() ^= 1;
        std::fs::write(cache_file, bytes)?;
        assert!(load(&input, identity, cache.path()).is_none());
        Ok(())
    }
}
