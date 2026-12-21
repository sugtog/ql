//! TDEF と DSET は同じ暦に従う。月・年を日数に換算しない。
use crate::time::{Calendar, Stamp};
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use std::{fmt::Write, sync::LazyLock};

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

fn initial(date: &str, cal: Calendar) -> Result<Stamp> {
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^(?:([0-9]{1,2})(?::([0-9]{1,2}))?z)?([0-9]{1,2})?([a-z]{3})([0-9]{2}|[0-9]{4})$",
        )
        .unwrap()
    });
    let lower = date.to_ascii_lowercase();
    let c = DATE.captures(&lower).context("TDEF の開始日時が不正です")?;
    let mut year: i32 = c[5].parse()?;
    if c[5].len() == 2 {
        year += if year < 50 { 2000 } else { 1900 }
    }
    let month = MONTHS
        .iter()
        .position(|&s| s == &c[4])
        .context("TDEF の月名が不正です")?
        + 1;
    let read = |n, default| c.get(n).map_or(Ok(default), |s| s.as_str().parse::<u8>());
    Stamp::new(
        year,
        month as u8,
        read(3, 1)?,
        read(1, 0)?,
        read(2, 0)?,
        0,
        cal,
    )
}

pub(super) fn axis(args: &str, cal: Calendar) -> Result<Vec<Stamp>> {
    let v: Vec<_> = args.split_whitespace().collect();
    ensure!(
        v.len() == 4 && v[1].eq_ignore_ascii_case("linear"),
        "TDEF は LINEAR を指定してください"
    );
    let nt: u32 = v[0].parse()?;
    let start = initial(v[2], cal)?;
    let (n, unit) = v[3]
        .split_at_checked(v[3].len().saturating_sub(2))
        .context("TDEF の間隔が不正です")?;
    let step: u32 = n.parse()?;
    ensure!(
        nt > 0 && step > 0,
        "TDEF の個数と間隔には正の整数が必要です"
    );
    let (months, multiplier) = match unit.to_ascii_lowercase().as_str() {
        "mn" => (false, 60),
        "hr" => (false, 3600),
        "dy" => (false, 86_400),
        "mo" => (true, 1),
        "yr" => (true, 12),
        _ => bail!("TDEF の単位は mn, hr, dy, mo, yr のいずれかです"),
    };
    let interval = i64::from(step) * multiplier;
    (0..nt)
        .map(|i| {
            let offset = i64::from(i)
                .checked_mul(interval)
                .context("日時の計算範囲を超えました")?;
            if months {
                start.add_months(offset.try_into()?, cal)
            } else {
                start.add_seconds(offset, cal)
            }
        })
        .collect()
}

pub(super) fn expand(pattern: &str, t: Stamp) -> Result<String> {
    let mut parts = pattern.split('%');
    let mut s = parts.next().unwrap().to_owned();
    for part in parts {
        match part.get(..2) {
            Some("y4") => write!(s, "{:04}", t.year)?,
            Some("y2") => write!(s, "{:02}", t.year % 100)?,
            Some("m1") => write!(s, "{}", t.month)?,
            Some("m2") => write!(s, "{:02}", t.month)?,
            Some("mc") => s.push_str(MONTHS[t.month as usize - 1]),
            Some("d1") => write!(s, "{}", t.day)?,
            Some("d2") => write!(s, "{:02}", t.day)?,
            Some("h1") => write!(s, "{}", t.hour)?,
            Some("h2") => write!(s, "{:02}", t.hour)?,
            Some("h3") => write!(s, "{:03}", t.hour)?,
            Some("n2") => write!(s, "{:02}", t.minute)?,
            _ => bail!("未対応の DSET テンプレートです。%{part}"),
        }
        s.push_str(&part[2..]);
    }
    Ok(s)
}
