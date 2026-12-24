//! 名前を付けた図の再現条件。格子値や入力ファイル自体は保存しない。
use crate::{
    analysis::Analysis,
    catalog,
    color::{AutoScale, Scale},
    model::Meta,
    render,
    time::{Calendar, Stamp},
    view::{Axis, Description, Frame, Layer, View},
};
use anyhow::{Context, Result, bail, ensure};
use bincode::Options;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    hash::{DefaultHasher, Hasher},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

mod v1;

const INVALID_NAME: &str = "前後の空白やパスを含まない図の設定名を指定してください";
const EXISTS: &str = "同名の図の設定があります。別の名前を指定してください";
const INVALID: &str = "図の設定が壊れているか、未対応の形式です";
const SERIES: &str = "保存時と変数または系列が異なります";
pub(crate) const UPDATED: &str = "保存時と入力ファイルが異なるか、更新されています";
const COORDS: &str = "保存時と変数の定義・格子・時刻・層または対象期間が異なります";
const SCALE: &str = "保存時と値の範囲・配色・階級または気候値の参照年が異なります";
const OLD_UNIT: &str = "旧版の図に保存された単位を再現できません";
pub(crate) const MESSAGES: &[(&str, &str)] = &[
    (
        INVALID_NAME,
        "Enter a name for the view, without a path or surrounding whitespace",
    ),
    (
        EXISTS,
        "A view with this name already exists. Choose a different name.",
    ),
    (
        INVALID,
        "This saved view is damaged or uses an unsupported format",
    ),
    (SERIES, "The variables or series differ from the saved view"),
    (
        UPDATED,
        "The input files have changed since the view was saved",
    ),
    (
        COORDS,
        "The variable definition, grid, times, levels or selected period differ from the saved view",
    ),
    (
        SCALE,
        "The value range, palette, levels or climatology years differ from the saved view",
    ),
    (
        OLD_UNIT,
        "The units of this older saved view cannot be reproduced",
    ),
];

#[derive(Serialize, Deserialize)]
struct Preset<V = View, S = Scale> {
    revision: u64,
    series: Vec<(String, String)>,
    metadata: u64,
    view: V,
    position: Position,
    legends: Vec<Legend<S>>,
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Position {
    calendar: Calendar,
    time: Option<Stamp>,
    level: Option<f64>,
    z_unit: String,
    period: Option<[Stamp; 2]>,
    // 点・平均の両端。時刻は Dimension と同じく、入力の暦での1970年からの秒数。
    picks: [Option<[f64; 2]>; 4],
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Legend<S = Scale> {
    min: f64,
    max: f64,
    scale: S,
    years: Vec<i32>,
}

fn position(view: &View, m: &Meta) -> Result<Position> {
    use crate::render::wind::Vectors;
    crate::units::validate(m, view)?;
    ensure!(
        Vectors::SPACING.contains(&view.vectors.spacing)
            && Vectors::LENGTH.contains(&view.vectors.length)
            && Vectors::VERTICAL.contains(&view.vertical_factor)
            && crate::view::ContourStyle::WIDTH.contains(&view.contours.width)
            && crate::view::GridStyle::WIDTH.contains(&view.grid.width)
            && view
                .zoom
                .iter()
                .flatten()
                .all(|[a, b]| a.is_finite() && b.is_finite() && a < b),
        "{INVALID}"
    );
    ensure!(
        !view.series || (view.axes == [Axis::Time, Axis::Z] && !m.times.is_empty()),
        "{COORDS}"
    );
    ensure!(view.t < m.nt() && view.z < m.nz(), "{COORDS}");
    let mut picks = [None; 4];
    for axis in Axis::ALL {
        let i = axis as usize;
        if let Some(pick) = view.picks[i] {
            let values = axis.coords(m);
            picks[i] = Some([
                *values.get(pick.first()).context(COORDS)?,
                *values.get(pick.last()).context(COORDS)?,
            ]);
        }
    }
    Ok(Position {
        calendar: m.calendar,
        time: m.times.get(view.t).copied(),
        level: m.levels.get(view.z).copied(),
        z_unit: m.z_unit.clone(),
        period: m.times.first().zip(m.times.last()).map(|(&a, &b)| [a, b]),
        picks,
    })
}

fn hash(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    h.write(bytes);
    h.finish()
}

/// インデックスと面をキャッシュしていても再現時にはデータ側で再照合する。
pub(crate) fn input_key(d: &Description) -> Result<u64> {
    Ok(hash(&bincode::serialize(&(
        d.revision, &d.sources, &d.fields,
    ))?))
}

fn inputs(original: &Description, view: &View) -> Result<(Vec<(String, String)>, u64)> {
    let ids = view.coordinates();
    ensure!(view.layers().iter().all(|i| ids.contains(i)), "{SERIES}");
    let mut series = vec![];
    let mut meta = vec![];
    for i in ids {
        let m = original.fields.get(i).context(SERIES)?;
        series.push((m.name.clone(), m.variant.clone()));
        meta.push((m, original.sources.get(i)));
    }
    Ok((series, hash(&bincode::serialize(&meta)?)))
}

// 表示期間の添字は、共通時刻・層をそろえてリサンプリングした後のもの。
pub(crate) fn aligned(original: &Description, view: &View) -> Result<Description> {
    let mut info = original.clone();
    let ids = view.coordinates();
    if ids.len() > 1
        && ids
            .iter()
            .any(|&i| !catalog::compatible(&info.fields[view.var], &info.fields[i]))
    {
        info.fields = catalog::display_fields(&original.fields, &ids, &view.shared)?;
    }
    info.resample(view)?;
    info.limit(view)?;
    Ok(info)
}

fn legends(info: &Description, frame: &Frame) -> Result<Vec<Legend>> {
    frame
        .view
        .layers()
        .into_iter()
        .map(|id| {
            let layer = frame.layers.iter().find(|l| l.var == id).context(SERIES)?;
            info.fields.get(id).context(SERIES)?;
            Ok(Legend {
                min: layer.color_min.unwrap_or(layer.min),
                max: layer.color_max.unwrap_or(layer.max),
                scale: render::scale(frame, &info.fields, id)?,
                years: layer.reference_years.clone(),
            })
        })
        .collect()
}

/// 時刻を送った後に保存した図でも、基準の時刻を再読込せずに同じ色と矢印を使う。
/// いずれも表示単位。統計の条件や単位が変わったら、新しい面で求め直す。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RestoredScale {
    scope: u64,
    layers: Vec<LayerScale>,
    aggregate: bool,
    wind: Option<WindScale>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct LayerScale {
    colors: [f64; 2],
    trimmed: bool,
    // v4 以前の推定範囲には、基準面の実測値が記録されていない。
    observed: Option<[f64; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct WindScale {
    max: f64,
    rms: f64,
    vertical_max: [f64; 2],
    vertical_rms: [f64; 2],
}

// 格子線の描画色は集計条件に含まれない。保存形式 v5 以降が照合用に
// 書き込んできた固定値を保ち、実際の図の色とは切り離す。
fn scope_key(view: &View) -> View {
    let mut key = crate::engine::stats_key(view);
    key.transform = view.transform.clone();
    key.grid.color = [92, 102, 120];
    key
}

// 保存形式はそのままに、復元時だけ旧階級を使う集計条件を区別する。
fn scope(view: &View, legacy: bool) -> Result<u64> {
    let key = scope_key(view);
    let mut bytes = bincode::serialize(&key)?;
    if legacy {
        bytes.extend_from_slice(b"legacy-diverging");
    }
    Ok(hash(&bytes))
}

fn restored_scope(view: &View) -> Result<Option<AutoScale>> {
    let Some(saved) = &view.restored_scale else {
        return Ok(None);
    };
    if saved.scope == scope(view, false)? {
        Ok(Some(AutoScale::Standard))
    } else if saved.scope == scope(view, true)? {
        Ok(Some(AutoScale::Legacy))
    } else {
        Ok(None)
    }
}

pub(crate) fn auto_scale(view: &View, layer: &Layer) -> Result<AutoScale> {
    if layer.trimmed {
        return Ok(AutoScale::Trimmed);
    }
    Ok(restored_scope(view)?.unwrap_or(AutoScale::Standard))
}

/// 推定範囲の基準面と、再開直後に読み込んだ面の極値は一致するとは限らない。
pub(crate) fn reference_range(view: &View, layer: &Layer) -> Option<[f64; 2]> {
    if layer.sampled
        && let Some(saved) = &view.restored_scale
        && restored_scope(view).ok()?.is_some()
    {
        let index = view.layers().iter().position(|&id| id == layer.var)?;
        return saved.layers.get(index)?.observed;
    }
    Some([layer.min, layer.max])
}

impl<S> Preset<View, S> {
    fn remember_scale(&mut self, aggregate: bool, frame: Option<&Frame>) -> Result<()> {
        self.view.restored_scale = Some(std::sync::Arc::new(RestoredScale {
            scope: scope(&self.view, frame.is_none())?,
            aggregate,
            layers: self
                .legends
                .iter()
                .zip(self.view.layers())
                .map(|(l, id)| LayerScale {
                    colors: [l.min, l.max],
                    trimmed: frame.is_some_and(|f| f.layer(id).trimmed),
                    observed: match frame {
                        Some(f) => reference_range(&f.view, f.layer(id)),
                        None => aggregate.then_some([l.min, l.max]),
                    },
                })
                .collect(),
            wind: frame.and_then(|f| {
                self.view.wind.map(|_| WindScale {
                    max: f.wind_max,
                    rms: f.wind_rms,
                    vertical_max: f.vertical_max,
                    vertical_rms: f.vertical_rms,
                })
            }),
        }));
        Ok(())
    }
}

pub(crate) fn apply_scale(frame: &mut Frame) -> Result<()> {
    let Some(saved) = &frame.view.restored_scale else {
        return Ok(());
    };
    if restored_scope(&frame.view)?.is_none() {
        return Ok(());
    }
    let ids = frame.view.layers();
    ensure!(ids.len() == saved.layers.len(), "{INVALID}");
    for (id, basis) in ids.into_iter().zip(&saved.layers) {
        let layer = frame
            .layers
            .iter_mut()
            .find(|l| l.var == id)
            .context(SERIES)?;
        if saved.aggregate {
            // 旧版で全時刻を集計した図は、読み直さずに当時の極値と extend を保つ。
            layer.sampled = false;
            [layer.min, layer.max] = basis.observed.context(INVALID)?;
        }
        layer.trimmed = basis.trimmed;
        layer.color_min = Some(basis.colors[0]);
        layer.color_max = Some(basis.colors[1]);
    }
    if let Some(wind) = &saved.wind {
        frame.wind_max = wind.max;
        frame.wind_rms = wind.rms;
        frame.vertical_max = wind.vertical_max;
        frame.vertical_rms = wind.vertical_rms;
    }
    Ok(())
}

fn path(dir: &Path, name: &str) -> Result<PathBuf> {
    ensure!(
        !matches!(name, "" | "." | "..")
            && name.trim() == name
            && !name.contains(['/', '\\'])
            && !name.contains(char::is_control),
        "{INVALID_NAME}"
    );
    Ok(dir.join(format!("{name}.qlv")))
}

pub fn names(dir: &Path) -> Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let mut names = vec![];
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && let Some(name) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_suffix(".qlv"))
            && path(dir, name).is_ok()
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

// v2 の View は v1 の後ろに次の4項目を加えた並び。bincode の順番を保つ。
#[derive(Deserialize)]
struct View2 {
    base: v1::OldView,
    transform: crate::units::Transform,
    vectors: crate::render::wind::Vectors,
    series: bool,
    zoom: [Option<[f64; 2]>; 4],
}

// 旧形式のフィールド順を維持する。bincode の () は 0 バイトなので、
// v5 で途中に追加された range_at と vertical_factor は v3・v4 では () にする。
// 重みの2つの bool は v6 で Analysis に置き換わった。タプルの順序は元のまま。
#[derive(Serialize, Deserialize)]
struct OldView<R = (), F = (), A = (bool, bool)> {
    var: usize,
    mode: crate::view::Mode,
    wind: Option<[usize; 2]>,
    overlay: Option<usize>,
    shared: Vec<usize>,
    time_limits: Option<[usize; 2]>,
    axes: [Axis; 2],
    picks: [Option<crate::view::Pick>; 4],
    t: usize,
    z: usize,
    region: [f64; 4],
    projection: crate::projection::Projection,
    center: Option<[f64; 2]>,
    parallels: Option<[f64; 2]>,
    palette: Option<String>,
    levels: Option<[f64; 3]>,
    op: crate::view::Operation,
    baseline: [i32; 2],
    smooth: bool,
    log_z: bool,
    reverse_time: bool,
    analysis: A,
    ref_axis: Option<Axis>,
    range_region: Option<[f64; 4]>,
    range_at: R,
    all_levels: bool,
    exact_range: bool,
    filters: crate::filter::Filters,
    transform: crate::units::Transform,
    vectors: crate::render::wind::Vectors,
    vertical_factor: F,
    series: bool,
    zoom: [Option<[f64; 2]>; 4],
}
impl<R, F, A> OldView<R, F, A> {
    fn into_view(self) -> View {
        let v = self;
        View {
            var: v.var,
            mode: v.mode,
            wind: v.wind,
            overlay: v.overlay,
            shared: v.shared,
            time_limits: v.time_limits,
            axes: v.axes,
            picks: v.picks,
            t: v.t,
            z: v.z,
            region: v.region,
            projection: v.projection,
            center: v.center,
            parallels: v.parallels,
            palette: v.palette,
            levels: v.levels,
            op: v.op,
            baseline: v.baseline,
            smooth: v.smooth,
            log_z: v.log_z,
            reverse_time: v.reverse_time,
            ref_axis: v.ref_axis,
            range_region: v.range_region,
            all_levels: v.all_levels,
            exact_range: v.exact_range,
            filters: v.filters,
            transform: v.transform,
            vectors: v.vectors,
            series: v.series,
            zoom: v.zoom,
            ..Default::default()
        }
    }

    fn capture(v: View, range_at: R, vertical_factor: F, analysis: A) -> Self {
        Self {
            var: v.var,
            mode: v.mode,
            wind: v.wind,
            overlay: v.overlay,
            shared: v.shared,
            time_limits: v.time_limits,
            axes: v.axes,
            picks: v.picks,
            t: v.t,
            z: v.z,
            region: v.region,
            projection: v.projection,
            center: v.center,
            parallels: v.parallels,
            palette: v.palette,
            levels: v.levels,
            op: v.op,
            baseline: v.baseline,
            smooth: v.smooth,
            log_z: v.log_z,
            reverse_time: v.reverse_time,
            analysis,
            ref_axis: v.ref_axis,
            range_region: v.range_region,
            range_at,
            all_levels: v.all_levels,
            exact_range: v.exact_range,
            filters: v.filters,
            transform: v.transform,
            vectors: v.vectors,
            vertical_factor,
            series: v.series,
            zoom: v.zoom,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct View4 {
    base: OldView,
    contours: crate::view::ContourStyle,
}

#[derive(Serialize, Deserialize)]
struct View5Or6<A> {
    base: OldView<Option<usize>, f64, A>,
    contours: crate::view::ContourStyle,
    grid: crate::view::GridStyle,
    land: crate::view::Land,
    restored_scale: Option<std::sync::Arc<RestoredScale>>,
}

impl<A> View5Or6<A> {
    fn capture(v: View, analysis: A) -> Self {
        let (range_at, vertical_factor) = (v.range_at, v.vertical_factor);
        Self {
            contours: v.contours,
            grid: v.grid,
            land: v.land,
            restored_scale: v.restored_scale.clone(),
            base: OldView::capture(v, range_at, vertical_factor, analysis),
        }
    }
}

impl<A: Copy + Serialize> Preset<View5Or6<A>> {
    fn upgrade(self, analysis: impl FnOnce(A) -> Analysis) -> Result<Preset> {
        let old = self.view;
        let setting = old.base.analysis;
        let mut v = View {
            range_at: old.base.range_at,
            vertical_factor: old.base.vertical_factor,
            analysis: analysis(setting),
            contours: old.contours,
            grid: old.grid,
            land: old.land,
            ..old.base.into_view()
        };
        if let Some(mut saved) = old.restored_scale {
            // 旧版の形式で照合してから、リサンプリングなしの現行キーへ移す。
            let previous = View5Or6::capture(scope_key(&v), setting);
            ensure!(
                saved.scope == hash(&bincode::serialize(&previous)?),
                "{SCALE}"
            );
            std::sync::Arc::make_mut(&mut saved).scope = scope(&v, false)?;
            v.restored_scale = Some(saved);
        }
        Ok(Preset {
            revision: self.revision,
            series: self.series,
            metadata: self.metadata,
            view: v,
            position: self.position,
            legends: self.legends,
        })
    }
}

const V2: &[u8; 4] = b"QLV\x02";
const V3: &[u8; 4] = b"QLV\x03";
const V4: &[u8; 4] = b"QLV\x04";
const V5: &[u8; 4] = b"QLV\x05";
const V6: &[u8; 4] = b"QLV\x06";
const MAGIC: &[u8; 4] = b"QLV\x07";
const HEADER: usize = MAGIC.len() + size_of::<u64>();
const LIMIT: u64 = 1 << 20;

pub fn save(
    dir: &Path,
    name: &str,
    original: &Description,
    info: &Description,
    frame: &Frame,
) -> Result<()> {
    let dest = path(dir, name)?;
    let view = &frame.view;
    ensure!(original.revision == info.revision, "{UPDATED}");
    let (series, metadata) = inputs(original, view)?;
    let expected = aligned(original, view)?;
    for i in view.coordinates() {
        ensure!(info.fields.get(i) == expected.fields.get(i), "{COORDS}");
    }
    let mut record = Preset {
        revision: original.revision,
        series,
        metadata,
        view: view.clone(),
        position: position(view, &info.fields[view.var])?,
        legends: legends(info, frame)?,
    };
    record.view.restored_scale = None;
    if frame.layers.iter().any(|l| l.sampled || l.trimmed) || view.restored_scale.is_some() {
        record.remember_scale(!frame.layer(view.var).sampled, Some(frame))?;
    }
    let data = bincode::serialize(&record)?;
    ensure!(data.len() as u64 <= LIMIT, "{INVALID}");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(MAGIC)?;
    file.write_all(&hash(&data).to_le_bytes())?;
    file.write_all(&data)?;
    if let Err(e) = file.persist_noclobber(dest) {
        if e.error.kind() == ErrorKind::AlreadyExists {
            bail!(EXISTS);
        }
        return Err(e.error.into());
    }
    Ok(())
}

fn read(dir: &Path, name: &str, info: &Description) -> Result<Preset> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path(dir, name)?)
        .with_context(|| name.to_owned())?;
    ensure!(file.metadata()?.is_file(), "{INVALID}");
    let mut bytes = vec![];
    file.take(LIMIT + HEADER as u64 + 1)
        .read_to_end(&mut bytes)?;
    let (head, data) = bytes.split_at_checked(HEADER).context(INVALID)?;
    ensure!(
        data.len() as u64 <= LIMIT
            && (head.starts_with(MAGIC)
                || head.starts_with(V6)
                || head.starts_with(V5)
                || head.starts_with(V4)
                || head.starts_with(V3)
                || head.starts_with(V2)
                || head.starts_with(v1::MAGIC))
            && head[MAGIC.len()..] == hash(data).to_le_bytes(),
        "{INVALID}"
    );
    let codec = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(LIMIT);
    if head.starts_with(MAGIC) || head.starts_with(V6) || head.starts_with(V5) {
        let mut record: Preset = if head.starts_with(V5) {
            let old: Preset<View5Or6<(bool, bool)>> = codec.deserialize(data).context(INVALID)?;
            old.upgrade(|_| Analysis::None)?
        } else if head.starts_with(V6) {
            let old: Preset<View5Or6<Analysis>> = codec.deserialize(data).context(INVALID)?;
            old.upgrade(|a| a)?
        } else {
            codec.deserialize(data).context(INVALID)?
        };
        if record.legends.iter().enumerate().any(|(i, l)| {
            if i == 0 && record.view.levels.is_some() {
                return false;
            }
            let basis = record
                .view
                .restored_scale
                .as_ref()
                .and_then(|s| s.layers.get(i));
            !basis.is_some_and(|b| b.trimmed) && l.scale.legacy_diverging(l.min, l.max)
        }) {
            // 当時の境界を再現できる場合だけ、通常の照合を通して読み込む。
            let original = scope(&record.view, false)?;
            let key = scope(&record.view, true)?;
            if let Some(saved) = &mut record.view.restored_scale {
                ensure!(saved.scope == original, "{SCALE}");
                std::sync::Arc::make_mut(saved).scope = key;
            } else {
                record.remember_scale(true, None)?;
            }
        }
        return Ok(record);
    }
    let mut old = if head.starts_with(v1::MAGIC) {
        v1::upgrade(codec.deserialize(data).context(INVALID)?, info)?
    } else if head.starts_with(V2) {
        let old: Preset<View2> = codec.deserialize(data).context(INVALID)?;
        let v = old.view;
        Preset {
            revision: old.revision,
            series: old.series,
            metadata: old.metadata,
            view: View {
                transform: v.transform,
                vectors: v.vectors,
                series: v.series,
                zoom: v.zoom,
                ..v.base.into_view()
            },
            position: old.position,
            legends: old.legends,
        }
    } else if head.starts_with(V3) {
        let old: Preset<OldView> = codec.deserialize(data).context(INVALID)?;
        Preset {
            revision: old.revision,
            series: old.series,
            metadata: old.metadata,
            view: old.view.into_view(),
            position: old.position,
            legends: old.legends,
        }
    } else {
        let old: Preset<View4> = codec.deserialize(data).context(INVALID)?;
        Preset {
            revision: old.revision,
            series: old.series,
            metadata: old.metadata,
            view: View {
                contours: old.view.contours,
                ..old.view.base.into_view()
            },
            position: old.position,
            legends: old.legends,
        }
    };
    // 旧版の色範囲は全期間や極値を含む場合がある。ベクトル統計は未収録。
    let v = &old.view;
    let m = info.fields.get(v.var).context(SERIES)?;
    // v4 以前には推定か実測かの区別が未収録。旧版の選択条件をここだけで使う。
    let nt = if let Some([first, last]) = v.time_limits {
        first.abs_diff(last).saturating_add(1)
    } else if v.shared.len() > 1 {
        // 元の時刻列ではなく、重ね描きの共通部分で推定か全量かを選んでいた。
        catalog::align(&info.fields, &v.shared)?[v.var].nt()
    } else {
        m.nt()
    };
    let samples = nt
        .saturating_mul(m.nx())
        .saturating_mul(m.ny())
        .saturating_mul(v.layers().len());
    let sampled = !v.exact_range
        && !v.all_levels
        && v.range_region.is_none()
        && !v.varies(Axis::Time)
        && nt > 1
        && (v.filters.active() || nt > 12 || samples > 512 * 1024);
    old.remember_scale(!sampled, None)?;
    Ok(old)
}

// 自動階級を等間隔の手動指定に置き換えると、降水や偏差の境界が失われる。
fn probe<S>(view: View, saved: &[Legend<S>]) -> Result<Frame> {
    let ids = view.layers();
    ensure!(ids.len() == saved.len(), "{SCALE}");
    let layers = ids
        .into_iter()
        .zip(saved)
        .map(|(var, l)| Layer {
            var,
            min: l.min,
            max: l.max,
            reference_years: l.years.clone(),
            ..Default::default()
        })
        .collect();
    Ok(Frame {
        view,
        layers,
        ..Default::default()
    })
}

pub fn load(dir: &Path, name: &str, original: &Description) -> Result<(View, Description)> {
    let saved = read(dir, name, original)?;
    let view = saved.view;
    let (series, metadata) = inputs(original, &view)?;
    ensure!(saved.series == series, "{SERIES}");
    ensure!(saved.revision == original.revision, "{UPDATED}");
    ensure!(saved.metadata == metadata, "{COORDS}");
    let info = aligned(original, &view)?;
    ensure!(
        saved.position == position(&view, &info.fields[view.var])?,
        "{COORDS}"
    );
    let mut probe = probe(view, &saved.legends)?;
    apply_scale(&mut probe)?;
    // 値のない事前検査では階級・配色を照合し、超過の有無は読み取り後の verify で照合。
    let mut expected = legends(&info, &probe)?;
    for (a, b) in expected.iter_mut().zip(&saved.legends) {
        a.scale.extend = b.scale.extend;
    }
    ensure!(saved.legends == expected, "{SCALE}");
    Ok((probe.view, info))
}

/// 気候値の別アーカイブは初回描画時に読み込む。再計算後にも照合する。
pub fn verify(dir: &Path, name: &str, info: &Description, frame: &Frame) -> Result<()> {
    let saved = read(dir, name, info)?;
    ensure!(saved.revision == info.revision, "{UPDATED}");
    ensure!(saved.view == frame.view, "{COORDS}");
    let m = info.fields.get(frame.view.var).context(SERIES)?;
    ensure!(saved.position == position(&frame.view, m)?, "{COORDS}");
    let mut current = legends(info, frame)?;
    for ((a, b), id) in current
        .iter_mut()
        .zip(&saved.legends)
        .zip(frame.view.layers())
    {
        // SSH では風を矢印の位置だけに間引く。表示しない色階級の超過は比較できない。
        if frame.view.wind.is_some_and(|pair| pair.contains(&id))
            && (id != frame.view.var || frame.view.mode == crate::view::Mode::Wind)
        {
            a.scale.extend = b.scale.extend;
        }
    }
    ensure!(saved.legends == current, "{SCALE}");
    Ok(())
}

#[cfg(test)]
mod tests;
