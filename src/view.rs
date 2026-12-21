//! 端末、ウィンドウ、書き出しで共用する表示条件と、計算済みの2次元場。
use crate::projection::Projection;
use crate::{
    model::{Meta, Plane, TimeAxis},
    time::{Calendar, Stamp},
};
use serde::{Deserialize, Serialize};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Axis {
    #[default]
    Lon,
    Lat,
    Time,
    Z,
}
impl Axis {
    pub const ALL: [Axis; 4] = [Self::Lon, Self::Lat, Self::Time, Self::Z];
    pub fn name(self) -> &'static str {
        match self {
            Self::Lon => "lon",
            Self::Lat => "lat",
            Self::Time => "time",
            Self::Z => "lev",
        }
    }
    pub fn coords(self, m: &Meta) -> Vec<f64> {
        match self {
            Self::Lon => m.lon.clone(),
            Self::Lat => m.lat.clone(),
            Self::Z => m.levels.clone(),
            Self::Time => m
                .times
                .iter()
                .map(|t| t.seconds(m.calendar) as f64)
                .collect(),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pick {
    Point(usize),
    /// どちらの端も含む。経度は東向きに折り返せる。
    Mean(usize, usize),
}
impl Pick {
    pub fn first(self) -> usize {
        match self {
            Self::Point(i) | Self::Mean(i, _) => i,
        }
    }
    pub fn last(self) -> usize {
        match self {
            Self::Point(i) | Self::Mean(_, i) => i,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Fill,
    Mesh,
    Lines,
    Wind,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Operation {
    #[default]
    Raw,
    Climate,
    Anomaly,
}

/// Land is a display-only layer. The default is deliberately off so a map is
/// never masked unless the user explicitly requests it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Land {
    #[default]
    Off,
    Auto,
    Color([u8; 3]),
    /// 既定色を使う図。保存時の色を保ち、設定変更時に明示指定と区別する。
    Configured([u8; 3]),
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContourStyle {
    pub width: f64,
    pub color: [u8; 3],
    pub labels: bool,
}
impl ContourStyle {
    pub const WIDTH: std::ops::RangeInclusive<f64> = 0.2..=6.;
}

/// 地図・断面・時系列でグリッドと目盛ラベルを独立に切り替える。
/// 保存図の再現のため、アプリの既定値とは別に View が保持する。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GridStyle {
    pub enabled: bool,
    pub labels: bool,
    pub width: f64,
    pub color: [u8; 3],
}
impl GridStyle {
    pub const WIDTH: std::ops::RangeInclusive<f64> = 0.2..=6.;
}
impl Default for GridStyle {
    fn default() -> Self {
        Self {
            enabled: false,
            labels: true,
            width: 1.,
            color: [0x33; 3],
        }
    }
}
impl Default for ContourStyle {
    fn default() -> Self {
        Self {
            width: 0.85,
            color: [0; 3],
            labels: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub var: usize,
    pub mode: Mode,
    pub wind: Option<[usize; 2]>,
    pub overlay: Option<usize>,
    /// 共通座標を確認した変数。先頭が水平格子の基準。断面で矢印を隠しても保持する。
    pub shared: Vec<usize>,
    /// 開いた時刻列のうち表示と統計を行う両端。気候値の基準期間とは独立。
    pub time_limits: Option<[usize; 2]>,
    pub axes: [Axis; 2],
    pub picks: [Option<Pick>; 4],
    /// 開いた期間のうち先頭を0とする。参照線も同じ位置を使う。
    pub t: usize,
    pub z: usize,
    pub region: [f64; 4],
    pub projection: Projection,
    pub center: Option<[f64; 2]>,
    pub parallels: Option<[f64; 2]>,
    pub palette: Option<String>,
    pub levels: Option<[f64; 3]>,
    pub op: Operation,
    pub baseline: [i32; 2],
    pub smooth: bool,
    pub log_z: bool,
    pub reverse_time: bool,
    pub analysis: crate::analysis::Analysis,
    pub resample: Option<crate::resample::Resample>,
    /// 集計前に指定済みだった期間の、最初と最後の入力時刻。
    pub resample_input: Option<[Stamp; 2]>,
    pub ref_axis: Option<Axis>,
    pub range_region: Option<[f64; 4]>,
    /// 表示中の時刻で階級を決め直したときのキャッシュ識別用。別時刻は読まない。
    pub range_at: Option<usize>,
    pub all_levels: bool,
    pub exact_range: bool,
    pub filters: crate::filter::Filters,
    pub transform: crate::units::Transform,
    pub vectors: crate::render::wind::Vectors,
    /// 鉛直成分の自動縮尺に掛ける倍率。水平成分は変えない。
    pub vertical_factor: f64,
    pub series: bool,
    /// 断面の表示範囲。時間は各暦の秒、鉛直軸は元の座標値。
    pub zoom: [Option<[f64; 2]>; 4],
    #[serde(default)]
    pub contours: ContourStyle,
    #[serde(default)]
    pub grid: GridStyle,
    #[serde(default)]
    pub land: Land,
    /// 保存した図を呼び出したときの色と矢印の縮尺。データそのものは保持しない。
    #[serde(default)]
    pub restored_scale: Option<std::sync::Arc<crate::preset::RestoredScale>>,
}
pub const WORLD: [f64; 4] = [-30., 330., -90., 90.];
impl Default for View {
    fn default() -> Self {
        Self {
            var: 0,
            mode: Mode::Fill,
            wind: None,
            overlay: None,
            shared: vec![],
            time_limits: None,
            axes: [Axis::Lon, Axis::Lat],
            picks: [None; 4],
            t: 0,
            z: 0,
            region: WORLD,
            projection: Projection::PlateCarree,
            center: None,
            parallels: None,
            palette: None,
            levels: None,
            op: Operation::Raw,
            baseline: [1991, 2020],
            smooth: false,
            log_z: false,
            reverse_time: false,
            analysis: Default::default(),
            resample: None,
            resample_input: None,
            ref_axis: None,
            range_region: None,
            range_at: None,
            all_levels: false,
            exact_range: false,
            filters: Default::default(),
            transform: Default::default(),
            vectors: Default::default(),
            vertical_factor: 1.,
            series: false,
            zoom: [None; 4],
            contours: Default::default(),
            grid: Default::default(),
            land: Default::default(),
            restored_scale: None,
        }
    }
}
impl View {
    /// 高域・帯域成分は絶対温度の原点を含まない。
    pub fn difference(&self) -> bool {
        use crate::filter::Pass;
        let f = &self.filters;
        self.op == Operation::Anomaly
            || f.time.as_ref().is_some_and(|t| t.pass != Pass::Lowpass)
            || [&f.space.lon, &f.space.lat]
                .into_iter()
                .flatten()
                .any(|s| s.pass != Pass::Lowpass)
    }
    pub fn varies(&self, axis: Axis) -> bool {
        self.axes.contains(&axis) && !(self.series && axis == Axis::Z)
    }

    pub(crate) fn plane_count(&self, m: &Meta) -> usize {
        let span = |axis, len| {
            if self.varies(axis) {
                len
            } else {
                let p = self.pick(axis);
                p.last() - p.first() + 1
            }
        };
        span(Axis::Time, m.nt()) * span(Axis::Z, m.nz())
    }

    /// 平均や空間処理がない断面は、各時刻を一度だけ読んでから時間処理できる。
    pub(crate) fn filter_after_slice(&self) -> bool {
        self.varies(Axis::Time)
            && !self.analysis.derived()
            && self.filters.space == Default::default()
            && self.wind.is_none()
            && !self
                .picks
                .iter()
                .flatten()
                .any(|p| matches!(p, Pick::Mean(..)))
    }

    pub fn map(&self) -> bool {
        self.axes == [Axis::Lon, Axis::Lat]
    }
    /// 断面では断面に沿う水平成分と鉛直流を選ぶ。軸の入れ替えにも対応する。
    pub fn wind_kinds(&self) -> Option<[crate::color::Kind; 2]> {
        use crate::color::Kind::{U, V, Vertical};
        use Axis::{Lat, Lon, Z};
        match self.axes {
            [Lon, Lat] => Some([U, V]),
            [Lon, Z] | [Z, Lon] => Some([U, Vertical]),
            [Lat, Z] | [Z, Lat] => Some([V, Vertical]),
            _ => None,
        }
    }
    pub fn vertical_section(&self) -> bool {
        !self.map() && self.wind_kinds().is_some()
    }
    pub fn wind_pair(&self, a: &Meta, b: &Meta) -> bool {
        if self.map() || self.series {
            return crate::catalog::wind_pair(a, b);
        }
        self.wind_kinds().is_some_and(|[kind, _]| {
            crate::color::classify(a) == kind && crate::catalog::vertical_pair(a, b)
        })
    }
    pub fn pick(&self, axis: Axis) -> Pick {
        self.picks[axis as usize].unwrap_or(Pick::Point(match axis {
            Axis::Time => self.t,
            Axis::Z => self.z,
            _ => 0,
        }))
    }
    pub fn coordinates(&self) -> Vec<usize> {
        let mut ids = if self.shared.is_empty() {
            self.layers()
        } else {
            self.shared.clone()
        };
        if let Some(id) = self.analysis.partner()
            && !ids.contains(&id)
        {
            ids.push(id);
        }
        ids
    }
    pub fn layers(&self) -> Vec<usize> {
        let mut ids = vec![self.var];
        if let Some(i) = self.overlay {
            ids.push(i)
        }
        if let Some([u, v]) = self.wind {
            ids.extend([u, v])
        }
        let mut out = vec![];
        for i in ids {
            if !out.contains(&i) {
                out.push(i)
            }
        }
        out
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Description {
    pub inventory: crate::catalog::Inventory,
    /// 表示用の設定を別のファイルに適用しないための更新情報。
    pub revision: u64,
    /// 通常表示用に期間を絞ったメタデータ。巨大なセル面積はサーバーに留める。
    #[serde(with = "description_fields")]
    pub fields: Vec<Meta>,
    pub sources: Vec<String>,
    pub warnings: Vec<String>,
    pub registered: Vec<String>,
    pub remote: bool,
    pub cwd: std::path::PathBuf,
    pub host: String,
}
impl Description {
    pub fn limit(&mut self, v: &View) -> anyhow::Result<()> {
        if let Some([a, b]) = v.time_limits {
            let mut shared_times = Vec::<(TimeAxis, TimeAxis)>::new();
            for id in v.coordinates() {
                let m = self
                    .fields
                    .get_mut(id)
                    .ok_or_else(|| anyhow::anyhow!("変数が見つかりません"))?;
                anyhow::ensure!(a <= b && b < m.times.len(), "時刻または層が範囲外です");
                let period = a..b + 1;
                let times = if period.start == 0 && period.end == m.times.len() {
                    None
                } else if let Some((_, times)) = shared_times
                    .iter()
                    .find(|(source, _)| std::sync::Arc::ptr_eq(source, &m.times))
                {
                    Some(times.clone())
                } else {
                    let times = std::sync::Arc::new(m.times[period.clone()].to_vec());
                    shared_times.push((m.times.clone(), times.clone()));
                    Some(times)
                };
                *m = opened_with_times(m, period, times);
            }
        }
        Ok(())
    }
}
pub fn opened(meta: &Meta, period: Range<usize>) -> Meta {
    opened_with_times(meta, period, None)
}

fn opened_with_times(meta: &Meta, period: Range<usize>, times: Option<TimeAxis>) -> Meta {
    let mut result = meta.clone();
    result.area.clear();
    if !meta.times.is_empty() {
        // A full-period open only needs the clone above. Replacing its complete
        // time vector with an identical slice creates a second full-size copy.
        if period.start != 0 || period.end != meta.times.len() {
            result.times =
                times.unwrap_or_else(|| std::sync::Arc::new(meta.times[period.clone()].to_vec()));
        }
        if !meta.bounds_time.is_empty() {
            result.bounds_time = meta.bounds_time[period.clone()].to_vec()
        }
        if !meta.durations.is_empty() {
            result.durations = meta.durations[period].to_vec()
        }
    }
    result
}

// The displayed fields often share a long, regular time axis. Keep Meta's
// Keep the in-memory time-axis API while sending a long regular axis as a
// small descriptor instead of serializing every timestamp. This module is
// scoped to Description so saved-view hashes and other Meta serialization stay stable.
mod description_fields {
    use super::*;
    use serde::{
        Deserializer, Serializer,
        de::{self, SeqAccess, Visitor},
        ser::SerializeSeq,
    };
    use std::fmt;

    const MIN_REGULAR_TIMES: usize = 64;
    // A single decoded axis must fit within the SSH channel's 384 MiB frame limit.
    const MAX_TIMES: usize = 384 * 1024 * 1024 / std::mem::size_of::<Stamp>();
    type RegularAxisKey = (Calendar, Stamp, i64, usize);
    type DecodedAxes = Vec<(RegularAxisKey, TimeAxis)>;

    fn valid_stamp(stamp: Stamp, calendar: Calendar) -> bool {
        stamp.year >= 0
            && (1..=12).contains(&stamp.month)
            && stamp.day > 0
            && stamp.day <= calendar.month_days(stamp.year, stamp.month)
            && stamp.hour < 24
            && stamp.minute < 60
            && stamp.second < 60
    }

    #[derive(Serialize)]
    enum TimesRef<'a> {
        Explicit(&'a [Stamp]),
        Regular {
            start: Stamp,
            step_seconds: i64,
            count: u64,
        },
    }

    fn regular_step(times: &[Stamp], calendar: Calendar) -> Option<i64> {
        if times.len() < MIN_REGULAR_TIMES {
            return None;
        }
        if !times.iter().all(|&stamp| valid_stamp(stamp, calendar)) {
            return None;
        }
        let first = times[0].seconds(calendar);
        let step = times[1].seconds(calendar).checked_sub(first)?;
        if step == 0 {
            return None;
        }
        times
            .iter()
            .enumerate()
            .skip(1)
            .all(|(i, stamp)| {
                i64::try_from(i)
                    .ok()
                    .and_then(|i| step.checked_mul(i))
                    .and_then(|offset| first.checked_add(offset))
                    == Some(stamp.seconds(calendar))
            })
            .then_some(step)
    }

    #[cfg(test)]
    fn times_ref(times: &[Stamp], calendar: Calendar) -> TimesRef<'_> {
        times_ref_with_step(times, regular_step(times, calendar))
    }

    fn times_ref_with_step(times: &[Stamp], step_seconds: Option<i64>) -> TimesRef<'_> {
        if let Some(step_seconds) = step_seconds {
            TimesRef::Regular {
                start: times[0],
                step_seconds,
                count: times.len() as u64,
            }
        } else {
            TimesRef::Explicit(times)
        }
    }

    #[derive(Serialize)]
    struct MetaRef<'a> {
        name: &'a str,
        long_name: &'a str,
        standard_name: &'a str,
        units: &'a str,
        variant: &'a str,
        lon: &'a [f64],
        lat: &'a [f64],
        levels: &'a [f64],
        z_unit: &'a str,
        z_down: bool,
        times: TimesRef<'a>,
        calendar: Calendar,
        provisional_after: Option<Stamp>,
        bounds_lon: &'a [[f64; 2]],
        bounds_lat: &'a [[f64; 2]],
        bounds_z: &'a [[f64; 2]],
        bounds_time: &'a [[f64; 2]],
        durations: &'a [f64],
        cell_methods: &'a str,
        area: &'a [f64],
        cyclic: bool,
    }

    impl<'a> MetaRef<'a> {
        fn new(meta: &'a Meta, step_seconds: Option<i64>) -> Self {
            Self {
                name: &meta.name,
                long_name: &meta.long_name,
                standard_name: &meta.standard_name,
                units: &meta.units,
                variant: &meta.variant,
                lon: &meta.lon,
                lat: &meta.lat,
                levels: &meta.levels,
                z_unit: &meta.z_unit,
                z_down: meta.z_down,
                times: times_ref_with_step(meta.times.as_slice(), step_seconds),
                calendar: meta.calendar,
                provisional_after: meta.provisional_after,
                bounds_lon: &meta.bounds_lon,
                bounds_lat: &meta.bounds_lat,
                bounds_z: &meta.bounds_z,
                bounds_time: &meta.bounds_time,
                durations: &meta.durations,
                cell_methods: &meta.cell_methods,
                area: &meta.area,
                cyclic: meta.cyclic,
            }
        }
    }

    struct BoundedStamps(Vec<Stamp>);

    impl<'de> Deserialize<'de> for BoundedStamps {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: Deserializer<'de>,
        {
            struct StampsVisitor;

            impl<'de> Visitor<'de> for StampsVisitor {
                type Value = Vec<Stamp>;

                fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str("a bounded sequence of timestamps")
                }

                fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
                where
                    A: SeqAccess<'de>,
                {
                    if seq.size_hint().is_some_and(|n| n > MAX_TIMES) {
                        return Err(de::Error::custom("timestamp count exceeds the limit"));
                    }
                    let mut times = Vec::new();
                    while let Some(stamp) = seq.next_element()? {
                        if times.len() == MAX_TIMES {
                            return Err(de::Error::custom("timestamp count exceeds the limit"));
                        }
                        times.push(stamp);
                    }
                    Ok(times)
                }
            }

            deserializer.deserialize_seq(StampsVisitor).map(Self)
        }
    }

    #[derive(Deserialize)]
    enum TimesOwned {
        Explicit(BoundedStamps),
        Regular {
            start: Stamp,
            step_seconds: i64,
            count: u64,
        },
    }

    impl TimesOwned {
        fn into_vec<E: de::Error>(self, calendar: Calendar) -> Result<Vec<Stamp>, E> {
            match self {
                Self::Explicit(times) => Ok(times.0),
                Self::Regular {
                    start,
                    step_seconds,
                    count,
                } => {
                    let count = usize::try_from(count)
                        .map_err(|_| E::custom("timestamp count is out of range"))?;
                    if !(MIN_REGULAR_TIMES..=MAX_TIMES).contains(&count) {
                        return Err(E::custom("timestamp count is out of range"));
                    }
                    if step_seconds == 0 {
                        return Err(E::custom("regular time step cannot be zero"));
                    }
                    if !valid_stamp(start, calendar) {
                        return Err(E::custom("regular time start is invalid"));
                    }
                    let last = i64::try_from(count - 1)
                        .ok()
                        .and_then(|i| step_seconds.checked_mul(i))
                        .ok_or_else(|| E::custom("regular time range overflows"))?;
                    start.add_seconds(last, calendar).map_err(E::custom)?;

                    let mut times = Vec::with_capacity(count);
                    for i in 0..count {
                        let offset = i64::try_from(i)
                            .ok()
                            .and_then(|i| step_seconds.checked_mul(i))
                            .ok_or_else(|| E::custom("regular time range overflows"))?;
                        times.push(start.add_seconds(offset, calendar).map_err(E::custom)?);
                    }
                    Ok(times)
                }
            }
        }

        fn into_axis<E: de::Error>(
            self,
            calendar: Calendar,
            axes: &mut DecodedAxes,
        ) -> Result<TimeAxis, E> {
            match self {
                Self::Explicit(times) => Ok(std::sync::Arc::new(times.0)),
                Self::Regular {
                    start,
                    step_seconds,
                    count,
                } => {
                    let count = usize::try_from(count)
                        .map_err(|_| E::custom("timestamp count is out of range"))?;
                    let key = (calendar, start, step_seconds, count);
                    if let Some((_, times)) = axes.iter().find(|(old, _)| *old == key) {
                        return Ok(times.clone());
                    }
                    let times = Self::Regular {
                        start,
                        step_seconds,
                        count: count as u64,
                    }
                    .into_vec::<E>(calendar)?;
                    let times = std::sync::Arc::new(times);
                    axes.push((key, times.clone()));
                    Ok(times)
                }
            }
        }
    }

    #[derive(Deserialize)]
    struct MetaOwned {
        name: String,
        long_name: String,
        standard_name: String,
        units: String,
        variant: String,
        lon: Vec<f64>,
        lat: Vec<f64>,
        levels: Vec<f64>,
        z_unit: String,
        z_down: bool,
        times: TimesOwned,
        calendar: Calendar,
        provisional_after: Option<Stamp>,
        bounds_lon: Vec<[f64; 2]>,
        bounds_lat: Vec<[f64; 2]>,
        bounds_z: Vec<[f64; 2]>,
        bounds_time: Vec<[f64; 2]>,
        durations: Vec<f64>,
        cell_methods: String,
        area: Vec<f64>,
        cyclic: bool,
    }

    impl MetaOwned {
        fn into_meta<E: de::Error>(self, axes: &mut DecodedAxes) -> Result<Meta, E> {
            let times = self.times.into_axis(self.calendar, axes)?;
            Ok(Meta {
                name: self.name,
                long_name: self.long_name,
                standard_name: self.standard_name,
                units: self.units,
                variant: self.variant,
                lon: self.lon,
                lat: self.lat,
                levels: self.levels,
                z_unit: self.z_unit,
                z_down: self.z_down,
                times,
                calendar: self.calendar,
                provisional_after: self.provisional_after,
                bounds_lon: self.bounds_lon,
                bounds_lat: self.bounds_lat,
                bounds_z: self.bounds_z,
                bounds_time: self.bounds_time,
                durations: self.durations,
                cell_methods: self.cell_methods,
                area: self.area,
                cyclic: self.cyclic,
            })
        }
    }

    pub(super) fn serialize<S>(fields: &[Meta], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut seq = serializer.serialize_seq(Some(fields.len()))?;
        let mut axes = Vec::<(TimeAxis, Calendar, Option<i64>)>::new();
        for field in fields {
            let step = if let Some((_, _, step)) = axes.iter().find(|(times, calendar, _)| {
                *calendar == field.calendar && std::sync::Arc::ptr_eq(times, &field.times)
            }) {
                *step
            } else {
                let step = regular_step(field.times.as_slice(), field.calendar);
                axes.push((field.times.clone(), field.calendar, step));
                step
            };
            seq.serialize_element(&MetaRef::new(field, step))?;
        }
        seq.end()
    }

    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<Vec<Meta>, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct FieldsVisitor;

        impl<'de> Visitor<'de> for FieldsVisitor {
            type Value = Vec<Meta>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a sequence of field metadata")
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut fields = Vec::new();
                let mut axes = DecodedAxes::new();
                while let Some(field) = seq.next_element::<MetaOwned>()? {
                    fields.push(field.into_meta::<A::Error>(&mut axes)?);
                }
                Ok(fields)
            }
        }

        deserializer.deserialize_seq(FieldsVisitor)
    }

    #[cfg(test)]
    mod tests {
        use super::super::{Description, Meta, View, opened};
        use super::{BoundedStamps, MAX_TIMES, MIN_REGULAR_TIMES, TimesOwned, TimesRef, times_ref};
        use crate::time::{Calendar, Stamp};
        use std::path::PathBuf;

        fn description(times: Vec<Stamp>) -> Description {
            let provisional_after = Stamp::parse("2025-01-01", Calendar::Gregorian).unwrap();
            Description {
                inventory: Default::default(),
                revision: 3,
                fields: vec![Meta {
                    name: "q".into(),
                    times: times.into(),
                    provisional_after: Some(provisional_after),
                    ..Meta::default()
                }],
                sources: vec!["arco".into()],
                warnings: vec![],
                registered: vec![],
                remote: true,
                cwd: PathBuf::new(),
                host: "host".into(),
            }
        }

        fn hourly(count: usize) -> Vec<Stamp> {
            let start = Stamp::parse("1999-12-31 00:00Z", Calendar::Gregorian).unwrap();
            (0..count)
                .map(|i| {
                    start
                        .add_seconds(i as i64 * 3600, Calendar::Gregorian)
                        .unwrap()
                })
                .collect()
        }

        #[test]
        fn regular_description_time_round_trips_compactly() {
            let times = hourly(4096);
            assert!(matches!(
                times_ref(&times, Calendar::Gregorian),
                TimesRef::Regular { .. }
            ));
            let compact = bincode::serialize(&times_ref(&times, Calendar::Gregorian)).unwrap();
            let explicit = bincode::serialize(&TimesRef::Explicit(&times)).unwrap();
            assert!(compact.len() < explicit.len() / 100);
            assert_eq!(
                bincode::serialize(&times).unwrap(),
                bincode::serialize(&std::sync::Arc::new(times.clone())).unwrap()
            );

            let mut original = description(times);
            original.fields.push(original.fields[0].clone());
            let bytes = bincode::serialize(&original).unwrap();
            let restored: Description = bincode::deserialize(&bytes).unwrap();
            assert_eq!(restored.fields, original.fields);
            assert!(std::sync::Arc::ptr_eq(
                &restored.fields[0].times,
                &restored.fields[1].times
            ));
        }

        #[test]
        fn short_and_irregular_axes_keep_explicit_times() {
            assert!(matches!(
                times_ref(&hourly(12), Calendar::Gregorian),
                TimesRef::Explicit(_)
            ));
            let mut irregular = hourly(100);
            irregular[80] = irregular[80]
                .add_seconds(3600, Calendar::Gregorian)
                .unwrap();
            assert!(matches!(
                times_ref(&irregular, Calendar::Gregorian),
                TimesRef::Explicit(_)
            ));

            let original = description(irregular);
            let bytes = bincode::serialize(&original).unwrap();
            let restored: Description = bincode::deserialize(&bytes).unwrap();
            assert_eq!(restored.fields, original.fields);
        }

        #[test]
        fn corrupt_time_lengths_fail_before_allocating_the_axis() {
            let start = Stamp::default();
            let large = TimesRef::Regular {
                start,
                step_seconds: 3600,
                count: MAX_TIMES as u64 + 1,
            };
            let bytes = bincode::serialize(&large).unwrap();
            let decoded: TimesOwned = bincode::deserialize(&bytes).unwrap();
            assert!(
                decoded
                    .into_vec::<serde::de::value::Error>(Calendar::Gregorian)
                    .is_err()
            );
            assert!(bytes.len() < 64);

            let mut explicit = bincode::serialize(&Vec::<Stamp>::new()).unwrap();
            explicit[..8].copy_from_slice(&u64::MAX.to_le_bytes());
            assert!(bincode::deserialize::<BoundedStamps>(&explicit).is_err());

            let zero_step = TimesRef::Regular {
                start,
                step_seconds: 0,
                count: MIN_REGULAR_TIMES as u64,
            };
            let bytes = bincode::serialize(&zero_step).unwrap();
            let decoded: TimesOwned = bincode::deserialize(&bytes).unwrap();
            assert!(
                decoded
                    .into_vec::<serde::de::value::Error>(Calendar::Gregorian)
                    .is_err()
            );
        }

        #[test]
        fn period_limits_share_the_sliced_axis_and_full_open_shares_the_original() {
            let mut info = description(hourly(100));
            info.fields.push(info.fields[0].clone());
            let full = opened(&info.fields[0], 0..100);
            assert!(std::sync::Arc::ptr_eq(&info.fields[0].times, &full.times));

            let view = View {
                overlay: Some(1),
                time_limits: Some([20, 39]),
                ..View::default()
            };
            info.limit(&view).unwrap();
            assert_eq!(info.fields[0].times.len(), 20);
            assert_eq!(info.fields[0].times[0], hourly(21)[20]);
            assert!(std::sync::Arc::ptr_eq(
                &info.fields[0].times,
                &info.fields[1].times
            ));
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Dimension {
    pub axis: Axis,
    /// 表示する格子の実座標（時間は各暦で1970年からの秒数）。軸の上下反転は作図側。
    pub values: Vec<f64>,
    pub bounds: Vec<[f64; 2]>,
    pub cyclic: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Layer {
    pub var: usize,
    pub values: Plane,
    /// 読み込んだ標本・全期間の実データ範囲。色階級の頑健な基準とは別に保持する。
    pub min: f64,
    pub max: f64,
    /// 外れ値を階級の端へ送るときの色基準。旧プリセットには存在しない。
    #[serde(default)]
    pub color_min: Option<f64>,
    #[serde(default)]
    pub color_max: Option<f64>,
    /// 外れ値のために自動階級の対象を狭めたか。時刻を進めても変えない。
    pub trimmed: bool,
    /// 全期間を走査していない初回表示標本の範囲であることを示す。
    pub sampled: bool,
    /// 指定された期間に収録されている年の範囲
    pub years: Option<[i32; 2]>,
    pub reference_years: Vec<i32>,
    pub counts: Option<Vec<u16>>,
    /// 領域・区間平均で有効だった標本数。
    pub samples: Option<Vec<u32>>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Frame {
    /// 値の照会、解析、保存には使えない SSH 表示専用の面。
    pub display: Option<crate::stream::Display>,
    pub view: View,
    pub dims: [Dimension; 2],
    pub layers: Vec<Layer>,
    pub wind_max: f64,
    pub wind_rms: f64,
    /// 鉛直断面で水平成分と鉛直成分を個別にそろえた縮尺用統計。
    pub vertical_max: [f64; 2],
    pub vertical_rms: [f64; 2],
}
impl Frame {
    pub fn layer(&self, id: usize) -> &Layer {
        self.layers
            .iter()
            .find(|l| l.var == id)
            .expect("requested layer")
    }
    pub fn nx(&self) -> usize {
        self.dims[0].values.len()
    }
    pub fn ny(&self) -> usize {
        self.dims[1].values.len()
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Format {
    #[default]
    Png,
    Pdf,
    H264,
    H265,
    Gif,
}
impl Format {
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Pdf => "pdf",
            Self::H264 | Self::H265 => "mp4",
            Self::Gif => "gif",
        }
    }
    pub fn movie(self) -> bool {
        matches!(self, Self::H264 | Self::H265 | Self::Gif)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Playback {
    pub start: usize,
    pub end: usize,
    pub fps: f64,
}
impl Playback {
    pub fn full(nt: usize) -> Self {
        let end = nt.saturating_sub(1);
        Self {
            start: 0,
            end,
            fps: Self::speed(nt),
        }
    }
    pub fn valid_speed(fps: f64) -> bool {
        fps.is_finite()
            && fps > 0.
            && std::time::Duration::try_from_secs_f64(fps.recip())
                .is_ok_and(|d| !d.is_zero() && std::time::Instant::now().checked_add(d).is_some())
    }
    pub fn speed(count: usize) -> f64 {
        (count as f64 / 8.).round().clamp(2., 10.)
    }
}
