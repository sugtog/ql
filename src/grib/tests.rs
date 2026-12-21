use super::*;
use crate::grid::normalize;

#[test]
fn scan_orders() {
    let v = [1., 2., 3., 4., 5., 6.];
    assert_eq!(grid::unpack(&v, 3, 2, 0), [4., 5., 6., 1., 2., 3.]);
    assert_eq!(grid::unpack(&v, 3, 2, 64 | 128), [3., 2., 1., 6., 5., 4.]);
    assert_eq!(
        grid::unpack(&v, 3, 2, 32 | 64 | 16),
        [1., 4., 5., 2., 3., 6.]
    );
}

fn fixture(name: &str) -> Result<Vec<Source>> {
    open(&Path::new(".qa/grib").join(name))?
        .into_iter()
        .map(normalize)
        .collect()
}
fn compare(a: &[f32], b: &[f32]) {
    assert_eq!(a.len(), b.len());
    for (i, (&a, &b)) in a.iter().zip(b).enumerate() {
        assert!(a == b || (a.is_nan() && b.is_nan()), "i={i}: {a} != {b}");
    }
}

#[test]
#[ignore = "python tools/grib_samples.py + ecCodes"]
fn four_formats() -> Result<()> {
    let root = Path::new(".qa/grib");
    let mut nc = normalize(crate::nc::open(&root.join("t.nc"))?.pop().unwrap())?;
    let mut ctl = normalize(crate::ctl::open(&root.join("t.ctl"))?.pop().unwrap())?;
    for s in [&nc, &ctl] {
        assert_eq!(s.meta.times.len(), 4);
        assert_eq!(s.meta.levels, [1000., 925., 850.]);
        assert_eq!(s.meta.name, "t");
        assert_eq!(s.meta.units, "K");
    }
    for name in ["t.grib1", "t.grib2"] {
        let mut fields = fixture(name)?;
        assert_eq!(fields.len(), 1);
        let s = &mut fields[0];
        assert_eq!(s.meta.name, "t");
        assert_eq!(s.meta.units, "K");
        assert_eq!(s.meta.z_unit, "hPa");
        assert!(s.meta.cyclic);
        for m in [&nc.meta, &ctl.meta] {
            assert_eq!(s.meta.times, m.times);
            assert_eq!(s.meta.levels, m.levels);
            assert_eq!(s.meta.lat, m.lat);
            assert_eq!(s.meta.lon, m.lon);
        }
        let mut missing = 0;
        for t in 0..4 {
            for z in 0..3 {
                let a = s.read(t, z)?;
                let b = nc.read(t, z)?;
                let c = ctl.read(t, z)?;
                compare(&a, &b);
                compare(&a, &c);
                missing += a.iter().filter(|x| x.is_nan()).count();
            }
        }
        assert_eq!(missing, 1);
        assert!(s.read(0, 0)?[14].is_nan());
        assert_eq!(s.read(3, 2)?[39], 380.);
    }
    Ok(())
}

#[test]
#[ignore = "python tools/grib_samples.py + ecCodes"]
fn scan_mask_and_gauss() -> Result<()> {
    let expected = fixture("t.grib2")?[0].read(0, 0)?;
    for (ed, n) in [(1, 8), (2, 16)] {
        let mut fields = fixture(&format!("scan.grib{ed}"))?;
        assert_eq!(fields.len(), 1);
        let s = &mut fields[0];
        assert_eq!(s.meta.nt(), n);
        for t in 0..n {
            compare(&s.read(t, 0)?, &expected);
        }
        let mut s = fixture(&format!("mask.grib{ed}"))?.pop().unwrap();
        let first = s.read(0, 0)?;
        assert_eq!(first[13], 9999.);
        assert!(first[14].is_nan());
        assert!(s.read(1, 0)?.iter().all(|v| v.is_nan()));
        assert!(s.read(2, 0)?.iter().all(|v| *v == 9999.));
        let mut s = fixture(&format!("regular_gg_pl.grib{ed}"))?.pop().unwrap();
        assert_eq!((s.meta.nx(), s.meta.ny()), (128, 64));
        assert!(s.meta.cyclic);
        assert_eq!(s.meta.lon[1], 2.8125);
        assert!((s.meta.lat[0] + 87.86379884).abs() < 1e-6);
        assert_eq!(s.read(0, 0)?.len(), 8192);
    }
    for kind in ["rotated_ll", "reduced_gg"] {
        let result = fixture(&format!("{kind}_pl.grib2"));
        assert!(format!("{:#}", result.err().unwrap()).contains(kind));
    }
    Ok(())
}

#[test]
#[ignore = "python tools/grib_samples.py + ecCodes"]
fn forecast_and_members() -> Result<()> {
    for ed in [1, 2] {
        let layers = fixture(&format!("levels.grib{ed}"))?;
        assert_eq!(layers[0].meta.times[0].to_string(), "2024-03-01 00:00Z");
        assert_eq!(layers[0].meta.levels, [850., 0.5]);
        assert_eq!(layers[1].meta.bounds_z, [[500., 850.]]);
        let fields = fixture(&format!("fc.grib{ed}"))?;
        assert_eq!(fields.len(), 4);
        let m: Vec<_> = fields.iter().map(|s| &s.meta).collect();
        assert_eq!(m[0].times.len(), 2);
        assert_eq!(m[1].times.len(), 2);
        assert_eq!(m[0].times[1], m[1].times[0]);
        assert_ne!(m[0].variant, m[1].variant);
        assert_eq!(m[2].cell_methods, "time: sum");
        assert_eq!(m[2].durations, [21600.]);
        let end = m[2].times[0].seconds(Calendar::Gregorian) as f64;
        assert_eq!(m[2].bounds_time, [[end - 21600., end]]);
        assert_eq!(m[3].times[0].to_string(), "2024-12-31 12:30Z");
    }
    let fields = fixture("members.grib2")?;
    assert_eq!(fields.len(), 4);
    assert!(crate::catalog::wind_pair(&fields[0].meta, &fields[1].meta));
    assert!(!crate::catalog::wind_pair(&fields[0].meta, &fields[3].meta));
    let mut fields = fixture("wind.grib2")?;
    assert_eq!(fields.len(), 2);
    assert!(crate::catalog::wind_pair(&fields[0].meta, &fields[1].meta));
    assert_eq!(fields[1].read(0, 0)?[0], -260.);
    assert_eq!(fields[0].read(0, 0)?[0], 260.);
    Ok(())
}

#[test]
#[ignore = "python tools/grib_samples.py + ecCodes"]
fn index_checks_input_and_corruption() -> Result<()> {
    use std::fs;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("temp.grib");
    let cache = Some(dir.path().into());
    fs::copy(".qa/grib/t.grib2", &path)?;
    let file = File::new(&path)?;
    let index = index::Index::new(&path, &file, cache.clone())?.unwrap();
    let series = scan(&file, &|| Ok(()))?;
    index.save(&series);
    let cached = index.read().unwrap();
    let mut s = normalize(cached.into_iter().next().unwrap().finish(&file, &path))?;
    assert_eq!(s.read(3, 2)?[39], 380.);
    fs::copy(".qa/grib/mask.grib2", &path)?;
    assert!(s.read(0, 0).is_err());
    let fresh = File::new(&path)?;
    let new_index = index::Index::new(&path, &fresh, cache)?.unwrap();
    assert!(new_index.read().is_none());
    new_index.save(&scan(&fresh, &|| Ok(()))?);
    let index_path = fs::read_dir(dir.path())?
        .flatten()
        .map(|f| f.path())
        .find(|p| p.extension().is_some_and(|e| e == "grib-index"))
        .unwrap();
    let mut bytes = fs::read(&index_path)?;
    bytes[16] ^= 1;
    fs::write(index_path, &bytes)?;
    assert!(new_index.read().is_none());
    Ok(())
}
