//! セル、等値領域、等値線を画面と PDF の共通座標に変換する。
use super::{
    geometry::{AxisScale, Geometry, Point, Rect, bounds, time_gap, time_step},
    labels::number,
    path as append, rgb,
};
use crate::{
    color::Scale,
    contour,
    text::Fonts,
    view::{Axis, Dimension, Frame, Mode},
};
use anyhow::Result;
use cairo::{Context, FillRule, LineCap, LineJoin};
use rayon::prelude::*;
use std::ops::Range;

mod stroke;

type AxisRun = Vec<(f64, usize)>;
const MESH_BLOCK_CELLS: usize = 262_144;
const CONTOUR_BLOCK_EDGES: usize = 524_288;
// PDF coordinates are in logical pixels at the export scale.  Keeping detail
// below a small fraction of a pixel wastes bytes without changing a printed
// figure, especially for the long, gently varying contour edges in a fine
// grid.  This is deliberately much smaller than a line width.
const PDF_PATH_TOLERANCE: f64 = 0.1;

/// 画角と交わるセル。経度の継ぎ目で分かれた区間も元の格子間隔を保つ。
fn visible(
    axis: Axis,
    s: AxisScale,
    cells: impl ExactSizeIterator<Item = Point>,
) -> Vec<Range<usize>> {
    let n = cells.len();
    if axis == Axis::Lon && s.hi - s.lo >= 360. {
        return std::iter::once(0..n).collect();
    }
    let [lo, hi] = s.limits();
    let mut start = 0;
    let mut spans = Vec::new();
    for (i, [a, b]) in cells.enumerate() {
        let overlaps = if axis == Axis::Lon {
            ((s.lo - b) / 360.).ceil() <= ((s.hi - a) / 360.).floor()
        } else if axis == Axis::Lat {
            a <= s.hi && b >= s.lo
        } else {
            a.min(b) < hi && a.max(b) > lo
        };
        if !overlaps {
            if i > start {
                spans.push(start..i);
            }
            start = i + 1;
        }
    }
    if start < n {
        spans.push(start..n);
    }
    spans
}

/// 線・塗りとも時刻の飛びで分割。軸端や空白区間の前後はセル境界まで値を保つ。
fn runs(dim: &Dimension, s: AxisScale) -> Vec<AxisRun> {
    let values = &dim.values;
    let cells = bounds(dim);
    let step = time_step(dim);
    let last = values.len() - 1;
    let mut runs = vec![];
    let mut run = vec![];
    let spatial = matches!(dim.axis, Axis::Lon | Axis::Lat);
    let extend = spatial || last == 0 || (dim.axis == Axis::Time && !dim.bounds.is_empty());
    if !dim.cyclic && extend {
        let lo = if spatial {
            cells[0][0]
        } else {
            cells[0][0].max(s.lo.min(s.hi))
        };
        if lo < values[0] {
            run.push((lo, 0))
        }
    }
    for (i, &x) in values.iter().enumerate() {
        if i > 0 && time_gap(dim, i, step) {
            if cells[i - 1][1] > values[i - 1] {
                run.push((cells[i - 1][1], i - 1));
            }
            if run.len() >= 2 {
                runs.push(run)
            }
            run = vec![];
            if cells[i][0] < x {
                run.push((cells[i][0], i));
            }
        }
        run.push((x, i));
    }
    if dim.cyclic {
        run.push((values[0] + 360., 0))
    } else if extend {
        let hi = if spatial {
            cells[last][1]
        } else {
            cells[last][1].min(s.lo.max(s.hi))
        };
        if hi > values[last] {
            run.push((hi, last))
        }
    }
    if run.len() >= 2 {
        runs.push(run)
    }
    let mut clipped = vec![];
    for run in runs {
        let cells = run.windows(2).map(|p| [p[0].0, p[1].0]);
        let spans = visible(dim.axis, s, cells);
        if spans.len() == 1 && spans[0] == (0..run.len() - 1) {
            clipped.push(run);
            continue;
        }
        if dim.cyclic
            && let [first, last] = spans.as_slice()
        {
            // 0°をまたぐ拡大図では、同じ格子点を1回だけ使い、線を切らずに追跡する。
            let mut joined = run[last.start..=last.end].to_vec();
            joined.extend(
                run[first.start + 1..=first.end]
                    .iter()
                    .map(|&(x, i)| (x + 360., i)),
            );
            return vec![joined];
        }
        for r in spans {
            // 境界を横切る線の補間には、端のセルの両側の頂点が必要。
            clipped.push(run[r.start..=r.end].to_vec());
        }
    }
    clipped
}

struct Grid<'a> {
    x: &'a AxisRun,
    y: &'a AxisRun,
    data: Vec<f32>,
}
impl Grid<'_> {
    fn world(&self, p: Point) -> Point {
        let at = |v: &AxisRun, q: f64| {
            let i = (q as usize).min(v.len() - 2);
            let t = q - i as f64;
            v[i].0 + t * (v[i + 1].0 - v[i].0)
        };
        [at(self.x, p[0]), at(self.y, p[1])]
    }
    fn extent(&self) -> [Point; 5] {
        rectangle(
            [self.x[0].0, self.x.last().unwrap().0],
            [self.y[0].0, self.y.last().unwrap().0],
        )
    }
}
fn rectangle([w, e]: Point, [s, n]: Point) -> [Point; 5] {
    [[w, s], [e, s], [e, n], [w, n], [w, s]]
}

fn simplify_open(points: &[Point], tolerance: f64) -> Vec<Point> {
    if points.len() <= 2 {
        return points.to_vec();
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let tolerance2 = tolerance * tolerance;
    fn mark(points: &[Point], low: usize, high: usize, tolerance2: f64, keep: &mut [bool]) {
        if high <= low + 1 {
            return;
        }
        let [x, y] = points[low];
        let [dx, dy] = [points[high][0] - x, points[high][1] - y];
        let len2 = dx * dx + dy * dy;
        let mut farthest = None;
        let mut max = tolerance2;
        for (offset, &[px, py]) in points[low + 1..high].iter().enumerate() {
            let (u, v) = (px - x, py - y);
            let r = if len2 == 0. {
                0.
            } else {
                ((u * dx + v * dy) / len2).clamp(0., 1.)
            };
            let (a, b) = (u - r * dx, v - r * dy);
            let distance2 = a * a + b * b;
            if distance2 > max {
                max = distance2;
                farthest = Some(low + 1 + offset);
            }
        }
        if let Some(mid) = farthest {
            keep[mid] = true;
            mark(points, low, mid, tolerance2, keep);
            mark(points, mid, high, tolerance2, keep);
        }
    }
    mark(points, 0, points.len() - 1, tolerance2, &mut keep);
    points
        .iter()
        .zip(keep)
        .filter_map(|(&point, keep)| keep.then_some(point))
        .collect()
}

/// Simplify after projection, where the tolerance has a direct visual meaning.
/// Closed rings omit their repeated endpoint because Cairo closes them itself.
fn simplify(points: &[Point], close: bool, tolerance: Option<f64>) -> Vec<Point> {
    let Some(tolerance) = tolerance else {
        return points.to_vec();
    };
    if points.len() <= 3 {
        return points.to_vec();
    }
    let closed = close && points.first() == points.last();
    if !closed {
        return simplify_open(points, tolerance);
    }
    let ring = &points[..points.len() - 1];
    if ring.len() <= 3 {
        return ring.to_vec();
    }
    // Split at the point farthest from a fixed, lexicographically smallest
    // anchor.  Both orientations of a shared contour edge therefore use the
    // same anchor and tolerance.
    let anchor = ring
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])))
        .map(|(i, _)| i)
        .unwrap();
    let farthest = ring
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| {
            let da = (a[0] - ring[anchor][0]).hypot(a[1] - ring[anchor][1]);
            let db = (b[0] - ring[anchor][0]).hypot(b[1] - ring[anchor][1]);
            da.total_cmp(&db)
        })
        .map(|(i, _)| i)
        .unwrap();
    if farthest == anchor {
        return ring.to_vec();
    }
    let mut ordered = Vec::with_capacity(ring.len() + 1);
    ordered.extend_from_slice(&ring[anchor..]);
    ordered.extend_from_slice(&ring[..=anchor]);
    let split = (farthest + ring.len() - anchor) % ring.len();
    let first = simplify_open(&ordered[..=split], tolerance);
    let second = simplify_open(&ordered[split..], tolerance);
    let mut out = first;
    out.extend_from_slice(&second[1..]);
    out
}

fn append_projected(cr: &Context, points: &[Point], close: bool, tolerance: Option<f64>) {
    let points = simplify(points, close, tolerance);
    append(cr, &points, close)
}

fn grids(
    g: &Geometry,
    f: &Frame,
    id: usize,
    mut visit: impl FnMut(&Grid) -> Result<()>,
) -> Result<()> {
    let field = &f.layer(id).values;
    let rows = runs(&f.dims[1], g.scales[1]);
    for x in &runs(&f.dims[0], g.scales[0]) {
        for y in &rows {
            let mut data = Vec::with_capacity(x.len() * y.len());
            // 周期の継ぎ目など、添字が連続しなくなる箇所だけで区切る。
            let spans: Vec<_> = x
                .chunk_by(|a, b| b.1 == a.1 + 1)
                .map(|part| part[0].1..part[0].1 + part.len())
                .collect();
            for &(_, j) in y {
                let row = j * f.nx();
                for span in &spans {
                    data.extend_from_slice(&field[row + span.start..row + span.end]);
                }
            }
            visit(&Grid { x, y, data })?;
        }
    }
    Ok(())
}

fn refine(points: &[Point], g: &Geometry) -> Vec<Point> {
    // 対数気圧軸では、実座標で直線となる辺を画面では曲線で表す。
    fn split(v: &mut Vec<Point>, a: Point, b: Point, g: &Geometry, depth: u8) {
        let m = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
        if depth > 0
            && (0..2).any(|i| {
                let s = g.scales[i];
                s.log
                    && (0.5 * (s.ratio(a[i]) + s.ratio(b[i])) - s.ratio(m[i])).abs() * g.rect[i + 2]
                        > 0.1
            })
        {
            split(v, a, m, g, depth - 1);
            split(v, m, b, g, depth - 1);
        } else {
            v.push(b)
        }
    }
    let mut out = vec![points[0]];
    for p in points.windows(2) {
        split(&mut out, p[0], p[1], g, 12)
    }
    out
}

/// 地図は投影の切り抜きに任せ、断面は縦横どちらの経度軸にも必要な分だけ複製する。
fn project(g: &Geometry, f: &Frame, mut path: Vec<Point>, closed: bool) -> Vec<Vec<Point>> {
    if g.map.is_some() {
        // 経度の広いセルも東向きのまま渡す。正規化済みの継ぎ目との混同を避ける。
        if path.windows(2).any(|e| (e[0][0] - e[1][0]).abs() > 180.) {
            let mut points = vec![path[0]];
            for p in path.windows(2) {
                if (p[0][0] - p[1][0]).abs() > 180. {
                    points.push([(p[0][0] + p[1][0]) * 0.5, (p[0][1] + p[1][1]) * 0.5])
                }
                points.push(p[1]);
            }
            path = points;
        }
        return g.lines(&path, closed);
    }
    if g.scales.iter().any(|s| s.log) {
        path = refine(&path, g)
    }
    let Some(axis) = f.dims.iter().position(|d| d.axis == Axis::Lon) else {
        return g.lines(&path, closed);
    };
    let (lo, hi) = path
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| {
            (a.min(p[axis]), b.max(p[axis]))
        });
    let start = ((g.scales[axis].lo - hi) / 360.).ceil() as i64;
    let end = ((g.scales[axis].hi - lo) / 360.).floor() as i64;
    let mut out = Vec::new();
    for k in start..=end {
        let shift = k as f64 * 360.;
        out.push(
            path.iter()
                .filter_map(|&p| {
                    let mut q = p;
                    q[axis] += shift;
                    g.project(q)
                })
                .collect(),
        );
    }
    out
}

fn mesh_bounds(dim: &Dimension, s: AxisScale) -> Vec<Point> {
    let mut cells = bounds(dim);
    if !matches!(dim.axis, Axis::Lon | Axis::Lat) {
        let [lo, hi] = s.limits();
        for pair in &mut cells {
            pair[0] = pair[0].clamp(lo, hi);
            pair[1] = pair[1].clamp(lo, hi);
        }
    }

    if dim.values.first() > dim.values.last() {
        for pair in &mut cells {
            pair.reverse()
        }
    }
    cells
}

fn paint_rings(
    cr: &Context,
    g: &Geometry,
    f: &Frame,
    color: [u8; 3],
    rings: impl IntoIterator<Item = Vec<Point>>,
    tolerance: Option<f64>,
) -> Result<()> {
    for ring in rings {
        for p in project(g, f, ring, true) {
            append_projected(cr, &p, true, tolerance)
        }
    }
    rgb(cr, color);
    cr.fill()?;
    Ok(())
}

fn mesh(
    cr: &Context,
    g: &Geometry,
    f: &Frame,
    scale: &Scale,
    missing: [u8; 3],
    tolerance: Option<f64>,
) -> Result<()> {
    let xs = mesh_bounds(&f.dims[0], g.scales[0]);
    let ys = mesh_bounds(&f.dims[1], g.scales[1]);
    let cols = visible(f.dims[0].axis, g.scales[0], xs.iter().copied());
    let rows = visible(f.dims[1].axis, g.scales[1], ys.iter().copied());
    let values = &f.layer(f.view.var).values;
    for x in cols {
        let count = (MESH_BLOCK_CELLS / x.len()).max(1);
        for y in &rows {
            let subset = &values[y.start * f.nx()..y.end * f.nx()];
            for (ys, data) in ys[y.clone()]
                .chunks(count)
                .zip(subset.chunks(count * f.nx()))
            {
                let colors: Vec<_> = data
                    .chunks_exact(f.nx())
                    .flat_map(|row| &row[x.clone()])
                    .map(|&v| {
                        if v.is_finite() {
                            scale.color(f64::from(v))
                        } else {
                            missing
                        }
                    })
                    .collect();
                for (color, rings) in contour::mesh(&xs[x.clone()], ys, &colors) {
                    paint_rings(cr, g, f, color, rings, tolerance)?;
                }
            }
        }
    }
    Ok(())
}

pub fn fill(
    cr: &Context,
    g: &Geometry,
    f: &Frame,
    scale: &Scale,
    missing: [u8; 3],
    pdf: bool,
) -> Result<()> {
    cr.set_fill_rule(FillRule::EvenOdd);
    let tolerance = pdf.then_some(PDF_PATH_TOLERANCE);
    if f.view.mode == Mode::Mesh {
        return mesh(cr, g, f, scale, missing, tolerance);
    }
    grids(g, f, f.view.var, |grid| {
        if scale.cyclic || grid.data.iter().any(|v| !v.is_finite()) {
            paint_rings(cr, g, f, missing, [grid.extent().to_vec()], tolerance)?;
        }
        for (bin, rings) in contour::band_strips(
            &grid.data,
            grid.x.len(),
            &scale.levels,
            scale.cyclic,
            CONTOUR_BLOCK_EDGES,
        ) {
            let color = match bin {
                contour::UNDER => scale.under,
                contour::OVER => scale.over,
                i => scale.colors[i],
            };
            let world = rings
                .into_iter()
                .map(|ring| ring.into_iter().map(|p| grid.world(p)).collect());
            paint_rings(cr, g, f, color, world, tolerance)?;
        }
        Ok(())
    })
}

#[derive(Clone, Copy)]
struct Placement {
    at: Point,
    angle: f64,
    half: Point,
    score: f64,
}

impl Placement {
    fn fits(&self, g: &Geometry) -> bool {
        let [x, y] = self.at;
        let [w, h] = self.half;
        [
            [x - w, y - h],
            [x - w, y + h],
            [x + w, y + h],
            [x + w, y - h],
        ]
        .into_iter()
        .all(|p| g.inverse(p).is_some())
    }
    fn separated(&self, other: &Self, gap: f64) -> bool {
        (0..2).any(|i| (self.at[i] - other.at[i]).abs() > self.half[i] + other.half[i] + gap)
    }
}

fn distance(a: Point, b: Point) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

// 頂点の密度ではなく、線に沿った画面上の距離で数値を置ける区間を探す。
fn candidates(g: &Geometry, path: &[Point], width: f64, u: f64, possible: &mut Vec<Placement>) {
    if path.len() < 2 {
        return;
    }
    let mut total = 0.;
    let mut lengths = Vec::with_capacity(path.len());
    lengths.push(total);
    for p in path.windows(2) {
        total += distance(p[0], p[1]);
        lengths.push(total)
    }
    let half = 0.5 * width + 6. * u;
    if total < 2. * half + 22. * u {
        return;
    }
    let at = |target: f64| {
        let i = lengths
            .partition_point(|&v| v <= target)
            .min(path.len() - 1);
        let a = path[i - 1];
        let b = path[i];
        let t = (target - lengths[i - 1]) / (lengths[i] - lengths[i - 1]);
        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
    };
    let steps = ((total - 2. * half) / (15. * u)).ceil().clamp(1., 2000.) as usize;
    for i in 0..steps {
        let s = (i as f64 + 0.5) / steps as f64;
        let t = half + (total - 2. * half) * s;
        let (a, b, p) = (at(t - half), at(t + half), at(t));
        let straight = distance(a, b) / (2. * half);
        if straight < 0.97 {
            continue;
        }
        let offset = distance(p, [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5]) / u;
        if offset > 2.0 {
            continue;
        }
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let angle = if dx < 0. {
            (-dy).atan2(-dx)
        } else {
            dy.atan2(dx)
        };
        let (sin, cos) = (angle.sin().abs(), angle.cos().abs());
        let placement = Placement {
            at: p,
            angle,
            half: [half * cos + 10. * u * sin, half * sin + 10. * u * cos],
            score: straight - 0.04 * offset - 0.025 * sin - 0.025 * (s - 0.5).abs()
                + 0.04 * (total / (240. * u)).min(1.),
        };
        if placement.fits(g) {
            possible.push(placement)
        }
    }
}

fn label(
    cr: &Context,
    fonts: &Fonts,
    where_: Placement,
    text: &str,
    u: f64,
    stroke: stroke::Stroke,
) -> Result<()> {
    cr.save()?;
    cr.translate(where_.at[0], where_.at[1]);
    cr.rotate(where_.angle);
    cr.set_dash(&[], 0.);
    cr.new_path();
    rgb(cr, stroke.outline);
    let size = 13.5 * u;
    let y = size * 0.355;
    fonts.path(cr, 0., y, text, size, 0.5)?;
    cr.set_line_width(3. * u);
    cr.stroke()?;
    rgb(cr, stroke.ink);
    fonts.draw(cr, 0., y, text, size, 0.5)?;
    cr.restore()?;
    Ok(())
}

// Cairo の PDF は短い等値線にも図枠の全頂点を書き出す。
// 線と縁を囲う矩形の同じ側に連続してある頂点は、両端を結んでも
// 矩形内の内外判定を変えない。枠が矩形を横切る部分はそのまま残す。
fn append_clip(cr: &Context, ring: &[Point], [l, t, r, b]: [f64; 4]) {
    if ring.len() < 3 {
        return;
    }
    let outside = |[x, y]: Point| {
        u8::from(x < l) | u8::from(x > r) << 1 | u8::from(y < t) << 2 | u8::from(y > b) << 3
    };
    cr.move_to(ring[0][0], ring[0][1]);
    let mut common = outside(ring[0]) & outside(ring[1]);
    for &[p, next] in ring[1..].array_windows() {
        let side = outside(next);
        if common & side == 0 {
            cr.line_to(p[0], p[1]);
            common = outside(p);
        }
        common &= side;
    }
    let [x, y] = ring[ring.len() - 1];
    cr.line_to(x, y);
    cr.close_path();
}

fn clip_stroke(cr: &Context, outline: &[Vec<Point>], paths: &[Vec<Point>], pad: f64) {
    let (mut l, mut r) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut t, mut b) = (l, r);
    for &[x, y] in paths.iter().flatten() {
        l = l.min(x);
        r = r.max(x);
        t = t.min(y);
        b = b.max(y);
    }
    for ring in outline {
        append_clip(cr, ring, [l - pad, t - pad, r + pad, b + pad]);
    }
    cr.clip();
}

pub fn lines(
    cr: &Context,
    g: &Geometry,
    f: &Frame,
    id: usize,
    scale: &Scale,
    pen: super::Pen<'_>,
    outline: &[Vec<Point>],
) -> Result<Vec<Rect>> {
    let (fonts, unit) = (pen.fonts, pen.u);
    cr.save()?;
    cr.set_fill_rule(FillRule::EvenOdd);
    let curved_pdf = cr.target().type_() == cairo::SurfaceType::Pdf
        && outline.iter().any(|ring| ring.len() > 12);
    let clip_all = || {
        for ring in outline {
            append(cr, ring, true);
        }
        cr.clip();
    };
    cr.set_line_join(LineJoin::Round);
    cr.set_line_cap(LineCap::Round);
    let tolerance = (fonts.output == crate::text::Output::Still).then_some(PDF_PATH_TOLERANCE);
    let style = f.view.contours;
    anyhow::ensure!(
        crate::view::ContourStyle::WIDTH.contains(&style.width),
        "等値線の太さが範囲外です"
    );
    let stroke = stroke::Stroke::new(style, unit);
    let text: Vec<_> = if style.labels {
        scale.lines.iter().copied().map(number).collect()
    } else {
        Vec::new()
    };
    let widths: Vec<_> = text
        .iter()
        .map(|s| fonts.width(cr, s, 13.5 * unit))
        .collect();
    let mut places = vec![Vec::new(); text.len()];
    let mut screen = if fonts.output == crate::text::Output::Screen {
        stroke::Lines::new(cr, g.rect, stroke)
    } else {
        None
    };
    grids(g, f, id, |grid| {
        // 投影とラベル位置の候補は折れ線ごとに独立。重ねる順序は変えない。
        let lines = contour::isolines(&grid.data, grid.x.len(), &scale.lines, scale.cyclic);
        let projected: Vec<_> = lines
            .into_par_iter()
            .map(|(level, line)| {
                let k = scale.lines.partition_point(|&v| v < level);
                let points = line.into_iter().map(|p| grid.world(p)).collect();
                let paths = project(g, f, points, false);
                let mut picks = vec![];
                if style.labels {
                    for path in &paths {
                        candidates(g, path, widths[k], unit, &mut picks);
                    }
                }
                (level, k, paths, picks)
            })
            .collect();
        // 少数の線なら、全線が同じ図枠を使う方が PDF の圧縮が効く。
        let clip_each = curved_pdf && projected.len() >= 128;
        cr.save()?;
        if !clip_each {
            clip_all();
        }
        for (level, k, paths, picks) in projected {
            if style.labels {
                places[k].extend(picks);
            }
            if let Some(ref mut strokes) = screen {
                strokes.add(&paths, level);
                continue;
            }
            let width = stroke.width(level);
            if clip_each {
                // 端と角は丸い。線幅と縁に加え、座標の丸めと描画に2 ptの余裕をとる。
                cr.save()?;
                clip_stroke(cr, outline, &paths, width * 0.5 + stroke.halo + 2.);
            }
            for path in paths {
                if path.len() < 2 {
                    continue;
                }
                let closed = path.len() > 2 && path.first() == path.last();
                append_projected(cr, &path, closed, tolerance);
            }
            if level < 0. {
                cr.set_dash(&stroke.dash, 0.)
            } else {
                cr.set_dash(&[], 0.)
            }
            rgb(cr, stroke.outline);
            cr.set_line_width(width + 2. * stroke.halo);
            cr.stroke_preserve()?;
            rgb(cr, stroke.ink);
            cr.set_line_width(width);
            cr.stroke()?;
            if clip_each {
                cr.restore()?;
            }
        }
        cr.restore()?;
        Ok(())
    })?;
    clip_all();
    if let Some(strokes) = screen {
        strokes.paint(cr)?;
    }
    // まず全階級に1か所ずつ。余裕のある地図でのみ同じ値を繰り返す。
    let mut used: Vec<(usize, Placement)> = Vec::new();
    let max = ((g.rect[2] * g.rect[3]) / (28000. * unit * unit)).round() as usize;
    for candidates in &mut places {
        candidates.sort_by(|a, b| b.score.total_cmp(&a.score))
    }
    for pass in 0..3 {
        for (k, placements) in places.iter().enumerate() {
            if pass > 0 && used.len() >= max {
                break;
            }
            let accepted = placements.iter().find(|p| {
                used.iter().all(|(i, prev)| {
                    let gap = if *i == k { 240. * unit } else { 14. * unit };
                    p.separated(prev, gap)
                })
            });
            if let Some(&p) = accepted {
                label(cr, fonts, p, &text[k], unit, stroke)?;
                used.push((k, p));
            }
        }
    }
    cr.restore()?;
    Ok(used
        .into_iter()
        .map(|(_, p)| {
            let [x, y] = p.at;
            let [w, h] = p.half;
            [x - w, y - h, 2. * w, 2. * h]
        })
        .collect())
}

#[cfg(test)]
#[test]
fn zoom_wrap_preserves_the_endpoints_of_each_visible_cell() {
    let lon = Dimension {
        axis: Axis::Lon,
        values: vec![0., 90., 180., 270.],
        cyclic: true,
        ..Default::default()
    };
    let view = AxisScale {
        lo: 350.,
        hi: 370.,
        log: false,
    };
    assert_eq!(runs(&lon, view), [vec![(270., 3), (360., 0), (450., 1)]]);
    let mesh = visible(Axis::Lon, view, bounds(&lon).into_iter());
    assert_eq!(mesh.len(), 1);
    assert_eq!(mesh[0], 0..1);
}

#[cfg(test)]
#[test]
fn pdf_clip_keeps_both_sides_of_the_map_edge_and_the_polar_hole() -> Result<()> {
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 120, 120)?;
    let circle = |radius: f64| {
        (0..360)
            .map(|i| {
                let (s, c) = (i as f64).to_radians().sin_cos();
                [60. + radius * c, 60. + radius * s]
            })
            .collect::<Vec<_>>()
    };
    let rings = [circle(50.), circle(20.)];
    let full = Context::new(&surface)?;
    full.set_fill_rule(FillRule::EvenOdd);
    for ring in &rings {
        append(&full, ring, true);
    }
    for (left, top) in [(50, 50), (32, 47), (68, 72), (94, 64), (4, 32), (65, 18)] {
        let local = Context::new(&surface)?;
        local.set_fill_rule(FillRule::EvenOdd);
        for ring in &rings {
            append_clip(
                &local,
                ring,
                [
                    left as f64,
                    top as f64,
                    (left + 20) as f64,
                    (top + 20) as f64,
                ],
            );
        }
        assert!(local.copy_path()?.iter().count() < 140);
        for y in top..top + 20 {
            for x in left..left + 20 {
                let (x, y) = (x as f64 + 0.5, y as f64 + 0.5);
                assert_eq!(local.in_fill(x, y)?, full.in_fill(x, y)?, "{x}, {y}");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn pdf_contours_keep_text_and_report_label_bounds() -> Result<()> {
    use crate::{
        color,
        view::{Layer, View},
    };
    let dim = |axis| Dimension {
        axis,
        values: vec![0., 10.],
        ..Default::default()
    };
    let frame = Frame {
        view: View {
            region: [0., 10., 0., 10.],
            ..Default::default()
        },
        dims: [dim(Axis::Lon), dim(Axis::Lat)],
        layers: vec![Layer {
            values: vec![-2., 2., -2., 2.].into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let g = Geometry::new(&frame, [0., 0., 320., 320.])?;
    let levels = color::scale(
        &Default::default(),
        true,
        -2.,
        2.,
        None,
        Some([-1., 1., 1.]),
    )?;
    let pdf = cairo::PdfSurface::for_stream(320., 320., Vec::<u8>::new())?;
    let cr = Context::new(&pdf)?;
    fill(&cr, &g, &frame, &levels, color::MISSING, true)?;
    let labels = lines(
        &cr,
        &g,
        &frame,
        0,
        &levels,
        super::Pen::new(&Fonts::new()?, 1., false),
        &g.outline(),
    )?;
    for expected in [80., 160., 240.] {
        assert!(
            labels
                .iter()
                .any(|&[x, _, w, _]| x < expected && expected < x + w)
        );
    }
    cr.show_page()?;
    let bytes = pdf
        .finish_output_stream()
        .unwrap()
        .downcast::<Vec<u8>>()
        .unwrap();
    let objects = String::from_utf8_lossy(&bytes);
    assert!(objects.contains("/ToUnicode"));
    assert!(!objects.contains("/Subtype /Image"));
    Ok(())
}
