//! 軸の両端を表す語、範囲、日時を共通に解釈する。
use super::{Axis, Meta, Stamp, length, locate};
use anyhow::{Context, Result, ensure};
use regex::Regex;
use std::sync::LazyLock;

/// 読み込み時に鉛直軸は下から上へ正規化済み。気圧などでは数値の大小だけが逆になる。
pub(crate) fn named_index(m: &Meta, axis: Axis, s: &str) -> Option<usize> {
    use Axis::*;
    let last = length(m, axis).checked_sub(1)?;
    let end = match (axis, s.trim().to_ascii_lowercase().as_str()) {
        (_, "first" | "start" | "先頭" | "最初" | "始点") => false,
        (_, "last" | "end" | "末尾" | "最後" | "終点") => true,
        (_, "min" | "minimum" | "最小" | "最小値") => axis == Z && m.z_down,
        (_, "max" | "maximum" | "最大" | "最大値") => axis != Z || !m.z_down,
        (Lon, "west" | "westernmost" | "西端" | "最西端") => false,
        (Lon, "east" | "easternmost" | "東端" | "最東端") => true,
        (Lat, "south" | "southernmost" | "南端" | "最南端") => false,
        (Lat, "north" | "northernmost" | "北端" | "最北端") => true,
        (Time, "earliest" | "oldest" | "最古" | "最早") => false,
        (Time, "latest" | "newest" | "最新" | "最終") => true,
        (Z, "bottom" | "lowest" | "下端" | "最下層") => false,
        (Z, "top" | "highest" | "上端" | "最上層") => true,
        _ => return None,
    };
    Some(if end { last } else { 0 })
}

static DATE_ONLY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]{4}(?:[-/][0-9]{1,2}[-/][0-9]{1,2}|[0-9]{4})$").unwrap());
static SHORT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9]{4})(?:[-/]([0-9]{1,2}))?$").unwrap());

/// 先頭の日時と時差に含まれる空白・コロンを飛ばす。暦と値の検証は Stamp に任せる。
fn time_prefix(s: &str) -> usize {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)
        ^(
            (?:
              [0-9]{4}(?:[-/][0-9]{1,2}[-/][0-9]{1,2}|[0-9]{4})
                (?:(?:T|\s+|-)[0-9]{1,2}(?::?[0-9]{2}(?::?[0-9]{1,2}(?:\.[0-9]+)?)?)?)?
              | [0-9]{1,2}:[0-9]{1,2}(?::[0-9]{1,2}(?:\.[0-9]+)?)?
            )
            (?:\s*(?:Z|UTC|GMT|[+-][0-9]{1,2}(?::?[0-9]{2})?))?
        ) (?:$|[:\s])
    ",
        )
        .unwrap()
    });
    TOKEN.captures(s).map_or(0, |c| c[1].len())
}

/// 単一値は None。省略した端は空のまま、全範囲は両端とも空で返す。
pub(crate) fn endpoints(axis: Axis, s: &str) -> Result<Option<(&str, &str)>> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("all")
        || matches!(s, "すべて" | "全て" | "全範囲")
        || matches!(
            (axis, s),
            (Axis::Time, "全期間" | "全時刻")
                | (Axis::Z, "全層")
                | (Axis::Lon, "全経度" | "全域")
                | (Axis::Lat, "全緯度" | "全域")
        )
    {
        return Ok(Some(("", "")));
    }
    if let Some((a, b)) = s.split_once("..").or_else(|| s.split_once('~')) {
        ensure!(
            !a.contains('~') && !b.contains("..") && !b.contains('~'),
            "範囲の指定が不正です"
        );
        return Ok(Some((a.trim(), b.trim())));
    }
    if axis == Axis::Time {
        // 日付に続く終了年・月を時刻や時差として取り込まない。
        // 4桁の時刻は T や Z を付ければ年と区別できる。
        if let Some((a, b)) = s.split_once(char::is_whitespace)
            && DATE_ONLY.is_match(a)
            && let Some(end) = SHORT.captures(b.trim())
            && (end.get(2).is_some() || end[1] >= a[..4])
        {
            return Ok(Some((a, b.trim())));
        }
        let offset = time_prefix(s);
        // 2つ目の日時のコロンは区切りにしない。時刻以外の端点は1語で完結する。
        let at = if offset != 0 {
            offset
        } else {
            s.find(|c: char| c == ':' || c.is_whitespace())
                .unwrap_or(s.len())
        };
        if at == s.len() {
            return Ok(None);
        }
        let rest = s[at..].trim_start();
        let b = rest.strip_prefix(':').unwrap_or(rest).trim();
        // 12:00:18:00 の「18」は秒ではなく、後半の時。両側が時刻になる位置を採る。
        if offset != 0
            && rest.starts_with(':')
            && !b.is_empty()
            && time_prefix(b) == 0
            && let Some(i) = s[..at].rfind(':')
            && time_prefix(&s[..i]) == i
            && time_prefix(&s[i + 1..]) == s.len() - i - 1
        {
            return Ok(Some((&s[..i], &s[i + 1..])));
        }
        return Ok(Some((&s[..at], b)));
    }
    if let Some((a, b)) = s.split_once(':') {
        ensure!(!b.contains(':'), "範囲の指定が不正です");
        return Ok(Some((a.trim(), b.trim())));
    }
    // 「925 hPa 850 hPa」の単位前の空白は区切りにしない。
    let Some(mut at) = s.find(char::is_whitespace) else {
        return Ok(None);
    };
    if axis == Axis::Z && s[..at].parse::<f64>().is_ok() {
        let rest = s[at..].trim_start();
        let unit = rest.split_whitespace().next().unwrap_or("");
        if matches!(
            unit.to_ascii_lowercase().as_str(),
            "pa" | "hpa" | "mb" | "mbar" | "km" | "m"
        ) {
            at = s.len() - rest.len() + unit.len();
            if at == s.len() {
                return Ok(None);
            }
        }
    }
    Ok(Some((&s[..at], s[at..].trim())))
}

pub(crate) fn clock_time(m: &Meta, s: &str, current: usize) -> Result<Stamp> {
    let s = s.trim();
    if let Some((h, _)) = s.split_once(':')
        && (1..=2).contains(&h.len())
        && h.bytes().all(|v| v.is_ascii_digit())
    {
        let day = m.times.get(current).context("時刻軸の範囲外です")?;
        return Stamp::parse(
            &format!("{:04}-{:02}-{:02} {s}", day.year, day.month, day.day),
            m.calendar,
        );
    }
    Stamp::parse(s, m.calendar)
}

/// 年・年月を実際に収録された標本の区間に直す。年初や月初の標本は仮定しない。
fn short_period(m: &Meta, s: &str) -> Result<Option<std::ops::Range<usize>>> {
    let Some(parts) = SHORT.captures(s.trim()) else {
        return Ok(None);
    };
    let year = parts[1].parse()?;
    let month = parts.get(2).map(|s| s.as_str().parse()).transpose()?;
    let first = Stamp::new(year, month.unwrap_or(1), 1, 0, 0, 0, m.calendar)?;
    let next = first.add_months(if month.is_some() { 1 } else { 12 }, m.calendar)?;
    Ok(Some(
        m.times.partition_point(|&t| t < first)..m.times.partition_point(|&t| t < next),
    ))
}

pub(crate) fn abbreviated_time(m: &Meta, s: &str, last: bool) -> Result<Option<usize>> {
    let Some(range) = short_period(m, s)? else {
        return Ok(None);
    };
    ensure!(!range.is_empty(), "指定した範囲に格子点がありません");
    Ok(Some(if last { range.end - 1 } else { range.start }))
}

/// 日付がない時刻は表示中の標本と同じ日付で解釈する。
pub(crate) fn time_at(m: &Meta, s: &str, base: usize, current: usize) -> Result<usize> {
    let s = s.trim();
    if s.starts_with('#') || named_index(m, Axis::Time, s).is_some() {
        return locate(m, Axis::Time, s, base);
    }
    if let Some(i) = abbreviated_time(m, s, false)? {
        return Ok(i);
    }
    super::exact_time(m, clock_time(m, s, current)?)
}

/// 端点を含む時間区間。終了日だけを指定したときは、その日の最後の標本まで含める。
pub(crate) fn time_range(
    m: &Meta,
    a: &str,
    b: &str,
    base: usize,
    current: usize,
) -> Result<[usize; 2]> {
    let n = m.times.len();
    ensure!(n > 0, "time 軸がありません");
    let index = |text: &str, end: bool| -> Result<usize> {
        let s = text.trim();
        if s.is_empty() {
            return Ok(if end { n } else { 0 });
        }
        if s.starts_with('#') || named_index(m, Axis::Time, s).is_some() {
            return Ok(locate(m, Axis::Time, s, base)? + usize::from(end));
        }
        if let Some(range) = short_period(m, s)? {
            return Ok(if end { range.end } else { range.start });
        }
        let mut t = clock_time(m, s, current)?;
        if end && DATE_ONLY.is_match(s) {
            t = t.add_seconds(86_399, m.calendar)?;
        }
        Ok(m.times.partition_point(|&v| v < t || end && v == t))
    };
    let start = index(a, false)?;
    let stop = index(b, true)?;
    ensure!(start < stop, "指定した範囲に格子点がありません");
    Ok([start, stop - 1])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{commands::fixed_pick, view::Pick};
    use Axis::*;

    fn fields() -> Result<Meta> {
        let cal = crate::time::Calendar::Gregorian;
        let from = Stamp::parse("2020-10-01", cal)?;
        Ok(Meta {
            lon: vec![0., 90., 180., 270.],
            lat: vec![-60., 0., 60.],
            levels: vec![1000., 925., 850.],
            z_down: true,
            z_unit: "hPa".into(),
            times: (0..12)
                .map(|i| from.add_seconds(i * 21600, cal))
                .collect::<Result<Vec<_>>>()?
                .into(),
            ..Meta::default()
        })
    }

    #[test]
    fn axis_names_and_relative_indices() -> Result<()> {
        let mut m = fields()?;
        for (axis, a, b) in [
            (Time, "earliest", "latest"),
            (Lon, "westernmost", "easternmost"),
            (Lat, "southernmost", "northernmost"),
            (Z, "bottom", "top"),
        ] {
            let n = length(&m, axis);
            for base in [0, 1] {
                for name in [a, "first", "先頭"] {
                    assert_eq!(locate(&m, axis, name, base)?, 0);
                }
                for name in [b, "LAST", "末尾", "#-1"] {
                    assert_eq!(locate(&m, axis, name, base)?, n - 1);
                }
                assert_eq!(locate(&m, axis, "#-2", base)?, n - 2);
                assert_eq!(
                    fixed_pick(&m, axis, "#-1:", base)?,
                    Pick::Mean(n - 1, n - 1)
                );
                for bad in ["#-0", "#-999", "#+1", "#--1", "#-+1", "##1"] {
                    assert!(locate(&m, axis, bad, base).is_err());
                }
                for full in ["all", ":", "~"] {
                    assert_eq!(fixed_pick(&m, axis, full, base)?, Pick::Mean(0, n - 1));
                }
            }
        }
        assert_eq!(fixed_pick(&m, Z, "925 hPa 850 hPa", 1)?, Pick::Mean(1, 2));
        assert_eq!(fixed_pick(&m, Z, "925 hPa", 1)?, Pick::Point(1));
        assert_eq!(fixed_pick(&m, Z, "925~top", 1)?, Pick::Mean(1, 2));
        assert_eq!(locate(&m, Z, "min", 1)?, 2);
        m.levels = vec![0., 1., 2.];
        m.z_down = false;
        assert_eq!(locate(&m, Z, "最上層", 1)?, 2);
        assert_eq!(locate(&m, Z, "min", 1)?, 0);
        Ok(())
    }

    #[test]
    fn distinguish_clock_and_range_separators() -> Result<()> {
        assert_eq!(endpoints(Time, "12:00:18:00")?, Some(("12:00", "18:00")));
        assert_eq!(
            endpoints(Time, "12:00Z:18:00Z")?,
            Some(("12:00Z", "18:00Z"))
        );
        assert_eq!(endpoints(Time, "12:00:18")?, None);
        for single in [
            "12:00Z",
            "2025-01-01 00:00:1",
            "2025/1/1 10:00Z",
            "2025-01-01-1000Z",
            "20250101T10:00:12+09:00",
            "2000-01-01 12:00 UTC",
            "2020-02-01T12:00:00-08:00",
        ] {
            assert_eq!(endpoints(Time, single)?, None, "{single}");
        }
        for (a, b) in [
            ("2000-01-01", "2010-12-31"),
            ("2000-01-01 12:00Z", "2010-12-31 18:00Z"),
            ("#1", "2000-01-02 12:00Z"),
            ("2020-10-01", "2020-10-02 12:00Z"),
            ("#1", "2020-01-01T12:00Z"),
            ("2020-10-01 12:00+09:00", "2020-10-02 12:00+09:00"),
            ("#1", "#500"),
            ("earliest", "latest"),
        ] {
            for sep in ["..", "~", ":", " ", " : "] {
                let s = format!("{a}{sep}{b}");
                assert_eq!(endpoints(Time, &s)?, Some((a, b)), "{s}");
            }
        }
        for s in [
            "#1:#",
            "2020-10-01:#",
            "2020-10-01T12:00Z:",
            "00:00Z:",
            "2020-10-01:",
        ] {
            assert_eq!(endpoints(Time, s)?, s.rsplit_once(':'), "{s}");
        }
        Ok(())
    }

    #[test]
    fn short_dates_select_existing_samples_in_the_dataset_calendar() -> Result<()> {
        let cal = crate::time::Calendar::Day360;
        let m = Meta {
            calendar: cal,
            times: [
                "2010-04-07 06:00Z",
                "2010-08-09",
                "2020-06-05 03:00Z",
                "2020-06-30 21:00Z",
                "2020-12-30 23:59:59Z",
                "2021-01-01",
            ]
            .map(|s| Stamp::parse(s, cal).unwrap())
            .to_vec()
            .into(),
            ..Default::default()
        };
        assert_eq!(time_at(&m, "2010", 1, 3)?, 0);
        assert_eq!(locate(&m, Time, "2020-06", 1)?, 2);
        assert_eq!(time_at(&m, "earliest", 1, 4)?, 0);
        assert_eq!(time_at(&m, "latest", 1, 0)?, 5);
        for (s, expected) in [
            ("2010 2020", [0, 4]),
            ("2010-01-01 2020", [0, 4]),
            ("2010-01-01 2020-06", [0, 3]),
            ("2020-06:2020-06", [2, 3]),
            ("2010-08~2020-06", [1, 3]),
            ("2020-06:", [2, 5]),
            (":2010", [0, 1]),
            ("2010..2020-06-05 03:00Z", [0, 2]),
        ] {
            let (a, b) = endpoints(Time, s)?.unwrap();
            assert_eq!(time_range(&m, a, b, 1, 0)?, expected, "{s}");
        }
        for bad in ["2009", "2010-00", "2020-13", "2020-07", "2020-06-05"] {
            assert!(time_at(&m, bad, 1, 0).is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn dates_include_last_record_and_times_keep_the_current_day() -> Result<()> {
        let m = fields()?;
        assert_eq!(time_at(&m, "12:00Z", 1, 5)?, 6);
        assert_eq!(time_at(&m, "21:00+09:00", 1, 5)?, 6);
        assert_eq!(time_range(&m, "#3", "", 1, 0)?, [2, 11]);
        assert_eq!(time_range(&m, "", " #-2", 1, 0)?, [0, 10]);
        assert_eq!(time_range(&m, "2020-10-02", "2020-10-03", 1, 0)?, [4, 11]);
        assert_eq!(time_range(&m, "20201002", "20201003-1200", 1, 0)?, [4, 10]);
        assert_eq!(time_range(&m, "06:01Z", "18:00Z", 1, 4)?, [6, 7]);
        assert!(time_range(&m, "latest", "earliest", 1, 0).is_err());
        Ok(())
    }
}
