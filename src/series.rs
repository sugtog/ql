//! 地点・領域の時系列。水平・鉛直平均の規則は断面と共通にする。
use crate::{
    model::Meta,
    render::{
        geometry::{Geometry, Point},
        nearest_with_step,
    },
    view::{Axis, Frame, Mode, Pick, View},
};
use anyhow::{Result, ensure};

/// 図の表示期間・基準期間・単位変換はそのまま使い、時刻ごとに1点だけ残す。
pub fn make(view: &View, m: &Meta, lon: Pick, lat: Pick, z: Pick) -> Result<View> {
    ensure!(!m.times.is_empty(), "時系列には時刻軸が必要です");
    for (pick, n) in [(lon, m.nx()), (lat, m.ny()), (z, m.nz())] {
        ensure!(
            pick.first() < n && pick.last() < n,
            "時系列の指定が範囲外です"
        );
    }
    ensure!(
        lat.first() <= lat.last() && z.first() <= z.last(),
        "時系列の平均範囲を確認してください"
    );
    let mut v = view.clone();
    v.series = true;
    v.axes = [Axis::Time, Axis::Z];
    v.z = z.first();
    v.picks = [
        Some(lon),
        Some(lat),
        None,
        match z {
            Pick::Point(_) => None,
            Pick::Mean(..) => Some(z),
        },
    ];
    v.ref_axis = None;
    v.log_z = false;
    v.zoom[Axis::Z as usize] = None;
    // 重ね描きは主変数、ベクトル図は両成分。共通の時刻・高さを維持する。
    v.overlay = None;
    if v.mode != Mode::Wind {
        v.mode = Mode::Lines;
        v.wind = None;
    }
    v.palette = None;
    v.levels = None;
    v.range_region = None;
    v.all_levels = false;
    Ok(v)
}

/// 表示中の2軸の格子を1点または範囲で指定。もともと固定した軸は平均を含め保持する。
pub fn from_cells(frame: &Frame, m: &Meta, a: [usize; 2], b: [usize; 2]) -> Result<View> {
    let v = &frame.view;
    let mut picks = Axis::ALL.map(|axis| v.pick(axis));
    for (d, axis) in v.axes.iter().copied().enumerate() {
        let (i, j) = (a[d], b[d]);
        let coords = &frame.dims[d].values;
        ensure!(
            i < coords.len() && j < coords.len(),
            "時系列の指定が範囲外です"
        );
        if !v.varies(axis) || axis == Axis::Time {
            continue;
        }
        picks[axis as usize] = if i == j {
            Pick::Point(i)
        } else if axis == Axis::Lon {
            // 表示の中心から反対側で折り返す。拡大図の西端より少し西の
            // 格子点に丸められても、選択範囲が東西逆にならないようにする。
            let [west, east, ..] = v.region;
            let origin = if v.map() && east - west >= 360. - 1e-8 {
                v.center.map_or(west, |c| c[0] - 180.)
            } else {
                (west + east) * 0.5 - 180.
            };
            if (coords[i] - origin).rem_euclid(360.) < (coords[j] - origin).rem_euclid(360.) {
                Pick::Mean(i, j)
            } else {
                Pick::Mean(j, i)
            }
        } else {
            Pick::Mean(i.min(j), i.max(j))
        };
    }
    let [lon, lat, _, z] = picks;
    make(v, m, lon, lat, z)
}

/// 断面・地図は2軸の格子を、時系列は最寄り時刻の列を照会する。
pub fn cell(frame: &Frame, g: &Geometry, pos: Point) -> Option<[usize; 2]> {
    let [a, b] = g.inverse(pos)?;
    let [x, y] = &frame.dims;
    let i = nearest_with_step(x, a, frame.view.mode, g.time_step)?;
    let j = if frame.view.series {
        0
    } else {
        nearest_with_step(y, b, frame.view.mode, g.time_step)?
    };
    Some([i, j])
}

/// 値の照会マーカーを折れ線上に置く。欠測時は時刻だけ読み、マーカーは描かない。
pub fn ordinate(frame: &Frame, i: usize, j: usize) -> Option<f64> {
    if frame.view.series {
        let y = f64::from(*frame.layer(frame.view.var).values.get(i)?);
        y.is_finite().then_some(y)
    } else {
        frame.dims[1].values.get(j).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        engine::Engine,
        reduce,
        render::{Renderer, Size},
        time::Stamp,
        view::{Axis::*, Dimension, Layer, Pick::*},
    };

    #[test]
    fn point_from_every_section_and_surface_without_levels() -> Result<()> {
        let mut e = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
        let m = e.info.fields[0].clone();
        let expected = make(&View::default(), &m, Point(4), Point(3), Point(2))?;
        for x in Axis::ALL {
            for y in Axis::ALL.into_iter().filter(|&a| a != x) {
                let axes = [x, y];
                let mut v = View {
                    axes,
                    series: false,
                    ..expected.clone()
                };
                for a in axes {
                    v.picks[a as usize] = None;
                }
                let f = Frame {
                    dims: e.dims(&v),
                    view: v,
                    ..Default::default()
                };
                let ij = axes.map(|a| expected.pick(a).first());
                let line = from_cells(&f, &m, ij, ij)?;
                assert_eq!(line, expected, "{axes:?}");
            }
        }
        let f = e.frame(&expected, &mut |_, _| Ok(()))?;
        assert_eq!((f.nx(), f.ny()), (m.nt(), 1));
        for t in 0..m.nt() {
            let at = e.stores[0].read(t, 2)?[3 * m.nx() + 4];
            assert_eq!(f.layers[0].values[t], at);
        }
        // 時系列の縦軸は値。上下キーは固定している気圧面・平均範囲を移動する。
        let mut line = make(&expected, &m, Point(4), Point(3), Mean(0, 1))?;
        assert_eq!(crate::commands::positions(&line, &m, Z), 2);
        crate::commands::step(&mut line, &m, Z, 1)?;
        assert_eq!(line.pick(Z), Mean(1, 2));
        let shifted = e.frame(&line, &mut |_, _| Ok(()))?;
        for t in 0..m.nt() {
            let below = e.stores[0].read(t, 1)?[3 * m.nx() + 4];
            assert_eq!(
                shifted.layers[0].values[t],
                (below + f.layers[0].values[t]) * 0.5
            );
        }
        let mut e = Engine::open(&["tests/data/rain_30m.nc".into()], false, None)?;
        let v = make(
            &View::default(),
            &e.info.fields[0],
            Point(0),
            Point(0),
            Point(0),
        )?;
        let f = e.frame(&v, &mut |_, _| Ok(()))?;
        let (_, layout) =
            Renderer::new()?.raster(&f, &e.info.fields, Size::screen(600, 360, 1.), false)?;
        let g = &layout.geometry;
        assert_eq!(g.scales[0].limits().as_slice(), f.dims[0].values.as_slice());
        let p = g
            .project([f.dims[0].values[1], g.scales[1].position(0.5)])
            .unwrap();
        assert_eq!(cell(&f, g, p), Some([1, 0]));
        Ok(())
    }

    #[test]
    fn wrapped_area_and_layer_thickness_share_each_valid_sample_once() -> Result<()> {
        let m = Meta {
            lon: vec![0., 5., 355.],
            lat: vec![-10., 10.],
            levels: vec![1000., 850.],
            bounds_z: vec![[900., 1100.], [800., 900.]],
            z_unit: "hPa".into(),
            area: vec![2., 9., 1., 2., 9., 1.],
            times: vec![
                Stamp::default(),
                Stamp::default().add_seconds(3600, Default::default())?,
            ]
            .into(),
            ..Default::default()
        };
        let mut f = Frame::default();
        f.view.picks[Z as usize] = Some(Mean(0, 1));
        f.dims = f.view.axes.map(|axis| Dimension {
            axis,
            values: axis.coords(&m),
            ..Default::default()
        });
        let v = from_cells(&f, &m, [0, 1], [2, 0])?;
        assert_eq!(v.pick(Lon), Mean(2, 0));
        assert_eq!(v.pick(Lat), Mean(0, 1));
        assert_eq!(v.pick(Z), Mean(0, 1));
        f.view.region = [0.1, 6., -10., 10.];
        let cropped = from_cells(&f, &m, [1, 1], [0, 0])?;
        assert_eq!(cropped.pick(Lon), Mean(0, 1));
        let out = reduce::slice(&v, &[m], &[], &mut |t, z| {
            let data = [0., 99., 2., 4., 99., 6.]
                .map(|x| if t == 0 { x + 3. * z as f32 } else { f32::NAN });
            Ok(vec![Layer {
                values: std::sync::Arc::new(data.into()),
                ..Default::default()
            }])
        })?;
        // 面積平均 (0×2+2+4×2+6)/6 に層厚平均 (0×2+3)/3 を加える。
        assert_eq!(out[0].values[0], 11. / 3.);
        assert!(out[0].values[1].is_nan());
        assert_eq!(out[0].samples.as_ref().unwrap(), &[8, 0]);
        Ok(())
    }
}
