//! 公開 ERA5 は1変数・1時刻に全層が入る。同じ位置表を使えるうちに
//! その時刻の各層を調べ、集計に必要なメモリは期間によらず一定に保つ。
use super::*;
use crate::runtime::ReadBudget;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct CloudLevels {
    scalar: HashMap<(usize, usize), Stats>,
    wind: HashMap<usize, Bounds>,
    wind_key: Option<WindKey>,
}

#[derive(PartialEq)]
struct WindKey {
    pair: [usize; 2],
    region: [f64; 4],
    shifted: Option<(usize, crate::units::Transform)>,
}

impl Engine {
    pub(crate) fn precompute(&mut self, v: &View, check: &mut Check<'_>) -> Result<()> {
        self.prepare(v)?;
        if crate::cloud::requested(&self.args) {
            // prepare は断面や平均を表示中でも、元の水平面の統計を用意する。
            let map = View {
                var: v.var,
                overlay: v.overlay.or(v.analysis.partner()),
                wind: v.wind,
                region: v.region,
                exact_range: true,
                resample: v.resample,
                resample_input: v.resample_input,
                transform: v.transform.clone(),
                ..View::default()
            };
            let dims = self.dims(&map);
            self.cloud_bounds(&map, &dims, 0..self.info.fields[v.var].nz(), &[], check)?;
            return Ok(());
        }
        let ids = input_layers(v);
        let n = ids
            .iter()
            .map(|&i| self.periods[i].len() * self.info.fields[i].nz())
            .sum();
        let mut done = 0;
        let mut budget = ReadBudget::new();
        for i in ids {
            for z in 0..self.info.fields[i].nz() {
                let times = self.periods[i].clone();
                self.stores[i].stats_range(times.clone(), z, &mut budget, &mut |t, _| {
                    check(done + t, n)
                })?;
                done += times.len();
                self.stores[i].flush()?;
            }
        }
        Ok(())
    }

    /// 風速のように複数変数の同時標本が必要な場合は従来の面単位の走査を使う。
    pub(super) fn scalar_bounds(
        &mut self,
        current: &[Layer],
        nt: usize,
        levels: Range<usize>,
        check: &mut Check<'_>,
    ) -> Result<Bounds> {
        let mut bounds = Bounds {
            stats: vec![Stats::default(); current.len()],
            ..Default::default()
        };
        let n = nt * levels.len();
        let mut budget = ReadBudget::new();
        for (k, z) in levels.enumerate() {
            for (i, layer) in current.iter().enumerate() {
                let id = layer.var;
                let start = self.periods[id].start;
                // 表示する進捗の単位は引き続き「時刻 × 層」。
                let mut progress = |t, _| check(k * nt + (i * nt + t) / current.len(), n);
                let stats = self.stores[id].stats_range(
                    start..start + nt,
                    z,
                    &mut budget,
                    &mut progress,
                )?;
                bounds.stats[i].merge(stats);
            }
        }
        Ok(bounds)
    }

    pub(super) fn cloud_bounds(
        &mut self,
        v: &View,
        dims: &[Dimension; 2],
        levels: Range<usize>,
        current: &[Layer],
        check: &mut Check<'_>,
    ) -> Result<Bounds> {
        let ids = v.layers();
        let m = &self.info.fields[v.var];
        let shift = crate::units::wind_shift(&self.info.fields, v)?;
        let cache = &mut self.cloud_levels;
        if let Some(pair) = v.wind {
            let key = WindKey {
                pair,
                region: v.region,
                shifted: shift.map(|_| (v.var, v.transform.clone())),
            };
            if cache.wind_key.as_ref() != Some(&key) {
                cache.wind_key = Some(key);
                cache.wind.clear();
            }
        }
        let mut jobs = vec![];
        for z in levels.clone() {
            let wind = v.wind.filter(|_| !cache.wind.contains_key(&z));
            let needed = ids
                .iter()
                .copied()
                .filter(|&i| {
                    !cache.scalar.contains_key(&(i, z))
                        || wind.is_some_and(|pair| pair.contains(&i))
                })
                .collect::<Vec<_>>();
            if !needed.is_empty() {
                let b = Bounds {
                    stats: vec![Stats::default(); needed.len()],
                    ..Default::default()
                };
                jobs.push((z, needed, wind, b));
            }
        }
        // 風速は同じ格子点で両成分が有効な標本だけを集計する。
        // 全時刻の走査を終えるまで、部分的な結果はキャッシュに入れない。
        if !jobs.is_empty() {
            let n = m.nt() * jobs.iter().map(|(_, vars, _, _)| vars.len()).sum::<usize>();
            let mut done = 0;
            let mut point = v.clone();
            for t in 0..m.nt() {
                for (z, vars, wind, b) in &mut jobs {
                    check(done, n)?;
                    point.wind = *wind;
                    let planes = if t == v.t && *z == v.z && !current.is_empty() {
                        current
                            .iter()
                            .filter(|l| vars.contains(&l.var))
                            .cloned()
                            .collect()
                    } else {
                        raw_layers(&mut self.stores, &self.periods, vars, t, *z, true)?
                    };
                    b.add(&point, dims, &planes, None, shift);
                    done += vars.len();
                }
            }
            for (z, vars, wind, mut b) in jobs {
                for (var, stats) in vars.into_iter().zip(b.stats.drain(..)) {
                    cache.scalar.insert((var, z), stats);
                }
                if wind.is_some() {
                    cache.wind.insert(z, b);
                }
            }
        }
        let mut out = Bounds {
            stats: vec![Stats::default(); ids.len()],
            ..Default::default()
        };
        for z in levels {
            for (&var, stats) in ids.iter().zip(&mut out.stats) {
                stats.merge(cache.scalar[&(var, z)]);
            }
            if v.wind.is_some() {
                let b = &cache.wind[&z];
                out.count += b.count;
                out.sum += b.sum;
                out.max = out.max.max(b.max);
                out.vertical_max =
                    std::array::from_fn(|i| out.vertical_max[i].max(b.vertical_max[i]));
                out.vertical_sum = std::array::from_fn(|i| out.vertical_sum[i] + b.vertical_sum[i]);
                out.vertical_count =
                    std::array::from_fn(|i| out.vertical_count[i] + b.vertical_count[i]);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
#[test]
fn resampled_cloud_levels_reuse_only_the_current_period() -> Result<()> {
    let mut e = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let mut v = View {
        resample: Some(Resample {
            interval: "1d".parse()?,
            method: resample::Method::Mean,
        }),
        exact_range: true,
        ..Default::default()
    };
    // 実際の6時間値を読み、通信なしで公開入力の集計経路を通す。
    e.prepare(&v)?;
    e.args = vec!["-g".into()];
    e.stores[0].set_budget(0);
    let mut check = |_, _| Ok(());
    e.precompute(&v, &mut check)?;
    assert_eq!(e.stores[0].reads(), 2 * 3);
    let f = e.frame(&v, &mut check)?;
    assert_eq!(e.stores[0].reads(), 2 * 3 + 1);
    let mut daily = Engine::open(&["tests/data/temp_day.nc".into()], false, None)?;
    let reference = daily.frame(
        &View {
            resample: None,
            ..v.clone()
        },
        &mut check,
    )?;
    assert_eq!(
        (f.layer(0).min, f.layer(0).max),
        (reference.layer(0).min, reference.layer(0).max)
    );
    v.time_limits = Some([1, 1]);
    let selected = e.frame(&v, &mut check)?;
    let layer = selected.layer(0);
    let stats = Stats::plane(&layer.values);
    assert_eq!((layer.min, layer.max), (stats.min, stats.max));
    Ok(())
}

#[cfg(test)]
#[test]
fn cloud_prepare_keeps_exact_levels_and_paired_wind_without_per_hour_tables() -> Result<()> {
    use crate::model::{Plane, Reader, Source};
    use std::sync::{Arc, Mutex};

    struct Data(usize, Arc<Mutex<Vec<(usize, usize)>>>);
    impl Reader for Data {
        fn read(&mut self, t: usize, z: usize) -> Result<Plane> {
            if self.0 == 0 {
                self.1.lock().unwrap().push((t, z));
            }
            let x = (10 * z + t + 1) as f32;
            let nan = f32::NAN;
            Ok(Arc::new(match self.0 {
                0 => vec![x, -x, nan, x],
                1 => vec![3. * x, 3. * x, nan, nan],
                _ => vec![4. * x, nan, 4. * x, nan],
            }))
        }
    }

    let dir = tempfile::tempdir()?;
    let ctl = dir.path().join("fields.ctl");
    std::fs::write(
        &ctl,
        "dset ^fields.dat
undef -999
options little_endian
xdef 2 linear 130 1
ydef 2 linear 30 1
zdef 2 levels 1000 850
tdef 4 linear 00z1jan2020 6hr
vars 3
q 2 99 Specific humidity [g/kg]
u 2 99 Eastward wind [m/s]
v 2 99 Northward wind [m/s]
endvars
",
    )?;
    std::fs::write(dir.path().join("fields.dat"), [0; 4 * 2 * 3 * 4 * 4])?;
    let mut e = Engine::open(&[ctl.display().to_string()], false, None)?;
    let log = Arc::new(Mutex::new(vec![]));
    e.args = vec!["-g".to_string()];
    e.stores = e
        .info
        .fields
        .iter()
        .enumerate()
        .map(|(id, m)| {
            Store::new(
                Source {
                    meta: m.clone(),
                    paths: vec![],
                    reader: Box::new(Data(id, log.clone())),
                },
                None,
            )
        })
        .collect();
    let mut v = View {
        wind: Some([1, 2]),
        exact_range: true,
        ..View::default()
    };
    e.prepare(&v)?;
    for s in &mut e.stores {
        s.set_budget(0);
    }
    let mut check = |_, _| Ok(());
    e.precompute(&v, &mut check)?;
    assert_eq!(
        *log.lock().unwrap(),
        (0..4)
            .flat_map(|t| (0..2).map(move |z| (t, z)))
            .collect::<Vec<_>>()
    );
    assert!(e.stores[0].cached_stats(0, 0)?.is_none());
    e.precompute(&v, &mut check)?;
    assert_eq!(e.stores[0].reads(), 8);
    v.z = 1;
    let frame = e.frame(&v, &mut check)?;
    assert_eq!(
        [frame.layer(0).min, frame.layer(0).max, frame.wind_max],
        [-14., 14., 70.]
    );
    assert!((frame.wind_rms.powi(2) - 25. * (121. + 144. + 169. + 196.) / 4.).abs() < 1e-10);
    for s in &e.stores {
        assert_eq!(s.reads(), 9);
    }
    v.all_levels = true;
    let frame = e.frame(&v, &mut check)?;
    assert_eq!(frame.wind_max, 70.);
    assert!((frame.wind_rms.powi(2) - 25. * 660. / 8.).abs() < 1e-10);
    for s in &e.stores {
        assert_eq!(s.reads(), 10);
    }
    // 領域を変えると有効な風の組が消える。比湿の全時刻を再取得しない。
    v.all_levels = false;
    v.region = [130.5, 131.5, 30., 31.];
    let frame = e.frame(&v, &mut check)?;
    assert_eq!([frame.wind_max, frame.wind_rms], [0., 0.]);
    assert_eq!(e.stores[0].reads(), 11);
    assert_eq!(e.stores[1].reads(), 14);
    v.wind = None;
    v.z = 0;
    let frame = e.frame(&v, &mut check)?;
    assert_eq!([frame.layer(0).min, frame.layer(0).max], [-4., 4.]);
    assert_eq!(e.stores[0].reads(), 12);
    v.time_limits = Some([1, 2]);
    let frame = e.frame(&v, &mut check)?;
    assert_eq!([frame.layer(0).min, frame.layer(0).max], [-3., 3.]);
    e.clear_stats();
    assert!(
        e.precompute(&v, &mut |done, _| {
            ensure!(done == 0, "中止");
            Ok(())
        })
        .is_err()
    );
    assert!(e.cloud_levels.scalar.is_empty());
    Ok(())
}
