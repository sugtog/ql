use super::{Axis, Meta, Pick, Stamp, length};
use anyhow::{Context, Result, bail, ensure};

mod syntax;
pub(crate) use syntax::{
    abbreviated_time, clock_time, endpoints, named_index, time_at, time_range,
};

fn index(s: &str, n: usize, base: usize) -> Result<usize> {
    ensure!(base <= 1, "開始番号は0または1です");
    let i = s
        .strip_prefix('#')
        .and_then(|raw| {
            let digits = raw.strip_prefix('-').unwrap_or(raw);
            if !digits.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let k = digits.parse::<usize>().ok()?;
            if raw.starts_with('-') {
                n.checked_sub(k)
            } else {
                k.checked_sub(base)
            }
        })
        .filter(|i| *i < n);
    i.with_context(|| {
        format!(
            "番号は #{base} 〜 #{} の範囲で指定してください",
            n.saturating_sub(1) + base
        )
    })
}

// 単精度の格子点に表示上の10進表記（例 7.95）で戻れるようにする。
// 入力を一律に単精度化すると 850.00001 も 850 hPa 面に移ってしまう。
fn same(stored: f64, requested: f64) -> bool {
    let close = |x: f64| (x - requested).abs() <= 16. * f64::EPSILON * (x.abs() + 360.);
    close(stored)
        || (stored as f32 == requested as f32
            && f64::from(stored as f32) == stored
            && (stored as f32).to_string().parse().is_ok_and(close))
}

// 単精度で格子位置を加算したときは、最寄りの短い十進表記と1 ULPずれることがある。
// 近傍すべてを許容せず、その精度で表せる最も短い十進表記だけを追加で認める。
pub(crate) fn decimal_angle(stored: f64) -> f64 {
    let x = stored.abs() as f32;
    if f64::from(x) != stored.abs() || stored.fract() == 0. {
        return stored;
    }
    let ulp = f64::from(x.next_up() - x);
    let mut scale = 1.;
    for _ in 0..=7 {
        let rounded = (stored * scale).round() / scale;
        if (rounded - stored).abs() <= ulp {
            return rounded;
        }
        scale *= 10.;
    }
    stored
}
fn same_angle(stored: f64, requested: f64) -> bool {
    same(stored, requested) || same(decimal_angle(stored), requested)
}
fn same_lon(stored: f64, requested: f64) -> bool {
    let aligned = requested + 360. * ((stored - requested) / 360.).round();
    // 読み込み時に負経度を東経に変換した場合は元の符号でも照合する。
    same_angle(stored, aligned) || (stored >= 180. && same_angle(stored - 360., aligned - 360.))
}
pub fn degrees(axis: Axis, s: &str) -> Result<f64> {
    let last = s
        .chars()
        .next_back()
        .context("経緯度がありません")?
        .to_ascii_uppercase();
    let (body, sign) = if matches!(last, 'E' | 'W' | 'N' | 'S') {
        ensure!(
            (axis == Axis::Lon) == matches!(last, 'E' | 'W') && !s.starts_with(['-', '+']),
            "方位と軸が一致しません。符号と方位は同時に指定できません"
        );
        (
            &s[..s.len() - 1],
            if matches!(last, 'W' | 'S') { -1. } else { 1. },
        )
    } else {
        (s, 1.)
    };
    let value = body
        .strip_suffix('°')
        .unwrap_or(body)
        .parse::<f64>()
        .context("経緯度には数値を指定してください")?
        * sign;
    let max = if axis == Axis::Lon { 360. } else { 90. };
    ensure!(
        value.abs() <= max,
        "{} は −{max}〜{max}° の範囲で指定してください",
        axis.name()
    );
    Ok(value)
}

fn vertical(m: &Meta, s: &str) -> Result<f64> {
    let pos = s.find(|c: char| c.is_alphabetic()).unwrap_or(s.len());
    let (number, unit) = s.split_at(pos);
    let value = number
        .trim()
        .parse::<f64>()
        .context("高さまたは気圧の値を指定してください")?;
    ensure!(value.is_finite(), "高度座標に有限値を指定してください");
    let expected = m.z_unit.trim();
    if unit.is_empty() || unit.eq_ignore_ascii_case(expected) {
        return Ok(value);
    }
    match (
        unit.to_ascii_lowercase().as_str(),
        expected.to_ascii_lowercase().as_str(),
    ) {
        ("pa", "hpa" | "mb" | "mbar") => Ok(value / 100.),
        ("hpa" | "mb" | "mbar", "hpa" | "mb" | "mbar") => Ok(value),
        ("m", "km") => Ok(value / 1000.),
        ("km", "m") => Ok(value * 1000.),
        _ => bail!("この鉛直軸の単位は {expected} です"),
    }
}

fn numbers(m: &Meta, axis: Axis) -> &[f64] {
    match axis {
        Axis::Z => &m.levels,
        Axis::Lon => &m.lon,
        Axis::Lat => &m.lat,
        Axis::Time => unreachable!(),
    }
}

pub(crate) fn numeric(m: &Meta, axis: Axis, s: &str, base: usize) -> Result<f64> {
    let s = s.trim();
    if let Some(i) = named_index(m, axis, s) {
        return Ok(numbers(m, axis)[i]);
    }
    if s.starts_with('#') {
        return Ok(numbers(m, axis)[index(s, length(m, axis), base)?]);
    }
    if axis == Axis::Z {
        vertical(m, s)
    } else {
        degrees(axis, s)
    }
}

fn eastward(lon: f64, origin: f64) -> f64 {
    let d = lon - origin;
    if same_lon(lon, origin) {
        0.
    } else {
        d.rem_euclid(360.)
    }
}

/// 画面を拡大したときも、座標指定と同じ丸めで端の格子点を含める。
pub(crate) fn visible(view: &crate::view::View, m: &Meta, axis: Axis, i: usize) -> bool {
    let [w, e, s, n] = view.region;
    match axis {
        Axis::Lon => m
            .lon
            .get(i)
            .is_some_and(|&x| eastward(x, w) <= e - w || same_lon(x, e)),
        Axis::Lat => m
            .lat
            .get(i)
            .is_some_and(|&x| (x >= s || same_angle(x, s)) && (x <= n || same_angle(x, n))),
        Axis::Time | Axis::Z => super::axis_window(view, m, axis).contains(&i),
    }
}

fn exact_time(m: &Meta, t: Stamp) -> Result<usize> {
    let n = m.times.len();
    m.times.binary_search(&t).map_err(|i| {
        let choices = m.times[i.saturating_sub(1)..(i + 1).min(n)]
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        anyhow::anyhow!("その時刻はありません。候補　{}", choices.join("、"))
    })
}

/// 実在する格子点・時刻にのみ移動する。近い値は候補として示す。
pub fn locate(m: &Meta, axis: Axis, s: &str, base: usize) -> Result<usize> {
    let s = s.trim();
    let n = length(m, axis);
    ensure!(n > 0, "{} 軸がありません", axis.name());
    if s.starts_with('#') {
        return index(s, n, base);
    }
    if let Some(i) = named_index(m, axis, s) {
        return Ok(i);
    }
    if axis == Axis::Time {
        if let Some(i) = abbreviated_time(m, s, false)? {
            return Ok(i);
        }
        return exact_time(m, Stamp::parse(s, m.calendar)?);
    }
    let coords = numbers(m, axis);
    let mut value = numeric(m, axis, s, base)?;
    if axis == Axis::Lon {
        value = coords[0] + (value - coords[0]).rem_euclid(360.);
    }
    let descending = axis == Axis::Z && m.z_down;
    let i = coords.partition_point(|&v| if descending { v > value } else { v < value });
    let mut candidates = vec![];
    if i != 0 {
        candidates.push(i - 1)
    }
    if i < n {
        candidates.push(i)
    } else if axis == Axis::Lon && n > 1 {
        candidates.push(0)
    }
    if let Some(j) = candidates.iter().copied().find(|&j| same(coords[j], value)) {
        return Ok(j);
    }
    for &j in &candidates {
        if (axis == Axis::Lon && same_lon(coords[j], value))
            || (axis == Axis::Lat && same_angle(coords[j], value))
        {
            return Ok(j);
        }
    }
    let choices = candidates
        .iter()
        .map(|&j| {
            if axis == Axis::Z {
                coords[j]
            } else {
                decimal_angle(coords[j])
            }
            .to_string()
        })
        .collect::<Vec<_>>();
    let unit = if axis == Axis::Z {
        m.z_unit.as_str()
    } else {
        "°"
    };
    bail!(
        "指定した {} の値はありません。候補　{} {unit}",
        axis.name(),
        choices.join("、")
    )
}

/// 両端を含む範囲。経度は常に西端から東へたどり、0°/360° を二度数えない。
pub(super) fn span(m: &Meta, axis: Axis, lo: f64, mut hi: f64) -> Result<([f64; 2], Pick)> {
    let coords = numbers(m, axis);
    let bounds = if axis == Axis::Lon {
        if hi < lo {
            hi += 360.;
        }
        ensure!(
            hi > lo && hi - lo <= 360.,
            "経度は東向きに0°より広く、360°以内で指定してください"
        );
        let mut first = None;
        let mut last = None;
        for (i, &x) in coords.iter().enumerate() {
            let delta = eastward(x, lo);
            if delta > hi - lo && !same_lon(x, hi) {
                continue;
            }
            if first.is_none_or(|(_, d)| delta < d) {
                first = Some((i, delta))
            }
            if last.is_none_or(|(_, d)| delta > d) {
                last = Some((i, delta))
            }
        }
        first.zip(last).map(|((i, _), (j, _))| (i, j))
    } else {
        ensure!(
            axis == Axis::Z || (-90. <= lo && hi > lo && hi <= 90.),
            "緯度は −90〜90° の範囲で南から北へ幅を持たせて指定してください"
        );
        let (low, high) = (lo.min(hi), lo.max(hi));
        let matches = if axis == Axis::Lat { same_angle } else { same };
        let within = |&v: &f64| (v > low || matches(v, low)) && (v < high || matches(v, high));
        coords
            .iter()
            .position(within)
            .zip(coords.iter().rposition(within))
    };
    let (first, last) = bounds.context("指定した範囲に格子点がありません")?;
    Ok(([lo, hi], Pick::Mean(first, last)))
}

pub(crate) fn fixed_pick(m: &Meta, axis: Axis, s: &str, base: usize) -> Result<Pick> {
    let n = length(m, axis);
    ensure!(n > 0, "{} 軸がありません", axis.name());
    let Some((a, b)) = endpoints(axis, s)? else {
        return Ok(Pick::Point(locate(m, axis, s, base)?));
    };
    if a.is_empty() && b.is_empty() {
        return Ok(Pick::Mean(0, n - 1));
    }
    if axis == Axis::Time {
        let [i, j] = time_range(m, a, b, base, 0)?;
        return Ok(Pick::Mean(i, j));
    }
    let lo = numeric(m, axis, if a.is_empty() { "first" } else { a }, base)?;
    let hi = numeric(m, axis, if b.is_empty() { "last" } else { b }, base)?;
    if (a.is_empty() || b.is_empty()) && lo == hi {
        let i = if a.is_empty() { 0 } else { n - 1 };
        return Ok(Pick::Mean(i, i));
    }
    Ok(span(m, axis, lo, hi)?.1)
}
