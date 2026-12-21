//! 短いコマンドとメニューの座標解釈をそろえる。位置は開いた期間内の0始まり。
use crate::{
    model::Meta,
    time::Stamp,
    view::{Axis, Pick, Playback, View, WORLD},
};
use anyhow::{Context, Result, bail, ensure};
mod coordinates;
pub(crate) use coordinates::decimal_angle;
pub(crate) use coordinates::fixed_pick;
pub(crate) use coordinates::numeric;
use coordinates::span;
pub(crate) use coordinates::visible;
pub(crate) use coordinates::{
    abbreviated_time, clock_time, endpoints, named_index, time_at, time_range,
};
pub use coordinates::{degrees, locate};
#[cfg(test)]
mod tests;

fn length(m: &Meta, axis: Axis) -> usize {
    match axis {
        Axis::Lon => m.lon.len(),
        Axis::Lat => m.lat.len(),
        Axis::Time => m.times.len(),
        Axis::Z => m.levels.len(),
    }
}

/// 平均中に移動できるのは、窓の末端まで実データがある開始位置だけ。
pub fn positions(view: &View, m: &Meta, axis: Axis) -> usize {
    let n = length(m, axis);
    if view.analysis.integrates(axis) {
        return 1;
    }
    if !view.varies(axis)
        && let Pick::Mean(a, b) = view.pick(axis)
    {
        return n.saturating_sub(b.saturating_sub(a));
    }
    n
}

pub fn at(view: &mut View, m: &Meta, axis: Axis, index: usize) -> Result<()> {
    ensure!(
        matches!(axis, Axis::Time | Axis::Z),
        "時刻または高度を指定してください"
    );
    ensure!(length(m, axis) > 0, "{} 軸がありません", axis.name());
    ensure!(
        index < positions(view, m, axis),
        "{} の移動範囲を超えています",
        axis.name()
    );
    // 物理座標で指定した積分区間を、添字だけでずらさない。
    if view.analysis.integrates(axis) {
        return Ok(());
    }
    clear_reference(view);
    let pick = if view.varies(axis) {
        view.ref_axis = Some(axis);
        None
    } else if let Pick::Mean(a, b) = view.pick(axis) {
        Some(Pick::Mean(index, index + (b - a)))
    } else {
        None
    };
    view.picks[axis as usize] = pick;
    if axis == Axis::Time {
        view.t = index
    } else {
        view.z = index
    }
    Ok(())
}

/// 時刻と鉛直軸だけを対象に、拡大後に見えている標本の添字範囲を返す。
pub(crate) fn axis_window(view: &View, m: &Meta, axis: Axis) -> std::ops::Range<usize> {
    if view.varies(axis)
        && let Some([a, b]) = view.zoom[axis as usize]
    {
        match axis {
            Axis::Time => {
                return m
                    .times
                    .partition_point(|t| (t.seconds(m.calendar) as f64) < a)
                    ..m.times
                        .partition_point(|t| t.seconds(m.calendar) as f64 <= b);
            }
            Axis::Z if m.z_down => {
                return m.levels.partition_point(|&p| p > b)..m.levels.partition_point(|&p| p >= a);
            }
            Axis::Z => {
                return m.levels.partition_point(|&p| p < a)..m.levels.partition_point(|&p| p <= b);
            }
            _ => {}
        }
    }
    0..positions(view, m, axis)
}

pub fn step(view: &mut View, m: &Meta, axis: Axis, delta: isize) -> Result<()> {
    let n = positions(view, m, axis);
    ensure!(n > 0, "{} 軸がありません", axis.name());
    let window = axis_window(view, m, axis);
    ensure!(!window.is_empty(), "指定した範囲に格子点がありません");
    let i = view
        .pick(axis)
        .first()
        .saturating_add_signed(delta)
        .clamp(window.start, window.end - 1);
    at(view, m, axis, i)
}

/// 数値指定と矩形選択に共通の領域。色の再集計は、前の統計範囲からはみ出た場合だけ。
pub fn region(view: &mut View, m: &Meta, [west, east, south, north]: [f64; 4]) -> Result<()> {
    let ([west, east], _) = span(m, Axis::Lon, west, east)?;
    span(m, Axis::Lat, south, north)?;
    view.region = [west, east, south, north];
    if let Some([w, e, s, n]) = view.range_region {
        let width = e - w;
        let covered = width >= 360. || (west - w).rem_euclid(360.) + (east - west) <= width;
        if !covered || s > south || n < north {
            view.range_region = Some(view.region);
        }
    }
    Ok(())
}

/// 指定された格子の境界は描画と同じ規則で求める。
fn cells(m: &Meta, axis: Axis) -> Vec<[f64; 2]> {
    let bounds = match axis {
        Axis::Lon => m.bounds_lon.clone(),
        Axis::Lat => m.bounds_lat.clone(),
        Axis::Z => m.bounds_z.clone(),
        Axis::Time => m.bounds_time.clone(),
    };
    crate::render::geometry::bounds(&crate::view::Dimension {
        axis,
        values: axis.coords(m),
        bounds,
        cyclic: axis == Axis::Lon && m.cyclic,
    })
}

pub(crate) fn extent(m: &Meta) -> [f64; 4] {
    let edges = |axis| {
        let c = cells(m, axis);
        [c[0][0], c.last().unwrap()[1]]
    };
    let [w, e] = if m.cyclic {
        [-30., 330.]
    } else {
        edges(Axis::Lon)
    };
    let [s, n] = edges(Axis::Lat);
    [w, e, s.max(-90.), n.min(90.)]
}

pub(crate) fn clear_reference(view: &mut View) -> bool {
    view.ref_axis.take().is_some()
}

fn horizontal_range(view: &mut View, m: &Meta, axis: Axis, pair: [f64; 2]) -> Result<()> {
    let mut rect = view.region;
    let index = if axis == Axis::Lon { 0 } else { 2 };
    rect[index..index + 2].copy_from_slice(&pair);
    region(view, m, rect)?;
    clear_reference(view);
    Ok(())
}

fn horizontal_axis(view: &mut View, m: &Meta, axis: Axis, args: &str, base: usize) -> Result<()> {
    let Some((a, b)) = endpoints(axis, args)? else {
        ensure!(
            !view.varies(axis),
            "{} は表示軸です。両端または all を指定してください",
            axis.name()
        );
        let i = locate(m, axis, args, base)?;
        ensure!(
            !view.analysis.integrates(axis),
            "積分を解除してから指定してください"
        );
        clear_reference(view);
        view.picks[axis as usize] = Some(Pick::Point(i));
        return Ok(());
    };
    ensure!(
        view.varies(axis),
        "{} は固定中です。「断面」で固定値または平均範囲を変更してください",
        axis.name()
    );
    let pair = if a.is_empty() && b.is_empty() {
        let [w, e, s, n] = extent(m);
        if axis == Axis::Lon { [w, e] } else { [s, n] }
    } else {
        let lo = numeric(m, axis, if a.is_empty() { "first" } else { a }, base)?;
        let hi = numeric(m, axis, if b.is_empty() { "last" } else { b }, base)?;
        if (a.is_empty() || b.is_empty()) && lo == hi {
            cells(m, axis)[locate(m, axis, if a.is_empty() { b } else { a }, base)?]
        } else {
            [lo, hi]
        }
    };
    horizontal_range(view, m, axis, pair)
}

fn axis_range(view: &mut View, m: &Meta, axis: Axis, a: &str, b: &str, base: usize) -> Result<()> {
    ensure!(view.varies(axis), "{} は表示軸ではありません", axis.name());
    let n = length(m, axis);
    ensure!(n > 0, "{} 軸がありません", axis.name());
    let [first, last] = if axis == Axis::Time {
        time_range(m, a, b, base, view.t)?
    } else {
        let i = if a.is_empty() {
            0
        } else {
            locate(m, axis, a, base)?
        };
        let j = if b.is_empty() {
            n - 1
        } else {
            locate(m, axis, b, base)?
        };
        [i.min(j), i.max(j)]
    };
    let coordinate = |i: usize| {
        if axis == Axis::Time {
            m.times[i].seconds(m.calendar) as f64
        } else {
            m.levels[i]
        }
    };
    let limits = if first == 0 && last == n - 1 {
        None
    } else if first == last {
        let [lo, hi] = cells(m, axis)[first];
        Some([lo.min(hi), lo.max(hi)])
    } else {
        let (lo, hi) = (coordinate(first), coordinate(last));
        Some([lo.min(hi), lo.max(hi)])
    };
    view.zoom[axis as usize] = limits;
    clear_reference(view);
    let at = if axis == Axis::Time {
        &mut view.t
    } else {
        &mut view.z
    };
    *at = (*at).clamp(first, last);
    Ok(())
}

pub fn apply(view: &mut View, m: &Meta, line: &str, base: usize) -> Result<()> {
    let line = line.trim();
    let (cmd, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let args = args.trim();
    match cmd {
        "lon" | "lat" => {
            let axis = if cmd == "lon" { Axis::Lon } else { Axis::Lat };
            horizontal_axis(view, m, axis, args, base)?;
        }
        "time" | "lev" | "plev" => {
            let axis = if cmd == "time" { Axis::Time } else { Axis::Z };
            if let Some((a, b)) = endpoints(axis, args)? {
                return axis_range(view, m, axis, a, b, base);
            }
            ensure!(
                !matches!(view.pick(axis), Pick::Mean(..)),
                "{} は区間平均中です。「断面」で区間を変更するか単一値に切り替えてください",
                axis.name()
            );
            ensure!(
                !args.is_empty(),
                "値または番号が必要です。例　{}",
                if cmd == "time" {
                    format!("time #{base}")
                } else {
                    "lev 850".into()
                }
            );
            let i = if axis == Axis::Time {
                time_at(m, args, base, view.t)?
            } else {
                locate(m, axis, args, base)?
            };
            at(view, m, axis, i)?;
        }
        "world" => {
            ensure!(args.is_empty(), "world は引数なしで実行してください");
            clear_reference(view);
            view.region = WORLD;
            view.zoom = [None; 4];
            view.center = None;
            view.range_region = None;
        }
        _ => bail!("この操作は使えません。空欄で Enter を押すと操作一覧、help で使い方を開きます"),
    }
    Ok(())
}

/// 横・縦以外の軸を値または範囲で固定。全項目を確認した後でのみ元の図に反映。
pub fn section(
    view: &mut View,
    m: &Meta,
    axes: [Axis; 2],
    fixed: &[(&str, &str)],
    base: usize,
) -> Result<()> {
    ensure!(axes[0] != axes[1], "異なる2軸を指定してください");
    let mut next = view.clone();
    // 時系列の折れ線は、新しく開く断面の等値線指定ではない。
    if next.series && next.mode == crate::view::Mode::Lines {
        next.mode = crate::view::Mode::Fill;
    }
    next.series = false;
    next.axes = axes;
    next.ref_axis = None;
    for axis in axes {
        ensure!(length(m, axis) > 0, "{} 軸がありません", axis.name());
        next.picks[axis as usize] = None;
    }
    let mut specified = [false; 4];
    for &(name, arg) in fixed {
        let axis = match name.trim() {
            "lon" => Axis::Lon,
            "lat" => Axis::Lat,
            "time" => Axis::Time,
            "lev" | "plev" | "z" => Axis::Z,
            _ => bail!("不明な軸です。{name}"),
        };
        ensure!(
            !axes.contains(&axis) && !specified[axis as usize],
            "{} を重複して指定しています",
            axis.name()
        );
        specified[axis as usize] = true;
        let pick = if axis == Axis::Time {
            if let Some((a, b)) = endpoints(axis, arg)? {
                let [i, j] = time_range(m, a, b, base, view.t)?;
                Pick::Mean(i, j)
            } else {
                Pick::Point(time_at(m, arg.trim(), base, view.t)?)
            }
        } else {
            fixed_pick(m, axis, arg.trim(), base)?
        };
        if axis == Axis::Time {
            next.t = pick.first()
        }
        if axis == Axis::Z {
            next.z = pick.first()
        }
        next.picks[axis as usize] = match (axis, pick) {
            (Axis::Time | Axis::Z, Pick::Point(_)) => None,
            _ => Some(pick),
        };
    }
    for axis in [Axis::Lon, Axis::Lat] {
        ensure!(
            axes.contains(&axis) || next.picks[axis as usize].is_some(),
            "{} の固定値または平均範囲を指定してください",
            axis.name()
        );
    }
    *view = next;
    Ok(())
}

fn duration_end(m: &Meta, start: usize, text: &str) -> Result<usize> {
    let text = text.trim().to_ascii_lowercase();
    let (number, unit) = text.split_at(
        text.find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(text.len()),
    );
    let seconds = match unit.trim() {
        "" | "frame" | "frames" | "コマ" => {
            let count = number
                .parse::<usize>()
                .context("コマ数には整数を指定してください")?;
            ensure!(
                count > 0 && count <= m.nt() - start,
                "開始位置から指定できるのは1〜{}コマです",
                m.nt() - start
            );
            return Ok(start + count - 1);
        }
        "d" | "day" | "days" | "日" => 86400.,
        "h" | "hr" | "hours" | "時間" => 3600.,
        "m" | "min" | "分" => 60.,
        "s" | "sec" | "秒" => 1.,
        _ => bail!("再生の長さは +4（4コマ）、+1d、+6h、+30min のように指定してください"),
    };
    let elapsed = number.parse::<f64>().context("再生の長さが不正です")? * seconds;
    ensure!(
        elapsed > 0. && elapsed.is_finite(),
        "再生の長さを正の値にしてください"
    );
    let origin = m.times[start].seconds(m.calendar);
    // 時間長で指定した終端は含まない。時刻が抜けていても補間しない。
    Ok(m.times
        .partition_point(|t| ((t.seconds(m.calendar) - origin) as f64) < elapsed)
        - 1)
}

/// 両端は含める。+N は開始を含むコマ数、+Nd / +Nh / +Nmin は経過時間。
pub fn playback(
    m: &Meta,
    start: &str,
    end_or_length: &str,
    speed: &str,
    base: usize,
) -> Result<Playback> {
    playback_at(m, start, end_or_length, speed, base, 0)
}

pub(crate) fn playback_at(
    m: &Meta,
    start: &str,
    end_or_length: &str,
    speed: &str,
    base: usize,
    current: usize,
) -> Result<Playback> {
    ensure!(m.times.len() >= 2, "再生には少なくとも2時刻が必要です");
    let start = if start.trim().is_empty() {
        0
    } else {
        time_at(m, start, base, current)?
    };
    let end = match end_or_length.trim() {
        "" => m.nt() - 1,
        s if s.starts_with('+') => duration_end(m, start, &s[1..])?,
        s => match abbreviated_time(m, s, true)? {
            Some(index) => index,
            None => time_at(m, s, base, start)?,
        },
    };
    ensure!(start <= end, "終了時刻は開始時刻以降を指定してください");
    let speed = speed.trim().to_ascii_lowercase();
    let fps = if speed.is_empty() || speed == "auto" || speed == "自動" {
        Playback::speed(end - start + 1)
    } else {
        let (text, seconds) = if let Some(s) = speed.strip_suffix("fps") {
            (s, false)
        } else if let Some(s) = speed.strip_suffix('s').or_else(|| speed.strip_suffix('秒')) {
            (s, true)
        } else {
            (speed.as_str(), false)
        };
        let value = text
            .trim()
            .parse::<f64>()
            .context("再生速度は 5 fps または 0.2 s のように指定してください")?;
        if seconds { value.recip() } else { value }
    };
    ensure!(
        Playback::valid_speed(fps),
        "再生速度を正の有限な値で指定してください"
    );
    Ok(Playback { start, end, fps })
}
