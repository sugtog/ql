//! ql 0.1.0 の bincode フィールド順。旧ファイル自体には書き戻さない。
use super::*;
use crate::{
    projection::Projection,
    view::{Mode, Operation, Pick},
};

pub(super) const MAGIC: &[u8; 4] = b"QLV\x01";

#[derive(Deserialize)]
pub(super) struct OldView {
    var: usize,
    mode: Mode,
    wind: Option<[usize; 2]>,
    overlay: Option<usize>,
    shared: Vec<usize>,
    time_limits: Option<[usize; 2]>,
    axes: [Axis; 2],
    picks: [Option<Pick>; 4],
    t: usize,
    z: usize,
    region: [f64; 4],
    projection: Projection,
    center: Option<[f64; 2]>,
    parallels: Option<[f64; 2]>,
    palette: Option<String>,
    levels: Option<[f64; 3]>,
    op: Operation,
    baseline: [i32; 2],
    smooth: bool,
    log_z: bool,
    reverse_time: bool,
    _thickness: bool,
    _equal_time: bool,
    ref_axis: Option<Axis>,
    range_region: Option<[f64; 4]>,
    all_levels: bool,
}

#[derive(Deserialize)]
pub(super) struct OldScale {
    palette: String,
    levels: Vec<f64>,
    colors: Vec<[u8; 3]>,
    ticks: Vec<f64>,
    lines: Vec<f64>,
    cyclic: bool,
}

pub(super) fn upgrade(old: Preset<OldView, OldScale>, info: &Description) -> Result<Preset> {
    let view = old.view.into_view();
    for id in view.layers() {
        let m = info.fields.get(id).context(SERIES)?;
        let unit = render::labels::value_unit(m, view.op);
        ensure!(crate::units::unit(m, &view, id) == unit, "{OLD_UNIT}");
    }
    // 追加された extend と両端の色だけを補う。保存済みの色や境界は一つずつ照合する。
    let mut old = Preset {
        view,
        revision: old.revision,
        series: old.series,
        metadata: old.metadata,
        position: old.position,
        legends: old.legends,
    };
    old.remember_scale(true, None)?;
    let frame = probe(old.view, &old.legends)?;
    let current = legends(info, &frame)?;
    for (a, b) in old.legends.iter().zip(&current) {
        let (a, b) = (&a.scale, &b.scale);
        ensure!(
            a.palette == b.palette
                && a.levels == b.levels
                && a.colors == b.colors
                && a.ticks == b.ticks
                && a.lines == b.lines
                && a.cyclic == b.cyclic,
            "{SCALE}"
        );
    }
    Ok(Preset {
        revision: old.revision,
        series: old.series,
        metadata: old.metadata,
        view: frame.view,
        position: old.position,
        legends: current,
    })
}

impl OldView {
    pub(super) fn into_view(self) -> View {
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
            exact_range: true,
            transform: crate::units::Transform {
                unit: Some("native".into()),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}
