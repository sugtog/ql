//! 気候値の対応は実際の暦から作る。時刻の欠落を一定の刻みで埋めない。
use super::Target;
use crate::{
    color::{Kind, classify},
    model::Meta,
    store::Store,
    time::{Calendar, Stamp},
};
use anyhow::{Context, Result, ensure};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cadence {
    Monthly,
    Daily,
    Subdaily,
}

const DAY: f64 = 86_400.;
const MIXED: &str = "気候値の対象時間が一致しません。平均・積算する時間区間をそろえてください";

fn cadence(m: &Meta) -> Result<Cadence> {
    let t = &m.times;
    static ANNUAL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:^|\s)time:\s*mean\s*\(\s*interval:\s*(?:1(?:\.0+)?\s*(?:years?|yrs?)|12(?:\.0+)?\s*months?)\b").unwrap()
    });
    ensure!(
        !m.cell_methods.to_lowercase().contains("over years"),
        "計算済み気候値の基準期間と有効年数を確認してください"
    );
    ensure!(
        !m.durations.iter().any(|&s| s >= 350. * DAY)
            && !(m.durations.is_empty() && ANNUAL.is_match(&m.cell_methods)),
        "年平均値から月別・日別の気候値は計算できません"
    );
    if !m.durations.is_empty() {
        if m.durations
            .iter()
            .all(|&s| (27. * DAY..=32. * DAY).contains(&s))
        {
            return Ok(Cadence::Monthly);
        }
        if m.durations.iter().all(|&s| s == DAY) {
            return Ok(Cadence::Daily);
        }
        if m.durations.iter().all(|&s| s > 0. && s < DAY) {
            return Ok(Cadence::Subdaily);
        }
        // 例えば日平均と6時間平均を同じ月日・時刻の標本として混ぜない。
        ensure!(m.durations.windows(2).all(|p| p[0] == p[1]), MIXED);
    }
    let ym = |s: Stamp| (s.year, s.month);
    if t.windows(2)
        .any(|p| ym(p[0]) == ym(p[1]) && p[0].day == p[1].day)
    {
        return Ok(Cadence::Subdaily);
    }
    // 月央、月末などの時刻は年によって変わりうる。年平均は除く。
    if t.windows(2).all(|p| ym(p[0]) != ym(p[1]))
        && t.windows(2).any(|p| {
            let (a, b) = (p[0], p[1]);
            (27 * 86_400..=32 * 86_400).contains(&(b.seconds(m.calendar) - a.seconds(m.calendar)))
        })
    {
        return Ok(Cadence::Monthly);
    }
    // 飛び飛びの瞬間値で1日に1標本しかなくても、異なる時刻を混ぜない。
    let clock = |s: Stamp| (s.hour, s.minute, s.second);
    if t.iter().any(|&s| clock(s) != clock(t[0])) {
        return Ok(Cadence::Subdaily);
    }
    Ok(Cadence::Daily)
}

fn period(m: &Meta, start: i32, end: i32) -> Result<std::ops::Range<usize>> {
    ensure!(!m.times.is_empty(), "気候値には時刻軸が必要です");
    let first = m.times.partition_point(|t| t.year < start);
    let last = m.times.partition_point(|t| t.year <= end);
    ensure!(
        first < last,
        "収録期間は{}〜{}年です。基準期間を変更してください",
        m.times[0].year,
        m.times.last().unwrap().year
    );
    Ok(first..last)
}

pub(super) struct Cycle {
    pub target: Target,
    pub years: Vec<i32>,
    pub direction: bool,
    pub n: usize,
    pub days: usize,
    pub slots: HashMap<usize, Vec<(usize, usize)>>,
    cadence: Cadence,
    first_day: [usize; 12],
    seasonal: bool,
    leap: bool,
}

impl Cycle {
    pub fn new(stores: &[Store], target: Target, [start, end]: [i32; 2]) -> Result<Self> {
        let meta = &stores[target.var].meta;
        let available = period(meta, start, end)?;
        let cadence = cadence(meta)?;
        let companion = target.other.map(|j| &stores[j].meta);
        if let Some(m) = companion {
            period(m, start, end).with_context(|| format!("変数 {}", m.name))?;
            ensure!(
                m.calendar == meta.calendar && m.lon == meta.lon && m.lat == meta.lat,
                "水平風の暦と格子を確認してください"
            );
        }
        let mut days = 0;
        // 2001年は実暦とユリウス暦で平年。360・365・366日暦は各暦に従う。
        let first_day = std::array::from_fn(|i| {
            let day = days;
            days += meta.calendar.month_days(2001, i as u8 + 1) as usize;
            day
        });
        let mut cycle = Self {
            target,
            years: vec![],
            direction: classify(meta) == Kind::Direction,
            n: meta.nx() * meta.ny(),
            first_day,
            days,
            cadence,
            slots: HashMap::new(),
            seasonal: false,
            leap: matches!(meta.calendar, Calendar::Gregorian | Calendar::Julian),
        };
        let mut months = [false; 12];
        for i in available {
            let t = meta.times[i];
            let j = if let Some(other) = companion {
                let Ok(j) = other.times.binary_search(&t) else {
                    continue;
                };
                ensure!(
                    meta.durations.get(i) == other.durations.get(j)
                        && meta.bounds_time.get(i) == other.bounds_time.get(j),
                    MIXED
                );
                j
            } else {
                0
            };
            if cycle.years.last() != Some(&t.year) {
                cycle.years.push(t.year)
            }
            if cycle.interpolate(t) {
                continue;
            }
            let slot = cycle.slot(t);
            let samples = cycle.slots.entry(slot).or_default();
            if cadence == Cadence::Subdaily
                && let Some(&(previous, _)) = samples.last()
            {
                ensure!(meta.durations.get(previous) == meta.durations.get(i), MIXED);
            }
            ensure!(
                samples
                    .last()
                    .is_none_or(|&(a, _)| meta.times[a].year != t.year),
                "同じ年の標本が重複しています。時刻間隔を確認してください"
            );
            samples.push((i, j));
            months[t.month as usize - 1] = true;
        }
        ensure!(!cycle.years.is_empty(), "共通する時刻がありません。");
        ensure!(
            cycle.years.len() <= u16::MAX as usize,
            "基準期間が長すぎます"
        );
        cycle.seasonal = months.iter().all(|&x| x);
        Ok(cycle)
    }
    pub fn validate_smoothing(&self) -> Result<()> {
        ensure!(
            self.cadence == Cadence::Daily,
            "平滑化は日別データでのみ使用できます"
        );
        ensure!(
            self.seasonal,
            "平滑化には基準期間内の通年の日別データが必要です"
        );
        Ok(())
    }
    pub fn interpolate(&self, t: Stamp) -> bool {
        self.leap && self.cadence != Cadence::Monthly && t.month == 2 && t.day == 29
    }
    pub fn slot(&self, t: Stamp) -> usize {
        let m = t.month as usize - 1;
        let d = self.first_day[m] + t.day as usize - 1;
        match self.cadence {
            Cadence::Monthly => m,
            Cadence::Daily => d,
            Cadence::Subdaily => {
                ((d * 24 + t.hour as usize) * 60 + t.minute as usize) * 60 + t.second as usize
            }
        }
    }
}
