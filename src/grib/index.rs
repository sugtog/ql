//! 値を含まないメッセージ索引。入力の更新・版の変更・破損時は再走査する。
use super::{Series, raw};
use anyhow::Result;
use bincode::Options;
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
};

const VERSION: u32 = 4;
const LIMIT: u64 = 64 * 1024 * 1024;

fn hash(data: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    data.hash(&mut h);
    h.finish()
}

pub(super) struct Index {
    path: PathBuf,
    tag: u64,
}
impl Index {
    pub fn new(path: &Path, file: &raw::File, cache: Option<PathBuf>) -> Result<Option<Self>> {
        let Some(dir) = cache else { return Ok(None) };
        let name = hash(path.canonicalize()?);
        let tag = hash((
            VERSION,
            raw::version()?,
            file,
            std::env::var_os("ECCODES_DEFINITION_PATH"),
            std::env::var_os("GRIB_DEFINITION_PATH"),
        ));
        Ok(Some(Self {
            path: dir.join(format!("{name:016x}.grib-index")),
            tag,
        }))
    }
    pub fn read(&self) -> Option<Vec<Series>> {
        if fs::metadata(&self.path).ok()?.len() > LIMIT + 8 {
            return None;
        }
        let bytes = fs::read(&self.path).ok()?;
        let (check, data) = bytes.split_at_checked(8)?;
        if check != hash((self.tag, data)).to_le_bytes() {
            return None;
        }
        bincode::DefaultOptions::new()
            .with_limit(LIMIT)
            .deserialize(data)
            .ok()
    }
    pub fn save(&self, series: &[Series]) {
        let mut buf = vec![0; 8];
        if bincode::DefaultOptions::new()
            .with_limit(LIMIT)
            .serialize_into(&mut buf, series)
            .is_ok()
        {
            let check = hash((self.tag, &buf[8..]));
            buf[..8].copy_from_slice(&check.to_le_bytes());
            // 読み取り専用の環境では今回作成したメモリ上の索引をそのまま使う。
            let _ = crate::config::write_private(&self.path, &buf);
        }
    }
}
