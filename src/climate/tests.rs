use super::*;
use crate::{
    model::{Meta, Plane, Reader, Source},
    time::Calendar,
    view::Operation,
};

struct Values(Vec<Plane>);
impl Reader for Values {
    fn read(&mut self, t: usize, _: usize) -> Result<Plane> {
        Ok(self.0[t].clone())
    }
}
fn store(name: &str, dates: &[Stamp], rows: Vec<Vec<f32>>) -> Store {
    let meta = Meta {
        name: name.into(),
        lon: (0..rows[0].len()).map(|v| v as f64).collect(),
        lat: vec![0.],
        times: dates.to_vec().into(),
        ..Default::default()
    };
    let reader = Box::new(Values(rows.into_iter().map(Into::into).collect()));
    let mut store = Store::new(
        Source {
            meta,
            paths: vec![],
            reader,
        },
        None,
    );
    store.set_budget(0);
    store
}
fn stamp(year: i32, month: u8, day: u8) -> Stamp {
    Stamp {
        year,
        month,
        day,
        ..Stamp::default()
    }
}
fn view() -> View {
    View {
        op: Operation::Climate,
        ..Default::default()
    }
}
fn calc(c: &mut Climate, stores: &mut [Store], v: &View, at: Stamp) -> Result<Vec<Layer>> {
    c.evaluate(stores, v, at, 0, &mut |_, _| Ok(()))
}

#[test]
fn baseline_mask_and_leap_day() -> Result<()> {
    let dates = [
        stamp(2001, 2, 28),
        stamp(2001, 3, 1),
        stamp(2002, 2, 28),
        stamp(2002, 3, 1),
        stamp(2020, 2, 29),
        stamp(2025, 2, 28),
    ];
    let mut stores = [store(
        "t",
        &dates,
        vec![
            vec![6., f32::NAN, f32::NAN, 2.],
            vec![11.; 4],
            vec![10., f32::NAN, 3., 6.],
            vec![13.; 4],
            vec![13.; 4],
            vec![48.; 4],
        ],
    )];
    let mut c = Climate::default();
    let mut v = view();
    let feb = calc(&mut c, &mut stores, &v, dates[5])?.remove(0);
    assert_eq!(feb.years, Some([2001, 2020]));
    assert_eq!(feb.reference_years, [2001, 2002, 2020]);
    assert_eq!(feb.counts.unwrap(), [2, 0, 1, 2]);
    assert_eq!((feb.values[0], feb.values[3]), (8., 4.));
    assert!(feb.values[1].is_nan() && feb.values[2].is_nan());
    let leap = calc(&mut c, &mut stores, &v, dates[4])?.remove(0);
    assert_eq!((leap.values[0], leap.values[3]), (10., 8.));
    assert!(leap.values[1].is_nan() && leap.values[2].is_nan());
    assert_eq!(stores[0].reads(), 4);
    v.op = Operation::Anomaly;
    let anom = calc(&mut c, &mut stores, &v, dates[4])?.remove(0);
    assert_eq!(anom.values[0], 3.);
    assert_eq!(stores[0].reads(), 5);
    v.baseline = [1991, 2000];
    let err = format!("{:#}", calc(&mut c, &mut stores, &v, dates[0]).unwrap_err());
    assert!(err.contains("2001") && err.contains("2025") && err.contains("基準期間"));
    Ok(())
}

#[test]
fn same_hours_and_360_day_february() -> Result<()> {
    let mut dates = vec![];
    let mut rows = vec![];
    for year in 2019..=2021 {
        for day in 28..=30 {
            for minute in [0, 30] {
                dates.push(Stamp {
                    minute,
                    ..stamp(year, 2, day)
                });
                rows.push(vec![
                    ((year - 2019) * 2 + day as i32 + minute as i32) as f32,
                ])
            }
        }
    }
    let mut stores = [store("rain", &dates, rows)];
    stores[0].meta.calendar = Calendar::Day360;
    let mut c = Climate::default();
    let mut v = view();
    assert_eq!(calc(&mut c, &mut stores, &v, dates[2])?[0].values[0], 30.);
    assert_eq!(calc(&mut c, &mut stores, &v, dates[3])?[0].values[0], 60.);
    v.smooth = true;
    assert!(calc(&mut c, &mut stores, &v, dates[2]).is_err());
    Ok(())
}

#[test]
fn monthly_values_use_calendar_month() -> Result<()> {
    let dates: Vec<_> = (2019..=2020)
        .flat_map(|y| (1..=12).map(move |m| stamp(y, m, if y == 2019 { 15 } else { 16 })))
        .collect();
    let mut stores = [store(
        "t",
        &dates,
        (0..24).map(|n| vec![n as f32]).collect(),
    )];
    let mut c = Climate::default();
    assert_eq!(
        calc(&mut c, &mut stores, &view(), dates[13])?[0].values[0],
        7.
    );
    Ok(())
}

#[test]
fn wind_requires_common_years_and_common_observations() -> Result<()> {
    let dates: Vec<_> = (2017..=2021).map(|y| stamp(y, 7, 4)).collect();
    let mut stores = [
        store(
            "u",
            &dates,
            vec![vec![2.], vec![6.], vec![40.], vec![f32::NAN], vec![42.]],
        ),
        store(
            "v",
            &dates,
            vec![
                vec![5.],
                vec![9.],
                vec![f32::NAN],
                vec![70.],
                vec![f32::NAN],
            ],
        ),
    ];
    let mut v = view();
    let mut c = Climate::default();
    v.wind = Some([0, 1]);
    let field = calc(&mut c, &mut stores, &v, dates[0])?;
    assert_eq!((field[0].values[0], field[1].values[0]), (4., 7.));
    assert_eq!(field[0].counts.as_deref(), Some(&[2][..]));
    v.op = Operation::Anomaly;
    let field = calc(&mut c, &mut stores, &v, dates[4])?;
    assert!(field.iter().all(|l| l.values[0].is_nan()));
    let single = calc(&mut c, &mut stores, &view(), dates[0])?;
    assert_eq!(single[0].values[0], 16.);
    // 表示年は一致しても、参照期間内の平均区間が異なる場合は風を作らない。
    c.clear();
    for store in &mut stores {
        store.meta.durations = vec![21_600.; dates.len()];
        store.meta.bounds_time = dates
            .iter()
            .map(|d| {
                let x = d.seconds(Calendar::Gregorian) as f64;
                [x, x + 21_600.]
            })
            .collect();
    }
    stores[1].meta.bounds_time[0] = stores[1].meta.bounds_time[0].map(|x| x - 21_600.);
    assert!(calc(&mut c, &mut stores, &v, dates[4]).is_err());
    // 直接開いた年では両成分がそろっていても、基準期間に片方しかない場合。
    c.clear();
    stores[1] = store("v", &dates[4..], vec![vec![9.]]);
    let err = format!("{:#}", calc(&mut c, &mut stores, &v, dates[4]).unwrap_err());
    assert!(err.contains("変数 v") && err.contains("2021"));
    Ok(())
}

#[test]
fn cyclic_direction_and_shortest_difference() -> Result<()> {
    let dates = [stamp(2019, 1, 1), stamp(2020, 1, 1), stamp(2021, 1, 1)];
    let mut stores = [store(
        "wdir",
        &dates,
        vec![vec![359., 0.], vec![1., 180.], vec![358., 43.]],
    )];
    let mut c = Climate::default();
    let mut v = view();
    let mean = calc(&mut c, &mut stores, &v, dates[0])?;
    assert!(mean[0].values[0].abs() < 1e-5 && mean[0].values[1].is_nan());
    v.op = Operation::Anomaly;
    assert_eq!(calc(&mut c, &mut stores, &v, dates[2])?[0].values[0], -2.);
    Ok(())
}

#[test]
fn smooth_matches_kochi_and_preserves_missing_windows() -> Result<()> {
    use std::f64::consts::TAU;
    let mut dates = vec![];
    let mut rows = vec![];
    for year in [2019, 2020] {
        for day in 0..365 {
            let date = stamp(year, 1, 1).add_seconds(day * 86400, Calendar::NoLeap)?;
            dates.push(date);
            let x = day as f64;
            let y = 10.
                + 4. * (TAU * x / 365.).sin()
                + (TAU * x / 27.).cos()
                + if day == 364 { 12. } else { 0. };
            rows.push(vec![y as f32, if day == 30 { f32::NAN } else { 5. }]);
            if year == 2020 && day == 58 {
                dates.push(stamp(year, 2, 29));
                rows.push(vec![99.; 2]);
            }
        }
    }
    let mut stores = [store("t", &dates, rows)];
    let mut c = Climate::default();
    let mut v = view();
    v.smooth = true;
    // kochi.calc._climatology._lanczos_jma_smooth の倍精度参照値。
    for (day, expected) in [
        (0, 10.410945785584627),
        (1, 10.470882199235609),
        (58, 13.365406984266167),
        (59, 13.40165645876328),
        (137, 12.826410281792773),
        (364, 10.349152225314766),
    ] {
        let mut progress = Vec::new();
        let plane = c.evaluate(&mut stores, &v, dates[day], 0, &mut |i, n| {
            if n > 1 {
                progress.push((i, n));
            }
            Ok(())
        })?;
        // 1日ごとの各年の集計で窓全体の進捗を上書きしない。
        progress.dedup();
        assert_eq!(progress, (0..TAPS).map(|i| (i, TAPS)).collect::<Vec<_>>());
        assert!((plane[0].values[0] as f64 - expected).abs() < 2e-6);
        assert_eq!(plane[0].values[1].is_nan(), day != 137);
    }
    let reads = stores[0].reads();
    let leap = calc(&mut c, &mut stores, &v, stamp(2020, 2, 29))?;
    assert!((leap[0].values[0] - 13.383532).abs() < 2e-6);
    assert_eq!(stores[0].reads(), reads);
    // 未計算の2月29日は前後2日の計算を同じ進捗欄に表示する。
    let mut progress = vec![];
    Climate::default().evaluate(&mut stores, &v, stamp(2020, 2, 29), 0, &mut |i, n| {
        if n > 1 {
            progress.push((i, n));
        }
        Ok(())
    })?;
    progress.dedup();
    assert_eq!(progress, [(0, 2), (1, 2)]);
    v.op = Operation::Anomaly;
    let anom = calc(&mut c, &mut stores, &v, dates[137])?;
    assert_eq!(anom[0].values[1], 0.);
    Ok(())
}

#[test]
fn scan_keeps_every_date_and_cancel_discards_partial_sums() -> Result<()> {
    let dates = [
        stamp(2019, 1, 1),
        stamp(2019, 1, 2),
        stamp(2020, 1, 1),
        stamp(2020, 1, 2),
    ];
    let mut s = [store(
        "t",
        &dates,
        vec![vec![2.], vec![4.], vec![6.], vec![8.]],
    )];
    let mut c = Climate::default();
    let mut v = view();
    assert_eq!(scan_order(&v, &s[0].meta, 4), [0, 2, 1, 3]);
    let stopped = c.evaluate(&mut s, &v, dates[0], 0, &mut |i, _| {
        ensure!(i == 0, "cancel");
        Ok(())
    });
    assert!(stopped.is_err());
    assert_eq!(s[0].reads(), 1);
    assert_eq!(calc(&mut c, &mut s, &v, dates[2])?[0].values[0], 4.);
    assert_eq!(s[0].reads(), 3);
    v.picks[Axis::Time as usize] = Some(Pick::Mean(0, 1));
    assert_eq!(scan_order(&v, &s[0].meta, 3), [0, 1, 2]);
    Ok(())
}

#[test]
fn sparse_subdaily_records_are_not_interpolated_between_hours() -> Result<()> {
    let dates = [
        stamp(2019, 9, 1),
        Stamp {
            hour: 6,
            ..stamp(2020, 9, 1)
        },
    ];
    let mut s = [store("t", &dates, vec![vec![2.], vec![6.]])];
    let mut c = Climate::default();
    let field = calc(&mut c, &mut s, &view(), dates[0])?;
    assert!(field[0].values[0].is_nan());
    assert_eq!(field[0].counts.as_deref(), Some(&[1][..]));
    c.clear();
    s[0].meta.durations = vec![86_400.; 2];
    assert_eq!(calc(&mut c, &mut s, &view(), dates[0])?[0].values[0], 4.);
    c.clear();
    s[0].meta.durations = vec![365. * 86_400., 366. * 86_400.];
    assert!(calc(&mut c, &mut s, &view(), dates[0]).is_err());
    s[0].meta.durations.clear();
    s[0].meta.cell_methods = "time: mean (interval: 1 year)".into();
    assert!(calc(&mut c, &mut s, &view(), dates[0]).is_err());
    s[0].meta.cell_methods = "time: mean".into();
    s[0].meta.durations = vec![86_400., 21_600.];
    assert!(calc(&mut c, &mut s, &view(), dates[0]).is_err());
    std::sync::Arc::make_mut(&mut s[0].meta.times)[1].hour = 0;
    s[0].meta.durations = vec![1_800., 21_600.];
    assert!(calc(&mut c, &mut s, &view(), dates[0]).is_err());
    Ok(())
}
