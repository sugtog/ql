use super::*;
use crate::model::{Plane, Reader};
use crate::time::Calendar::Gregorian;
use crate::time::Stamp;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::sync::Arc;
use tempfile::tempdir;

struct Constant(f32);
impl Reader for Constant {
    fn read(&mut self, t: usize, z: usize) -> Result<Plane> {
        Ok(Arc::new(vec![self.0 + (t * 10 + z) as f32; 4]))
    }
}

fn source(path: &Path, name: &str, dates: &[&str], levels: &[f64], offset: f32) -> Source {
    Source {
        meta: Meta {
            name: name.into(),
            lon: vec![10., 20.],
            lat: vec![10., 20.],
            times: dates
                .iter()
                .map(|s| Stamp::parse(s, Gregorian).unwrap())
                .collect::<Vec<_>>()
                .into(),
            levels: levels.into(),
            z_unit: if levels.is_empty() {
                String::new()
            } else {
                "hPa".into()
            },
            z_down: !levels.is_empty(),
            ..Meta::default()
        },
        paths: vec![path.into()],
        reader: Box::new(Constant(offset)),
    }
}
fn path_strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| (*s).into()).collect()
}

#[test]
fn cached_months_keep_input_order_and_reject_replaced_files() -> Result<()> {
    let dir = tempdir()?;
    let cache = dir.path().join("headers");
    let mut files = Vec::new();
    for i in 0..8 {
        let path = dir.path().join(format!("month_{i}.nc"));
        fs::copy("tests/data/temp_6h.nc", &path)?;
        crate::nc::open_with_cache(&path, Some(&cache))?;
        files.push(File {
            path,
            names: vec![],
        });
    }
    let mut old = cached(&files, Some(&cache));
    assert_eq!(old.len(), files.len());
    for (entry, file) in old.iter().zip(&files) {
        let fields = entry.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(fields[0].paths, std::slice::from_ref(&file.path));
        assert_eq!(fields[0].meta.name, "t");
    }
    let new = dir.path().join("new.nc");
    fs::copy("tests/data/rain_30m.nc", &new)?;
    fs::rename(new, &files[3].path)?;
    let mut stale = old[3].take().unwrap()?;
    assert!(stale[0].read(0, 0).is_err());
    let checked = cached(&files, Some(&cache));
    assert!(checked[3].is_none());
    assert_eq!(checked.iter().flatten().count(), 7);
    let updated = crate::nc::open_with_cache(&files[3].path, Some(&cache))?;
    assert_eq!(updated[0].meta.durations, [1800., 1800.]);
    let mut refreshed = cached(&files, Some(&cache));
    let mut fields = refreshed[3].take().unwrap()?;
    assert_eq!(fields[0].meta.nt(), 2);
    assert!(fields[0].read(0, 0).is_ok());
    Ok(())
}

#[test]
#[ignore = "python tools/fixtures.py で合成 netCDF を生成してから実行"]
fn monthly_netcdf_matches_combined_file() -> Result<()> {
    let mut combined = open(&[".qa/fixtures/uvt.nc".into()])?;
    let mut split = open(&[".qa/fixtures/era5_{u, v, t}_*.nc".into()])?;
    assert!(split.warnings.is_empty(), "{:?}", split.warnings);
    assert_eq!(combined.periods, split.periods);
    assert_eq!(split.fields.len(), 3);
    assert!(wind_pair(&split.fields[0].meta, &split.fields[1].meta));
    let mut count = 0;
    for (a, b) in combined.fields.iter_mut().zip(&mut split.fields) {
        assert_eq!(a.meta, b.meta);
        for t in 0..a.meta.nt() {
            let month = if t < 2 { "202412" } else { "202501" };
            for z in 0..a.meta.nz() {
                let x = a.read(t, z)?;
                let y = b.read(t, z)?;
                let path = &b.reader.source_part(t, z).unwrap()[0];
                assert!(path.to_string_lossy().contains(month));
                assert_eq!(x.len(), y.len());
                for (&l, &r) in x.iter().zip(y.iter()) {
                    assert!(l == r || l.is_nan() && r.is_nan(), "{path:?} t={t} z={z}");
                    count += 1;
                }
            }
        }
    }
    assert_eq!(count, 3 * 4 * 3 * 7 * 12);
    Ok(())
}

#[test]
fn path_aliases_and_unmatched_patterns() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("a b.nc");
    std::fs::write(&path, [])?;
    std::fs::write(dir.path().join("._a b.nc"), [])?;
    symlink(&path, dir.path().join("link.nc"))?;
    std::fs::hard_link(&path, dir.path().join("alias.nc"))?;
    let args = vec![
        path.display().to_string(),
        format!("{}/*.nc", dir.path().display()),
        format!("{}/{{a b, missing, link}}.nc", dir.path().display()),
    ];
    let mut reads = 0;
    let mut c = load(Job::direct(&args), |p| {
        reads += 1;
        Ok(vec![source(p, "t", &[], &[], 7.)])
    })?;
    assert_eq!(reads, 1);
    assert_eq!(c.fields.len(), 1);
    assert_eq!(c.periods[0], 0..1);
    assert_eq!(c.fields[0].read(0, 0)?[0], 7.);
    assert_eq!(c.warnings.len(), 1);
    assert!(c.warnings[0].contains("missing"));
    Ok(())
}

#[test]
fn usage_and_braces() {
    for args in [
        &[][..],
        &["--"],
        &["-d"],
        &["--bad", "f.nc"],
        &["-d", "u,", "era5"],
    ] {
        assert!(validate(&path_strings(args)).is_err(), "{args:?}");
    }
    for args in [
        &["t.nc"][..],
        &["--", "-data.nc"],
        &["t.nc", "u*.nc"],
        &["-d", "era5"],
        &["-d", "u", "v", "era5"],
    ] {
        validate(&path_strings(args)).unwrap();
    }
    for args in [&["u", "v", "q"][..], &["u,v,q"], &["{u, v, q}"]] {
        assert_eq!(variables(&path_strings(args)).unwrap(), ["u", "v", "q"]);
    }
    assert_eq!(
        expand_braces("a b/{u, v}_{1, 2}.nc").unwrap(),
        ["a b/u_1.nc", "a b/u_2.nc", "a b/v_1.nc", "a b/v_2.nc"]
    );
}

#[test]
fn dataset_order_survives_adding_variables_from_the_same_file() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("multi.nc");
    fs::write(&path, [])?;
    let job = Job {
        patterns: ["T", "Q", "U", "V"]
            .map(|name| (path.display().to_string(), Some(name.to_owned())))
            .into(),
        ..Default::default()
    };
    let mut reads = 0;
    let catalog = load(job, |p| {
        reads += 1;
        Ok(["Q", "V", "U", "T"]
            .map(|name| source(p, name, &[], &[], 0.))
            .into())
    })?;
    assert_eq!(reads, 1);
    assert_eq!(
        catalog
            .fields
            .iter()
            .map(|s| s.meta.name.as_str())
            .collect::<Vec<_>>(),
        ["T", "Q", "U", "V"]
    );
    Ok(())
}

#[test]
fn variable_selection_starts_with_names_only_and_keeps_the_requested_period() -> Result<()> {
    let args = path_strings(&["-g", "era5", "all"]);
    let (catalog, inventory) = open_checked(&args, &|| Ok(()), &Default::default())?;
    assert!(catalog.fields.is_empty());
    let Inventory::Dataset { vars, .. } = inventory else {
        panic!("Google Cloud の候補がありません")
    };
    assert!(vars.contains(&("q".into(), "q".into())));
    let args = extend(&args, &path_strings(&["q"]))?;
    assert_eq!(
        extend(&args, &path_strings(&["u,v"]))?,
        ["-g", "era5", "all", "q", "u", "v"]
    );
    let args = extend(
        &path_strings(&["-d", "q", "era5"]),
        &path_strings(&["q,u", "v"]),
    )?;
    assert_eq!(args, ["-d", "q,u,v", "era5"]);
    assert!(extend(&args, &["q".into()]).is_err());
    assert_eq!(
        extend(&["a.nc".into()], &["-g".into()])?,
        ["a.nc", "--", "-g"]
    );
    Ok(())
}

#[test]
fn adding_a_file_keeps_the_previous_frame_after_a_failed_addition() -> Result<()> {
    use crate::channel::{Reply, Request};
    use crate::view::View;

    let dir = tempdir()?;
    let file = |name: &str, value: f32| -> Result<String> {
        let path = dir.path().join(format!("{name} data.ctl"));
        fs::write(
            &path,
            format!(
                "dset ^{name}.dat
undef -999
xdef 2 linear 100 1
ydef 2 linear 10 1
zdef 1 levels 850
tdef 2 linear 00z1jan2020 6hr
vars 1
{name} 1 99 Test
endvars
"
            ),
        )?;
        fs::write(
            dir.path().join(format!("{name}.dat")),
            value.to_ne_bytes().repeat(8),
        )?;
        Ok(path.display().to_string())
    };
    let t = file("t", 280.)?;
    let q = file("q", 10.)?;
    let client = crate::service::local(vec![t]);
    let next = || client.rx.recv_timeout(std::time::Duration::from_secs(5));
    assert!(matches!(next()?, Reply::Ready(..)));
    client.tx.send(Request::Extend(1, vec![q]))?;
    let Reply::Opened(1, info) = next()? else {
        panic!("追加に失敗")
    };
    assert_eq!(info.fields[0].name, "t");
    assert_eq!(info.fields[1].name, "q");
    client.tx.send(Request::Extend(
        2,
        vec![dir.path().join("missing.ctl").display().to_string()],
    ))?;
    assert!(matches!(next()?, Reply::Error(2, _)));
    client.tx.send(Request::Fetch(
        3,
        View {
            overlay: Some(1),
            t: 1,
            ..Default::default()
        },
    ))?;
    let Reply::Frame(3, frame, false) = next()? else {
        panic!("継続表示に失敗")
    };
    assert_eq!(frame.layer(0).values[0], 280.);
    assert_eq!(frame.layer(1).values[0], 10.);
    client.tx.send(Request::Exit)?;
    Ok(())
}

#[test]
fn merge_months_and_layers_without_reading_unrelated_planes() -> Result<()> {
    let d = tempdir()?;
    let files = [
        "feb.nc",
        "jan.nc",
        "jan_top.nc",
        "other.nc",
        "at_surface.nc",
        "ens.nc",
    ];
    for name in files {
        std::fs::write(d.path().join(name), [])?;
    }
    let args: Vec<_> = files
        .iter()
        .map(|s| d.path().join(s).display().to_string())
        .collect();
    let mut c = load(Job::direct(&args), |p| {
        let mut s = match p.file_name().unwrap().to_str().unwrap() {
            "feb.nc" => source(p, "u", &["2000-02-01"], &[1000.], 40.),
            "jan.nc" => source(p, "u", &["2000-01-30", "2000-01-31"], &[1000.], 10.),
            "jan_top.nc" => source(p, "u", &["2000-01-30", "2000-01-31"], &[850.], 80.),
            "other.nc" => source(p, "v", &["2000-01-31"], &[1000.], 50.),
            "at_surface.nc" => source(p, "u", &["2000-01-31"], &[], 55.),
            _ => {
                let mut s = source(p, "u", &["2000-02-01"], &[1000.], 70.);
                s.meta.variant = "member=2".to_owned();
                s
            }
        };
        s.meta.durations = vec![86_400.; s.meta.times.len()];
        for t in s.meta.times.iter() {
            let start = t.seconds(Gregorian) as f64;
            s.meta.bounds_time.push([start, start + 86_400.]);
        }
        if let Some(&value) = s.meta.levels.first() {
            s.meta.bounds_z.push([value - 10., value + 10.]);
        }
        Ok(vec![s])
    })?;
    assert!(c.warnings.is_empty(), "{:?}", c.warnings);
    assert_eq!(c.fields.len(), 4);
    let s = &mut c.fields[0];
    assert_eq!(c.periods[0], 0..3);
    assert_eq!(s.paths.len(), 3);
    assert!(s.reader.source_part(1, 1).unwrap()[0].ends_with("jan_top.nc"));
    assert!(s.reader.source_part(2, 0).unwrap()[0].ends_with("feb.nc"));
    assert!(s.reader.source_part(2, 1).is_none());
    assert_eq!(s.meta.times[1].day, 31);
    assert_eq!(s.meta.durations, [86_400.; 3]);
    assert_eq!(s.meta.bounds_time.len(), 3);
    assert_eq!(s.meta.bounds_time[1][1], s.meta.bounds_time[2][0]);
    assert_eq!(s.meta.levels, [1000., 850.]);
    assert_eq!(s.meta.bounds_z, [[990., 1010.], [840., 860.]]);
    assert_eq!(s.read(1, 0)?[1], 20.);
    assert_eq!(s.read(1, 1)?[1], 90.);
    assert_eq!(s.read(2, 0)?[1], 40.);
    assert!(s.read(2, 1)?.iter().all(|v| v.is_nan()));
    assert!(s.read(3, 0).is_err());
    assert!(s.read(1, 2).is_err());
    Ok(())
}

#[test]
fn overlap_requires_an_explicit_choice() -> Result<()> {
    let d = tempdir()?;
    for f in ["a.nc", "b.nc"] {
        std::fs::write(d.path().join(f), [])?;
    }
    let job = Job::direct(&[format!("{}/*.nc", d.path().display())]);
    let mut c = load(job, |p| {
        Ok(vec![source(
            p,
            "u",
            &["2024-01-01"],
            &[],
            if p.ends_with("a.nc") { 1. } else { 2. },
        )])
    })?;
    assert_eq!(c.fields.len(), 2);
    assert_eq!(c.fields[0].read(0, 0)?[0], 1.);
    assert_eq!(c.fields[1].read(0, 0)?[0], 2.);
    assert_ne!(c.fields[0].meta.variant, c.fields[1].meta.variant);
    assert!(
        c.warnings
            .iter()
            .any(|s| s.contains("a.nc") && s.contains("b.nc"))
    );
    Ok(())
}

#[test]
fn wind_requires_same_meaning_and_axes() {
    let u = Meta {
        name: "u".to_owned(),
        standard_name: "eastward_wind".to_owned(),
        units: "m s-1".to_owned(),
        ..Meta::default()
    };
    let v = Meta {
        name: "v".to_owned(),
        standard_name: "northward_wind".to_owned(),
        units: "m s**-1".to_owned(),
        ..Meta::default()
    };
    assert!(wind_pair(&u, &v));
    assert!(!wind_pair(&v, &u));
    for bad in [
        Meta {
            units: "K".to_owned(),
            ..v.clone()
        },
        Meta {
            variant: "initial=2020-01-01".to_owned(),
            ..v.clone()
        },
        Meta {
            levels: vec![1000.],
            ..v.clone()
        },
        Meta {
            calendar: crate::time::Calendar::NoLeap,
            ..v.clone()
        },
        Meta {
            standard_name: "grid_northward_wind".to_owned(),
            ..v.clone()
        },
        Meta {
            standard_name: "northward_sea_water_velocity".to_owned(),
            ..v.clone()
        },
        Meta {
            units: "".to_owned(),
            ..v.clone()
        },
        Meta {
            cell_methods: "time: mean".to_owned(),
            ..v.clone()
        },
        Meta {
            times: vec![Stamp::default()].into(),
            ..v.clone()
        },
    ] {
        assert!(!wind_pair(&u, &bad), "{bad:?}");
    }
}

#[test]
fn wind_requires_coincident_intervals_even_with_same_valid_time() {
    let mut u = Meta {
        name: "u".into(),
        units: "m/s".into(),
        times: vec![Stamp::default()].into(),
        cell_methods: "time: mean".into(),
        durations: vec![21_600.],
        bounds_time: vec![[0., 21_600.]],
        ..Default::default()
    };
    let v = Meta {
        name: "v".into(),
        ..u.clone()
    };
    assert!(wind_pair(&u, &v));
    u.bounds_time[0] = [-21_600., 0.];
    assert!(!wind_pair(&u, &v));
}

#[test]
fn vertical_pair_accepts_w_and_omega_but_keeps_horizontal_order() {
    let u = Meta {
        name: "u".into(),
        standard_name: "eastward_wind".into(),
        units: "m s-1".into(),
        levels: vec![1000., 850.],
        z_unit: "hPa".into(),
        z_down: true,
        ..Default::default()
    };
    let v = Meta {
        name: "v".into(),
        standard_name: "northward_wind".into(),
        units: "m s-1".into(),
        levels: u.levels.clone(),
        z_unit: u.z_unit.clone(),
        z_down: true,
        ..u.clone()
    };
    let omega = Meta {
        name: "w".into(),
        standard_name: "lagrangian_tendency_of_air_pressure".into(),
        long_name: "omega".into(),
        units: "Pa s-1".into(),
        levels: u.levels.clone(),
        z_unit: u.z_unit.clone(),
        z_down: true,
        ..Default::default()
    };
    let w = Meta {
        name: "w".into(),
        standard_name: "upward_air_velocity".into(),
        units: "m s-1".into(),
        levels: u.levels.clone(),
        z_unit: u.z_unit.clone(),
        z_down: true,
        ..Default::default()
    };
    assert_eq!(vertical_component(&omega), Some(VerticalComponent::Omega));
    assert_eq!(vertical_component(&w), Some(VerticalComponent::W));
    assert!(vertical_pair(&u, &omega));
    assert!(vertical_pair(&v, &w));
    assert!(!vertical_pair(&omega, &u));
    let mut bad = omega.clone();
    bad.levels = vec![700.];
    assert!(!vertical_pair(&u, &bad));
}

#[test]
fn explicit_alignment_keeps_exact_levels_and_archive_indices() -> Result<()> {
    let p = Path::new("one.nc");
    let a = source(
        p,
        "t",
        &[
            "2000-01-01",
            "2001-01-01",
            "2002-01-01",
            "2003-01-01",
            "2004-01-01",
        ],
        &[1000., 925., 850.],
        0.,
    );
    let b = source(
        p,
        "q",
        &["2000-01-01", "2001-01-01", "2003-01-01", "2004-01-01"],
        &[925., 700.],
        100.,
    );
    let flat = source(p, "surface", &["2001-01-01", "2003-01-01"], &[], 200.);
    let extra = source(p, "x", &[], &[], 300.);
    let mut c = Catalog {
        fields: vec![a, b, flat, extra],
        periods: vec![1..4, 0..4, 0..2, 0..1],
        warnings: vec![],
    };
    let shown = |c: &Catalog| {
        c.fields
            .iter()
            .zip(&c.periods)
            .map(|(s, p)| {
                let mut m = s.meta.clone();
                if !m.times.is_empty() {
                    m.times = m.times[p.clone()].to_vec().into();
                }
                m
            })
            .collect::<Vec<_>>()
    };
    let before = shown(&c);
    assert!(!compatible(&before[0], &before[1]));
    for bad in [&[0, 3][..], &[0, 10]] {
        assert!(align_catalog(&mut c, bad).is_err());
        assert_eq!(shown(&c), before);
    }
    let ids = [0, 1, 2];
    let aligned = align(&before, &ids)?;
    assert!(compatible(&aligned[0], &aligned[1]));
    assert!(compatible(&aligned[0], &aligned[2]));
    assert_eq!(aligned[0].levels, [925.]);
    assert_eq!(
        aligned[0].times.iter().map(|t| t.year).collect::<Vec<_>>(),
        [2001, 2003]
    );
    assert!(aligned[2].variant.contains("single level"));
    assert_eq!(aligned[3], before[3]);
    align_catalog(&mut c, &ids)?;
    assert_eq!(shown(&c), aligned);
    assert_eq!(c.periods, [1..3, 1..3, 0..2, 0..1]);
    assert_eq!(c.fields[0].meta.times[0].year, 2000);
    assert_eq!(c.fields[0].meta.times[3].year, 2004);
    assert_eq!(c.fields[0].read(2, 0)?[0], 31.);
    assert_eq!(c.fields[1].read(2, 0)?[0], 120.);
    assert_eq!(c.fields[2].read(1, 0)?[0], 210.);
    assert!(c.fields[2].read(1, 1).is_err());
    Ok(())
}

#[test]
fn alignment_rejects_disjoint_axes_and_mismatched_grids() {
    let s = source(Path::new("x.nc"), "u", &["2020-01-01"], &[925.], 1.).meta;
    for b in [
        Meta {
            levels: vec![1000.],
            ..s.clone()
        },
        Meta {
            times: vec![Stamp::parse("2020-01-02", Gregorian).unwrap()].into(),
            ..s.clone()
        },
        Meta {
            lat: vec![12., 20.],
            ..s.clone()
        },
        Meta {
            calendar: crate::time::Calendar::NoLeap,
            ..s.clone()
        },
        Meta {
            z_unit: "m".into(),
            ..s.clone()
        },
    ] {
        assert!(align(&[s.clone(), b], &[0, 1]).is_err());
    }
}

#[test]
fn height_and_unit_aliases_do_not_override_the_physics() {
    let wind = |name: &str, units: &str| Meta {
        name: name.into(),
        units: units.into(),
        ..Meta::default()
    };
    let u10 = wind("u10", "m s⁻¹");
    assert!(wind_pair(&u10, &wind("10v", "m/s")));
    assert!(!wind_pair(&u10, &wind("100v", "m/s")));
    assert!(!wind_pair(&wind("100u", "m/s"), &wind("v10", "m/s")));
    assert!(!wind_pair(&wind("u10", "m/s"), &wind("v", "m/s")));
    let mut u = wind("u", "m/s");
    let mut v = wind("v", "m/s");
    u.long_name = "10 metre U component of wind".into();
    v.long_name = "V component of wind at 100 m".into();
    assert!(!wind_pair(&u, &v));
    v.long_name = "10m V component of wind".into();
    assert!(wind_pair(&u, &v));
}

#[test]
fn several_registration_names_may_share_one_pattern() -> Result<()> {
    let d = tempdir()?;
    for f in ["u.nc", "v.nc"] {
        std::fs::write(d.path().join(f), [])?;
    }
    let pattern = format!("{}/*.nc", d.path().display());
    let job = Job {
        patterns: vec![
            (pattern.clone(), Some("u".to_owned())),
            (pattern, Some("v".to_owned())),
        ],
        ..Job::default()
    };
    let mut n = 0;
    let c = load(job, |p| {
        n += 1;
        Ok(vec![source(
            p,
            p.file_stem().unwrap().to_str().unwrap(),
            &[],
            &[],
            10.,
        )])
    })?;
    assert_eq!(n, 2);
    assert_eq!(c.fields.len(), 2);
    assert!(c.warnings.is_empty(), "{:?}", c.warnings);
    Ok(())
}

#[test]
fn date_disagreement_is_reported_without_substituting_file_dates() -> Result<()> {
    let d = tempdir()?;
    let p = d.path().join("t_202302.nc");
    std::fs::write(&p, [])?;
    let args = [p.display().to_string()];
    let c = load(Job::direct(&args), |p| {
        Ok(vec![source(p, "t", &["2024-02-03"], &[], 1.)])
    })?;
    assert!(
        c.warnings
            .iter()
            .any(|s| s.contains("202302") && s.contains("2024-02-03"))
    );
    assert_eq!(c.fields[0].meta.times[0].year, 2024);
    Ok(())
}

#[test]
fn ordered_months_keep_local_indices_after_a_late_insert() -> Result<()> {
    for insert in [false, true] {
        let mut groups = merge::Groups::default();
        let mut warnings = vec![];
        for (path, dates, value) in [
            ("jan", ["2001-01-30", "2001-01-31"], 10.),
            ("mar", ["2001-03-01", "2001-03-02"], 50.),
        ] {
            groups.add(
                source(Path::new(path), "q", &dates, &[1000., 850.], value),
                &mut warnings,
            );
        }
        if insert {
            groups.add(
                source(Path::new("feb"), "q", &["2001-02-01"], &[1000., 850.], 30.),
                &mut warnings,
            );
        }
        assert!(warnings.is_empty());
        let mut sources = groups.finish();
        assert_eq!(sources.len(), 1);
        let s = &mut sources[0];
        let mut expected = vec![("jan", 11.), ("jan", 21.), ("mar", 51.), ("mar", 61.)];
        if insert {
            expected.insert(2, ("feb", 31.));
        }
        assert_eq!(s.meta.nt(), expected.len());
        for (t, (name, value)) in expected.into_iter().enumerate() {
            assert_eq!(s.reader.read(t, 1)?[0], value);
            assert_eq!(s.reader.source_part(t, 1).unwrap()[0], Path::new(name));
        }
    }
    Ok(())
}
