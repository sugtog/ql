use crate::projection::Map;
use crate::view::{Axis, Dimension, Frame, Mode, View};
use anyhow::{Result, ensure};

pub type Rect = [f64; 4];
pub type Point = [f64; 2];
pub const TIME_GAP_FACTOR: f64 = 1.55;

/// プレビュー・保存・設定の検証で同じ投影条件を使う。
pub fn map_for(view: &View, rect: Rect) -> Result<Map> {
    Map::with_parallels(
        view.projection,
        view.region,
        rect,
        view.center,
        view.parallels,
    )
}

pub fn inside([x, y, w, h]: Rect, p: Point) -> bool {
    p[0] >= x && p[0] <= x + w && p[1] >= y && p[1] <= y + h
}

/// 画面のピクセルと元格子の対応。緯度が不等間隔でも添字を距離として扱わない。
#[derive(Clone, Debug)]
pub struct Geometry {
    pub rect: Rect,
    pub map: Option<Map>,
    pub scales: [AxisScale; 2],
    /// カーソルを動かすたびに、全時刻から間隔を再集計しない。
    pub time_step: f64,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AxisScale {
    pub lo: f64,
    pub hi: f64,
    pub log: bool,
}
impl AxisScale {
    fn new(dim: &Dimension, view: &View) -> Result<Self> {
        let (mut lo, mut hi) = match dim.axis {
            Axis::Lon => (view.region[0], view.region[1]),
            Axis::Lat => (view.region[2], view.region[3]),
            // 折れ線は標本時刻同士を結ぶ。最後のセルの終端まで空白を広げない。
            Axis::Time if !dim.bounds.is_empty() && (!view.series || dim.values.len() == 1) => {
                let separate = dim.bounds.windows(2).all(|p| p[0][1] <= p[1][0]);
                ensure!(
                    separate || view.mode != Mode::Mesh,
                    "時間区間が重なるため pcolormesh にできません。contourf または contour を選んでください"
                );
                if separate {
                    (dim.bounds[0][0], dim.bounds.last().unwrap()[1])
                } else {
                    (dim.values[0], *dim.values.last().unwrap())
                }
            }
            _ => (*dim.values.first().unwrap(), *dim.values.last().unwrap()),
        };
        if dim.axis == Axis::Time && view.reverse_time {
            std::mem::swap(&mut lo, &mut hi)
        }
        let log = dim.axis == Axis::Z && view.log_z && !view.series;
        ensure!(!log || lo.min(hi) > 0., "対数軸には正の値が必要です");
        if lo == hi {
            let d = if log { lo * 0.05 } else { 0.5 };
            lo -= d;
            hi += d
        }
        // 拡大範囲は実座標の昇順で保持し、時間反転と降順の気圧軸はここで復元する。
        if matches!(dim.axis, Axis::Time | Axis::Z)
            && view.varies(dim.axis)
            && let Some([a, b]) = view.zoom[dim.axis as usize]
        {
            let a = a.max(lo.min(hi));
            let b = b.min(lo.max(hi));
            ensure!(a < b, "指定した範囲に格子点がありません");
            (lo, hi) = if lo < hi { (a, b) } else { (b, a) };
        }
        Ok(Self { lo, hi, log })
    }
    pub fn limits(self) -> [f64; 2] {
        [self.lo.min(self.hi), self.lo.max(self.hi)]
    }
    pub fn ratio(&self, x: f64) -> f64 {
        if self.log {
            (x / self.lo).ln() / (self.hi / self.lo).ln()
        } else {
            (x - self.lo) / (self.hi - self.lo)
        }
    }
    pub fn position(&self, t: f64) -> f64 {
        if self.log {
            self.lo * (self.hi / self.lo).powf(t)
        } else {
            self.lo + t * (self.hi - self.lo)
        }
    }
}
impl Geometry {
    pub fn new(frame: &Frame, rect: Rect) -> Result<Self> {
        let v = &frame.view;
        let [a, b] = &frame.dims;
        ensure!(
            !a.values.is_empty() && !b.values.is_empty(),
            "空の座標軸です"
        );
        let mut scales = [AxisScale::new(a, v)?, AxisScale::new(b, v)?];
        let map = if v.map() {
            let map = map_for(v, rect)?;
            // 全球で中央経度を変えたとき、目盛・格子検索も投影後の継ぎ目を使う。
            [scales[0].lo, scales[0].hi, scales[1].lo, scales[1].hi] = map.region;
            Some(map)
        } else {
            None
        };
        Ok(Self {
            rect: map.as_ref().map_or(rect, |m| m.rect),
            map,
            scales,
            time_step: time_step(a).min(time_step(b)),
        })
    }
    pub fn project(&self, [a, b]: Point) -> Option<Point> {
        let [x, y, w, h] = self.rect;
        match &self.map {
            Some(map) => map.forward(a, b),
            None => Some([
                x + self.scales[0].ratio(a) * w,
                y + (1. - self.scales[1].ratio(b)) * h,
            ]),
        }
    }
    /// 断面の照会点も、経度の継ぎ目を画面上の表示範囲にそろえる。
    pub fn project_sample(&self, frame: &Frame, mut p: Point) -> Option<Point> {
        if self.map.is_some() {
            return self.project(p);
        }
        if let Some(i) = frame.view.axes.iter().position(|&a| a == Axis::Lon) {
            let west = self.scales[i].lo;
            p[i] = west + (p[i] - west).rem_euclid(360.);
        }
        let point = self.project(p)?;
        inside(self.rect, point).then_some(point)
    }
    pub fn inverse(&self, [px, py]: Point) -> Option<Point> {
        let [x, y, w, h] = self.rect;
        if !inside(self.rect, [px, py]) {
            return None;
        }
        match &self.map {
            Some(map) => map.inverse(px, py),
            None => Some([
                self.scales[0].position((px - x) / w),
                self.scales[1].position(1. - (py - y) / h),
            ]),
        }
    }
    pub fn outline(&self) -> Vec<Vec<Point>> {
        let [x, y, w, h] = self.rect;
        match &self.map {
            Some(map) => map.outline(),
            None => vec![vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h], [x, y]]],
        }
    }
    pub fn lines(&self, points: &[Point], polygon: bool) -> Vec<Vec<Point>> {
        if let Some(map) = &self.map {
            if polygon {
                map.polygon(points)
            } else {
                map.polyline(points)
            }
        } else {
            vec![points.iter().filter_map(|p| self.project(*p)).collect()]
        }
    }
}

/// 昇順・降順ともに対応。セル端の位置は明示された境界が最優先。
pub fn bounds(d: &Dimension) -> Vec<[f64; 2]> {
    if d.bounds.len() == d.values.len() {
        return d.bounds.clone();
    }
    let step = time_step(d);
    (0..d.values.len())
        .map(|i| cell_bounds(d, i, step))
        .collect()
}

/// 1点の照会で全セルの境界を作り直さない。描画時の bounds と同じ規則を使う。
pub(super) fn cell_bounds(d: &Dimension, i: usize, step: f64) -> [f64; 2] {
    let v = &d.values;
    let n = v.len();
    if d.bounds.len() == n {
        return d.bounds[i];
    }
    if n == 1 {
        return [v[0] - 0.5, v[0] + 0.5];
    }
    let edge = |index: usize| {
        let p = match index {
            0 if d.cyclic => (v[0] + v[n - 1] - 360.) / 2.,
            0 => v[0] - (v[1] - v[0]) / 2.,
            k if k == n && d.cyclic => (v[0] + v[n - 1] - 360.) / 2. + 360.,
            k if k == n => v[n - 1] + (v[n - 1] - v[n - 2]) / 2.,
            k => (v[k - 1] + v[k]) / 2.,
        };
        if d.axis == Axis::Lat {
            p.clamp(-90., 90.)
        } else {
            p
        }
    };
    let (a, b) = (edge(i), edge(i + 1));
    let (mut start, mut end) = (a.min(b), a.max(b));
    if d.axis == Axis::Time {
        // 月の日数の違いは中点でつなぎ、欠測をまたぐ側だけ通常の半幅に戻す。
        let half = step * 0.5;
        if v[i] - start > TIME_GAP_FACTOR * half {
            start = v[i] - half;
        }
        if end - v[i] > TIME_GAP_FACTOR * half {
            end = v[i] + half;
        }
    }
    [start, end]
}

/// 欠けた時間区間をまたぐ補間を避ける。境界未定義のときは間隔の中央値を使う。
pub(super) fn time_gap(d: &Dimension, i: usize, step: f64) -> bool {
    d.axis == Axis::Time
        && if d.bounds.is_empty() {
            d.values[i] - d.values[i - 1] > TIME_GAP_FACTOR * step
        } else {
            d.bounds[i - 1][1] < d.bounds[i][0]
        }
}

pub fn time_step(dim: &Dimension) -> f64 {
    if dim.axis == Axis::Time && dim.values.len() > 1 {
        let mut deltas: Vec<_> = dim.values.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
        let middle = (deltas.len() - 1) / 2;
        *deltas.select_nth_unstable_by(middle, f64::total_cmp).1
    } else {
        f64::INFINITY
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projection::Projection;

    #[test]
    fn time_mesh_keeps_full_imerg_intervals_and_shared_edges() -> Result<()> {
        use crate::{engine::Engine, render::nearest};
        let mut engine = Engine::open(&["tests/data/rain_30m.nc".into()], false, None)?;
        let mut v = View {
            axes: [Axis::Lon, Axis::Time],
            mode: Mode::Mesh,
            ..Default::default()
        };
        let d = &engine.dims(&v)[1];
        let t = d.values[0];
        // 時刻ラベルは区間の始端。00:15 は1コマ目、00:30 からの30分は2コマ目。
        assert_eq!(bounds(d), [[t, t + 1800.], [t + 1800., t + 3600.]]);
        assert_eq!(nearest(d, t + 1200., v.mode), Some(0));
        assert_eq!(nearest(d, t + 1800., v.mode), Some(1));
        assert_eq!(nearest(d, t + 3000., v.mode), Some(1));
        assert_eq!(nearest(d, t + 1200., Mode::Fill), Some(1));
        for reverse in [false, true] {
            v.reverse_time = reverse;
            let scale = AxisScale::new(d, &v)?;
            assert_eq!(scale.ratio(t + 1800.), 0.5);
            assert_eq!(scale.position(if reverse { 0. } else { 1. }), t + 3600.);
        }
        v.time_limits = Some([1, 1]);
        engine.info.limit(&v)?;
        let d = &engine.dims(&v)[1];
        assert_eq!(bounds(d), [[t + 1800., t + 3600.]]);
        v.mode = Mode::Fill;
        assert_eq!(AxisScale::new(d, &v)?.position(0.5), t + 2700.);
        Ok(())
    }

    #[test]
    fn projection_settings_align_ticks_raster_and_geographic_positions() -> Result<()> {
        let mut frame = Frame {
            view: View {
                center: Some([0., 0.]),
                ..View::default()
            },
            dims: [Axis::Lon, Axis::Lat].map(|axis| Dimension {
                axis,
                values: vec![0., 1.],
                ..Dimension::default()
            }),
            ..Frame::default()
        };
        let rect = [10., 20., 600., 400.];
        for region in [frame.view.region, [170., 190., -10., 10.]] {
            frame.view.region = region;
            let g = Geometry::new(&frame, rect)?;
            let [x, y, w, h] = g.rect;
            let middle = if region[0] == 170. { 180. } else { 0. };
            let lon = g.scales[0].position(0.5);
            assert!((lon - middle).abs() < 1e-8);
            let pos = [x + w / 2., y + h / 2.];
            assert!((g.inverse(pos).unwrap()[0] - lon).abs() < 1e-8);
            assert!((g.project([lon, 0.]).unwrap()[0] - pos[0]).abs() < 1e-8);
            assert_eq!(g.outline().len(), 1);
        }
        frame.view.projection = Projection::LambertConformal;
        frame.view.center = Some([180., 0.]);
        frame.view.parallels = Some([15., 25.]);
        let g = Geometry::new(&frame, rect)?;
        assert_eq!(g.map.unwrap().parallels, [15., 25.]);
        Ok(())
    }

    #[test]
    fn section_marker_wraps_at_visible_longitude_seam() -> Result<()> {
        let axes = [Axis::Time, Axis::Lon];
        let frame = Frame {
            view: View {
                axes,
                region: [-10., 10., -90., 90.],
                ..View::default()
            },
            dims: axes.map(|axis| Dimension {
                axis,
                values: vec![0., 1.],
                ..Dimension::default()
            }),
            ..Frame::default()
        };
        let g = Geometry::new(&frame, [0., 0., 200., 100.])?;
        assert_eq!(g.project_sample(&frame, [0.5, 355.]), Some([100., 75.]));
        assert_eq!(g.project_sample(&frame, [0.5, 345.]), None);
        Ok(())
    }
}
