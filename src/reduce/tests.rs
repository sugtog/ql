use super::*;
use crate::{commands, time::Stamp};
use Axis::*;

fn grid() -> Meta {
    let first = Stamp::default();
    Meta {
        lon: vec![0., 90., 180., 270.],
        cyclic: true,
        lat: vec![-60., 0., 60.],
        times: (0..5)
            .map(|i| first.add_seconds(i * 21600, Default::default()).unwrap())
            .collect::<Vec<_>>()
            .into(),
        levels: vec![1000., 850.],
        z_unit: "hPa".into(),
        z_down: true,
        ..Default::default()
    }
}

fn data(var: usize, values: Vec<f32>) -> Layer {
    Layer {
        var,
        values: values.into(),
        ..Default::default()
    }
}

#[test]
fn six_sections_and_transposes() -> Result<()> {
    let m = grid();
    let lengths = [4, 3, 5, 2];
    // 緯度の面積比は1:2:1。各軸で線形の場なので、全区間平均は中点の値。
    let signal = |p: [f32; 4]| p[0] + 10. * p[1] + 100. * p[2] + 1000. * p[3];
    for x in Axis::ALL {
        for y in Axis::ALL {
            if x == y {
                continue;
            }
            for mut means in 0..4 {
                let mut v = View {
                    axes: [x, y],
                    ..Default::default()
                };
                let mut p = [0.; 4];
                let mut ns = 1;
                let mut ntz = 1;
                for a in Axis::ALL {
                    let k = a as usize;
                    let n = lengths[k];
                    if !v.axes.contains(&a) {
                        let pick = if means & 1 != 0 {
                            ns *= n;
                            p[k] = (n - 1) as f32 / 2.;
                            Pick::Mean(0, n - 1)
                        } else {
                            Pick::Point(0)
                        };
                        v.picks[k] = Some(pick);
                        means >>= 1;
                    }
                    if matches!(a, Time | Z) && !matches!(v.picks[k], Some(Pick::Point(_))) {
                        ntz *= n
                    }
                }
                let mut reads = 0;
                let out = slice(&v, std::slice::from_ref(&m), &[], &mut |t, z| {
                    reads += 1;
                    let values = (0..12)
                        .map(|i| signal([(i % 4) as f32, (i / 4) as f32, t as f32, z as f32]))
                        .collect();
                    Ok(vec![data(0, values)])
                })?;
                let mut expected = vec![];
                for j in 0..lengths[y as usize] {
                    for i in 0..lengths[x as usize] {
                        p[x as usize] = i as f32;
                        p[y as usize] = j as f32;
                        expected.push(signal(p));
                    }
                }
                assert_eq!(reads, ntz);
                assert_eq!(*out[0].values, expected, "{v:?}");
                if ns > 1 {
                    assert_eq!(
                        out[0].samples.as_ref().unwrap(),
                        &vec![ns as u32; expected.len()]
                    )
                }
            }
        }
    }
    Ok(())
}

#[test]
fn missing_values_and_explicit_cell_areas() -> Result<()> {
    let m = Meta {
        lon: vec![60., 90.],
        lat: vec![-5., 5.],
        ..grid()
    };
    let mut v = View::default();
    commands::section(
        &mut v,
        &m,
        [Time, Z],
        &[("lat", "-5 5"), ("lon", "60 90")],
        1,
    )?;
    let mut read = |t: usize, z: usize| {
        let d = (t * 10 + z * 20) as f32;
        let mut f = data(0, vec![1. + d, f32::NAN, 3. + d, 5. + d]);
        f.years = Some([2000, 2007]);
        f.reference_years = vec![2000, 2001, 2002, 2003, 2004, 2005, 2007];
        f.counts = Some(vec![7, 1, 5, 6]);
        Ok(vec![f])
    };
    let result = slice(&v, std::slice::from_ref(&m), &[], &mut read)?;
    assert_eq!(
        &*result[0].values,
        &[3., 13., 23., 33., 43., 23., 33., 43., 53., 63.]
    );
    assert_eq!(result[0].counts.as_deref(), Some([5; 10].as_slice()));
    assert_eq!(result[0].years, Some([2000, 2007]));
    assert_eq!(
        result[0].reference_years,
        [2000, 2001, 2002, 2003, 2004, 2005, 2007]
    );
    assert_eq!(result[0].samples.as_deref(), Some([3; 10].as_slice()));
    let result = slice(
        &v,
        std::slice::from_ref(&m),
        &[vec![1., 2., 3., 6.]],
        &mut read,
    )?;
    assert_eq!(result[0].values[0], 4.);
    commands::section(&mut v, &m, [Lon, Time], &[("lat", "-5")], 1)?;
    let result = slice(&v, &[m], &[], &mut read)?;
    assert!(result[0].values[1].is_nan());
    assert_eq!(result[0].counts.as_ref().unwrap()[1], 1);
    Ok(())
}

#[test]
fn latitude_bands_and_wraparound() -> Result<()> {
    let mut m = Meta {
        lat: vec![-60., 0., 30.],
        ..grid()
    };
    let mut v = View::default();
    commands::section(
        &mut v,
        &m,
        [Time, Z],
        &[("lat", "-90 90"), ("lon", "270 90")],
        1,
    )?;
    let mut read = |_, _| {
        Ok(vec![data(
            0,
            vec![0., 0., 200., 3., 0., 0., 200., 0., 0., 0., 200., 0.],
        )])
    };
    let field = slice(&v, std::slice::from_ref(&m), &[], &mut read)?;
    // 緯度境界は −90,−30,15,45°。東向き270〜90°で180°列を含めない。
    assert!((field[0].values[0] as f64 - 0.5 / (1. + 45_f64.to_radians().sin())).abs() < 1e-7);
    m.bounds_lat = vec![[-90., -30.], [-30., 10.], [10., 90.]];
    m.bounds_lon = vec![[-30., 30.], [30., 150.], [150., 210.], [210., 330.]];
    let field = slice(&v, &[m], &[], &mut read)?;
    // 南端セルの緯度重みは1/4、270°列の経度重みは120/300。
    assert_eq!(field[0].values[0], 0.3);
    Ok(())
}

#[test]
fn durations_pressure_and_irregular_records() -> Result<()> {
    let mut m = Meta {
        bounds_z: vec![[950., 1050.], [750., 950.]],
        cell_methods: "area: mean time: mean".into(),
        durations: vec![3600., 10800., 3600., 3600., 3600.],
        ..grid()
    };
    std::sync::Arc::make_mut(&mut m.times)[1] = m.times[1].add_seconds(1800, m.calendar)?;
    let mut v = View::default();
    commands::section(
        &mut v,
        &m,
        [Lon, Lat],
        &[("lev", "850 1000"), ("time", "#1..#2")],
        1,
    )?;
    let mut read = |t: usize, z: usize| {
        let mut values = vec![(4 * t + 6 * z) as f32; 12];
        values[0] = f32::NAN;
        Ok(vec![data(0, values)])
    };
    let mut check = |v: &View, m: &Meta| slice(v, std::slice::from_ref(m), &[], &mut read);
    let f = check(&v, &m)?;
    assert!(f[0].values[0].is_nan());
    assert_eq!(f[0].samples.as_ref().unwrap()[0], 0);
    assert_eq!(f[0].values[1], 7.);
    m.cell_methods = "time: lat: mean".into();
    assert_eq!(check(&v, &m)?[0].values[1], 7.);
    m.cell_methods = "forecast_reference_time: mean".into();
    assert!(check(&v, &m).is_err());
    m.cell_methods = "time: sum".into();
    assert_eq!(check(&v, &m)?[0].values[1], 6.);
    m.cell_methods = "time: mean".into();
    m.durations.clear();
    assert!(check(&v, &m).is_err());
    m.z_unit = "m".into();
    m.cell_methods = "time: sum".into();
    assert_eq!(check(&v, &m)?[0].values[1], 5.);
    Ok(())
}

#[test]
fn water_column_requires_complete_levels_before_time_mean() -> Result<()> {
    let m = Meta {
        name: "q".into(),
        units: "kg kg**-1".into(),
        levels: vec![1000., 850., 500.],
        ..grid()
    };
    let mut v = View {
        analysis: Analysis::Integral {
            axis: Z,
            bounds: [1000., 500.],
        },
        ..Default::default()
    };
    v.picks[Z as usize] = Some(Pick::Mean(0, 2));
    v.picks[Time as usize] = Some(Pick::Mean(0, 1));
    let mut reads = vec![];
    let layers = slice(&v, std::slice::from_ref(&m), &[], &mut |t, z| {
        reads.push((t, z));
        let mut q = vec![[0.01, 0.02][t]; 12];
        if z == 1 {
            q[0] = f32::NAN;
            if t == 1 {
                q[1] = f32::NAN;
            }
        }
        Ok(vec![data(0, q)])
    })?;
    assert_eq!(reads, [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2)]);
    let mut f = crate::view::Frame {
        view: v,
        layers,
        ..Default::default()
    };
    crate::units::apply(std::slice::from_ref(&m), &mut f)?;
    assert_eq!(crate::units::unit(&m, &f.view, 0), "kg m⁻²");
    let layer = &f.layers[0];
    assert!(layer.values[0].is_nan());
    // 中層が欠測の2時刻目は鉛直積分全体が無効。1時刻目だけを使う。
    assert!((layer.values[1] - 500. / 9.80665).abs() < 1e-5);
    assert!((layer.values[2] - 750. / 9.80665).abs() < 1e-5);
    assert_eq!(&layer.samples.as_ref().unwrap()[..3], [0, 3, 6]);
    Ok(())
}

#[test]
fn horizontal_integrals_on_sections_use_distances_and_preserve_gaps() -> Result<()> {
    let m = grid();
    for (axis, other, bounds) in [(Lon, Lat, [270., 90.]), (Lat, Lon, [-60., 60.])] {
        let mut v = View {
            axes: [other, Z],
            analysis: Analysis::Integral { axis, bounds },
            ..Default::default()
        };
        v.picks[axis as usize] = Some(if axis == Lon {
            Pick::Mean(3, 1)
        } else {
            Pick::Mean(0, 2)
        });
        let layers = slice(&v, std::slice::from_ref(&m), &[], &mut |_, z| {
            let mut plane = vec![1.; 12];
            if z == 1 {
                plane[4] = f32::NAN;
            }
            Ok(vec![data(0, plane)])
        })?;
        let field = &layers[0].values;
        let length = (if axis == Lon { 180_f64 } else { 120_f64 }).to_radians() * 6_371_000.;
        assert!((f64::from(field[1]) - length).abs() < 1.);
        if axis == Lon {
            assert!((f64::from(field[0]) - length / 2.).abs() < 1.);
        }
        assert!(field[4].is_nan());
    }
    Ok(())
}

#[test]
fn time_integral_uses_seconds_once() -> Result<()> {
    let m = Meta {
        cell_methods: "time: mean".into(),
        bounds_time: vec![[0., 3600.], [3600., 10_800.]],
        durations: vec![3600., 7200.],
        times: vec![
            Stamp::default(),
            Stamp::default().add_seconds(3600, Default::default())?,
        ]
        .into(),
        ..grid()
    };
    let mut v = View {
        analysis: Analysis::Integral {
            axis: Time,
            bounds: [0., 10_800.],
        },
        ..Default::default()
    };
    v.picks[Time as usize] = Some(Pick::Mean(0, 1));
    let fields = slice(&v, &[m], &[], &mut |t, _| {
        Ok(vec![data(0, vec![[1., 2.][t]; 12])])
    })?;
    assert_eq!(fields[0].values[0], 18_000.);
    Ok(())
}

#[test]
fn overlaid_fields_use_their_own_cells_and_pressure_bounds() -> Result<()> {
    let mut a = grid();
    a.lon = vec![10., 20.];
    a.lat = vec![-30., 30.];
    let mut b = a.clone();
    b.bounds_z = vec![[925., 1025.], [625., 925.]];
    let mut v = View {
        overlay: Some(1),
        ..Default::default()
    };
    commands::section(
        &mut v,
        &a,
        [Lon, Time],
        &[("lat", "-30 30"), ("lev", "850 1000")],
        1,
    )?;
    let mut read = |_, z| {
        let base = 100. * z as f32;
        Ok(v.layers()
            .into_iter()
            .map(|i| data(i, vec![base, base, base + 100., base + 100.]))
            .collect())
    };
    let fields = [a, b];
    let levels = slice(&v, &fields, &[], &mut read)?;
    assert_eq!(levels[0].values[0], 100.);
    assert_eq!(levels[1].values[0], 125.);
    let areas = [vec![1., 1., 3., 3.], vec![3., 3., 1., 1.]];
    let both = slice(&v, &fields, &areas, &mut read)?;
    assert_eq!(both[0].values[0], 125.);
    assert_eq!(both[1].values[0], 100.);
    Ok(())
}

#[test]
fn common_wind_mask_and_circular_mean() -> Result<()> {
    let m = grid();
    let d = Meta {
        standard_name: "wind_from_direction".into(),
        units: "degree".into(),
        ..grid()
    };
    let mut v = View {
        wind: Some([1, 2]),
        ..View::default()
    };
    commands::section(&mut v, &m, [Lon, Lat], &[("time", "#1..#2")], 1)?;
    let f = slice(&v, &[d, m.clone(), m], &[], &mut |t, _| {
        let mut phase = vec![[359., 1.][t]; 12];
        phase[1] = [90., 270.][t];
        let mut u = vec![[2., 10.][t]; 12];
        let mut north = vec![[4., 20.][t]; 12];
        if t == 0 {
            u[0] = f32::NAN;
            u[1] = f32::NAN;
        } else {
            north[1] = f32::NAN;
        }
        Ok(vec![data(0, phase), data(1, u), data(2, north)])
    })?;
    assert_eq!(f[0].values[0], 0.);
    assert!(f[0].values[1].is_nan());
    assert_eq!((f[1].values[0], f[2].values[0]), (10., 20.));
    assert!(f[1].values[1].is_nan() && f[2].values[1].is_nan());
    assert_eq!((f[1].values[2], f[2].values[2]), (6., 12.));
    assert_eq!(&f[1].samples.as_ref().unwrap()[..3], &[1, 0, 2]);
    Ok(())
}
