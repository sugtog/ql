//! 図に表示する標本の日時。入力座標や気候値の集計には使わない。
use super::{Calendar, Meta, Operation, Stamp};

const DAY: i64 = 86_400;

#[derive(Clone, Copy, PartialEq)]
enum Precision {
    Year,
    Month,
    Day,
    Clock,
}

fn sample(m: &Meta, i: usize) -> (Stamp, Option<Stamp>, Precision) {
    use Precision::*;
    let t = m.times[i];
    let method = m.time_method();
    if method.is_some_and(|s| s.eq_ignore_ascii_case("point")) {
        return (t, None, Clock);
    }

    // GRIB では時刻が平均・積算の終端の場合がある。暦日・暦月の判定は開始側で行う。
    let cal = m.calendar;
    let stamp = |s: f64| Stamp::default().add_seconds(s as i64, cal).ok();
    if let Some(&[lo, hi]) = m.bounds_time.get(i)
        && let (Some(start), Some(end)) = (stamp(lo), stamp(hi))
    {
        if hi - lo == DAY as f64 {
            // 暦日を終端で記す資料は前日、正午から正午などの日平均は代表日を使う。
            return (if lo as i64 % DAY == 0 { start } else { t }, None, Day);
        }
        if lo as i64 % DAY == 0 && hi as i64 % DAY == 0 {
            // 終端の 00 UTC は次の期間に属する。
            let (precision, single) = if start.day != 1 || end.day != 1 {
                (Day, false)
            } else if start.month == 1 && end.month == 1 {
                (Year, end.year - start.year == 1)
            } else {
                (Month, start.add_months(1, cal).ok() == Some(end))
            };
            return (start, if single { None } else { stamp(hi - 1.) }, precision);
        }
        return (start, Some(end), Clock);
    }

    // OISST など、時刻境界がなく変数名に期間が明示されるデータもある。
    let name = m.long_name.to_ascii_lowercase();
    if name.starts_with("daily ") {
        return (t, None, Day);
    }
    if name.starts_with("monthly ") {
        return (t, None, Month);
    }
    if name.starts_with("annual ") || name.starts_with("yearly ") {
        return (t, None, Year);
    }

    // cell_methods の interval は元の標本間隔。集計期間の指定ではない。
    // 集計の根拠がなければ、たとえ24時間おきでも瞬時値の時刻を残す。
    let duration = m.durations.get(i).map(|&s| s as i64).or_else(|| {
        method?;
        // 欠測で一方の間隔が広がっていても、隣接する短い方を使う。
        m.times[i.saturating_sub(1)..(i + 2).min(m.nt())]
            .windows(2)
            .map(|p| p[1].seconds(cal) - p[0].seconds(cal))
            .min()
    });
    let precision = match duration {
        Some(DAY) => Day,
        Some(s) if (28 * DAY..=31 * DAY).contains(&s) => Month,
        Some(s) if (360 * DAY..=366 * DAY).contains(&s) => Year,
        _ => Clock,
    };
    (t, None, precision)
}

fn clock(t: Stamp) -> String {
    let mut text = format!("{:02}:{:02}", t.hour, t.minute);
    if t.second != 0 {
        text.push_str(&format!(":{:02}", t.second));
    }
    text
}

pub(super) fn label(m: &Meta, i: usize, op: Operation) -> String {
    let (start, end, precision) = sample(m, i);
    let mut text = format_interval(m, start, end, precision, op);
    if op != Operation::Climate && m.provisional_after.is_some_and(|last| m.times[i] > last) {
        text.push_str("  ERA5T");
    }
    text
}

/// 入力の標本間隔によらず、時間積分に使った実際の開始と終了を示す。
pub(super) fn interval(m: &Meta, bounds: [f64; 2], op: Operation) -> String {
    let [Ok(start), Ok(end)] = bounds.map(|s| Stamp::default().add_seconds(s as i64, m.calendar))
    else {
        return String::new();
    };
    format_interval(m, start, Some(end), Precision::Clock, op)
}

fn format_interval(
    m: &Meta,
    start: Stamp,
    end: Option<Stamp>,
    precision: Precision,
    op: Operation,
) -> String {
    let date = |t: Stamp| {
        let month = if op == Operation::Climate {
            format!("{:02}", t.month)
        } else {
            format!("{:04}-{:02}", t.year, t.month)
        };
        match precision {
            Precision::Year if op == Operation::Climate => String::new(),
            Precision::Year => format!("{:04}", t.year),
            Precision::Month => month,
            Precision::Day => format!("{month}-{:02}", t.day),
            Precision::Clock => format!("{month}-{:02} {}", t.day, clock(t)),
        }
    };
    let mut text = date(start);
    if let Some(end) = end {
        if precision == Precision::Clock
            && (start.year, start.month, start.day) == (end.year, end.month, end.day)
        {
            text.push_str(&format!("–{}", clock(end)));
        } else {
            text.push_str(&format!(" – {}", date(end)));
        }
    }
    match m.calendar {
        Calendar::Gregorian if precision == Precision::Clock => text.push_str(" UTC"),
        Calendar::Gregorian => {}
        c => text.push_str(&format!(" {c:?}")),
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use Operation::{Anomaly, Climate, Raw};

    #[test]
    fn midnight_at_the_end_of_an_interval_belongs_to_the_next_day() -> anyhow::Result<()> {
        let cal = Calendar::Gregorian;
        let end = Stamp::parse("2020-03-01", cal)?;
        let mut m = Meta {
            times: vec![end].into(),
            cell_methods: "time: sum".into(),
            ..Default::default()
        };
        for (start, raw, climate) in [
            ("2020-02-01", "2020-02", "02"),
            ("2020-02-29", "2020-02-29", "02-29"),
            (
                "2020-02-29 18:00",
                "2020-02-29 18:00 – 2020-03-01 00:00 UTC",
                "02-29 18:00 – 03-01 00:00 UTC",
            ),
        ] {
            m.bounds_time = vec![[
                Stamp::parse(start, cal)?.seconds(cal) as f64,
                end.seconds(cal) as f64,
            ]];
            assert_eq!(label(&m, 0, Raw), raw);
            assert_eq!(label(&m, 0, Climate), climate);
        }
        let midnight = end.seconds(cal) as f64;
        m.bounds_time = vec![[midnight - 43200., midnight + 43200.]];
        assert_eq!(label(&m, 0, Raw), "2020-03-01");
        m.cell_methods = "time: point".into();
        assert_eq!(label(&m, 0, Raw), "2020-03-01 00:00 UTC");
        Ok(())
    }

    #[test]
    fn time_spacing_alone_does_not_define_an_average() -> anyhow::Result<()> {
        let t = Stamp::default();
        let mut m = Meta {
            times: vec![t, t.add_seconds(DAY, Calendar::Gregorian)?].into(),
            cell_methods: "area: mean".into(),
            ..Default::default()
        };
        assert_eq!(label(&m, 0, Raw), "1970-01-01 00:00 UTC");
        m.cell_methods = "time: lat: mean".into();
        assert_eq!(label(&m, 0, Anomaly), "1970-01-01");
        assert_eq!(label(&m, 1, Climate), "01-02");
        m.bounds_time = vec![[0., (365 * DAY) as f64]];
        assert_eq!(label(&m, 0, Raw), "1970");
        Ok(())
    }
}
