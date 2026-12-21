//! 領域のドラッグを図の軸に合わせて解釈する。時刻と層の表示範囲は集計期間から独立。
use crate::{
    commands,
    model::Meta,
    render::{
        geometry::{Geometry, Point, Rect},
        labels::{degree, number},
    },
    time::Stamp,
    view::{Axis, View},
};
use anyhow::{Context, Result, ensure};

/// 戻り値は横軸の下限・上限、縦軸の下限・上限。軸交換しても座標の意味を保つ。
pub(super) fn select(g: &Geometry, v: &View, a: Point, b: Point, min_px: f64) -> Option<Rect> {
    let [x, y, w, h] = g.rect;
    let left = a[0].min(b[0]).max(x);
    let right = a[0].max(b[0]).min(x + w);
    let top = a[1].min(b[1]).max(y);
    let bottom = a[1].max(b[1]).min(y + h);
    if right - left < min_px || bottom < top || (!v.series && bottom - top < min_px) {
        return None;
    }
    if let Some(map) = &g.map {
        return map.selection(a, b);
    }
    let a = g.inverse([left, bottom])?;
    let b = g.inverse([right, top])?;
    let mut limits = [0.; 4];
    for (i, axis) in v.axes.into_iter().enumerate() {
        if !v.varies(axis) {
            continue;
        }
        let (lo, hi) = (a[i].min(b[i]), a[i].max(b[i]));
        if lo >= hi || (axis == Axis::Time && hi - lo < 1.) {
            return None;
        }
        limits[2 * i] = lo;
        limits[2 * i + 1] = hi;
    }
    Some(limits)
}

pub(super) fn apply(v: &mut View, m: &Meta, limits: Rect) -> Result<()> {
    set_ranges(
        v,
        m,
        [Some([limits[0], limits[1]]), Some([limits[2], limits[3]])],
    )
}

/// 日時を空白入りで書けるように、両端の区切りに .. を使える。
pub(super) fn ranges(v: &mut View, m: &Meta, values: &[String], base: usize) -> Result<()> {
    let mut next = v.clone();
    for (&axis, text) in v.axes.iter().zip(values) {
        if text.trim().is_empty() {
            continue;
        }
        commands::endpoints(axis, text)?.context("両端を .. で区切って指定してください")?;
        commands::apply(&mut next, m, &format!("{} {text}", axis.name()), base)?;
    }
    *v = next;
    Ok(())
}

fn set_ranges(v: &mut View, m: &Meta, limits: [Option<[f64; 2]>; 2]) -> Result<()> {
    let mut region = v.region;
    for (axis, pair) in v.axes.into_iter().zip(limits) {
        let Some(pair) = pair else { continue };
        match axis {
            Axis::Lon => region[..2].copy_from_slice(&pair),
            Axis::Lat => region[2..].copy_from_slice(&pair),
            Axis::Time | Axis::Z if v.varies(axis) => {
                v.zoom[axis as usize] = Some(pair);
                ensure!(
                    !commands::axis_window(v, m, axis).is_empty(),
                    "指定した範囲に格子点がありません"
                );
            }
            _ => {}
        }
    }
    if region != v.region {
        commands::region(v, m, region)?;
    }
    Ok(())
}

pub(super) fn caption(v: &View, m: &Meta, limits: Rect) -> String {
    v.axes
        .into_iter()
        .zip(limits.as_chunks::<2>().0)
        .filter(|(axis, _)| v.varies(*axis))
        .map(|(axis, &[lo, hi])| {
            if axis == Axis::Lon && hi - lo >= 359.9999 {
                return "360°".to_owned();
            }
            let label = |x: f64| match axis {
                Axis::Lon | Axis::Lat => degree((x * 100.).round() / 100., axis == Axis::Lon),
                Axis::Time => Stamp::default()
                    .add_seconds(x.round() as i64, m.calendar)
                    .map_or_else(|_| "—".to_owned(), |t| t.to_string()),
                Axis::Z => number((x * 100.).round() / 100.),
            };
            let mut text = format!("{} – {}", label(lo), label(hi));
            if axis == Axis::Z && !m.z_unit.is_empty() {
                text.push(' ');
                text.push_str(&crate::units::display(&m.z_unit));
            }
            text
        })
        .collect::<Vec<_>>()
        .join("     ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine::Engine, view::Frame};

    #[test]
    fn section_drag_preserves_real_coordinates_after_swaps_and_reversals() -> Result<()> {
        let engine = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
        let m = &engine.info.fields[0];
        let rect = [0., 0., 800., 400.];
        for x in Axis::ALL {
            for y in Axis::ALL {
                if x == y || [x, y] == [Axis::Lon, Axis::Lat] {
                    continue;
                }
                let mut f = Frame {
                    view: View {
                        axes: [x, y],
                        reverse_time: true,
                        log_z: true,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                f.dims = engine.dims(&f.view);
                let g = Geometry::new(&f, rect)?;
                let (a, b) = ([600., 350.], [200., 50.]);
                let limits = select(&g, &f.view, a, b, 3.).unwrap();
                assert_eq!(Some(limits), select(&g, &f.view, b, a, 3.));
                assert!(select(&g, &f.view, a, [599., 50.], 3.).is_none());
                apply(&mut f.view, m, limits)?;
                let after = Geometry::new(&f, rect)?;
                for (before, corner) in [(a, [800., 400.]), (b, [0., 0.])] {
                    let point = after.project(g.inverse(before).unwrap()).unwrap();
                    assert!((point[0] - corner[0]).hypot(point[1] - corner[1]) < 1e-6);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn series_drag_only_zooms_time_and_keeps_aggregation() -> Result<()> {
        use crate::view::Pick::{Mean, Point};
        let engine = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
        let m = &engine.info.fields[0];
        let mut view = crate::series::make(&View::default(), m, Mean(1, 3), Point(2), Point(0))?;
        view.reverse_time = true;
        let mut f = Frame {
            dims: engine.dims(&view),
            view: view.clone(),
            ..Default::default()
        };
        let g = Geometry::new(&f, [20., 10., 800., 400.])?;
        let limits = select(&g, &view, [220., 70.], [620., 70.], 3.).unwrap();
        apply(&mut f.view, m, limits)?;
        assert_eq!(f.view.picks, view.picks);
        assert_eq!(f.view.time_limits, view.time_limits);
        assert_eq!(f.view.zoom[Axis::Z as usize], None);
        let after = Geometry::new(&f, g.rect)?;
        assert_eq!(after.scales[0].lo, g.scales[0].position(0.25));
        assert_eq!(after.scales[0].hi, g.scales[0].position(0.75));
        Ok(())
    }
}
