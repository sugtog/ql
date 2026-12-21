use super::*;
use crate::projection::Projection;
use crate::view::{Axis, Dimension, Land, Layer, View};

#[test]
fn default_grid_ink_is_opaque_on_both_themes() -> Result<()> {
    let fonts = crate::text::Fonts::new()?;
    let grid = crate::view::GridStyle::default();
    for dark in [false, true] {
        let pen = Pen::new(&fonts, 1., dark);
        let surface = ImageSurface::create(Format::Rgb24, 8, 1)?;
        let cr = Context::new(&surface)?;
        rgb(&cr, pen.theme.canvas);
        cr.paint()?;
        cr.move_to(0., 0.5);
        cr.line_to(8., 0.5);
        pen.stroke_grid(&cr, grid)?;
        drop(cr);
        let bytes = surface.take_data()?;
        let pixel =
            |x: usize| u32::from_ne_bytes(bytes[x * 4..x * 4 + 4].try_into().unwrap()) & 0xffffff;
        assert_eq!(pixel(1), 0x333333);
        assert_eq!(pixel(6), crate::theme::pixel(pen.theme.canvas));
    }
    Ok(())
}

#[test]
fn section_and_series_grids_follow_both_axes_independently_of_labels() -> Result<()> {
    use Axis::*;
    let mut engine = crate::engine::Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let mut renderer = Renderer::new()?;
    let size = Size::screen(960, 600, 1.);
    for (axes, series) in [([Lon, Time], false), ([Time, Z], false), ([Time, Z], true)] {
        let mut v = View {
            axes,
            series,
            reverse_time: true,
            log_z: axes[1] == Z && !series,
            ..Default::default()
        };
        for a in Axis::ALL {
            if !v.varies(a) {
                v.picks[a as usize] = Some(crate::view::Pick::Point(0));
            }
        }
        let mut f = engine.frame(&v, &mut |_, _| Ok(()))?;
        for vector in [false, true] {
            let mut draw = |enabled, labels| -> Result<_> {
                f.view.grid = crate::view::GridStyle {
                    enabled,
                    labels,
                    width: 2.,
                    color: [17, 32, 210],
                };
                let img = ImageSurface::create(Format::Rgb24, 960, 600)?;
                let layout = renderer.paint(
                    &Context::new(&img)?,
                    &f,
                    &engine.info.fields,
                    size,
                    vector,
                    vector,
                )?;
                Ok((img.take_data()?, layout.geometry.rect.map(|n| n as usize)))
            };
            let (off, [x, y, w, h]) = draw(false, false)?;
            let (on, _) = draw(true, false)?;
            let (labeled, _) = draw(true, true)?;
            let differs = |image: &[u8], i, j| {
                let k = 4 * (960 * j + i);
                image[k..k + 4] != on[k..k + 4]
            };
            // 目盛文字は図の外だけに、グリッド線は図の内側で両方向に現れる。
            let cols = x + 4..x + w - 4;
            let rows = y + 4..y + h - 4;
            assert!(
                rows.clone()
                    .any(|j| (0..x - 4).any(|i| differs(&labeled, i, j)))
            );
            assert!(
                cols.clone()
                    .any(|i| (y + h + 5..y + h + 42).any(|j| differs(&labeled, i, j)))
            );
            assert!(
                rows.clone()
                    .all(|j| cols.clone().all(|i| !differs(&labeled, i, j)))
            );
            assert!(
                cols.clone()
                    .any(|i| rows.clone().filter(|&j| differs(&off, i, j)).count() > h / 3)
            );
            assert!(
                rows.clone()
                    .any(|j| cols.clone().filter(|&i| differs(&off, i, j)).count() > w / 3)
            );
        }
    }
    Ok(())
}

#[test]
fn missing_color_is_independent_of_screen_and_export_themes() -> Result<()> {
    let meta = Meta {
        name: "t".into(),
        standard_name: "air_temperature".into(),
        units: "K".into(),
        lon: vec![210., 215., 220.],
        lat: vec![-3., 3.],
        ..Default::default()
    };
    let mut frame = Frame {
        view: View {
            region: [205., 225., -5., 5.],
            ..Default::default()
        },
        dims: [Axis::Lon, Axis::Lat].map(|axis| Dimension {
            axis,
            values: axis.coords(&meta),
            ..Default::default()
        }),
        layers: vec![Layer {
            values: [f32::NAN, 280., 290.].repeat(2).into(),
            min: 280.,
            max: 290.,
            ..Default::default()
        }],
        ..Default::default()
    };
    let fields = [meta];
    let size = Size::screen(640, 400, 1.);
    let mut renderer = Renderer::new()?;
    for mode in [Mode::Mesh, Mode::Fill] {
        frame.view.mode = mode;
        let sc = scale(&frame, &fields, 0)?;
        for vector in [false, true] {
            let mut snapshot = |dark: bool, export: bool, expected_dark: bool| -> Result<Vec<u8>> {
                renderer.set_dark(dark);
                let img = ImageSurface::create(Format::Rgb24, 640, 400)?;
                let cr = Context::new(&img)?;
                let layout = renderer.paint(&cr, &frame, &fields, size, vector, export)?;
                drop(cr);
                let pixels = img.take_data()?;
                let at = |lon| {
                    let [x, y] = layout.geometry.project([lon, 0.]).unwrap();
                    let idx = (y as usize * 640 + x as usize) * 4;
                    let [_, r, g, b] =
                        u32::from_ne_bytes(pixels[idx..idx + 4].try_into().unwrap()).to_be_bytes();
                    [r, g, b]
                };
                let t = theme(expected_dark);
                assert_eq!(at(206.), t.canvas);
                assert_eq!(at(209.), [204; 3]);
                assert_eq!(at(221.), sc.color(290.));
                Ok(pixels.to_vec())
            };
            let light = snapshot(false, true, false)?;
            assert!(light == snapshot(true, true, false)?);
            assert!(light != snapshot(true, false, true)?);
        }
    }
    Ok(())
}

#[test]
fn export_theme_is_independent_from_screen_theme() -> Result<()> {
    let meta = Meta {
        name: "t".into(),
        standard_name: "air_temperature".into(),
        units: "K".into(),
        lon: vec![210., 215., 220.],
        lat: vec![-3., 3.],
        ..Default::default()
    };
    let frame = Frame {
        view: View {
            region: [205., 225., -5., 5.],
            ..Default::default()
        },
        dims: [Axis::Lon, Axis::Lat].map(|axis| Dimension {
            axis,
            values: axis.coords(&meta),
            ..Default::default()
        }),
        layers: vec![Layer {
            values: [280., 290., 300.].repeat(2).into(),
            min: 280.,
            max: 300.,
            ..Default::default()
        }],
        ..Default::default()
    };
    let fields = [meta];
    let size = Size::screen(640, 400, 1.);
    let mut renderer = Renderer::new()?;
    renderer.set_dark(true);
    let mut canvas = |export_dark| -> Result<[u8; 3]> {
        renderer.set_export_dark(export_dark);
        let img = ImageSurface::create(Format::Rgb24, 640, 400)?;
        let cr = Context::new(&img)?;
        renderer.paint(&cr, &frame, &fields, size, false, true)?;
        drop(cr);
        let pixels = img.take_data()?;
        Ok(u32::from_ne_bytes(pixels[..4].try_into()?)
            .to_be_bytes()
            .as_slice()[1..]
            .try_into()?)
    };
    assert_eq!(canvas(false)?, theme(false).canvas);
    assert_eq!(canvas(true)?, theme(true).canvas);
    Ok(())
}

#[test]
fn fullscreen_uses_existing_space_below_the_legend_first() -> Result<()> {
    let frame = Frame {
        view: View {
            region: [-30., 330., -90., 90.],
            ..Default::default()
        },
        dims: [
            (Axis::Lon, vec![0., 90., 180., 270.]),
            (Axis::Lat, vec![-90., 0., 90.]),
        ]
        .map(|(axis, values)| Dimension {
            axis,
            values,
            ..Default::default()
        }),
        ..Default::default()
    };
    let rect = |size: Size| -> Result<Rect> { Ok(size.geometry(&frame)?.rect) };
    let full = Size::screen(3600, 2260, 2.);
    let reserved = Size {
        bottom: 128,
        ..full
    };
    assert_eq!(rect(full)?, rect(reserved)?);
    let wide = Size {
        bottom: 64,
        ..Size::screen(1920, 1080, 1.)
    };
    let [_, y, _, h] = rect(wide)?;
    assert!(y + h <= f64::from(wide.height - wide.bottom) - 90.);
    Ok(())
}

#[test]
fn explicit_land_mask_covers_data_but_keeps_ocean_data_visible() -> Result<()> {
    let meta = Meta {
        name: "sst".into(),
        standard_name: "sea_surface_temperature".into(),
        units: "K".into(),
        lon: vec![0., 90., 180., 270.],
        lat: vec![-90., 0., 90.],
        ..Default::default()
    };
    let frame = Frame {
        view: View {
            land: Land::Color([1, 2, 3]),
            ..Default::default()
        },
        dims: [Axis::Lon, Axis::Lat].map(|axis| Dimension {
            axis,
            values: axis.coords(&meta),
            ..Default::default()
        }),
        layers: vec![Layer {
            values: vec![280.; 12].into(),
            min: 280.,
            max: 280.,
            ..Default::default()
        }],
        ..Default::default()
    };
    let fields = [meta];
    let size = Size::screen(640, 400, 1.);
    let mut renderer = Renderer::new()?;
    let image = ImageSurface::create(Format::Rgb24, 640, 400)?;
    let cr = Context::new(&image)?;
    let layout = renderer.paint(&cr, &frame, &fields, size, false, false)?;
    drop(cr);
    let pixels = image.take_data()?;
    let at = |lon, lat| -> [u8; 3] {
        let [x, y] = layout.geometry.project([lon, lat]).unwrap();
        let i = (y.round() as usize * 640 + x.round() as usize) * 4;
        let bytes = u32::from_ne_bytes(pixels[i..i + 4].try_into().unwrap()).to_be_bytes();
        [bytes[1], bytes[2], bytes[3]]
    };
    for point in [
        [10., 50.],
        [-100., 40.],
        [20., -20.],
        [100., 30.],
        [140., -30.],
        [0., -75.],
    ] {
        assert_eq!(at(point[0], point[1]), [1, 2, 3], "{point:?}");
    }
    for point in [[0., 0.], [180., 0.], [-10., -40.]] {
        assert_ne!(at(point[0], point[1]), [1, 2, 3], "{point:?}");
    }
    Ok(())
}

#[test]
fn explicit_land_mask_covers_wind_vectors() -> Result<()> {
    let nx = 36;
    let ny = 19;
    let coordinates = |axis| match axis {
        Axis::Lon => (0..nx).map(|i| 10. * i as f64).collect(),
        Axis::Lat => (0..ny).map(|j| -90. + 10. * j as f64).collect(),
        _ => unreachable!(),
    };
    let meta = |name: &str, standard_name: &str| Meta {
        name: name.into(),
        standard_name: standard_name.into(),
        units: "m s-1".into(),
        lon: coordinates(Axis::Lon),
        lat: coordinates(Axis::Lat),
        ..Default::default()
    };
    let fields = [meta("u", "eastward_wind"), meta("v", "northward_wind")];
    let mut frame = Frame {
        view: View {
            mode: Mode::Wind,
            wind: Some([0, 1]),
            ..Default::default()
        },
        dims: [Axis::Lon, Axis::Lat].map(|axis| Dimension {
            axis,
            values: coordinates(axis),
            cyclic: axis == Axis::Lon,
            ..Default::default()
        }),
        layers: vec![
            Layer {
                var: 0,
                values: vec![10.; nx * ny].into(),
                min: 10.,
                max: 10.,
                ..Default::default()
            },
            Layer {
                var: 1,
                values: vec![0.; nx * ny].into(),
                min: 0.,
                max: 0.,
                ..Default::default()
            },
        ],
        wind_max: 10.,
        wind_rms: 10.,
        ..Default::default()
    };
    let size = Size::screen(640, 400, 1.);
    let mut renderer = Renderer::new()?;
    let mut render = |land| -> Result<[u8; 3]> {
        frame.view.land = land;
        let image = ImageSurface::create(Format::Rgb24, 640, 400)?;
        let cr = Context::new(&image)?;
        let layout = renderer.paint(&cr, &frame, &fields, size, false, false)?;
        let [x, y] = layout.geometry.project([10., 50.]).unwrap();
        drop(cr);
        let pixels = image.take_data()?;
        let i = (y.round() as usize * 640 + x.round() as usize) * 4;
        let bytes = u32::from_ne_bytes(pixels[i..i + 4].try_into().unwrap()).to_be_bytes();
        Ok([bytes[1], bytes[2], bytes[3]])
    };
    assert_ne!(render(Land::Off)?, [1, 2, 3]);
    assert_eq!(render(Land::Color([1, 2, 3]))?, [1, 2, 3]);
    Ok(())
}

#[test]
fn explicit_land_mask_covers_contour_lines() -> Result<()> {
    let meta = Meta {
        name: "sst".into(),
        standard_name: "sea_surface_temperature".into(),
        units: "K".into(),
        lon: vec![0., 90., 180., 270.],
        lat: vec![-90., 0., 90.],
        ..Default::default()
    };
    let frame = Frame {
        view: View {
            mode: Mode::Lines,
            levels: Some([280., 290., 2.]),
            land: Land::Color([1, 2, 3]),
            ..Default::default()
        },
        dims: [Axis::Lon, Axis::Lat].map(|axis| Dimension {
            axis,
            values: axis.coords(&meta),
            ..Default::default()
        }),
        layers: vec![Layer {
            values: vec![
                280., 282., 284., 286., 282., 284., 286., 288., 284., 286., 288., 290.,
            ]
            .into(),
            min: 280.,
            max: 290.,
            ..Default::default()
        }],
        ..Default::default()
    };
    let fields = [meta];
    let size = Size::screen(640, 400, 1.);
    let mut renderer = Renderer::new()?;
    let image = ImageSurface::create(Format::Rgb24, 640, 400)?;
    let cr = Context::new(&image)?;
    let layout = renderer.paint(&cr, &frame, &fields, size, false, false)?;
    let [x, y] = layout.geometry.project([10., 50.]).unwrap();
    drop(cr);
    let pixels = image.take_data()?;
    let i = (y.round() as usize * 640 + x.round() as usize) * 4;
    let bytes = u32::from_ne_bytes(pixels[i..i + 4].try_into().unwrap()).to_be_bytes();
    assert_eq!([bytes[1], bytes[2], bytes[3]], [1, 2, 3]);
    Ok(())
}

#[test]
fn explicit_land_mask_renders_all_projections_in_raster_and_vector_outputs() -> Result<()> {
    let meta = Meta {
        name: "sst".into(),
        standard_name: "sea_surface_temperature".into(),
        units: "K".into(),
        lon: vec![0., 90., 180., 270.],
        lat: vec![-90., 0., 90.],
        ..Default::default()
    };
    let mut frame = Frame {
        view: View {
            land: Land::Color([1, 2, 3]),
            ..Default::default()
        },
        dims: [Axis::Lon, Axis::Lat].map(|axis| Dimension {
            axis,
            values: axis.coords(&meta),
            ..Default::default()
        }),
        layers: vec![Layer {
            values: vec![280.; 12].into(),
            min: 280.,
            max: 280.,
            ..Default::default()
        }],
        ..Default::default()
    };
    let fields = [meta];
    let size = Size::screen(640, 400, 1.);
    let mut renderer = Renderer::new()?;
    for projection in Projection::ALL {
        frame.view.projection = projection;
        for (vector, export) in [(false, false), (true, true)] {
            let image = ImageSurface::create(Format::Rgb24, 640, 400)?;
            let cr = Context::new(&image)?;
            let layout = renderer.paint(&cr, &frame, &fields, size, vector, export)?;
            assert!(layout.geometry.map.is_some(), "{projection}");
            drop(cr);
            let _ = image.take_data()?;
        }
    }
    Ok(())
}

#[test]
fn land_keeps_coastal_and_offshore_missing_water_at_cccccc() -> Result<()> {
    let meta = Meta {
        name: "sst".into(),
        units: "degC".into(),
        lon: (135..=156).map(f64::from).collect(),
        lat: (32..=40).map(f64::from).collect(),
        ..Default::default()
    };
    let mut values = vec![20.; meta.lon.len() * meta.lat.len()];
    for lon in [141, 150] {
        values[(36 - 32) * meta.lon.len() + lon - 135] = f32::NAN;
    }
    let land = [3, 7, 15];
    let mut frame = Frame {
        view: View {
            region: [135., 156., 32., 40.],
            land: Land::Color(land),
            ..Default::default()
        },
        dims: [Axis::Lon, Axis::Lat].map(|axis| Dimension {
            axis,
            values: axis.coords(&meta),
            ..Default::default()
        }),
        layers: vec![Layer {
            values: values.into(),
            min: 20.,
            max: 20.,
            ..Default::default()
        }],
        ..Default::default()
    };
    let fields = [meta];
    let mut renderer = Renderer::new()?;
    let size = Size::screen(1024, 600, 1.);
    for (setting, dark, expected) in [
        (Land::Auto, false, [51; 3]),
        (Land::Auto, true, [51; 3]),
        (Land::Color(land), false, land),
    ] {
        frame.view.land = setting;
        renderer.set_export_dark(dark);
        for mode in [Mode::Fill, Mode::Mesh] {
            frame.view.mode = mode;
            for vector in [false, true] {
                let image = ImageSurface::create(Format::Rgb24, 1024, 600)?;
                let cr = Context::new(&image)?;
                let layout = renderer.paint(&cr, &frame, &fields, size, vector, true)?;
                drop(cr);
                let pixels = image.take_data()?;
                let color = |lon| {
                    let [x, y] = layout.geometry.project([lon, 36.]).unwrap();
                    let k = (y as usize * 1024 + x as usize) * 4;
                    let [_, r, g, b] =
                        u32::from_ne_bytes(pixels[k..k + 4].try_into().unwrap()).to_be_bytes();
                    [r, g, b]
                };
                assert_eq!(color(139.), expected);
                assert_eq!(color(141.1), [204; 3], "{mode:?} vector={vector}");
                assert_eq!(color(150.1), [204; 3]);
                assert_eq!(color(145.1), scale(&frame, &fields, 0)?.color(20.));
            }
        }
    }
    Ok(())
}
