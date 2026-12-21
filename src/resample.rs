//! 元の時刻列を暦上の区間に分け、表示に必要な区間の水平面だけを集計する。
use crate::{
    color::{self, Kind},
    model::{Meta, Plane, Reader, Source},
    time::{Calendar, Stamp},
    view::{Description, View},
};
use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    ops::Range,
    str::FromStr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

const DAY: i64 = 86_400;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Method {
    Mean,
    Sum,
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Mean => "mean",
            Self::Sum => "sum",
        })
    }
}
impl FromStr for Method {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s {
            "mean" => Ok(Self::Mean),
            "sum" => Ok(Self::Sum),
            _ => bail!("平均は mean、合計は sum を指定してください"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Interval {
    Seconds(u32),
    Months(u32),
}

impl FromStr for Interval {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        const INVALID: &str = "間隔には正の整数と単位を指定してください。例 6h、1d、1mo";
        let s = s.trim();
        let i = s.find(|c: char| !c.is_ascii_digit()).context(INVALID)?;
        let n = s[..i].parse::<u32>().context(INVALID)?;
        ensure!(n > 0, INVALID);
        let unit = s[i..].trim();
        let multiple = |k| n.checked_mul(k).context(INVALID);
        match unit {
            "s" | "sec" => Ok(Self::Seconds(n)),
            "m" | "min" => Ok(Self::Seconds(multiple(60)?)),
            "h" | "hr" => Ok(Self::Seconds(multiple(3600)?)),
            "d" | "day" => Ok(Self::Seconds(multiple(DAY as u32)?)),
            "w" | "wk" => Ok(Self::Seconds(multiple(7 * DAY as u32)?)),
            "M" | "mo" | "month" => Ok(Self::Months(n)),
            "y" | "yr" | "year" => Ok(Self::Months(multiple(12)?)),
            _ => bail!(INVALID),
        }
    }
}
impl fmt::Display for Interval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (n, suffix) = match *self {
            Self::Months(n) if n % 12 == 0 => (n / 12, "y"),
            Self::Months(n) => (n, "mo"),
            Self::Seconds(n) if n % 86400 == 0 => (n / 86400, "d"),
            Self::Seconds(n) if n % 3600 == 0 => (n / 3600, "h"),
            Self::Seconds(n) if n % 60 == 0 => (n / 60, "min"),
            Self::Seconds(n) => (n, "s"),
        };
        write!(f, "{n}{suffix}")
    }
}

pub(crate) fn native_step(m: &Meta) -> Option<i64> {
    m.times
        .windows(2)
        .take(32)
        .map(|p| p[1].seconds(m.calendar) - p[0].seconds(m.calendar))
        .min()
}

impl Interval {
    pub(crate) fn available(self, m: &Meta) -> bool {
        // 隣接時刻に飛びがあっても、先頭の間隔だけで決めない。
        let Some(dt) = native_step(m) else {
            return false;
        };
        match self {
            Self::Seconds(n) => n > 0 && i64::from(n) >= dt,
            Self::Months(n) => n > 0 && n <= i32::MAX as u32 && i64::from(n) * 31 * DAY >= dt,
        }
    }
    fn start(self, t: Stamp, cal: Calendar) -> Result<Stamp> {
        // 0時を基準にする。月・年は日数に換算せず暦の境界を使う。
        match self {
            Self::Seconds(n) => {
                let n = i64::from(n);
                let sec = t.seconds(cal);
                Stamp::default().add_seconds(sec.div_euclid(n) * n, cal)
            }
            Self::Months(n) => {
                let months = 12 * (i64::from(t.year) - 1970) + i64::from(t.month) - 1;
                let offset = months.rem_euclid(i64::from(n));
                Stamp::new(t.year, t.month, 1, 0, 0, 0, cal)?.add_months(-(offset as i32), cal)
            }
        }
    }
    fn next(self, t: Stamp, cal: Calendar) -> Result<Stamp> {
        match self {
            Self::Seconds(n) => t.add_seconds(i64::from(n), cal),
            Self::Months(n) => t.add_months(n as i32, cal),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resample {
    pub interval: Interval,
    pub method: Method,
}

struct Plan {
    groups: Vec<Range<usize>>,
    // 平均値が代表する時間区間。瞬時値や単純合計では空。
    weights: Vec<[f64; 2]>,
    direction: bool,
}

// 終端日時で記録した区間値も、開始時刻を基準に同じ集計区間に割り当てる。
fn cells(m: &Meta) -> &[[f64; 2]] {
    if m.time_method()
        .is_some_and(|s| s.eq_ignore_ascii_case("point"))
    {
        &[]
    } else {
        &m.bounds_time
    }
}

pub(crate) fn sample_time(m: &Meta, i: usize) -> i64 {
    cells(m)
        .get(i)
        .map_or_else(|| m.times[i].seconds(m.calendar), |b| b[0] as i64)
}

pub(crate) fn lower_bound(m: &Meta, sec: i64) -> usize {
    let edges = cells(m);
    if edges.is_empty() {
        m.times.partition_point(|t| t.seconds(m.calendar) < sec)
    } else {
        edges.partition_point(|b| b[0] < sec as f64)
    }
}

/// 表示側・読み取り側で同じ集計軸を作る。表示期間の絞り込みはこの処理の後。
fn plan(
    m: &mut Meta,
    spec: Resample,
    mut period: Range<usize>,
    input: Option<[Stamp; 2]>,
) -> Result<Plan> {
    let cal = m.calendar;
    ensure!(
        spec.interval.available(m),
        "元データの間隔以上のリサンプリング間隔を指定してください"
    );
    if let Some([first, last]) = input {
        period.start = period.start.max(m.times.partition_point(|&t| t < first));
        period.end = period.end.min(m.times.partition_point(|&t| t <= last));
    }
    ensure!(
        !period.is_empty() && period.end <= m.times.len(),
        "対象期間に時刻がありません"
    );
    let direction = color::classify(m) == Kind::Direction;
    ensure!(
        !direction || spec.method == Method::Mean,
        "風向は合計できません。平均を選んでください"
    );
    let method = m.time_method().unwrap_or_default();
    let cells = cells(m);
    let weighted =
        spec.method == Method::Mean && method.eq_ignore_ascii_case("mean") && !cells.is_empty();
    let start = |i: usize| {
        cells
            .get(i)
            .map_or_else(|| m.times[i].seconds(cal), |b| b[0] as i64)
    };
    let first = Stamp::default().add_seconds(start(period.start), cal)?;
    let mut t = spec.interval.start(first, cal)?;
    // 長い欠測があっても、時刻表と区間の索引が転送上限を超える前に止める。
    let last = Stamp::default().add_seconds(start(period.end - 1), cal)?;
    let bins = match spec.interval {
        Interval::Seconds(n) => (last.seconds(cal) - t.seconds(cal)) / i64::from(n) + 1,
        Interval::Months(n) => {
            ((i64::from(last.year) - i64::from(t.year)) * 12 + i64::from(last.month)
                - i64::from(t.month))
                / i64::from(n)
                + 1
        }
    };
    ensure!(
        bins <= 384 * 1024 * 1024
            / std::mem::size_of::<(Stamp, [f64; 2], f64, Range<usize>)>() as i64,
        "集計後の時刻数が多すぎます。間隔を広げてください"
    );
    let mut times = vec![];
    let mut bounds = vec![];
    let mut groups = vec![];
    let mut i = period.start;
    while i < period.end {
        let next = spec.interval.next(t, cal)?;
        let lo = t.seconds(cal);
        let hi = next.seconds(cal);
        let a = i;
        while i < period.end && start(i) < hi {
            if let Some(&[_, end]) = cells.get(i) {
                ensure!(
                    end <= hi as f64,
                    "入力の時間区間を分割しない間隔を指定してください"
                );
            }
            i += 1;
        }
        groups.push(a..i);
        times.push(t);
        bounds.push([lo as f64, hi as f64]);
        t = next;
    }
    let weights = if weighted {
        std::mem::take(&mut m.bounds_time)
    } else {
        vec![]
    };
    m.times = Arc::new(times);
    m.durations = bounds.iter().map(|[a, b]| b - a).collect();
    m.bounds_time = bounds;
    m.cell_methods = format!("time: {}", spec.method);
    Ok(Plan {
        groups,
        weights,
        direction,
    })
}

impl Description {
    pub(crate) fn resample(&mut self, v: &View) -> Result<()> {
        if let Some(spec) = v.resample {
            for id in v.coordinates() {
                let m = self.fields.get_mut(id).context("変数が見つかりません")?;
                plan(m, spec, 0..m.nt(), v.resample_input)?;
            }
        }
        Ok(())
    }
}

struct Binned {
    reader: Box<dyn Reader>,
    plan: Plan,
    size: usize,
    method: Method,
    generation: Option<Arc<AtomicU64>>,
}

pub(crate) fn wrap(
    mut source: Source,
    period: &mut Range<usize>,
    spec: Resample,
    input: Option<[Stamp; 2]>,
    generation: Option<Arc<AtomicU64>>,
) -> Result<Source> {
    let m = &mut source.meta;
    let plan = plan(m, spec, period.clone(), input)?;
    *period = 0..m.nt();
    source.reader = Box::new(Binned {
        reader: source.reader,
        plan,
        size: m.nx() * m.ny(),
        method: spec.method,
        generation,
    });
    Ok(source)
}

impl Reader for Binned {
    fn read(&mut self, t: usize, z: usize) -> Result<Plane> {
        if self.plan.direction {
            return self.aggregate::<[f64; 3]>(
                t,
                z,
                |[sin, cos, weight], x, w| {
                    let (s, c) = x.to_radians().sin_cos();
                    *sin += s * w;
                    *cos += c * w;
                    *weight += w;
                },
                |[sin, cos, w]| {
                    if w == 0. || sin.hypot(cos) <= 1e-12 * w {
                        return f32::NAN;
                    }
                    let deg = sin.atan2(cos).to_degrees().rem_euclid(360.) as f32;
                    if deg == 360. { 0. } else { deg }
                },
            );
        }
        let method = self.method;
        self.aggregate::<[f64; 2]>(
            t,
            z,
            |[sum, weight], x, w| {
                *sum += x * w;
                *weight += w;
            },
            |[sum, w]| match method {
                _ if w == 0. => f32::NAN,
                Method::Mean => (sum / w) as f32,
                Method::Sum => sum as f32,
            },
        )
    }
}

impl Binned {
    // 加算の順序を変えず、同じ時刻の格子点だけを分担する。
    fn aggregate<T: Default + Copy + Send>(
        &mut self,
        t: usize,
        z: usize,
        add: impl Fn(&mut T, f64, f64) + Sync,
        finish: impl Fn(T) -> f32 + Sync + Send,
    ) -> Result<Plane> {
        let generation = || self.generation.as_ref().map(|a| a.load(Ordering::Acquire));
        let id = generation();
        let mut check = || {
            ensure!(generation() == id, "中止しました");
            Ok(())
        };
        let mut sums = vec![T::default(); self.size];
        let mut threads = 1;
        let group = self.plan.groups[t].clone();
        let mut sequence = crate::store::sequence::Sequence::new(group.clone(), self.size);
        for (k, i) in group.enumerate() {
            check()?;
            let plane = if let Some(seq) = &mut sequence
                && let Some(plane) =
                    seq.prefetch(self.reader.as_mut(), i, z, |_| false, &mut check)?
            {
                plane
            } else {
                self.reader.read(i, z)?
            };
            ensure!(plane.len() == self.size, "水平面の格子が一致しません");
            // 長い集計の途中でも、他の処理が忙しくなれば並列数を下げる。
            if self.size >= 512 * 1024 && k % 8 == 0 {
                threads = crate::runtime::bulk_threads();
            }
            let w = self.plan.weights.get(i).map_or(1., |[a, b]| b - a);
            let update = |(sum, &value): (&mut T, &f32)| {
                if value.is_finite() {
                    add(sum, f64::from(value), w);
                }
            };
            if threads > 1 {
                sums.par_iter_mut()
                    .zip(&*plane)
                    .with_min_len(self.size / threads)
                    .for_each(update);
            } else {
                sums.iter_mut().zip(&*plane).for_each(update);
            }
        }
        let values: Vec<_> = if threads > 1 {
            sums.into_par_iter()
                .with_min_len(self.size / threads)
                .map(finish)
                .collect()
        } else {
            sums.into_iter().map(finish).collect()
        };
        Ok(values.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circular_average_keeps_missing_and_opposite_directions_undefined() -> Result<()> {
        struct Angles;
        impl Reader for Angles {
            fn read(&mut self, t: usize, _: usize) -> Result<Plane> {
                let missing = f32::NAN;
                let samples = [[350., 0., missing, 350.], [10., 180., missing, missing]];
                Ok(samples[t].to_vec().into())
            }
        }
        let mut input = Binned {
            reader: Box::new(Angles),
            plan: Plan {
                groups: vec![0..2, 2..2],
                weights: vec![],
                direction: true,
            },
            size: 4,
            method: Method::Mean,
            generation: None,
        };
        let x = input.read(0, 0)?;
        assert_eq!(x[0], 0.);
        assert!(x[1].is_nan() && x[2].is_nan());
        assert_eq!(x[3], 350.);
        assert!(input.read(1, 0)?.iter().all(|x| x.is_nan()));
        Ok(())
    }

    #[test]
    fn calendar_bins_keep_gaps_and_use_the_start_of_bounded_values() -> Result<()> {
        let cal = Calendar::Gregorian;
        let first = Stamp::parse("2024-02-29", cal)?;
        let mut m = Meta {
            times: [6, 12, 54]
                .map(|h| first.add_seconds(h * 3600, cal).unwrap())
                .to_vec()
                .into(),
            cell_methods: "time: mean".into(),
            ..Default::default()
        };
        m.bounds_time = m
            .times
            .iter()
            .map(|t| {
                let end = t.seconds(cal) as f64;
                [end - 21600., end]
            })
            .collect();
        let spec = Resample {
            interval: "1d".parse()?,
            method: Method::Mean,
        };
        let data = plan(&mut m, spec, 0..3, None)?;
        assert_eq!(data.groups, [0..2, 2..2, 2..3]);
        assert_eq!(m.times[0], first);
        assert_eq!(m.times[2], Stamp::parse("2024-03-02", cal)?);
        assert_eq!(m.durations, [86400.; 3]);
        Ok(())
    }
}
