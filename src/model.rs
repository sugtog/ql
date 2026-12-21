//! 入力形式ごとの読み取りと、共通の座標処理との境界。
use crate::time::{Calendar, Stamp};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

pub type TimeAxis = Arc<Vec<Stamp>>;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Meta {
    pub name: String,
    pub long_name: String,
    pub standard_name: String,
    pub units: String,
    /// メンバー、初期値、面種別など、別々に扱う系列を識別する。
    pub variant: String,
    pub lon: Vec<f64>,
    pub lat: Vec<f64>,
    /// 気圧は hPa に正規化する。鉛直軸がなければ空。
    pub levels: Vec<f64>,
    pub z_unit: String,
    pub z_down: bool,
    /// 静的な変数では空。
    pub times: TimeAxis,
    pub calendar: Calendar,
    /// この時刻より後の値は ERA5T の速報値。
    // SSH では Description の座標と一緒に送る。ローカルのヘッダ・保存図の署名は保つ。
    #[serde(skip)]
    pub provisional_after: Option<Stamp>,
    pub bounds_lon: Vec<[f64; 2]>,
    pub bounds_lat: Vec<[f64; 2]>,
    pub bounds_z: Vec<[f64; 2]>,
    /// 元の暦で1970年からの秒数。時刻ラベルが始端・中点・終端のどれでも区間を保つ。
    pub bounds_time: Vec<[f64; 2]>,
    /// 各時刻が代表する区間の長さ（秒）。不明なら空。
    pub durations: Vec<f64>,
    pub cell_methods: String,
    /// セル面積が明示されたときのみ、緯度 × 経度の順で生の面積を保持。
    pub area: Vec<f64>,
    pub cyclic: bool,
}
impl Meta {
    pub fn nx(&self) -> usize {
        self.lon.len()
    }
    pub fn ny(&self) -> usize {
        self.lat.len()
    }
    pub fn nt(&self) -> usize {
        self.times.len().max(1)
    }
    pub fn nz(&self) -> usize {
        self.levels.len().max(1)
    }

    /// "time: lat: mean" のように複数軸をまとめた指定にも対応する。
    pub(crate) fn time_method(&self) -> Option<&str> {
        static TIME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?i)(?:^|\s)time\s*:\s*(?:[^():\s]+\s*:\s*)*([a-z]+)").unwrap()
        });
        TIME.captures(&self.cell_methods)?
            .get(1)
            .map(|s| s.as_str())
    }
}

pub type Plane = Arc<Vec<f32>>;

/// 時刻の並べ替え・共通期間への切り出し後も、入力で連続する先頭区間だけをまとめる。
pub(crate) fn contiguous_times(indices: &[usize], times: Range<usize>) -> Result<Range<usize>> {
    let source = indices.get(times).context("時刻の範囲外です。")?;
    let &first = source.first().context("時刻の範囲外です。")?;
    let n = source.windows(2).take_while(|p| p[1] == p[0] + 1).count() + 1;
    Ok(first..first + n)
}

/// ファイル上の t, z を指定し、行が緯度、列が経度となる1面だけを返す。
/// 位置は Meta の順、欠測は NaN、スケール展開済み。軸がなければ位置は0。
pub trait Reader: Send {
    fn read(&mut self, t: usize, z: usize) -> Result<Plane>;
    /// 同一ファイルの1地点を、times の先頭から連続して取得できる区間に限って返す。
    fn point_block(
        &mut self,
        _times: Range<usize>,
        _z: usize,
        _x: usize,
        _y: usize,
    ) -> Result<Option<crate::nc::PointBlock>> {
        Ok(None)
    }
    /// 緯度の指定行だけを切り出せる入力で使う。部分配列を水平面のキャッシュに残さない。
    fn read_rows(
        &mut self,
        _t: usize,
        _z: usize,
        _rows: std::ops::Range<usize>,
    ) -> Result<Option<Plane>> {
        Ok(None)
    }
    fn source_part(&self, _t: usize, _z: usize) -> Option<&[PathBuf]> {
        None
    }
}

pub struct Source {
    pub meta: Meta,
    /// 索引失効判定に使うため ctl は実データも含める。
    pub paths: Vec<PathBuf>,
    pub reader: Box<dyn Reader>,
}

impl Source {
    pub fn read(&mut self, t: usize, z: usize) -> Result<Plane> {
        self.reader.read(t, z)
    }
}
