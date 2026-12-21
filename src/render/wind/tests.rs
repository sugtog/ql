use super::*;
use crate::{
    projection::Projection,
    view::{Axis, Dimension, Layer, Mode, View, WORLD},
};
fn field(nx: usize, ny: usize) -> Frame {
    Frame {
        display: None,
        view: View {
            wind: Some([0, 1]),
            mode: Mode::Wind,
            ..View::default()
        },
        dims: [
            Dimension {
                axis: Axis::Lon,
                values: (0..nx).map(|i| 360. * i as f64 / nx as f64).collect(),
                cyclic: true,
                ..Default::default()
            },
            Dimension {
                axis: Axis::Lat,
                values: (0..ny)
                    .map(|j| -90. + 180. * j as f64 / (ny - 1) as f64)
                    .collect(),
                ..Default::default()
            },
        ],
        layers: [0, 1]
            .map(|i| Layer {
                var: i,
                values: vec![if i == 0 { 10. } else { 0. }; nx * ny].into(),
                ..Default::default()
            })
            .to_vec(),
        wind_max: 10.,
        wind_rms: 10.,
        vertical_max: [0.; 2],
        vertical_rms: [0.; 2],
    }
}
#[test]
fn magnitude_and_local_directions_on_all_projections() -> Result<()> {
    let f = field(36, 19);
    let scale = Scale::new(&f, 1.);
    for p in Projection::ALL {
        let map = Map::new(p, WORLD, [0., 0., 980., 550.], None)?;
        let lon = 120.;
        let lat = if p == Projection::SouthPolarStereo {
            -40.
        } else {
            40.
        };
        let xy = map.forward(lon, lat).unwrap();
        for [east, north] in [[10., 0.], [-10., 0.], [0., 10.], [0., -10.], [6., 8.]] {
            let end = map
                .forward(
                    lon + 1e-5 * east / lat.to_radians().cos(),
                    lat + 1e-5 * north,
                )
                .unwrap();
            let reference = [end[0] - xy[0], end[1] - xy[1]];
            let delta = vector(&map, [lon, lat], east, north, scale.per_speed).unwrap();
            let length = delta[0].hypot(delta[1]);
            assert!((length - 10. * scale.per_speed).abs() < 1e-8);
            let dot = reference[0] * delta[0] + reference[1] * delta[1];
            assert!(
                dot / length / reference[0].hypot(reference[1]) > 0.99999,
                "{p} {east} {north}"
            );
        }
        assert_eq!(
            vector(&map, [lon, lat], 0., 0., scale.per_speed),
            Some([0., 0.])
        );
        assert!(vector(&map, [lon, lat], 0., f64::NAN, scale.per_speed).is_none());
        assert!(vector(&map, [lon, lat], f64::NAN, 0., scale.per_speed).is_none());
        assert!(vector(&map, [lon, 90.], 10., 5., scale.per_speed).is_none());
    }
    Ok(())
}
#[test]
fn projected_spacing_uses_real_points_and_stays_stable() -> Result<()> {
    let f = field(720, 361);
    for p in Projection::ALL {
        let mut selected = vec![];
        for u in [1., 2.] {
            let map = Map::new(p, WORLD, [0., 0., 1000. * u, 480. * u], None)?;
            let points = sites(&map, &f, u);
            assert!(
                points.len() > 70 && points.len() <= 43 * 23,
                "{p} {}",
                points.len()
            );
            let ids: Vec<_> = points.iter().map(|s| s.index).collect();
            let min2 = (0.6 * f.view.vectors.spacing * u).powi(2);
            for (i, s) in points.iter().enumerate() {
                let lon = f.dims[0].values[s.index % f.nx()];
                let lat = f.dims[1].values[s.index / f.nx()];
                assert_eq!(map.forward(lon, lat), Some(s.at));
                assert!(!ids[..i].contains(&s.index));
                assert!(points[..i].iter().all(|a| distance2(a.at, s.at) >= min2));
            }
            if u == 1. {
                selected = ids
            } else {
                assert_eq!(selected, ids)
            }
        }
    }
    Ok(())
}
#[test]
fn masks_and_calm_are_distinct() {
    let mut f = field(2, 2);
    let missing = f32::NAN;
    f.layers[0].values = vec![0., missing, 0., missing].into();
    f.layers[1].values = vec![missing, 1., missing, -1.].into();
    assert!(no_pairs(&f));
    f.layers[1].values = vec![0., 1., missing, -1.].into();
    assert!(!no_pairs(&f));
    let mut s = Scale::new(&f, 1.);
    let old = s.per_speed;
    f.view.t = 1;
    f.layers[1].values = vec![2., 0., missing, 0.].into();
    s = Scale::new(&f, 1.);
    assert_eq!(s.per_speed, old);
    f.wind_max = 0.;
    f.wind_rms = 0.;
    let calm = Scale::new(&f, 1.);
    assert!(calm.per_speed.is_finite() && calm.reference > 0.);
}

#[test]
fn spacing_length_and_key_respect_logical_pixels() -> Result<()> {
    let mut f = field(720, 361);
    let map = Map::new(Projection::PlateCarree, WORLD, [0., 0., 980., 490.], None)?;
    let default_count = sites(&map, &f, 1.).len();
    assert_eq!(default_count, 39 * 19);
    // 強風を含む地図では間隔が自動縮尺を制限する。間引きを緩めても矢印は長くする。
    f.wind_max = 40.;
    let auto = Scale::new(&f, 1.);
    f.view.vectors = Vectors {
        spacing: 40.,
        length: 1.,
        color: None,
    };
    assert_eq!(sites(&map, &f, 1.).len(), 25 * 13);
    let old = Scale::new(&f, 1.);
    assert!((old.per_speed - 0.92).abs() < 1e-12);
    assert!((auto.per_speed - old.per_speed * (25. * 1.5 / (40. * 1.))).abs() < 1e-12);
    f.wind_max = 10.;
    f.view.vectors.spacing = 80.;
    let sparse_count = sites(&map, &f, 1.).len();
    assert!(sparse_count < default_count / 2);
    f.view.vectors.spacing = 24.;
    f.view.vectors.length = 1.5;
    let dense_count = sites(&map, &f, 1.).len();
    assert!(dense_count > default_count);
    let dense = Scale::new(&f, 1.);
    assert!((dense.per_speed * 10. - 21. * 1.5).abs() < 1e-12);
    let retina = Scale::new(&f, 2.);
    assert_eq!(retina.reference, dense.reference);
    assert_eq!(retina.per_speed, dense.per_speed * 2.);
    assert!(dense.reference * dense.per_speed < KEY_WIDTH / 2.);
    Ok(())
}

fn vertical_field(axes: [Axis; 2], omega: bool, value: f32) -> (Frame, Vec<Meta>) {
    let fields = vec![
        Meta {
            name: "u".into(),
            standard_name: "eastward_wind".into(),
            units: "m s-1".into(),
            lon: vec![0., 120., 240.],
            lat: vec![0.],
            levels: vec![1000., 850., 700.],
            z_unit: "hPa".into(),
            z_down: true,
            ..Default::default()
        },
        Meta {
            name: if omega { "w" } else { "w_up" }.into(),
            standard_name: if omega {
                "vertical_velocity"
            } else {
                "upward_air_velocity"
            }
            .into(),
            units: if omega { "Pa s-1" } else { "m s-1" }.into(),
            lon: vec![0., 120., 240.],
            lat: vec![0.],
            levels: vec![1000., 850., 700.],
            z_unit: "hPa".into(),
            z_down: true,
            ..Default::default()
        },
    ];
    let n = 3 * 3;
    let frame = Frame {
        view: View {
            axes,
            wind: Some([0, 1]),
            mode: Mode::Wind,
            ..Default::default()
        },
        dims: axes.map(|axis| Dimension {
            axis,
            values: if axis == Axis::Lon {
                fields[0].lon.clone()
            } else {
                fields[0].levels.clone()
            },
            ..Default::default()
        }),
        layers: vec![
            Layer {
                var: 0,
                values: vec![10.; n].into(),
                ..Default::default()
            },
            Layer {
                var: 1,
                values: vec![value; n].into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    (frame, fields)
}

fn vertical_delta(
    g: &Geometry,
    f: &Frame,
    fields: &[Meta],
    pair: [usize; 2],
    index: usize,
    h: Scale,
    z: Scale,
) -> Option<Point> {
    let scales = section_scales(g, f, &fields[pair[1]], [h, z]);
    let [a, b] = screen_order(pair, f);
    let delta = [
        f64::from(f.layer(a).values[index]) * scales[0].per_speed,
        f64::from(f.layer(b).values[index]) * scales[1].per_speed,
    ];
    delta.iter().all(|v| v.is_finite()).then_some(delta)
}

#[test]
fn vertical_omega_and_w_both_point_up_for_upward_flow() -> Result<()> {
    let rect = [20., 20., 600., 300.];
    let (omega_frame, omega_fields) = vertical_field([Axis::Lon, Axis::Z], true, -1.);
    let omega_geometry = Geometry::new(&omega_frame, rect)?;
    let hs = component_scale(10., 10., omega_frame.view.vectors, 1.);
    let vs = component_scale(1., 1., omega_frame.view.vectors, 1.);
    let omega_delta = vertical_delta(
        &omega_geometry,
        &omega_frame,
        &omega_fields,
        [0, 1],
        0,
        hs,
        vs,
    )
    .unwrap();
    assert!(
        omega_delta[0] > 0. && omega_delta[1] < 0.,
        "{omega_delta:?}"
    );

    let (w_frame, w_fields) = vertical_field([Axis::Lon, Axis::Z], false, 1.);
    let w_geometry = Geometry::new(&w_frame, rect)?;
    let w_delta = vertical_delta(&w_geometry, &w_frame, &w_fields, [0, 1], 0, hs, vs).unwrap();
    assert!(w_delta[0] > 0. && w_delta[1] < 0., "{w_delta:?}");

    // The pressure axis remains physically upward when logZ is enabled.
    let mut log_frame = omega_frame.clone();
    log_frame.view.log_z = true;
    let log_geometry = Geometry::new(&log_frame, rect)?;
    let log_delta =
        vertical_delta(&log_geometry, &log_frame, &omega_fields, [0, 1], 0, hs, vs).unwrap();
    assert!(log_delta[0] > 0. && log_delta[1] < 0., "{log_delta:?}");
    Ok(())
}

#[test]
fn vertical_sites_wrap_longitude_to_the_visible_section() -> Result<()> {
    let (mut frame, fields) = vertical_field([Axis::Lon, Axis::Z], true, -1.);
    frame.view.region = [240., 480., -10., 10.];
    let g = Geometry::new(&frame, [20., 20., 600., 300.])?;
    let sites = section_sites(&g, &frame, 1.);
    let lon_zero = sites
        .iter()
        .find(|site| site.index == 0)
        .copied()
        .expect("longitude 0 site");
    let expected = g
        .project_sample(&frame, [fields[0].lon[0], fields[0].levels[0]])
        .unwrap();
    assert_eq!(lon_zero.at, expected);
    assert!(crate::render::geometry::inside(g.rect, lon_zero.at));
    Ok(())
}

#[test]
fn transposed_vertical_section_rotates_the_l_shape() -> Result<()> {
    let (frame, fields) = vertical_field([Axis::Z, Axis::Lon], true, -1.);
    let g = Geometry::new(&frame, [20., 20., 600., 300.])?;
    let hs = component_scale(10., 10., frame.view.vectors, 1.);
    let vs = component_scale(1., 1., frame.view.vectors, 1.);
    let delta = vertical_delta(&g, &frame, &fields, [0, 1], 0, hs, vs).unwrap();
    // pressure decreases toward the right in a transposed pressure section;
    // negative omega (rising) therefore points right while positive u follows
    // the increasing-longitude direction on the vertical screen axis.
    assert!(delta[0] > 0. && delta[1] < 0., "{delta:?}");
    Ok(())
}

#[test]
fn vertical_key_centers_the_label_beyond_the_arrow_tip() -> Result<()> {
    use cairo::{Format, ImageSurface};
    let fonts = crate::text::Fonts::new()?;
    for omega in [true, false] {
        let (mut f, fields) = vertical_field([Axis::Lon, Axis::Z], omega, 1.);
        f.view.vectors.color = Some([160, 0, 0]);
        let g = Geometry::new(&f, [20., 20., 600., 300.])?;
        let scale = Scale {
            reference: 1.,
            per_speed: 24.,
        };
        let scales = section_scales(&g, &f, &fields[1], [scale; 2]);
        let image = ImageSurface::create(Format::Rgb24, 640, 413)?;
        let cr = Context::new(&image)?;
        rgb(&cr, [255; 3]);
        cr.paint()?;
        vertical_legend(
            &cr,
            Pen::new(&fonts, 1., false),
            &g,
            &fields,
            &f,
            [0, 1],
            scales,
        )?;
        drop(cr);
        let pixels = image.take_data()?;
        // 赤い矢印の軸と先端を検出し、その先の文字列の左右端を調べる。
        let points = || {
            pixels.as_chunks::<4>().0.iter().enumerate().map(|(k, &p)| {
                let [_, r, g, _] = u32::from_ne_bytes(p).to_be_bytes();
                ((k % 640) as i32, (k / 640) as i32, r, g)
            })
        };
        let dir = if omega { 1 } else { -1 };
        let (tip, x) = points()
            .filter(|&(_, _, r, g)| r.saturating_sub(g) > 60)
            .map(|(x, y, _, _)| (dir * y, x))
            .max()
            .unwrap();
        let xs = points()
            .filter(|&(_, y, r, _)| r < 90 && dir * y > tip + 2)
            .map(|(x, _, _, _)| x);
        let (left, right) = (xs.clone().min().unwrap(), xs.max().unwrap());
        assert!(
            (left + right - 2 * x).abs() <= 5,
            "omega={omega} {left} {x} {right}"
        );
    }
    Ok(())
}

#[test]
fn vertical_paint_draws_vectors_and_two_component_legend() -> Result<()> {
    use cairo::{Context, Format, ImageSurface};

    let (frame, fields) = vertical_field([Axis::Lon, Axis::Z], true, -1.);
    let g = Geometry::new(&frame, [20., 20., 600., 300.])?;
    let fonts = crate::text::Fonts::new()?;
    let mut image = ImageSurface::create(Format::Rgb24, 640, 450)?;
    {
        let cr = Context::new(&image)?;
        cr.set_source_rgb(1., 1., 1.);
        cr.paint()?;
    }
    paint(
        &mut Target::Image(&mut image),
        &g,
        &frame,
        &fields,
        Pen::new(&fonts, 1., false),
        &[],
    )?;
    let pixels = image.data()?;
    let dark = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] < 220 || p[1] < 220 || p[2] < 220)
        .count();
    assert!(dark > 100, "vertical vectors/legend were not painted");
    Ok(())
}

#[test]
fn screen_matches_vector_output_with_custom_ink_and_calm() -> Result<()> {
    use cairo::{Format, ImageSurface};
    let mut f = field(72, 37);
    let fields = [0, 1].map(|_| Meta {
        units: "m s-1".into(),
        ..Default::default()
    });
    for (index, layer) in f.layers.iter_mut().enumerate() {
        for (i, val) in std::sync::Arc::make_mut(&mut layer.values)
            .iter_mut()
            .enumerate()
        {
            let angle = (i as f32 * 0.21).sin_cos();
            *val = if i % 17 == 0 {
                0.
            } else {
                10. * [angle.0, angle.1][index]
            };
        }
    }
    f.view.vectors.color = Some([235, 92, 27]);
    let g = Geometry::new(&f, [20., 20., 600., 300.])?;
    let fonts = crate::text::Fonts::new()?;
    let pen = Pen::new(&fonts, 1., true);
    let mut reference = ImageSurface::create(Format::Rgb24, 640, 390)?;
    let mut screen = ImageSurface::create(Format::Rgb24, 640, 390)?;
    paint(
        &mut Target::Context(&Context::new(&reference)?),
        &g,
        &f,
        &fields,
        pen,
        &[],
    )?;
    paint(&mut Target::Image(&mut screen), &g, &f, &fields, pen, &[])?;
    // Cairo と被覆率の端数が異なる。背景と凡例を除き、RGB 各色の画素差を検査する。
    let mut ink = 0;
    let mut different = 0;
    let a = reference.data()?;
    let b = screen.data()?;
    let rgb = |bytes| u32::from_ne_bytes(bytes).to_be_bytes();
    for (&p, &q) in a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .take(640 * 320)
    {
        let ([_, r, g, b], [_, x, y, z]) = (rgb(p), rgb(q));
        ink += usize::from(r | g | b | x | y | z > 0);
        different += usize::from(r.abs_diff(x).max(g.abs_diff(y)).max(b.abs_diff(z)) > 8);
    }
    assert!(ink > 2_000 && different * 100 < ink, "{different}/{ink}");
    Ok(())
}

#[test]
fn nonuniform_grid_center_missing_and_calm_at_their_own_positions() -> Result<()> {
    use cairo::{Format, ImageSurface};
    let mut f = field(12, 7);
    f.dims[1].values = vec![-90., -55., -10., 0., 10., 55., 90.];
    let g = Geometry::new(&f, [52., 40., 994., 497.])?;
    let east = std::sync::Arc::make_mut(&mut f.layers[0].values);
    east[3 * 12 + 3] = f32::NAN;
    east[3 * 12 + 5] = 0.;
    east[3 * 12 + 11] = 0.;
    let north = std::sync::Arc::make_mut(&mut f.layers[1].values);
    north[3 * 12 + 4] = f32::NAN;
    north[3 * 12 + 11] = 10.;
    let mut image = ImageSurface::create(Format::Rgb24, 1100, 610)?;
    let cr = Context::new(&image)?;
    cr.set_source_rgb(1., 1., 1.);
    cr.paint()?;
    let fields = [0, 1].map(|_| Meta {
        units: "m s-1".into(),
        ..Default::default()
    });
    let [x, y] = g.project([60., 0.]).unwrap();
    let labels = [[x + 8., y - 4., 28., 8.]];
    let fonts = crate::text::Fonts::new()?;
    paint(
        &mut Target::Context(&cr),
        &g,
        &f,
        &fields,
        Pen::new(&fonts, 1., false),
        &labels,
    )?;
    drop(cr);
    let pixels = image.data().unwrap();
    let ink = |lon: f64| {
        let [x, y] = g.project([lon, 0.]).unwrap().map(|v| v.round() as usize);
        (y - 5..y + 5)
            .map(|j| {
                (x - 13..x + 13)
                    .filter(|&i| pixels[4 * (1100 * j + i) + 1] < 200)
                    .count()
            })
            .sum::<usize>()
    };
    assert_eq!(ink(60.), 0);
    assert_eq!(ink(90.), 0);
    assert_eq!(ink(120.), 0);
    assert!(ink(150.) > 0 && ink(150.) < ink(180.));
    assert_eq!(ink(330.), 0);
    Ok(())
}
