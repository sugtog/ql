use super::open;
use crate::model::Meta;
use std::path::Path;
use tempfile::tempdir;

#[test]
fn cell_methods_follow_the_actual_time_axis() {
    for name in ["time", "forecast_valid", "record"] {
        let raw = format!("area: mean {name} : mean (interval: 6 hours)");
        let methods = super::time_methods(&raw, "forecast_valid", Some("record"));
        assert_eq!(methods, "area: mean time: mean (interval: 6 hours)");
    }
    let raw = "forecast_reference_time: point";
    assert_eq!(super::time_methods(raw, "time", None), raw);
}

#[test]
fn read_lon_lat_in_row_major_order() -> anyhow::Result<()> {
    let mut fields = open(Path::new("tests/data/temp_6h.nc"))?;
    assert_eq!(fields.len(), 1);
    let src = &mut fields[0];
    assert_eq!(src.meta.name, "t");
    assert_eq!(src.meta.standard_name, "air_temperature");
    assert_eq!(src.meta.units, "K");
    assert_eq!(src.meta.levels, [850.0, 925.0, 1000.0]);
    assert_eq!((src.meta.nx(), src.meta.ny()), (64, 32));
    assert_eq!(src.meta.nt(), 8);
    assert_eq!(src.meta.times[4].to_string(), "2023-01-01 00:00Z");
    assert_eq!(src.read(0, 0)?[2 * 64 + 3], 245.4266);
    assert_eq!(src.read(7, 2)?[21 * 64 + 60], 285.73425);
    assert!(src.read(8, 0).is_err());
    assert!(src.read(0, 3).is_err());
    Ok(())
}

#[test]
fn point_blocks_match_normalized_planes_and_reject_a_changed_file() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("series.nc");
    std::fs::copy("tests/data/temp_6h.nc", &path)?;
    // 経度・緯度の順が逆の入力。気圧面の並べ替えとヘッダ再利用も通す。
    let read = || -> anyhow::Result<super::PointBlock> {
        let mut src =
            crate::grid::normalize(super::open_with_cache(&path, Some(dir.path()))?.remove(0))?;
        let block = src.reader.point_block(1..7, 0, 4, 3)?.unwrap();
        let copy: super::PointBlock = bincode::deserialize(&bincode::serialize(&block)?)?;
        assert_eq!(copy.len(), 6);
        let expected = (1..7)
            .map(|t| src.read(t, 0).map(|p| p[3 * 64 + 4]))
            .collect::<anyhow::Result<Vec<_>>>()?;
        assert_eq!(copy.read()?, expected);
        Ok(copy)
    };
    read()?;
    let previous = read()?;
    let next = dir.path().join("next.nc");
    std::fs::copy("src/nc/packed.nc", &next)?;
    std::fs::rename(next, path)?;
    assert!(previous.read().is_err());
    Ok(())
}

#[test]
fn imerg_retains_zero_and_time_bounds() -> anyhow::Result<()> {
    let mut fields = open(Path::new("tests/data/rain_30m.nc"))?;
    assert_eq!(fields.len(), 1);
    let src = &mut fields[0];
    assert_eq!(src.meta.durations, [1800.0, 1800.0]);
    assert!(src.meta.levels.is_empty());
    assert_eq!(src.meta.times[1].to_string(), "2024-06-01 00:30Z");
    let grid = src.read(1, 0)?;
    assert_eq!(grid.iter().filter(|&&v| v == 0.0).count(), 6867);
    assert!((grid[60 * 100 + 21] - 16.54).abs() < 1e-6);
    assert!(src.read(0, 1).is_err());
    Ok(())
}

#[test]
fn classic_masks_packed_values_before_scaling() -> anyhow::Result<()> {
    // tools/fixtures.py の edge_cases で生成した NETCDF3_CLASSIC。
    let mut fields = open(Path::new("src/nc/packed.nc"))?;
    let plane = fields[0].read(0, 0)?;
    assert_eq!(plane[..4], [250.0, 250.5, 252.0, 255.0]);
    // _FillValue, missing_value, valid_min 未満、valid_max 超過。
    assert!(plane[4..].iter().all(|x| x.is_nan()));
    let data = &mut fields[0].reader;
    assert_eq!(data.point_block(0..1, 0, 1, 0)?.unwrap().read()?, [250.5]);
    assert!(data.point_block(0..1, 0, 0, 1)?.unwrap().read()?[0].is_nan());
    Ok(())
}

#[test]
fn daily_temperature_matches_four_samples_per_day() -> anyhow::Result<()> {
    let mut days = open(Path::new("tests/data/temp_day.nc"))?;
    let mut hours = open(Path::new("tests/data/temp_6h.nc"))?;
    let (day, six) = (&mut days[0], &mut hours[0]);
    assert_eq!(day.meta.durations, [86400., 86400.]);
    for t in 0..day.meta.nt() {
        assert_eq!(day.meta.times[t], six.meta.times[4 * t]);
        for z in 0..day.meta.nz() {
            let avg = day.read(t, z)?;
            let frames = (4 * t..4 * t + 4)
                .map(|i| six.read(i, z))
                .collect::<anyhow::Result<Vec<_>>>()?;
            for (i, &value) in avg.iter().enumerate() {
                let sum: f64 = frames.iter().map(|arr| f64::from(arr[i])).sum();
                assert_eq!(value, (sum / 4.) as f32);
            }
        }
    }
    Ok(())
}

#[test]
fn float_days_radian_grid_and_distinct_wind_members() -> anyhow::Result<()> {
    // 合成標本。各時刻は1日の 1/48 刻み、座標とセル境界はラジアン。
    let fields = open(Path::new("src/nc/coords.nc"))?;
    let (u, v) = (&fields[0].meta, &fields[1].meta);
    assert_eq!(u.times.len(), 48);
    assert_eq!(u.durations, [1800.; 48]);
    for (i, t) in u.times.iter().enumerate() {
        assert_eq!(
            t.seconds(u.calendar) - u.times[0].seconds(u.calendar),
            i as i64 * 1800
        );
    }
    assert_eq!(u.lon, [0., 90., 180., 270.]);
    assert!((u.lat[0] + 30.).abs() < 1e-12);
    assert_eq!(u.bounds_lon[0], [-45., 45.]);
    assert!((u.bounds_lat[1][1] - 60.).abs() < 1e-12);
    // NC_STRING のスカラーと、NC_CHAR の固定長文字列。
    assert_eq!(u.variant, "member_u=ctrl");
    assert_eq!(v.variant, "member_v=pt01");
    Ok(())
}

#[test]
fn cached_header_does_not_open_a_bad_file_until_read() -> anyhow::Result<()> {
    let files = tempdir()?;
    let cache = tempdir()?;
    let path = files.path().join("cached.nc");
    std::fs::write(&path, b"not a netCDF file")?;
    let identity = super::identity(&path)?;
    let meta = Meta {
        name: "t".into(),
        units: "K".into(),
        lon: vec![0., 1.],
        lat: vec![-1., 1.],
        ..Meta::default()
    };
    crate::catalog::headers::save(&path, identity, [meta], cache.path())?;

    let fields = super::open_with_cache(&path, Some(cache.path()))?;
    assert_eq!(fields[0].meta.name, "t");
    let mut field = fields.into_iter().next().unwrap();
    assert!(field.read(0, 0).is_err());
    Ok(())
}
