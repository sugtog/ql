//! 実時刻に沿う折れ線。照会と出力に同じ座標変換を使う。
use super::{
    Layout, Pen,
    geometry::{AxisScale, Geometry, Point, Rect, time_gap},
    labels, names, reference, rgb,
};
use crate::{
    color::{Kind, classify},
    model::Meta,
    view::{Axis, Frame},
};
use anyhow::Result;
use cairo::{Context, LineCap, LineJoin};

/// 照会した格子点を、折れ線の実標本へ投影する。
///
/// 時系列では値が欠測の時刻を補間せず、`None` を返す。画面の読み取り
/// 表示と同じ添字・同じ値を使うため、カーソルの点だけが線の近くへずれない。
pub(crate) fn sample_point(frame: &Frame, g: &Geometry, [i, j]: [usize; 2]) -> Option<Point> {
    let time = *frame.dims[0].values.get(i)?;
    let value = crate::series::ordinate(frame, i, j)?;
    g.project_sample(frame, [time, value])
}

fn limits(frame: &Frame) -> Option<AxisScale> {
    let lo = frame
        .layers
        .iter()
        .map(|l| l.min)
        .fold(f64::INFINITY, f64::min);
    let hi = frame
        .layers
        .iter()
        .map(|l| l.max)
        .fold(f64::NEG_INFINITY, f64::max);
    if !lo.is_finite() || !hi.is_finite() {
        return None;
    }
    let pad = if hi > lo {
        (hi - lo) * 0.07
    } else if hi == 0. {
        1.
    } else {
        hi.abs() * 0.05
    };
    Some(AxisScale {
        lo: lo - pad,
        hi: hi + pad,
        log: false,
    })
}

/// 細かな変動でも、丸めた隣の目盛と同じ文字列にしない。
fn ticks(scale: AxisScale, height: f64) -> Vec<(f64, String)> {
    let values = labels::ticks(scale.lo, scale.hi, height.min(420.), 50., false);
    let mut ticks: Vec<_> = values.into_iter().map(|x| (x, labels::number(x))).collect();
    if ticks.windows(2).any(|p| p[0].1 == p[1].1) {
        for (x, label) in &mut ticks {
            *label = format!("{x:.8e}");
        }
    }
    ticks
}

fn trace(cr: &Context, pen: Pen<'_>, g: &Geometry, frame: &Frame, fields: &[Meta]) -> Result<()> {
    let [x, y, w, h] = g.rect;
    let dim = &frame.dims[0];
    let t = &dim.values;
    let step = g.time_step;
    let [sx, sy] = g.scales;
    let mut legend = x;
    let u = pen.u;
    for (n, layer) in frame.layers.iter().enumerate() {
        let m = &fields[layer.var];
        let ink = if n == 0 {
            pen.theme.accent
        } else if pen.dark {
            [255, 183, 108]
        } else {
            [183, 82, 12]
        };
        rgb(cr, ink);
        cr.set_line_width(1.9 * u);
        cr.set_line_join(LineJoin::Round);
        cr.set_line_cap(LineCap::Round);
        if n == 1 {
            cr.set_dash(&[6. * u, 4. * u], 0.);
        }
        let v = &layer.values;
        let direction = !frame.view.analysis.derived() && classify(m) == Kind::Direction;
        let wraps = 180. * frame.view.transform.factor.abs();
        // 欠測期間や風向の折り返しに線を引かない。孤立した観測点は丸で示す。
        let linked = |i: usize| {
            i > 0
                && i < v.len()
                && v[i - 1].is_finite()
                && v[i].is_finite()
                && !time_gap(dim, i, step)
                && (!direction || f64::from((v[i] - v[i - 1]).abs()) <= wraps)
        };
        let point = |i: usize| {
            [
                x + w * sx.ratio(t[i]),
                y + h * (1. - sy.ratio(f64::from(v[i]))),
            ]
        };
        cr.save()?;
        cr.rectangle(x, y, w, h);
        cr.clip();
        let start = t
            .partition_point(|&z| z < sx.lo.min(sx.hi))
            .saturating_sub(1);
        let end = (t.partition_point(|&z| z <= sx.lo.max(sx.hi)) + 1).min(v.len());
        for i in start..end {
            if v[i].is_finite() {
                let [px, py] = point(i);
                if i > start && linked(i) {
                    cr.line_to(px, py);
                } else {
                    cr.move_to(px, py);
                }
            }
        }
        cr.stroke()?;
        cr.restore()?;
        for i in start..end {
            if v[i].is_finite() && (end - start <= 16 || !linked(i) && !linked(i + 1)) {
                let [px, py] = point(i);
                if (x..=x + w).contains(&px) {
                    cr.new_sub_path();
                    cr.arc(px, py, 2.7 * u, 0., std::f64::consts::TAU);
                }
            }
        }
        cr.fill()?;
        if frame.view.wind.is_some() {
            let line_y = y + h + 50. * u;
            cr.move_to(legend, line_y);
            cr.line_to(legend + 26. * u, line_y);
            cr.stroke()?;
            cr.set_dash(&[], 0.);
            legend += 33. * u;
            if n == 0 {
                rgb(cr, pen.theme.accent_text);
            }
            let mut legend_name = names::Label::default();
            legend_name.field(m, names::compact);
            let names::Label { text, italic } = legend_name;
            let size = 14. * u;
            let width = pen.fonts.width_mixed(cr, &text, size, &italic);
            let size = size * ((0.5 * w - 105. * u) / width.max(1.)).clamp(0.6, 1.);
            pen.fonts
                .draw_mixed(cr, [legend, line_y + 0.34 * size], &text, size, &italic)?;
            legend += pen.fonts.width_mixed(cr, &text, size, &italic) + 20. * u;
        }
    }
    Ok(())
}

pub(super) fn draw(
    cr: &Context,
    pen: Pen<'_>,
    frame: &Frame,
    fields: &[Meta],
    mut rect: Rect,
) -> Result<Layout> {
    let Pen {
        fonts, theme, u, ..
    } = pen;
    let m = &fields[frame.view.var];
    let scale = limits(frame);
    let ticks = scale.map(|s| ticks(s, rect[3] / u)).unwrap_or_default();
    for (_, text) in &ticks {
        let extra = (fonts.width(cr, text, 14. * u) + 25. * u - rect[0]).max(0.);
        rect[0] += extra;
        rect[2] -= extra;
    }
    let mut g = Geometry::new(frame, rect)?;
    let [x, y, w, h] = rect;
    if let Some(scale) = scale {
        g.scales[1] = scale;
    }
    labels::axes_styled(cr, pen, frame, m, &g, &ticks)?;
    cr.save()?;
    if scale.is_some() {
        trace(cr, pen, &g, frame, fields)?;
    } else {
        rgb(cr, theme.text);
        fonts.draw(cr, x + 0.5 * w, y + 0.5 * h, "No data", 18. * u, 0.5)?;
    }
    cr.restore()?;
    rgb(cr, theme.axis);
    cr.set_line_width(0.85 * u);
    cr.move_to(x, y + h);
    cr.line_to(x + w, y + h);
    cr.stroke()?;
    if frame.view.ref_axis == Some(Axis::Time) {
        reference::draw(cr, &g, frame, m, pen)?;
    }
    let (level, time) = labels::heading_styled(cr, pen, frame, fields, &g)?;
    Ok(Layout {
        geometry: g,
        level,
        time,
        bar: [0.; 4],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::{Axis, Dimension, Frame, Layer, View};
    use std::sync::Arc;

    #[test]
    fn sample_point_uses_the_actual_time_sample_and_skips_gaps() {
        let frame = Frame {
            view: View {
                axes: [Axis::Time, Axis::Z],
                series: true,
                ..Default::default()
            },
            dims: [
                Dimension {
                    axis: Axis::Time,
                    values: vec![0., 1., 2.],
                    ..Default::default()
                },
                Dimension {
                    axis: Axis::Z,
                    values: vec![0., 1.],
                    ..Default::default()
                },
            ],
            layers: vec![Layer {
                var: 0,
                values: Arc::new(vec![1., f32::NAN, 3.]),
                min: 1.,
                max: 3.,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut geometry = Geometry::new(&frame, [10., 20., 100., 40.]).unwrap();
        geometry.scales[1] = AxisScale {
            lo: 0.,
            hi: 4.,
            log: false,
        };
        assert_eq!(sample_point(&frame, &geometry, [0, 0]), Some([10., 50.]));
        assert_eq!(sample_point(&frame, &geometry, [1, 0]), None);
        assert_eq!(sample_point(&frame, &geometry, [2, 0]), Some([110., 30.]));
    }
}
