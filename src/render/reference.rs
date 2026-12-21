//! 断面を操作している間だけ、動かした座標を示す。
use super::{
    Pen,
    geometry::{Geometry, Point},
    labels, rgb, rgba,
};
use crate::{
    model::Meta,
    view::{Axis, Frame},
};
use anyhow::Result;
use cairo::Context;

struct Mark {
    start: Point,
    end: Point,
    text: String,
}

fn mark(g: &Geometry, frame: &Frame, m: &Meta) -> Option<Mark> {
    let v = &frame.view;
    let axis = v.ref_axis?;
    let dim = v.axes.iter().position(|&a| a == axis)?;
    let (i, value) = match axis {
        Axis::Time => (v.t, m.times.get(v.t)?.seconds(m.calendar) as f64),
        Axis::Z => (v.z, *m.levels.get(v.z)?),
        _ => return None,
    };
    // 軸目盛と同じ写像で、実際の時間間隔、時間反転、対数気圧を反映する。
    let r = g.scales[dim].ratio(value);
    if !(0. ..=1.).contains(&r) {
        return None;
    }
    let [x, y, w, h] = g.rect;
    let [start, end] = if dim == 0 {
        [[x + r * w, y], [x + r * w, y + h]]
    } else {
        [[x, y + (1. - r) * h], [x + w, y + (1. - r) * h]]
    };
    Some(Mark {
        start,
        end,
        text: labels::coordinate(m, axis, i, v.op),
    })
}

pub(super) fn draw(
    cr: &Context,
    g: &Geometry,
    frame: &Frame,
    m: &Meta,
    Pen {
        fonts, u, theme, ..
    }: Pen<'_>,
) -> Result<()> {
    let Some(Mark {
        start: [x0, y0],
        end: [x1, y1],
        text,
    }) = mark(g, frame, m)
    else {
        return Ok(());
    };
    let [x, y, w, h] = g.rect;
    cr.save()?;
    cr.new_path();
    cr.move_to(x0, y0);
    cr.line_to(x1, y1);
    rgba(cr, theme.canvas, 0.85);
    cr.set_line_width(2.7 * u);
    cr.stroke_preserve()?;
    rgb(cr, theme.accent);
    cr.set_line_width(1.25 * u);
    cr.stroke()?;

    // 軸目盛は隠さず、選択した列・行のすぐ脇に置く。端では反対側に回す。
    let tabular = fonts.tabular();
    let fonts = if frame
        .view
        .ref_axis
        .is_some_and(|a| labels::moving_digits(fonts, m, a))
    {
        &tabular
    } else {
        fonts
    };
    let size = 13.5 * u;
    let width = fonts.width(cr, &text, size) + 12. * u;
    let height = 22. * u;
    let gap = 4. * u;
    let (left, top) = if x0 == x1 {
        let left = if x0 + gap + width <= x + w {
            x0 + gap
        } else {
            (x0 - gap - width).max(x)
        };
        (left, y + gap)
    } else {
        let top = if y0 - height - gap >= y {
            y0 - height - gap
        } else {
            (y0 + gap).min(y + h - height)
        };
        (x + w - gap - width, top)
    };
    cr.rectangle(left, top, width, height);
    cr.fill()?;
    rgb(cr, theme.canvas);
    fonts.draw(
        cr,
        left + width * 0.5,
        top + height * 0.5 + 0.35 * size,
        &text,
        size,
        0.5,
    )?;
    cr.restore()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        time::Stamp,
        view::{Dimension, View},
    };

    #[test]
    fn only_the_selected_section_axis_is_marked() -> Result<()> {
        use Axis::{Time, Z};
        let m = Meta {
            levels: vec![1000., 500., 100.],
            z_unit: "hPa".into(),
            times: [0, 6, 24]
                .map(|hours| {
                    Stamp::default()
                        .add_seconds(hours * 3600, Default::default())
                        .unwrap()
                })
                .to_vec()
                .into(),
            ..Meta::default()
        };
        for axes in [[Time, Z], [Z, Time]] {
            let mut f = Frame {
                view: View {
                    axes,
                    t: 1,
                    z: 1,
                    log_z: true,
                    ..Default::default()
                },
                dims: axes.map(|axis| Dimension {
                    axis,
                    values: axis.coords(&m),
                    ..Default::default()
                }),
                ..Default::default()
            };
            for reverse in [false, true] {
                f.view.reverse_time = reverse;
                let g = Geometry::new(&f, [10., 20., 800., 400.])?;
                f.view.ref_axis = None;
                assert!(mark(&g, &f, &m).is_none());
                let t = if reverse { 0.75 } else { 0.25 };
                for (a, r, text) in [
                    (Time, t, "1970-01-01 06:00 UTC"),
                    (Z, 2_f64.log10(), "500 hPa"),
                ] {
                    f.view.ref_axis = Some(a);
                    let line = mark(&g, &f, &m).unwrap();
                    assert_eq!(line.text, text);
                    if axes[0] == a {
                        assert!((line.start[0] - (10. + 800. * r)).abs() < 1e-6);
                        assert_eq!(line.end[0], line.start[0]);
                    } else {
                        assert!((line.start[1] - (420. - 400. * r)).abs() < 1e-6);
                        assert_eq!(line.end[1], line.start[1]);
                    }
                }
            }
        }
        Ok(())
    }
}
