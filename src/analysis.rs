//! 表示する変数に適用する解析。入力の格子や変数定義は変更しない。
mod horizontal;
pub(crate) mod integral;
use crate::{
    catalog, commands,
    model::{Meta, Plane},
    view::{Axis, Layer, Mode, Pick, View},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

const RADIUS: f64 = 6_371_000.;
const GRAVITY: f64 = 9.80665;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Analysis {
    #[default]
    None,
    Mean(Axis),
    /// 両端は元の座標系（気圧は hPa、時刻は各暦で1970年からの秒数）。
    Integral {
        axis: Axis,
        bounds: [f64; 2],
    },
    Gradient(Axis),
    GradMag,
    /// 主変数は東向き、引数は北向きの成分の変数番号。
    Convergence(usize),
    Divergence(usize),
    Curl(usize),
}
impl Analysis {
    pub fn derived(self) -> bool {
        !matches!(self, Self::None | Self::Mean(_))
    }
    pub fn axis(self) -> Option<Axis> {
        match self {
            Self::Mean(a) | Self::Integral { axis: a, .. } => Some(a),
            _ => None,
        }
    }
    pub fn partner(self) -> Option<usize> {
        match self {
            Self::Convergence(i) | Self::Divergence(i) | Self::Curl(i) => Some(i),
            _ => None,
        }
    }
    pub fn integrates(self, axis: Axis) -> bool {
        matches!(self,Self::Integral{axis:a,..} if a==axis)
    }
}

fn axis(key: &str) -> Result<Axis> {
    match key {
        "lon" | "x" => Ok(Axis::Lon),
        "lat" | "y" => Ok(Axis::Lat),
        "lev" | "plev" | "z" => Ok(Axis::Z),
        "time" | "t" => Ok(Axis::Time),
        _ => bail!("軸は lon、lat、lev、time から選んでください"),
    }
}
fn size(m: &Meta, a: Axis) -> usize {
    match a {
        Axis::Lon => m.nx(),
        Axis::Lat => m.ny(),
        Axis::Z => m.levels.len(),
        Axis::Time => m.times.len(),
    }
}

fn reset_quantity(v: &mut View, op: Analysis) {
    if op.derived() || v.analysis.derived() {
        v.transform = Default::default();
        v.palette = None;
        if op.derived() {
            v.wind = None;
            v.overlay = None;
            if v.mode == Mode::Wind {
                v.mode = if v.series { Mode::Lines } else { Mode::Fill };
            }
        }
    }
    v.analysis = op;
    v.levels = None;
    v.range_at = Some(v.t);
    v.restored_scale = None;
    v.exact_range = false;
    v.all_levels = false;
    v.ref_axis = None;
}

fn clear_range(v: &mut View) {
    if let Some(a) = v.analysis.axis() {
        v.picks[a as usize] = match a {
            Axis::Lon | Axis::Lat => Some(Pick::Point(v.pick(a).first())),
            Axis::Z | Axis::Time => None,
        };
    }
}

pub fn apply_pair(
    v: &mut View,
    fields: &[Meta],
    command: &str,
    u: usize,
    north: usize,
) -> Result<()> {
    let east = fields.get(u).context("東西風が見つかりません")?;
    let other = fields.get(north).context("南北風が見つかりません")?;
    ensure!(
        catalog::wind_pair(east, other),
        "対応する東西風と南北風を選んでください"
    );
    ensure!(
        v.var == u || catalog::compatible(&fields[v.var], east),
        "現在の図と風の格子・軸が一致しません"
    );
    let op = match command {
        "convergence" => Analysis::Convergence(north),
        "divergence" => Analysis::Divergence(north),
        "curl" => Analysis::Curl(north),
        _ => bail!("風の演算を選んでください"),
    };
    if matches!(v.analysis, Analysis::Integral { .. }) {
        clear_range(v);
    }
    v.var = u;
    if !v.shared.is_empty() {
        for id in [u, north] {
            if !v.shared.contains(&id) {
                v.shared.push(id);
            }
        }
    }
    reset_quantity(v, op);
    Ok(())
}

fn pair_id(fields: &[Meta], name: &str) -> Result<usize> {
    let mut choices = fields.iter().enumerate().filter(|(_, m)| m.name == name);
    let (id, _) = choices
        .next()
        .with_context(|| format!("変数が見つかりません。{name}"))?;
    ensure!(
        choices.next().is_none(),
        "同名の変数が複数あります。一覧から選んでください"
    );
    Ok(id)
}

fn limits(m: &Meta, a: Axis, args: &str, base: usize, current: usize) -> Result<[f64; 2]> {
    let (x, y) =
        commands::endpoints(a, args)?.context("積分範囲を 開始..終了 で指定してください")?;
    let n = size(m, a);
    ensure!(n > 0, "{} 軸がありません", a.name());
    if a == Axis::Lon && m.cyclic && x.is_empty() && y.is_empty() {
        return Ok([0., 360.]);
    }
    let time;
    let cells: &[[f64; 2]] = match a {
        Axis::Time => {
            time = integral::time_cells(m)?;
            &time
        }
        Axis::Z => &m.bounds_z,
        Axis::Lat => &m.bounds_lat,
        Axis::Lon => &m.bounds_lon,
    };
    let sample = |s: &str, default: usize, end: bool| -> Result<Option<usize>> {
        if s.is_empty() {
            Ok(Some(default))
        } else if s.starts_with('#') {
            commands::locate(m, a, s, base).map(Some)
        } else if a == Axis::Time
            && let Some(i) = commands::abbreviated_time(m, s, end)?
        {
            Ok(Some(i))
        } else {
            Ok(commands::named_index(m, a, s))
        }
    };
    let (first, last) = (sample(x, 0, false)?, sample(y, n - 1, true)?);
    // セル番号どうしの指定では、両端の標本も区間全体を含める。
    if let (Some(i), Some(j)) = (first, last)
        && !cells.is_empty()
    {
        let [l, r] = cells[i];
        let [p, q] = cells[j];
        if a == Axis::Lon {
            return Ok([l.min(r), p.max(q)]);
        }
        return Ok([l.min(r).min(p).min(q), l.max(r).max(p).max(q)]);
    }
    let parse = |s: &str, index: Option<usize>, start: bool| -> Result<f64> {
        if let Some(i) = index {
            // 年・年月の末尾は最終セルまで。完全な日時の指定は物理時刻を優先する。
            if !cells.is_empty()
                && (s.is_empty()
                    || a == Axis::Time && commands::abbreviated_time(m, s, !start)?.is_some())
            {
                let [l, r] = cells[i];
                return Ok(if start == (a == Axis::Z && m.z_down) {
                    l.max(r)
                } else {
                    l.min(r)
                });
            }
            return Ok(match a {
                Axis::Time => m.times[i].seconds(m.calendar) as f64,
                Axis::Z => m.levels[i],
                Axis::Lon => m.lon[i],
                Axis::Lat => m.lat[i],
            });
        }
        if a != Axis::Time {
            return commands::numeric(m, a, s, base);
        }
        // 積分端点は格子時刻の間でもよい。
        let t = commands::clock_time(m, s, current)?;
        Ok(t.seconds(m.calendar) as f64)
    };
    Ok([parse(x, first, true)?, parse(y, last, false)?])
}

// 集約する軸が図に出ている場合は、残った軸と鉛直または時間軸で断面を作る。
fn collapse(v: &mut View, m: &Meta, a: Axis, pick: Pick) -> Result<()> {
    use Axis::*;
    if v.varies(a) {
        ensure!(!v.series, "時系列の時間軸は固定できません");
        let remaining = if v.axes[0] == a { v.axes[1] } else { v.axes[0] };
        let other = [Z, Time, Lat, Lon]
            .into_iter()
            .find(|&b| !v.axes.contains(&b) && size(m, b) > 1)
            .context("集計後の図にはほかに2つの軸が必要です")?;
        v.axes = match (remaining, other) {
            (Z, b) | (Time, b @ Lon) | (Lat, b @ Lon) => [b, remaining],
            (Lat, Time) => [Time, Lat],
            _ => [remaining, other],
        };
        v.picks[other as usize] = None;
        if v.axes.contains(&Lon) && v.axes.contains(&Lat) {
            v.axes = [Lon, Lat];
        }
    }
    v.picks[a as usize] = Some(pick);
    v.zoom[a as usize] = None;
    match a {
        Time => v.t = pick.first(),
        Z => v.z = pick.first(),
        _ => {}
    }
    Ok(())
}

pub fn apply(v: &mut View, fields: &[Meta], line: &str, base: usize) -> Result<()> {
    let (cmd, args) = line
        .trim()
        .split_once(char::is_whitespace)
        .context("解析方法を指定してください")?;
    let args = args.trim();
    let m = fields.get(v.var).context("変数が選択されていません")?;
    let mut next = v.clone();
    if matches!(cmd, "integral" | "gradient") {
        ensure!(
            crate::color::classify(m) != crate::color::Kind::Direction,
            "風向の積分・微分には風の成分を選んでください"
        );
    }
    let op = match cmd {
        "analysis" if args == "off" => {
            if v.analysis == Analysis::None {
                return Ok(());
            }
            clear_range(&mut next);
            Analysis::None
        }
        "gradient" => {
            if matches!(v.analysis, Analysis::Integral { .. }) {
                clear_range(&mut next);
            }
            if args == "mag" {
                ensure!(
                    m.nx() > 1 && m.ny() > 1,
                    "水平勾配には経度・緯度とも2点以上必要です"
                );
                Analysis::GradMag
            } else {
                let a = axis(args)?;
                ensure!(size(m, a) >= 2, "微分する軸には2点以上必要です");
                if a == Axis::Z {
                    vertical_scale(m)?;
                }
                Analysis::Gradient(a)
            }
        }
        "mean" | "integral" => {
            let (key, range) = args
                .split_once(char::is_whitespace)
                .context("軸と範囲を指定してください")?;
            let a = axis(key)?;
            let range = range.trim();
            if matches!(v.analysis, Analysis::Integral { .. }) && !v.analysis.integrates(a) {
                clear_range(&mut next);
            }
            if cmd == "mean" {
                let pick = if a == Axis::Time {
                    let (x, y) = commands::endpoints(a, range)?
                        .context("平均範囲の両端を指定してください")?;
                    let [i, j] = commands::time_range(m, x, y, base, v.t)?;
                    Pick::Mean(i, j)
                } else {
                    commands::fixed_pick(m, a, range, base)?
                };
                ensure!(
                    matches!(pick, Pick::Mean(..)),
                    "平均範囲の両端を指定してください"
                );
                collapse(&mut next, m, a, pick)?;
                Analysis::Mean(a)
            } else {
                let bounds = limits(m, a, range, base, v.t)?;
                let indices = integral::weights(m, a, bounds)?;
                let pick = Pick::Mean(indices[0].0, indices.last().unwrap().0);
                collapse(&mut next, m, a, pick)?;
                Analysis::Integral { axis: a, bounds }
            }
        }
        "convergence" | "divergence" | "curl" => {
            let names: Vec<_> = args.split_whitespace().collect();
            let [u, w] = names[..] else {
                bail!("東西風と南北風の変数名を指定してください")
            };
            return apply_pair(v, fields, cmd, pair_id(fields, u)?, pair_id(fields, w)?);
        }
        _ => bail!("解析方法を確認してください"),
    };
    reset_quantity(&mut next, op);
    *v = next;
    Ok(())
}

fn vertical_scale(m: &Meta) -> Result<f64> {
    match m.z_unit.to_ascii_lowercase().as_str() {
        "hpa" => Ok(100.),
        "pa" | "m" | "meter" | "meters" | "metre" | "metres" => Ok(1.),
        "km" | "kilometer" | "kilometers" | "kilometre" | "kilometres" => Ok(1000.),
        _ => bail!("鉛直勾配には気圧または長さの単位が必要です"),
    }
}

// 微分には切り出す前の隣接点を使う。向きは座標の増加方向（気圧は下向き）。
pub(crate) fn differentiate(
    v: &View,
    fields: &[Meta],
    t: usize,
    z: usize,
    read: &mut dyn FnMut(usize, usize) -> Result<Vec<Layer>>,
) -> Result<Vec<Layer>> {
    let m = &fields[v.var];
    let mut planes = read(t, z)?.into_iter();
    let mut f = planes.next().context("変数が見つかりません")?;
    f.values = if let Analysis::Gradient(a @ (Axis::Time | Axis::Z)) = v.analysis {
        let n = size(m, a);
        ensure!(n >= 2, "微分する軸には2点以上必要です");
        let i = if a == Axis::Time { t } else { z };
        let scale = if a == Axis::Z { vertical_scale(m)? } else { 1. };
        let d = horizontal::Difference::along(n, i, false, |j| {
            if a == Axis::Time {
                m.times[j].seconds(m.calendar) as f64
            } else {
                m.levels[j] * scale
            }
        });
        let mut neighbor = |j| -> Result<Plane> {
            if i == j {
                return Ok(f.values.clone());
            }
            let values = if a == Axis::Time {
                read(j, z)?
            } else {
                read(t, j)?
            };
            Ok(values
                .into_iter()
                .next()
                .context("変数が見つかりません")?
                .values)
        };
        let x = neighbor(d.a)?;
        let y = neighbor(d.b)?;
        let n = f.values.len();
        ensure!(x.len() == n && y.len() == n, "水平面の格子が一致しません");
        // 参照する2面は全格子で同じ。面の選択を格子ごとに繰り返さない。
        f.values
            .iter()
            .zip(&*x)
            .zip(&*y)
            .map(|((&center, &a), &b)| d.difference(center, a, b) as f32)
            .collect::<Vec<_>>()
            .into()
    } else {
        let north = planes.next();
        let mut values = horizontal::horizontal(
            v.analysis,
            m,
            &f.values,
            north.as_ref().map(|l| l.values.as_slice()),
        )?;
        // wind_pair で両成分の単位が一致することを確認済み。定数倍率は微分と交換できる。
        if v.analysis.partner().is_some() {
            let factor = crate::units::velocity_factor(m)?;
            if factor != 1. {
                for x in std::sync::Arc::make_mut(&mut values) {
                    *x = (*x as f64 * factor) as f32;
                }
            }
        }
        values
    };
    // 参照した格子・層の標本数は、中央の1点の年数だけでは表せない。
    f.counts = None;
    Ok(vec![f])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Stamp;

    #[test]
    fn time_windows_distinguish_samples_from_whole_days() -> Result<()> {
        let start = Stamp::default();
        let mut m = Meta {
            long_name: "Daily mean temperature".into(),
            cell_methods: "time: mean".into(),
            times: (0..3)
                .map(|d| start.add_seconds(86400 * d, Default::default()).unwrap())
                .collect::<Vec<_>>()
                .into(),
            ..Default::default()
        };
        let mut v = View::default();
        apply(&mut v, std::slice::from_ref(&m), "integral time #1..#2", 1)?;
        assert_eq!(
            v.analysis,
            Analysis::Integral {
                axis: Axis::Time,
                bounds: [0., 172800.]
            }
        );
        assert_eq!(
            integral::weights(&m, Axis::Time, [0., 172800.])?,
            [(0, 86400.), (1, 86400.)]
        );
        apply(
            &mut v,
            std::slice::from_ref(&m),
            "mean time 1970-01-01 06:00..1970-01-02 18:00",
            1,
        )?;
        assert_eq!(v.pick(Axis::Time), Pick::Mean(1, 1));
        m.long_name.clear();
        assert!(integral::weights(&m, Axis::Time, [0., 86400.]).is_err());
        Ok(())
    }

    #[test]
    fn open_bounds_keep_the_whole_outer_cell_and_explicit_time_limits() -> Result<()> {
        let start = Stamp::default();
        let m = Meta {
            long_name: "Daily mean temperature".into(),
            cell_methods: "time: mean".into(),
            times: (0..3)
                .map(|i| start.add_seconds(i * 86400, Default::default()).unwrap())
                .collect::<Vec<_>>()
                .into(),
            levels: vec![1000., 850., 700.],
            z_down: true,
            z_unit: "hPa".into(),
            lon: vec![0., 90., 180., 270.],
            cyclic: true,
            ..Default::default()
        };
        let mut v = View::default();
        for (range, bounds) in [
            ("all", [0., 259200.]),
            ("earliest~latest", [0., 259200.]),
            ("#-2:", [86400., 259200.]),
            (":#-2", [0., 172800.]),
            ("1970-01-02:", [86400., 259200.]),
            (":1970-01-02 12:00Z", [0., 129600.]),
            ("1970 1970-01", [0., 259200.]),
            ("1970-01-02 12:00Z..1970", [129600., 259200.]),
        ] {
            apply(
                &mut v,
                std::slice::from_ref(&m),
                &format!("integral time {range}"),
                1,
            )?;
            assert_eq!(
                v.analysis,
                Analysis::Integral {
                    axis: Axis::Time,
                    bounds
                },
                "{range}"
            );
        }
        apply(&mut v, std::slice::from_ref(&m), "mean plev bottom:top", 1)?;
        assert_eq!(v.pick(Axis::Z), Pick::Mean(0, 2));
        assert_eq!(limits(&m, Axis::Lon, ":", 1, 0)?, [0., 360.]);
        Ok(())
    }

    #[test]
    fn moving_an_integrated_axis_cannot_change_its_bounds() -> Result<()> {
        let m = Meta {
            levels: vec![1000., 925., 850., 700.],
            z_unit: "hPa".into(),
            ..Default::default()
        };
        let mut v = View::default();
        apply(
            &mut v,
            std::slice::from_ref(&m),
            "integral lev 90000Pa..725hPa",
            1,
        )?;
        let saved = v.clone();
        commands::step(&mut v, &m, Axis::Z, 1)?;
        assert_eq!(v, saved);
        assert_eq!(v.pick(Axis::Z), Pick::Mean(1, 3));
        assert!(apply(&mut v, std::slice::from_ref(&m), "integral lev 900..0", 1).is_err());
        assert_eq!(v, saved);
        Ok(())
    }
}
