use super::*;
use crate::{grid, time::Calendar};
use std::fs;
use tempfile::tempdir;

const CTL: &str = "DSET ^%y4/%y2-%mc-%m2.dat
title known fields
UNDEF -9.999e3
OPTIONS YREV ZREV TEMPLATE
FILEHEADER 5
xdef 3 linear 130 1.25
ydef 3 levels
  -35 0
  52.25
zdef 3 levels 1000 850 500
tdef 4 linear 18:30Z31DEC24 3hr
vars 3
  SLP 0 99 Mean sea level pressure [hPa]
  T   3 99 Air temperature [K]
* not a variable
  Q   2 0 Specific humidity [kg kg-1]
endvars
";

fn marker(bytes: usize, big: bool, n: u64) -> Vec<u8> {
    if big {
        n.to_be_bytes()[8 - bytes..].to_vec()
    } else {
        n.to_le_bytes()[..bytes].to_vec()
    }
}
fn two_months(dir: &Path, big: bool, bytes: usize) -> Result<PathBuf> {
    let ctl = dir.join("example.ctl");
    let endian = if big { "big_endian" } else { "little_endian" };
    let sequential = if bytes != 0 { "SEQUENTIAL" } else { "" };
    fs::write(&ctl, format!("OPTIONS {endian} {sequential}\r\n{CTL}"))?;
    let tag = marker(bytes, big, 36);
    for (month, file) in ["2024/24-dec-12.dat", "2025/25-jan-01.dat"]
        .iter()
        .enumerate()
    {
        let bin = dir.join(file);
        fs::create_dir_all(bin.parent().unwrap())?;
        let mut data = b"start".to_vec();
        for t in month * 2..month * 2 + 2 {
            for (v, nz) in [1, 3, 2].iter().enumerate() {
                for z in (0..*nz).rev() {
                    data.extend(&tag);
                    for y in (0..3).rev() {
                        for x in 0..3 {
                            let value = if [t, v, z, y, x] == [3, 1, 2, 1, 0] {
                                -9999.0
                            } else {
                                (t * 1000 + v * 100 + z * 20 + y * 3 + x) as f32 + 0.25
                            };
                            data.extend(if big {
                                value.to_be_bytes()
                            } else {
                                value.to_le_bytes()
                            });
                        }
                    }
                    data.extend(&tag);
                }
            }
        }
        fs::write(bin, data)?;
    }
    Ok(ctl)
}

#[test]
fn mixed_variables_split_by_month() -> Result<()> {
    let dir = tempdir()?;
    for big in [false, true] {
        for bytes in [0, 4, 8] {
            let ctl = two_months(dir.path(), big, bytes)?;
            let mut sources = open(&ctl)?
                .into_iter()
                .map(grid::normalize)
                .collect::<Result<Vec<_>>>()?;
            assert_eq!(sources.len(), 3);
            assert_eq!(sources[0].paths.len(), 3);
            assert_eq!(sources[0].paths[0], ctl);
            assert_eq!(sources[1].meta.name, "T");
            assert_eq!(sources[1].meta.units, "K");
            assert_eq!(sources[2].meta.units, "kg kg-1");
            for (v, s) in sources.iter_mut().enumerate() {
                let nz = [0, 3, 2][v];
                let m = &s.meta;
                assert_eq!(m.lon, [130., 131.25, 132.5]);
                assert_eq!(m.lat, [-35., 0., 52.25]);
                assert_eq!(m.levels, [1000., 850., 500.][..nz]);
                assert_eq!(m.times[2].to_string(), "2025-01-01 00:30Z");
                for t in [3, 0, 1, 2] {
                    for z in 0..nz.max(1) {
                        let paths = s.reader.source_part(t, z).unwrap();
                        assert_eq!(paths[0], ctl);
                        assert_eq!(paths[1], s.paths[1 + t / 2]);
                        let p = s.read(t, z)?;
                        assert_eq!(p.len(), 9);
                        for (j, &value) in p.iter().enumerate() {
                            if [t, v, z, j] == [3, 1, 2, 3] {
                                assert!(value.is_nan())
                            } else {
                                assert_eq!(value, (t * 1000 + v * 100 + z * 20 + j) as f32 + 0.25)
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}
#[test]
fn invalid_records_are_not_displayed() -> Result<()> {
    let dir = tempdir()?;
    for bytes in [4, 8] {
        for damage in ["head", "tail", "short", "long"] {
            let ctl = two_months(dir.path(), true, bytes)?;
            let bin = dir.path().join("2025/25-jan-01.dat");
            let mut data = fs::read(&bin)?;
            let record = 5 + 5 * (36 + bytes * 2);
            match damage {
                "head" => data[record + bytes - 1] ^= 1,
                "tail" => data[record + 2 * bytes + 35] ^= 1,
                "short" => {
                    data.pop();
                }
                _ => data.push(0),
            }
            fs::write(&bin, data)?;
            let err = open(&ctl).err().expect("bad record").to_string();
            assert!(err.contains("25-jan-01.dat"), "{err}");
        }
    }
    Ok(())
}
#[test]
fn rejects_unsupported_layout_at_the_line() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("bad.ctl");
    for (before, after) in [
        ("title known fields", "PDEF 300 200 LCC ..."),
        ("99 Air", "-1,20 Air"),
        ("T   3", "T   4"),
        ("TEMPLATE", "TEMPLATE unsupported"),
        ("%y4", "%t1"),
        ("3hr", "0hr"),
    ] {
        let line = CTL.lines().position(|s| s.contains(before)).unwrap() + 1;
        fs::write(&path, CTL.replace(before, after))?;
        let error = open(&path).err().expect("unsupported directive");
        let message = format!("{error:#}");
        assert!(
            message.contains(&format!(":{line}")) && message.contains(after),
            "{message}"
        );
    }
    Ok(())
}
#[test]
fn time_axis_and_template() -> Result<()> {
    let a = clock::axis("3 LINEAR 2:03Z28feb00 1dy", Calendar::NoLeap)?;
    assert_eq!(a[1].to_string(), "2000-03-01 02:03Z");
    assert_eq!(
        clock::expand("%y4/%y2-%m1-%m2-%mc-%d1-%d2-%h1-%h2-%h3-%n2", a[1])?,
        "2000/00-3-03-mar-1-01-2-02-002-03"
    );
    let b = clock::axis("3 LINEAR 23:45Z28feb2000 30mn", Calendar::Gregorian)?;
    assert_eq!(b[1].to_string(), "2000-02-29 00:15Z");
    for (args, date) in [
        ("2 LINEAR dec49 1mo", "2050-01-01 00:00Z"),
        ("2 LINEAR jan50 2yr", "1952-01-01 00:00Z"),
    ] {
        assert_eq!(clock::axis(args, Calendar::Gregorian)?[1].to_string(), date);
    }
    Ok(())
}

#[test]
fn grads_binary_missing_range_includes_its_boundaries() -> Result<()> {
    let dir = tempdir()?;
    let ctl = dir.path().join("missing.ctl");
    let text = "dset ^test.bin
undef -100000
xdef 3 linear 0 90
ydef 3 linear -90 90
zdef 1 linear 1 1
tdef 1 linear 0z1jan2024 1dy
vars 1
foo 0 99 TEST
endvars";
    let data = [
        -100002.,
        -100001.,
        -100000.,
        -99999.,
        -99998.,
        -1.,
        0.,
        f32::INFINITY,
        f32::NAN,
    ];
    fs::write(&ctl, text)?;
    fs::write(
        dir.path().join("test.bin"),
        data.into_iter()
            .flat_map(f32::to_ne_bytes)
            .collect::<Vec<_>>(),
    )?;
    let mut fields = open(&ctl)?;
    let p = fields[0].read(0, 0)?;
    for (i, &v) in p.iter().enumerate() {
        if matches!(i, 1..=3 | 7 | 8) {
            assert!(v.is_nan(), "{i} {v}")
        } else {
            assert_eq!(v, data[i]);
        }
    }
    Ok(())
}

#[test]
fn attribute_comments_distinguish_height_from_pressure() -> Result<()> {
    let temp = tempdir()?;
    let path = two_months(temp.path(), false, 0)?;
    let text = fs::read_to_string(&path)?;
    for (units, z, down, expected) in [
        ("m", "10 1000 3000", false, [10., 1000., 3000.]),
        ("Pa", "100000 85000 50000", true, [1000., 850., 500.]),
        ("1", "1 0.8 0.1", true, [1., 0.8, 0.1]),
    ] {
        let positive = if down { "down" } else { "up" };
        let ctl = format!(
            "@ lev String units {units}\n@ lev String positive {positive}\n@ T String standard_name air_temperature\n@ T String units degC\n{}",
            text.replace("1000 850 500", z)
        );
        fs::write(&path, ctl)?;
        let mut series = crate::open_file(&path)?;
        let t = &mut series[1];
        assert_eq!(t.meta.standard_name, "air_temperature");
        assert_eq!(t.meta.units, "degC");
        assert_eq!(t.meta.z_unit, if units == "Pa" { "hPa" } else { units });
        assert_eq!(t.meta.levels, expected);
        assert_eq!(t.meta.z_down, down);
        assert!(series[0].meta.z_unit.is_empty());
    }
    Ok(())
}
