//! 風ベクトル。表示の間引きは座標だけで決め、時刻や欠測で位置を動かさない。
use super::{
    Pen, Target,
    geometry::{Geometry, Point, Rect},
    labels::number,
    path, rgb, rgba,
};
use crate::{
    catalog::{self, VerticalComponent},
    model::Meta,
    projection::{Map, Projection},
    view::{Frame, Mode},
};
use anyhow::{Context as _, Result, ensure};
use cairo::{Context, FillRule, LineJoin};
use serde::{Deserialize, Serialize};
use std::{f64::consts::TAU, ops::RangeInclusive};

mod fast;
#[cfg(test)]
mod tests;

const KEY_WIDTH: f64 = 125.;
const SECTION_KEY: f64 = 156.;
pub(super) fn key_width(v: &crate::view::View) -> f64 {
    if v.vertical_section() {
        SECTION_KEY
    } else {
        KEY_WIDTH
    }
}
const HALO_RADIUS: f64 = 0.825;
const HALO_ALPHA: f64 = 0.88;

/// 間隔は論理画素、倍率は全時刻に共通の自動縮尺に対する値。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Vectors {
    pub spacing: f64,
    pub length: f64,
    pub color: Option<[u8; 3]>,
}

impl Default for Vectors {
    fn default() -> Self {
        Self {
            spacing: 25.,
            length: 1.5,
            color: None,
        }
    }
}

impl Vectors {
    pub const SPACING: RangeInclusive<f64> = 8. ..=256.;
    pub const VERTICAL: RangeInclusive<f64> = 0.01..=100.;
    pub const LENGTH: RangeInclusive<f64> = 0.1..=8.;
}

pub const COLORS: &[(&str, [u8; 3])] = &[
    ("black", [0, 0, 0]),
    ("white", [255, 255, 255]),
    ("blue", [29, 88, 173]),
    ("red", [201, 48, 44]),
    ("green", [22, 133, 72]),
    ("orange", [238, 120, 21]),
    ("yellow", [255, 212, 46]),
    ("purple", [125, 66, 184]),
    ("gray", [128, 128, 128]),
    ("cyan", [0, 222, 246]),
    ("magenta", [211, 36, 150]),
    ("navy", [14, 35, 89]),
    ("teal", [8, 129, 133]),
];

#[derive(Clone, Copy)]
struct Scale {
    per_speed: f64,
    reference: f64,
}

fn component_scale(max: f64, rms: f64, style: Vectors, unit: f64) -> Scale {
    // 水平風と同じく、代表値を約21 px、最大値を間隔の92%以内にする。
    // 水平成分と鉛直成分は単位が異なることがあるため、縮尺は個別に決める。
    let max = if max > 0. { max } else { 1. };
    let rms = if rms > 0. { rms } else { max };
    let px = (21. / rms).min(0.92 * style.spacing / max) * style.length;
    let target = 24. / px;
    let step = 10_f64.powf(target.log10().floor());
    let reference = [1., 2., 2.5, 5., 10.]
        .into_iter()
        .map(|n| n * step)
        .min_by(|a, b| (a - target).abs().total_cmp(&(b - target).abs()))
        .unwrap();
    Scale {
        per_speed: px * unit,
        reference,
    }
}

fn component_stats(values: &[f32]) -> (f64, f64) {
    let mut max = 0_f64;
    let mut sum = 0_f64;
    let mut count = 0_u64;
    for &value in values {
        let value = f64::from(value).abs();
        if value.is_finite() {
            max = max.max(value);
            sum += value * value;
            count += 1;
        }
    }
    (max, (sum / count.max(1) as f64).sqrt())
}
impl Scale {
    fn new(frame: &Frame, unit: f64) -> Self {
        component_scale(frame.wind_max, frame.wind_rms, frame.view.vectors, unit)
    }
}

pub(super) fn no_pairs(f: &Frame) -> bool {
    let Some([u, v]) = f.view.wind else {
        return true;
    };
    !f.layer(u)
        .values
        .iter()
        .zip(f.layer(v).values.iter())
        .any(|(a, b)| a.is_finite() && b.is_finite())
}

fn distance2([x, y]: Point, [a, b]: Point) -> f64 {
    (x - a).powi(2) + (y - b).powi(2)
}

#[derive(Clone, Copy)]
struct Site {
    at: Point,
    index: usize,
}

fn nearest(axis: &[f64], x: f64, lon: bool) -> usize {
    let x = if lon {
        axis[0] + (x - axis[0]).rem_euclid(360.)
    } else {
        x
    };
    let i = axis.partition_point(|&a| a < x);
    if i == 0 {
        0
    } else if i == axis.len() {
        if lon && axis[0] + 360. - x < x - axis[i - 1] {
            0
        } else {
            i - 1
        }
    } else if x - axis[i - 1] <= axis[i] - x {
        i - 1
    } else {
        i
    }
}

pub(crate) fn sample_indices(map: &Map, frame: &Frame, unit: f64) -> Vec<u32> {
    sites(map, frame, unit)
        .into_iter()
        .map(|s| s.index as u32)
        .collect()
}

fn sites(map: &Map, frame: &Frame, unit: f64) -> Vec<Site> {
    let [x, y, w, h] = map.rect;
    let spacing = frame.view.vectors.spacing * unit;
    // 各辺を奇数に分けて地図の中心を選ぶ。全球図なら赤道が候補から外れない。
    let [cols, rows] = [w, h].map(|s| 2 * (s / (2. * spacing)).ceil() as usize - 1);
    let dx = w / cols as f64;
    let dy = h / rows as f64;
    let lon = &frame.dims[0].values;
    let lat = &frame.dims[1].values;
    let n = cols * rows;
    let mut bins: Vec<Option<Site>> = vec![None; n];
    let center =
        |col: usize, row: usize| [x + (col as f64 + 0.5) * dx, y + (row as f64 + 0.5) * dy];
    let mut offer = |i: usize, j: usize| {
        if lat[j].abs() >= 89.999999 {
            return;
        }
        let Some(at) = map.forward(lon[i], lat[j]) else {
            return;
        };
        let col = (((at[0] - x) / dx) as usize).min(cols - 1);
        let row = (((at[1] - y) / dy) as usize).min(rows - 1);
        let pos = center(col, row);
        let candidate = &mut bins[row * cols + col];
        if candidate.is_none_or(|s| distance2(at, pos) < distance2(s.at, pos)) {
            *candidate = Some(Site {
                at,
                index: j * lon.len() + i,
            });
        }
    };
    // 粗い格子は全点を投影。密な格子では画面から逆投影して候補点を探す。
    if lon.len() * lat.len() <= n * 12 {
        for j in 0..lat.len() {
            for i in 0..lon.len() {
                offer(i, j)
            }
        }
    } else {
        for row in 0..rows {
            for col in 0..cols {
                let [px, py] = center(col, row);
                if let Some([a, b]) = map.inverse(px, py) {
                    offer(nearest(lon, a, true), nearest(lat, b, false))
                }
            }
        }
    }
    // 不等間隔格子で箱の境界を挟んで矢印が密集するのを防ぐ。
    spaced(bins, cols, spacing)
}

fn spaced(mut bins: Vec<Option<Site>>, cols: usize, spacing: f64) -> Vec<Site> {
    let min2 = (0.6 * spacing).powi(2);
    for k in 0..bins.len() {
        let Some(s) = bins[k] else { continue };
        let too_close = [1, cols - 1, cols, cols + 1]
            .into_iter()
            .any(|d| d > 0 && k >= d && bins[k - d].is_some_and(|a| distance2(a.at, s.at) < min2));
        if too_close {
            bins[k] = None
        }
    }
    bins.into_iter().flatten().collect()
}

fn section_sites(g: &Geometry, frame: &Frame, unit: f64) -> Vec<Site> {
    let [x, y, w, h] = g.rect;
    let spacing = frame.view.vectors.spacing * unit;
    let count = |extent: f64| {
        (2 * (extent / (2. * spacing)).ceil() as usize)
            .saturating_sub(1)
            .max(1)
    };
    let [cols, rows] = [count(w), count(h)];
    let [dx, dy] = [w / cols as f64, h / rows as f64];
    let n = cols * rows;
    let center =
        |col: usize, row: usize| [x + (col as f64 + 0.5) * dx, y + (row as f64 + 0.5) * dy];
    let mut bins: Vec<Option<Site>> = vec![None; n];
    let mut offer = |i: usize, j: usize| {
        let Some(at) = g.project_sample(frame, [frame.dims[0].values[i], frame.dims[1].values[j]])
        else {
            return;
        };
        if !crate::render::geometry::inside(g.rect, at) {
            return;
        }
        let col = (((at[0] - x) / dx) as usize).min(cols - 1);
        let row = (((at[1] - y) / dy) as usize).min(rows - 1);
        let pos = center(col, row);
        let candidate = &mut bins[row * cols + col];
        if candidate.is_none_or(|s| distance2(at, pos) < distance2(s.at, pos)) {
            *candidate = Some(Site {
                at,
                index: j * frame.nx() + i,
            });
        }
    };
    // 断面の格子は地図より小さいことが多いので全点から画面箱を選ぶ。
    for j in 0..frame.ny() {
        for i in 0..frame.nx() {
            offer(i, j)
        }
    }
    spaced(bins, cols, spacing)
}

// 各成分を画面の軸順 (x, y) に並べ、正の物理量が向く先を符号で持つ。
fn screen_order<T>(mut values: [T; 2], frame: &Frame) -> [T; 2] {
    if frame.view.axes[0] == crate::view::Axis::Z {
        values.swap(0, 1)
    }
    values
}

fn axis_sign(g: &Geometry, axis: usize) -> f64 {
    let direction = (g.scales[axis].hi - g.scales[axis].lo).signum();
    if direction == 0. { 1. } else { direction }
}

fn section_scales(g: &Geometry, f: &Frame, vertical: &Meta, mut scales: [Scale; 2]) -> [Scale; 2] {
    // ω は下降が正、w は上昇が正。座標値と画面の上下も区別する。
    let down = catalog::vertical_component(vertical) == Some(VerticalComponent::Omega);
    if down != vertical.z_down {
        scales[1].per_speed *= -1.;
    }
    let mut xy = screen_order(scales, f);
    xy[0].per_speed *= axis_sign(g, 0);
    xy[1].per_speed *= -axis_sign(g, 1);
    xy
}

fn vertical_legend(
    cr: &Context,
    pen: Pen<'_>,
    g: &Geometry,
    fields: &[Meta],
    frame: &Frame,
    pair: [usize; 2],
    scales: [Scale; 2],
) -> Result<()> {
    let Pen {
        fonts, theme, u, ..
    } = pen;
    let [horizontal, vertical] = pair;
    let v = &frame.view;
    let names = screen_order(
        [
            if crate::color::classify(&fields[horizontal]) == crate::color::Kind::U {
                "u"
            } else {
                "v"
            },
            if catalog::vertical_component(&fields[vertical]) == Some(VerticalComponent::Omega) {
                "ω"
            } else {
                "w"
            },
        ],
        frame,
    );
    let components = screen_order(pair, frame);
    let texts = [0, 1].map(|i| {
        format!(
            "{}  {} {}",
            names[i],
            number(scales[i].reference),
            crate::units::unit(&fields[components[i]], v, components[i])
        )
    });
    // 凡例の長さと向きは本体と同じ換算式から求める。下向きに ω の正値を取る。
    let [a, b] = scales.map(|s| s.reference * s.per_speed);
    let [x, y, w, h] = g.rect;
    let cx = if matches!(v.mode, Mode::Fill | Mode::Mesh) {
        cr.clip_extents()?.2 - (SECTION_KEY * 0.5 + 10.) * u
    } else {
        x + w * 0.5
    };
    let cy = y
        + h
        + if v.axes[0] == crate::view::Axis::Z {
            87.
        } else {
            57.
        } * u;
    let spans = names.map(|name| 0..name.len());
    let [wx, wy] =
        [0, 1].map(|i| fonts.width_mixed(cr, &texts[i], 14. * u, std::slice::from_ref(&spans[i])));
    // 縦矢印のラベルは軸を中心に置く。横矢印の反対側に半ラベル分を確保する。
    let gap = 9. * u;
    let fit = ((SECTION_KEY * u - a.abs() - gap) / (wx + wy * 0.5))
        .min(SECTION_KEY * u / wy)
        .min(1.);
    let size = 14. * u * fit;
    let width = (a.abs() + gap + (wx + wy * 0.5) * fit).max(wy * fit);
    let dx = a + a.signum() * (gap + wx * fit * 0.5);
    let dy = b + b.signum() * (5. * u + size * 0.5);
    // 矢の根元をそろえ、上向き・下向きともに先端の外に文字を置く。
    let ox = cx - a.signum() * (width - wy * fit) * 0.5;
    let oy = cy - dy * 0.5;
    arrow(cr, [ox + a * 0.5, oy], [a, 0.], u);
    arrow(cr, [ox, oy + b * 0.5], [0., b], u);
    let color = v.vectors.color;
    paint_arrows(
        cr,
        u,
        color.unwrap_or(theme.text),
        color.map_or(theme.canvas, super::outline_color),
    )?;
    rgb(cr, theme.text);
    let centers = [[ox + dx, oy], [ox, oy + dy]];
    for (i, [tx, ty]) in centers.into_iter().enumerate() {
        fonts.draw_mixed(
            cr,
            [tx - [wx, wy][i] * fit * 0.5, ty + size * 0.35],
            &texts[i],
            size,
            std::slice::from_ref(&spans[i]),
        )?;
    }
    Ok(())
}

fn vector(map: &Map, [lon, lat]: Point, east: f64, north: f64, per_speed: f64) -> Option<Point> {
    let speed = east.hypot(north);
    if !speed.is_finite() {
        return None;
    }
    if speed == 0. {
        return Some([0.; 2]);
    }
    let unit = map.direction(lon, lat, east, north)?;
    Some(unit.map(|x| x * speed * per_speed))
}

// 入力格子点に矢印の中心を置く。矢先を含めた全長が風速に比例する。
fn arrow(cr: &Context, [x, y]: Point, [a, b]: Point, u: f64) {
    if a == 0. && b == 0. {
        cr.new_sub_path();
        cr.arc(x, y, 2. * u, 0., TAU);
        cr.close_path();
        cr.new_sub_path();
        cr.arc_negative(x, y, 0.9 * u, TAU, 0.);
        cr.close_path();
        return;
    }
    path(cr, &polygon([x, y], [a, b], u), true)
}

type Arrow = (Point, Point);

fn polygon([x, y]: Point, [a, b]: Point, u: f64) -> [Point; 7] {
    let len = a.hypot(b);
    let size = (len / 10.).min(u);
    let point = |r: f64, s: f64| [x + (a * r - b * s) / len, y + (b * r + a * s) / len];
    let tip = len / 2.;
    let base = tip - 5.3 * size;
    let stem = 0.71 * size;
    let wide = 2.52 * size;
    [
        point(-tip, stem),
        point(base, stem),
        point(base - 0.65 * size, wide),
        point(tip, 0.),
        point(base - 0.65 * size, -wide),
        point(base, -stem),
        point(-tip, -stem),
    ]
}

fn paint_arrows(cr: &Context, u: f64, ink: [u8; 3], halo: [u8; 3]) -> Result<()> {
    cr.set_line_join(LineJoin::Round);
    cr.set_line_width(2. * HALO_RADIUS * u);
    rgba(cr, halo, HALO_ALPHA);
    cr.stroke_preserve()?;
    rgb(cr, ink);
    cr.fill()?;
    Ok(())
}

fn paint_vertical(
    target: &mut Target<'_>,
    g: &Geometry,
    frame: &Frame,
    fields: &[Meta],
    pen: Pen<'_>,
    labels: &[Rect],
) -> Result<()> {
    let Pen { u, theme, .. } = pen;
    let Some(pair @ [horizontal, vertical]) = frame.view.wind else {
        return Ok(());
    };
    ensure!(
        frame.view.vertical_section(),
        "鉛直風には経度または緯度と鉛直軸の断面が必要です"
    );
    ensure!(
        frame.view.wind_pair(&fields[horizontal], &fields[vertical]),
        "鉛直風には水平風と w または omega の組が必要です"
    );
    let style = frame.view.vectors;
    ensure!(
        Vectors::SPACING.contains(&style.spacing)
            && Vectors::LENGTH.contains(&style.length)
            && Vectors::VERTICAL.contains(&frame.view.vertical_factor),
        "ベクトルの間隔または倍率が範囲外です"
    );
    let raw = [0, 1].map(|i| {
        let (max, rms) = if frame.vertical_max[i] > 0. {
            (frame.vertical_max[i], frame.vertical_rms[i])
        } else {
            component_stats(&frame.layer(pair[i]).values)
        };
        let mut local = style;
        if i == 1 {
            local.length *= frame.view.vertical_factor;
        }
        // 局所的な強い上昇流だけで、残りの矢印が水平になるのを避ける。
        component_scale(max.min(4. * rms), rms, local, u)
    });
    let scales = section_scales(g, frame, &fields[vertical], raw);
    let [x, y] = screen_order(pair.map(|i| &frame.layer(i).values), frame);
    let ink = style.color.unwrap_or(theme.text);
    let halo = style.color.map_or(theme.canvas, super::outline_color);
    let mut arrows = Vec::new();
    for Site { at, index } in section_sites(g, frame, u) {
        let delta = [
            f64::from(x[index]) * scales[0].per_speed,
            f64::from(y[index]) * scales[1].per_speed,
        ];
        if delta.iter().all(|v| v.is_finite()) {
            // 等値線の数値を覆う矢印や、枠で切れる矢印は省く。
            let [dx, dy] = delta.map(|v| v.abs() * 0.5 + 2.6 * u);
            if labels.iter().any(|&[x, y, w, h]| {
                at[0] + dx >= x && at[0] - dx <= x + w && at[1] + dy >= y && at[1] - dy <= y + h
            }) {
                continue;
            }
            if [-dx, dx].into_iter().all(|a| {
                [-dy, dy]
                    .into_iter()
                    .all(|b| crate::render::geometry::inside(g.rect, [at[0] + a, at[1] + b]))
            }) {
                arrows.push((at, delta))
            }
        }
    }
    if let Target::Image(img) = target {
        fast::paint(img, &mut arrows, g.rect, u, ink, halo)?;
    }
    let cr = &target.context()?;
    if !arrows.is_empty() {
        cr.save()?;
        cr.new_path();
        cr.set_fill_rule(FillRule::EvenOdd);
        for ring in g.outline() {
            path(cr, &ring, true)
        }
        cr.clip();
        cr.set_fill_rule(FillRule::Winding);
        for (at, delta) in arrows {
            arrow(cr, at, delta, u);
        }
        paint_arrows(cr, u, ink, halo)?;
        cr.restore()?;
    }
    cr.save()?;
    vertical_legend(cr, pen, g, fields, frame, pair, scales)?;
    cr.restore()?;
    Ok(())
}

pub(super) fn paint(
    target: &mut Target<'_>,
    g: &Geometry,
    frame: &Frame,
    fields: &[Meta],
    pen: Pen<'_>,
    labels: &[Rect],
) -> Result<()> {
    if g.map.is_none() && frame.view.vertical_section() {
        paint_vertical(target, g, frame, fields, pen, labels)
    } else {
        paint_map(target, g, frame, fields, pen, labels)
    }
}

fn paint_map(
    target: &mut Target<'_>,
    g: &Geometry,
    frame: &Frame,
    fields: &[Meta],
    Pen {
        fonts, u, theme, ..
    }: Pen<'_>,
    labels: &[Rect],
) -> Result<()> {
    let Some([i, j]) = frame.view.wind else {
        return Ok(());
    };
    let map = g
        .map
        .as_ref()
        .context("水平風には経度・緯度の地図が必要です")?;
    let style = frame.view.vectors;
    ensure!(
        Vectors::SPACING.contains(&style.spacing) && Vectors::LENGTH.contains(&style.length),
        "ベクトルの間隔または倍率が範囲外です"
    );
    let scale = Scale::new(frame, u);
    let east = &frame.layer(i).values;
    let north = &frame.layer(j).values;
    let ink = style.color.unwrap_or(theme.text);
    let halo = style.color.map_or(theme.canvas, super::outline_color);
    let mut arrows = Vec::new();
    // SSH では選択した格子番号も一緒に送る。異なる CPU 間でも
    // 最近傍の丸めの違いで、矢印が別の格子点に移動することがない。
    let points = if let Some(d) = &frame.display {
        d.wind
            .iter()
            .map(|&idx| {
                let index = idx as usize;
                let at = map.forward(
                    frame.dims[0].values[index % frame.nx()],
                    frame.dims[1].values[index / frame.nx()],
                );
                Site {
                    index,
                    at: at.unwrap_or([f64::NAN; 2]),
                }
            })
            .collect()
    } else {
        sites(map, frame, u)
    };
    for (i, Site { at, index }) in points.into_iter().enumerate() {
        if !at[0].is_finite() {
            continue;
        }
        let k = if frame.display.is_some() { i } else { index };
        let lon = frame.dims[0].values[index % frame.nx()];
        let lat = frame.dims[1].values[index / frame.nx()];
        if let Some(delta) = vector(
            map,
            [lon, lat],
            east[k] as f64,
            north[k] as f64,
            scale.per_speed,
        ) {
            // 等値線の数値を覆う矢印や、枠で切れる矢印は省く。
            let [dx, dy] = delta.map(|v| v.abs() * 0.5 + 2.6 * u);
            if labels.iter().any(|&[x, y, w, h]| {
                at[0] + dx >= x && at[0] - dx <= x + w && at[1] + dy >= y && at[1] - dy <= y + h
            }) {
                continue;
            }
            if [-dx, dx].into_iter().all(|a| {
                [-dy, dy]
                    .into_iter()
                    .all(|b| map.inverse(at[0] + a, at[1] + b).is_some())
            }) {
                arrows.push((at, delta))
            }
        }
    }
    if map.projection == Projection::PlateCarree
        && let Target::Image(img) = target
    {
        fast::paint(img, &mut arrows, g.rect, u, ink, halo)?;
    }
    let cr = &target.context()?;
    if !arrows.is_empty() {
        cr.save()?;
        cr.new_path();
        cr.set_fill_rule(FillRule::EvenOdd);
        for ring in g.outline() {
            path(cr, &ring, true)
        }
        cr.clip();
        cr.set_fill_rule(FillRule::Winding);
        for (at, delta) in arrows {
            arrow(cr, at, delta, u);
        }
        paint_arrows(cr, u, ink, halo)?;
        cr.restore()?;
    }

    cr.save()?;
    cr.new_path();
    let [x, y, w, h] = g.rect;
    let [cx, cy] = if matches!(frame.view.mode, Mode::Fill | Mode::Mesh) {
        [
            cr.clip_extents()?.2 - (KEY_WIDTH * 0.5 + 8.) * u,
            y + h + 49.5 * u,
        ]
    } else {
        [x + w * 0.5, y + h + 36. * u]
    };
    let speed = number(scale.reference);
    let units = crate::units::unit(&fields[i], &frame.view, i);
    let text = format!("{speed} {units}");
    let length = scale.reference * scale.per_speed;
    let gap = 7. * u;
    let tw = fonts.width(cr, &text, 14. * u);
    let fit = ((KEY_WIDTH * u - length - gap) / tw).min(1.);
    let left = cx - (length + gap + tw * fit) * 0.5;
    arrow(cr, [left + 0.5 * length, cy], [length, 0.], u);
    paint_arrows(cr, u, ink, halo)?;
    rgb(cr, theme.text);
    fonts.draw(
        cr,
        left + length + gap,
        cy + 5. * u * fit,
        &text,
        14. * u * fit,
        0.,
    )?;
    cr.restore()?;
    Ok(())
}
