//! 時刻は各暦のまま保持する。基準点はその暦の1970年1月1日。
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{fmt, sync::LazyLock};

const DAY: i64 = 86_400;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Calendar {
    #[default]
    Gregorian,
    NoLeap,
    AllLeap,
    Day360,
    Julian,
}

impl Calendar {
    pub fn parse(name: &str) -> Result<Self> {
        Ok(match name.trim().to_ascii_lowercase().as_str() {
            "" | "standard" | "gregorian" | "proleptic_gregorian" => Self::Gregorian,
            "noleap" | "365_day" => Self::NoLeap,
            "all_leap" | "366_day" => Self::AllLeap,
            "360_day" => Self::Day360,
            "julian" => Self::Julian,
            _ => bail!("未対応の暦です。calendar={name}"),
        })
    }

    pub fn month_days(self, year: i32, month: u8) -> u8 {
        let leap = match self {
            Self::Gregorian => year % 4 == 0 && (year % 100 != 0 || year % 400 == 0),
            Self::Julian => year % 4 == 0,
            Self::AllLeap => true,
            _ => false,
        };
        match month {
            0 | 13.. => 0,
            _ if self == Self::Day360 => 30,
            2 => 28 + u8::from(leap),
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }

    // 1年1月1日を0とする通日。非標準暦をグレゴリオ暦に読み替えない。
    fn jan1(self, year: i64) -> i64 {
        let y = year - 1;
        match self {
            Self::Gregorian => 365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400),
            Self::Julian => 365 * y + y.div_euclid(4),
            Self::NoLeap => 365 * y,
            Self::AllLeap => 366 * y,
            Self::Day360 => 360 * y,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Stamp {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl Default for Stamp {
    fn default() -> Self {
        Self {
            year: 1970,
            month: 1,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0,
        }
    }
}

impl fmt::Display for Stamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute
        )?;
        if self.second != 0 {
            write!(f, ":{:02}", self.second)?;
        }
        f.write_str("Z")
    }
}

impl Stamp {
    pub fn new(
        year: i32,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
        cal: Calendar,
    ) -> Result<Self> {
        ensure!(
            year >= 0 && day > 0 && day <= cal.month_days(year, month),
            "{cal:?} 暦にこの日付はありません。{year:04}-{month:02}-{day:02}"
        );
        ensure!(
            hour < 24 && minute < 60 && second < 60,
            "時刻の範囲外です。{hour:02}:{minute:02}:{second:02}"
        );
        Ok(Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
        })
    }

    pub fn parse(s: &str, cal: Calendar) -> Result<Self> {
        let (stamp, fraction) = parse_clock(s, cal, false)?;
        ensure!(fraction == 0.0, "時刻は秒単位で指定してください。");
        Ok(stamp)
    }

    pub fn seconds(self, cal: Calendar) -> i64 {
        let mut days = cal.jan1(self.year as i64) - cal.jan1(1970) + self.day as i64 - 1;
        for m in 1..self.month {
            days += cal.month_days(self.year, m) as i64;
        }
        days * DAY + self.hour as i64 * 3600 + self.minute as i64 * 60 + self.second as i64
    }

    pub fn add_seconds(self, n: i64, cal: Calendar) -> Result<Self> {
        let sec = self
            .seconds(cal)
            .checked_add(n)
            .context("日時の計算範囲を超えました")?;
        let date = cal.jan1(1970) + sec.div_euclid(DAY);
        // 閏年を含む周期で年を推定し、実際の年境界で前後を補正する。
        let (years, days) = match cal {
            Calendar::Gregorian => (400, 146_097),
            Calendar::Julian => (4, 1461),
            Calendar::NoLeap => (1, 365),
            Calendar::AllLeap => (1, 366),
            Calendar::Day360 => (1, 360),
        };
        let mut y = 1 + (date * years).div_euclid(days);
        if date < cal.jan1(y) {
            y -= 1;
        } else if date >= cal.jan1(y + 1) {
            y += 1;
        }
        let year = i32::try_from(y).context("年が範囲外です")?;
        let mut day = date - cal.jan1(y);
        let mut month = 1;
        while month < 12 && day >= cal.month_days(year, month) as i64 {
            day -= cal.month_days(year, month) as i64;
            month += 1;
        }
        let tod = sec.rem_euclid(DAY);
        Self::new(
            year,
            month,
            (day + 1) as u8,
            (tod / 3600) as u8,
            (tod / 60 % 60) as u8,
            (tod % 60) as u8,
            cal,
        )
    }

    pub fn add_months(self, n: i32, cal: Calendar) -> Result<Self> {
        let months = self.year as i64 * 12 + self.month as i64 - 1 + n as i64;
        let year = i32::try_from(months.div_euclid(12)).context("年が範囲外です")?;
        let month = (months.rem_euclid(12) + 1) as u8;
        let day = self.day.min(cal.month_days(year, month));
        Self::new(year, month, day, self.hour, self.minute, self.second, cal)
    }
}

fn parse_clock(text: &str, cal: Calendar, cf: bool) -> Result<(Stamp, f64)> {
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)
        ^([0-9]{1,9})([-/])([0-9]{1,2})([-/])([0-9]{1,2})
        (?:(?:T|\s+|-)([0-9]{1,2})(?::?([0-9]{2})(?::?([0-9]{2})(\.[0-9]+)?)?)?)?
        \s*(?:Z|UTC|GMT|([+-])([0-9]{1,2})(?::?([0-9]{2}))?)?$
    ",
        )
        .unwrap()
    });
    let s = text.trim();
    let expanded;
    let s = if s
        .as_bytes()
        .get(..8)
        .is_some_and(|a| a.iter().all(u8::is_ascii_digit))
    {
        expanded = format!("{}-{}-{}{}", &s[..4], &s[4..6], &s[6..8], &s[8..]);
        &expanded
    } else {
        s
    };
    let c = DATE.captures(s).with_context(|| {
        format!("日時は 2025-01-01 10:00Z のように指定してください。入力 {text}")
    })?;
    ensure!(
        (cf || c[1].len() == 4) && c[2] == c[4],
        "年から順に指定してください。例 2025/1/1 10:00Z"
    );
    let field = |i| -> Result<u8> { Ok(c.get(i).map_or("0", |v| v.as_str()).parse()?) };
    let stamp = Stamp::new(
        c[1].parse()?,
        field(3)?,
        field(5)?,
        field(6)?,
        field(7)?,
        field(8)?,
        cal,
    )?;
    let fraction = c.get(9).map_or("0", |v| v.as_str()).parse()?;
    let h = field(11)?;
    let m = field(12)?;
    ensure!(h < 24 && m < 60, "時差が範囲外です。{text}");
    let sign = if c.get(10).is_some_and(|z| z.as_str() == "-") {
        -1
    } else {
        1
    };
    let offset = sign * (3600 * h as i64 + 60 * m as i64);
    Ok((stamp.add_seconds(-offset, cal)?, fraction))
}

/// CF 時間座標とその bounds で同じ単位を使う。
pub fn unit_seconds(units: &str, cal: Calendar) -> Result<f64> {
    let unit = units
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    Ok(match unit.as_str() {
        "day" | "days" | "d" => 86400.,
        "hour" | "hours" | "hr" | "hrs" | "h" => 3600.,
        "minute" | "minutes" | "min" | "mins" => 60.,
        "second" | "seconds" | "sec" | "secs" | "s" => 1.,
        "millisecond" | "milliseconds" | "ms" => 0.001,
        "microsecond" | "microseconds" | "us" | "µs" => 0.000001,
        "month" | "months" if cal == Calendar::Day360 => 30. * 86400.,
        "common_year" | "common_years" if cal == Calendar::NoLeap => 365. * 86400.,
        _ => bail!("この暦では時間単位を解釈できません。{units} ({cal:?})"),
    })
}

/// CF の暦と時差を保ち、秒単位の時刻に変換する。
/// standard と proleptic_gregorian は両者が一致する改暦日以降だけを扱う。
pub fn decode_cf(values: &[f64], units: &str, cal: Calendar) -> Result<Vec<Stamp>> {
    decode_cf_with_precision(values, units, cal, false)
}

pub(crate) fn decode_cf_with_precision(
    values: &[f64],
    units: &str,
    cal: Calendar,
    single_precision: bool,
) -> Result<Vec<Stamp>> {
    let factor = unit_seconds(units, cal)?;
    let (_, suffix) = units
        .trim()
        .split_once(char::is_whitespace)
        .context("時間単位に基準日時がありません")?;
    let (since, epoch) = suffix
        .trim_start()
        .split_once(char::is_whitespace)
        .context("時間単位に基準日時がありません")?;
    ensure!(
        since.eq_ignore_ascii_case("since"),
        "時間座標の単位を解釈できません。{units}"
    );
    let (start, fraction) = parse_clock(epoch, cal, true)?;
    let check = |t: Stamp| -> Result<()> {
        ensure!(
            cal != Calendar::Gregorian || (t.year, t.month, t.day) >= (1582, 10, 15),
            "グレゴリオ暦への改暦以前の基準日・時刻は未対応です。{t}"
        );
        Ok(())
    };
    check(start)?;
    values
        .iter()
        .map(|&v| {
            let s = v * factor + fraction;
            let second = s.round();
            let tolerance = (s.abs() * f64::EPSILON).min(1.0e-5).min(factor / 4.);
            // 単精度の 1/48 日などは整数秒からわずかにずれる。逆変換で
            // 同じ格納値になる整数秒が1つだけの場合に限って復元する。
            let matches = |t: f64| f64::from(((t - fraction) / factor) as f32) == v;
            ensure!(
                s.is_finite()
                    && ((s - second).abs() <= tolerance
                        || single_precision
                            && matches(second)
                            && !matches(second - 1.)
                            && !matches(second + 1.)),
                "時間座標を整数秒として表せません。{v} {units}"
            );
            let t = start.add_seconds(second as i64, cal)?;
            check(t)?;
            Ok(t)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Calendar::*;

    #[test]
    fn clock_formats_and_offsets() {
        let t = Stamp::parse("2025-01-01-1000Z", Gregorian).unwrap();
        assert_eq!(t.to_string(), "2025-01-01 10:00Z");
        for arg in [
            "2025/1/1 10:00Z",
            "2025-01-01T10:00:00Z",
            "2025-1-1 10:00",
            "2025-01-01 10:00:00.000 UTC",
            "2025-01-01T19:00:00+09:00",
            "2025-01-01T04:30:00-0530",
            "2025-1-1 12:00 +2",
            "20250101T1000Z",
        ] {
            assert_eq!(Stamp::parse(arg, Gregorian).unwrap(), t, "{arg}");
        }
        assert_eq!(
            Stamp::parse("2024-01-01T01:00:01+09:00", Gregorian)
                .unwrap()
                .to_string(),
            "2023-12-31 16:00:01Z"
        );
        for bad in [
            "1/2/03",
            "12-31",
            "2025-02-29",
            "1900-02-29",
            "2025-1-1 24:00",
            "2025-1-1 11:60",
            "2025-1-1 10:00+0960",
            "2025-01-01T01:00:00.5Z",
            "1月1日",
        ] {
            assert!(Stamp::parse(bad, Gregorian).is_err(), "{bad}");
        }
    }

    #[test]
    fn cf_decode_and_validation() {
        let values = decode_cf(&[-0.5, 0., 25.25], "hours since 2022-12-31", Gregorian).unwrap();
        assert_eq!(
            values.iter().map(ToString::to_string).collect::<Vec<_>>(),
            [
                "2022-12-30 23:30Z",
                "2022-12-31 00:00Z",
                "2023-01-01 01:15Z"
            ]
        );
        let rain = decode_cf(
            &[1_401_235_200., 1_401_237_000.],
            "seconds since 1980-01-06 00:00:00 UTC",
            Gregorian,
        )
        .unwrap();
        assert_eq!(rain[0].to_string(), "2024-06-01 00:00Z");
        assert_eq!(rain[1].to_string(), "2024-06-01 00:30Z");
        assert_eq!(
            decode_cf(&[1.], "months since 2001-01-30", Day360).unwrap()[0].to_string(),
            "2001-02-30 00:00Z"
        );
        assert_eq!(
            decode_cf(&[1000.], "ms SINCE 1970-01-01 09:00:00 +09:00", Gregorian).unwrap()[0]
                .seconds(Gregorian),
            1
        );
        for bad in [
            "days from 2001-01-01",
            "hours since 0001-01-01",
            "months since 2000-01-01",
            "furlongs since 2024-06-01",
        ] {
            assert!(decode_cf(&[1.], bad, Gregorian).is_err(), "{bad}");
        }
        for bad in [f64::NAN, f64::INFINITY, f64::MAX, 0.5] {
            assert!(decode_cf(&[bad], "seconds since 1970-01-01", Gregorian).is_err());
        }
        assert!(decode_cf(&[1.], "microseconds since 2025-01-01", Gregorian).is_err());
    }

    #[test]
    fn float_days_require_one_possible_whole_second() {
        let units = "days since 2024-06-01";
        let decode = |d: f32| decode_cf_with_precision(&[d as f64], units, Gregorian, true);
        let dt = 1_f32 / 48.;
        assert_eq!(decode(-dt).unwrap()[0].to_string(), "2024-05-31 23:30Z");
        assert!(decode_cf(&[dt as f64], units, Gregorian).is_err());
        assert!(decode(0.5 / 86400.).is_err()); // 真の秒未満
        assert!(decode(1000. + dt).is_err()); // 単精度の間隔が5秒を超える
    }

    #[test]
    fn calendar_boundaries() {
        for (name, cal, expected) in [
            ("standard", Gregorian, "1900-03-01"),
            ("julian", Julian, "1900-02-29"),
            ("365_day", NoLeap, "1900-03-01"),
            ("366_day", AllLeap, "1900-02-29"),
            ("360_day", Day360, "1900-02-29"),
        ] {
            assert_eq!(Calendar::parse(name).unwrap(), cal);
            let feb = Stamp::parse("1900-02-28", cal).unwrap();
            let next = feb.add_seconds(86400, cal).unwrap();
            assert_eq!(next, Stamp::parse(expected, cal).unwrap());
            assert_eq!(next.add_seconds(-86400, cal).unwrap(), feb);
            assert_eq!(Stamp::default().seconds(cal), 0);
        }
        assert!(Calendar::parse("none").is_err());
        assert!(Stamp::parse("2000-02-29", NoLeap).is_err());
        assert!(Stamp::parse("2001-02-30", Day360).is_ok());
        let end = Stamp::parse("2000-01-31", Gregorian).unwrap();
        assert_eq!(end.add_months(1, Gregorian).unwrap().day, 29);
        assert_eq!(end.add_months(-1, Gregorian).unwrap().year, 1999);
        assert!(end.add_seconds(i64::MAX, Gregorian).is_err());
    }
}
