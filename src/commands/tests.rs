use super::*;
use crate::time::Calendar;

fn meta() -> Meta {
    let first = Stamp::parse("2025-01-01-1000Z", Calendar::Gregorian).unwrap();
    Meta {
        lon: (0..12).map(|i| i as f64 * 30.).collect(),
        lat: vec![-50., -5., 0., 5., 50.],
        levels: vec![1000., 925., 850.],
        z_unit: "hPa".into(),
        z_down: true,
        times: (0..8)
            .map(|i| first.add_seconds(i * 21600, Calendar::Gregorian).unwrap())
            .collect::<Vec<_>>()
            .into(),
        cyclic: true,
        ..Meta::default()
    }
}

#[test]
fn short_commands_and_numbering() -> Result<()> {
    let m = meta();
    let mut view = View::default();
    apply(&mut view, &m, "lon 60 150", 1)?;
    apply(&mut view, &m, "lat 10S 10N", 1)?;
    apply(&mut view, &m, "lev 850", 1)?;
    assert_eq!(view.region, [60., 150., -10., 10.]);
    assert_eq!(view.z, 2);
    for (base, number) in [(1, 3), (0, 2)] {
        for text in [
            "850".into(),
            "850hPa".into(),
            "85000 Pa".into(),
            format!("#{number}"),
        ] {
            assert_eq!(locate(&m, Axis::Z, &text, base)?, 2);
        }
        for clock in [
            "2025-01-01-1000Z",
            "2025/1/1 10:00Z",
            "2025-01-01T19:00+09:00",
        ] {
            apply(&mut view, &m, &format!("time {clock}"), base)?;
            assert_eq!(view.t, 0);
        }
        apply(&mut view, &m, &format!("time #{number}"), base)?;
        assert_eq!(view.t, 2);
    }
    apply(&mut view, &m, "lon 170°E 170°W", 1)?;
    assert_eq!(&view.region[..2], &[170., 190.]);
    apply(&mut view, &m, "world", 1)?;
    assert_eq!(view.region, WORLD);
    assert_eq!((view.t, view.z), (2, 2));
    Ok(())
}

#[test]
fn invalid_commands_and_missing_values_never_move() {
    let m = meta();
    let mut v = View::default();
    for text in [
        "",
        "lon 360 0",
        "lon 1 29",
        "lat 1 -1",
        "lat 5E 10N",
        "lat -95 90",
        "lon -180 300",
        "lon 1 2 3",
        "lat -1S 30N",
        "lat NaN 10",
        "lat -inf 10",
        "time #0",
        "time #+1",
        "time #9",
        "lev #4",
        "time 2025-01-01-1300Z",
        "lev 851",
        "lev NaN",
        "lev 850m",
        "world now",
        "not a command",
    ] {
        assert!(apply(&mut v, &m, text, 1).is_err(), "{text}");
        assert_eq!(v, View::default());
    }
    let error = apply(&mut v, &m, "lev 851", 1).unwrap_err().to_string();
    assert!(error.contains("850") && error.contains("925"));
    assert!(step(&mut v, &Meta::default(), Axis::Time, 1).is_err());
    assert!(
        apply(&mut v, &m, "lev #3", 0)
            .unwrap_err()
            .to_string()
            .contains("#0")
    );
}

#[test]
fn cross_sections_and_sliding_windows() -> Result<()> {
    let m = meta();
    let mut v = View::default();
    section(
        &mut v,
        &m,
        [Axis::Lon, Axis::Time],
        &[("lat", "10S 10N"), ("lev", "850")],
        1,
    )?;
    assert_eq!(v.pick(Axis::Lat), Pick::Mean(1, 3));
    assert_eq!(v.z, 2);
    step(&mut v, &m, Axis::Time, 1)?;
    assert_eq!(v.ref_axis, Some(Axis::Time));
    assert_eq!(v.t, 1);
    assert!(apply(&mut v, &m, "lat -50 50", 1).is_err());
    section(
        &mut v,
        &m,
        [Axis::Lat, Axis::Z],
        &[("lon", "325 35"), ("time", "#2..#4")],
        1,
    )?;
    assert_eq!(v.pick(Axis::Lon), Pick::Mean(11, 1));
    assert_eq!(positions(&v, &m, Axis::Time), 6);
    assert_eq!(v.pick(Axis::Time), Pick::Mean(1, 3));
    step(&mut v, &m, Axis::Time, -1)?;
    assert_eq!(v.pick(Axis::Time), Pick::Mean(0, 2));
    at(&mut v, &m, Axis::Time, 5)?;
    assert_eq!(v.pick(Axis::Time), Pick::Mean(5, 7));
    let old = v.clone();
    step(&mut v, &m, Axis::Time, 1)?;
    assert_eq!(old, v);
    assert!(apply(&mut v, &m, "time #4", 1).is_err());
    assert!(section(&mut v, &m, [Axis::Lon, Axis::Z], &[("lat", "1")], 1).is_err());
    assert_eq!(old, v);
    section(
        &mut v,
        &m,
        [Axis::Z, Axis::Time],
        &[("lat", "0"), ("lon", "60E 100E")],
        1,
    )?;
    assert_eq!(v.pick(Axis::Lon), Pick::Mean(2, 3));
    apply(&mut v, &m, "lev 1000", 1)?;
    assert_eq!(v.ref_axis, Some(Axis::Z));
    assert_eq!(v.z, 0);
    Ok(())
}

#[test]
fn playback_end_inclusive_duration_exclusive() -> Result<()> {
    let m = meta();
    for (start, end) in [
        ("#1", "#4"),
        ("", " +4"),
        ("#1", "+4 frames"),
        ("2025-01-01-1000Z", "+1d"),
        ("#1", "+24 h"),
        ("#1", "2025/1/2 04:00Z"),
    ] {
        let p = playback(&m, start, end, "", 1)?;
        assert_eq!((p.start, p.end, p.fps), (0, 3, 2.));
    }
    let p = playback(&m, "#1", "#7", "0.2 s", 0)?;
    assert_eq!((p.start, p.end, p.fps), (1, 7, 5.));
    let p = playback(&m, "", "", "5fps", 1)?;
    assert_eq!((p.start, p.end, p.fps), (0, 7, 5.));
    for (start, end, speed) in [
        ("#6", "+4", ""),
        ("#5", "#2", ""),
        ("#1", "+0", ""),
        ("", "", "-1 fps"),
        ("", "", "0s"),
        ("", "", "NaN"),
    ] {
        assert!(playback(&m, start, end, speed, 1).is_err());
    }
    Ok(())
}

#[test]
fn exact_locations_never_snap_and_fractional_grid_roundtrips() -> Result<()> {
    let mut m = meta();
    assert!(locate(&m, Axis::Z, "850.00001", 1).is_err());
    m.levels[2] = 850.00001;
    assert!(locate(&m, Axis::Z, "850", 1).is_err());
    assert!(locate(&m, Axis::Lon, "359.999999", 1).is_err());
    m.lon = vec![355., 360., 365.];
    assert_eq!(locate(&m, Axis::Lon, "5W", 1)?, 0);
    assert_eq!(locate(&m, Axis::Lon, "0", 1)?, 1);
    assert_eq!(locate(&m, Axis::Lon, "5E", 1)?, 2);
    m.lon = vec![360. + f64::from(-90.05_f32), 360., 365.];
    assert_eq!(locate(&m, Axis::Lon, "90.05W", 1)?, 0);
    m.lat = vec![f64::from(-7.95_f32), f64::from(7.95_f32)];
    assert_eq!(locate(&m, Axis::Lat, "7.95S", 1)?, 0);
    assert_eq!(locate(&m, Axis::Lat, "7.95N", 1)?, 1);
    m.levels = vec![0., 500., 1000.];
    m.z_unit = "m".into();
    m.z_down = false;
    assert_eq!(locate(&m, Axis::Z, "0.5 km", 1)?, 1);
    assert!(locate(&m, Axis::Z, "850hPa", 1).is_err());
    Ok(())
}

#[test]
fn every_axis_pair_and_transpose_has_independent_fixed_coordinates() -> Result<()> {
    let m = meta();
    let fixed = [
        ("lon", "30", "30 90", 1, 3),
        ("lat", "5S", "5S 5N", 1, 3),
        ("time", "#2", "2025/1/1 16:00Z..2025/1/2 04:00Z", 1, 3),
        ("lev", "925", "925 hPa 850 hPa", 1, 2),
    ];
    for x in Axis::ALL {
        for y in Axis::ALL {
            if x == y {
                continue;
            }
            let mut v = View::default();
            let axes = [x, y];
            let remaining: Vec<_> = Axis::ALL
                .into_iter()
                .filter(|a| !axes.contains(a))
                .collect();
            for choices in 0..4 {
                let picks: Vec<_> = remaining
                    .iter()
                    .enumerate()
                    .map(|(i, a)| {
                        let (name, p, mean, _, _) = fixed[*a as usize];
                        (name, if choices & (1 << i) == 0 { p } else { mean })
                    })
                    .collect();
                section(&mut v, &m, axes, &picks, 1)?;
                for (i, &a) in remaining.iter().enumerate() {
                    let (_, _, _, f, l) = fixed[a as usize];
                    let pick = if choices & (1 << i) == 0 {
                        Pick::Point(f)
                    } else {
                        Pick::Mean(f, l)
                    };
                    assert_eq!(v.pick(a), pick);
                }
            }
        }
    }
    Ok(())
}

#[test]
fn irregular_elapsed_time_uses_recorded_calendar() -> Result<()> {
    let mut m = meta();
    m.calendar = Calendar::Day360;
    m.times = [0, 12, 24, 36, 48]
        .into_iter()
        .map(|h| Stamp::parse("2025-02-30", m.calendar)?.add_seconds(3600 * h, m.calendar))
        .collect::<Result<Vec<_>>>()?
        .into();
    assert_eq!(locate(&m, Axis::Time, "2025/3/1 00:00Z", 1)?, 2);
    std::sync::Arc::make_mut(&mut m.times).remove(1);
    let p = playback(&m, "#1", "+36h", "", 1)?;
    assert_eq!((p.start, p.end), (0, 1));
    assert_eq!(playback(&m, "#1", "+3", "", 1)?.end, 2);
    Ok(())
}

#[test]
fn changing_range_expands_statistics_only_if_needed() -> Result<()> {
    let m = meta();
    let mut v = View::default();
    region(&mut v, &m, [-40., 40., -10., 10.])?;
    let area = v.region;
    v.range_region = Some(area);
    apply(&mut v, &m, "lon 330 30", 1)?;
    assert_eq!(v.range_region, Some(area));
    assert_eq!(&v.region[..2], &[330., 390.]);
    apply(&mut v, &m, "lat -5 45", 1)?;
    assert_eq!(v.range_region, Some(v.region));
    let old = v.clone();
    for rect in [
        [25., 28., -1., 1.],
        [-30., 30., 45., 46.],
        [0., 0., -90., 90.],
        [10., 80., 0., 91.],
        [0., 361., -1., 1.],
        [f64::NAN, 30., -10., 10.],
    ] {
        assert!(region(&mut v, &m, rect).is_err());
        assert_eq!(v, old);
    }
    apply(&mut v, &m, "world", 1)?;
    assert_eq!(v.region, WORLD);
    assert!(v.range_region.is_none());
    Ok(())
}

#[test]
fn imerg_decimal_coords_include_both_endpoints() -> Result<()> {
    // 0.1°刻みを単精度で生成した座標には、小数を直接f32に丸めた値とは1段違うものがある。
    let fields = crate::open_file(std::path::Path::new("tests/data/rain_30m.nc"))?;
    let m = &fields[0].meta;
    for a in [Axis::Lon, Axis::Lat] {
        let coords = a.coords(m);
        for (i, x) in coords.iter().enumerate() {
            assert_eq!(locate(m, a, &format!("{x:.2}"), 1)?, i);
        }
    }
    assert_eq!(
        fixed_pick(m, Axis::Lon, "90.05..90.55", 1)?,
        Pick::Mean(0, 5)
    );
    assert_eq!(fixed_pick(m, Axis::Lat, "0.05..0.15", 1)?, Pick::Mean(0, 1));
    assert!(locate(m, Axis::Lon, "90.051", 1).is_err());
    Ok(())
}
