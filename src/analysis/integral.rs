//! 積分区間と重なる格子点・層の係数。値が欠測のときは呼び出し側で積分全体を欠測にする。
use super::{GRAVITY, RADIUS};
use crate::{model::Meta, view::Axis};
use anyhow::{Result, bail, ensure};
use std::borrow::Cow;

/// 境界のない既知の日別・月別・年別資料は暦区間で扱う。
/// 単なる標本間隔から平均の開始・終了は推測しない。
pub(crate) fn time_cells(m: &Meta) -> Result<Cow<'_, [[f64; 2]]>> {
    let method = m.time_method().unwrap_or_default();
    if method.eq_ignore_ascii_case("point") {
        return Ok(Cow::Borrowed(&[]));
    }
    if !m.bounds_time.is_empty() {
        return Ok(Cow::Borrowed(&m.bounds_time));
    }
    let name = m.long_name.to_ascii_lowercase();
    let months = if name.starts_with("daily ") {
        0
    } else if name.starts_with("monthly ") {
        1
    } else if name.starts_with("annual ") || name.starts_with("yearly ") {
        12
    } else {
        ensure!(
            !method.eq_ignore_ascii_case("mean"),
            "区間平均値の時間積分には平均期間が必要です"
        );
        return Ok(Cow::Borrowed(&[]));
    };
    let mut cells = Vec::with_capacity(m.times.len());
    for &t in m.times.iter() {
        let start = crate::time::Stamp {
            year: t.year,
            month: if months == 12 { 1 } else { t.month },
            day: if months == 0 { t.day } else { 1 },
            ..Default::default()
        };
        let lo = start.seconds(m.calendar);
        let hi = if months == 0 {
            lo + 86400
        } else {
            start.add_months(months, m.calendar)?.seconds(m.calendar)
        };
        cells.push([lo as f64, hi as f64]);
    }
    Ok(Cow::Owned(cells))
}

/// 気圧積分は上端から下端へ dp/g、高さは dz、水平距離は球面上の弧長。
/// 経度方向に限り、出力行ごとの cos(緯度) を集計時に掛ける。
pub(crate) fn weights(m: &Meta, axis: Axis, [a, b]: [f64; 2]) -> Result<Vec<(usize, f64)>> {
    use Axis::*;
    ensure!(
        a.is_finite() && b.is_finite() && a != b,
        "積分範囲の両端に異なる値を指定してください"
    );
    let factor = match axis {
        Z => match m.z_unit.to_ascii_lowercase().as_str() {
            "hpa" => 100. / GRAVITY,
            "pa" => 1. / GRAVITY,
            "m" | "meter" | "meters" | "metre" | "metres" => 1.,
            "km" | "kilometer" | "kilometers" | "kilometre" | "kilometres" => 1000.,
            _ => bail!("鉛直積分には気圧または長さの単位が必要です"),
        },
        Lon | Lat => RADIUS * 1_f64.to_radians(),
        Time => 1.,
    };
    let method = if axis == Time {
        m.time_method().unwrap_or_default()
    } else {
        ""
    };
    let sum = axis == Time && method.eq_ignore_ascii_case("sum");
    let time;
    let cells: &[[f64; 2]] = match axis {
        Lon => &m.bounds_lon,
        Lat => &m.bounds_lat,
        Z => &m.bounds_z,
        Time => {
            time = time_cells(m)?;
            &time
        }
    };
    ensure!(
        !sum || !cells.is_empty(),
        "積算値の時間積分には時間境界が必要です"
    );
    let n = match axis {
        Lon => m.nx(),
        Lat => m.ny(),
        Time => m.times.len(),
        Z => m.levels.len(),
    };
    ensure!(
        n >= 2 || (n == 1 && cells.len() == 1),
        "積分する軸に十分な格子点がありません"
    );
    ensure!(
        cells.is_empty() || cells.len() == n,
        "積分軸の座標と境界の長さが一致しません"
    );

    // 降順の気圧軸も、添字はそのままで計算用座標だけを昇順にする。
    let direction = if axis == Z && m.levels[0] > m.levels[n - 1] {
        -1.
    } else {
        1.
    };
    let coord = |i: usize| match axis {
        Lon => m.lon[i],
        Lat => m.lat[i],
        Time => m.times[i].seconds(m.calendar) as f64,
        Z => direction * m.levels[i],
    };
    let cyclic = axis == Lon && m.cyclic;
    let (lo, hi) = if axis == Lon {
        ensure!(
            (b - a).abs() <= 360.,
            "経度の積分範囲は1周以内で指定してください"
        );
        let west = cells.first().map_or(m.lon[0], |c| c[0]);
        let x = west + (a - west).rem_euclid(360.);
        let width = (b - a).rem_euclid(360.);
        (x, x + if width == 0. { 360. } else { width })
    } else {
        let (a, b) = (direction * a, direction * b);
        (a.min(b), a.max(b))
    };

    // 大きな時刻軸では積分に使う区間と、端を挟む標本だけを調べる。
    let range = if axis == Time && cells.is_empty() {
        let i = m
            .times
            .partition_point(|t| (t.seconds(m.calendar) as f64) < lo);
        let j = m
            .times
            .partition_point(|t| t.seconds(m.calendar) as f64 <= hi);
        i.saturating_sub(1)..(j + 1).min(n)
    } else {
        0..n
    };
    let mut w = vec![0.; range.len()];
    let mut first = None;
    let mut covered = lo;
    let steps = if cyclic {
        2 * n
    } else {
        range.end - usize::from(cells.is_empty())
    };
    for k in range.start..steps {
        let i = k % n;
        let j = (i + 1) % n;
        let shift = if k >= n { 360. } else { 0. };
        let (left, right) = if cells.is_empty() {
            (coord(i), coord(j) + if j == 0 { 360. } else { 0. })
        } else {
            let [a, b] = cells[i].map(|x| x * direction);
            (a.min(b), a.max(b))
        };
        let (left, right) = (left + shift, right + shift);
        let (start, end) = (left.max(lo), right.min(hi));
        if start >= end {
            continue;
        }
        ensure!(
            (start - covered).abs() <= 1e-8,
            "積分範囲がデータの外にあるか、格子境界に隙間または重複があります"
        );
        covered = end;
        first.get_or_insert(i);
        let width = (end - start) * factor;
        if cells.is_empty() {
            // 線形補間した両端での台形則を、元の2点への係数に戻す。
            let scale = width / (2. * (right - left));
            w[i - range.start] += scale * ((right - start) + (right - end));
            w[j - range.start] += scale * ((start - left) + (end - left));
        } else if sum {
            ensure!(
                start == left && end == right,
                "積算値の時間積分は積算区間の境界を指定してください"
            );
            w[i] += 1.;
        } else {
            w[i] += width;
        }
    }
    let Some(first) = first else {
        bail!("積分範囲がデータの外です")
    };
    ensure!((covered - hi).abs() <= 1e-8, "積分範囲がデータの外です");
    let mut result: Vec<_> = range.zip(w).filter(|&(_, w)| w > 0.).collect();
    if cyclic {
        let at = result.partition_point(|&(i, _)| i < first);
        result.rotate_left(at);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Stamp;
    use Axis::*;

    #[test]
    fn pressure_mass_and_linear_profile_at_interpolated_endpoints() -> Result<()> {
        let mut m = Meta {
            levels: vec![1000., 925., 700., 500.],
            z_unit: "hPa".into(),
            ..Meta::default()
        };
        let w = weights(&m, Z, [950., 600.])?;
        // 一様比湿 10 g/kg と、気圧に比例する比湿を解析積分する。
        let water: f64 = w.iter().map(|&(_, dp)| 0.01 * dp).sum();
        let linear: f64 = w.iter().map(|&(i, dp)| 1e-5 * m.levels[i] * dp).sum();
        assert!((water - 350. / 9.80665).abs() < 1e-10);
        assert!((linear - 775e-5 * 35_000. / 9.80665).abs() < 1e-10);
        assert_eq!(weights(&m, Z, [600., 950.])?, w);
        assert!(weights(&m, Z, [450., 950.]).is_err());
        m.z_unit = "Pa".into();
        m.levels.iter_mut().for_each(|p| *p *= 100.);
        let pa = weights(&m, Z, [60_000., 95_000.])?;
        for ((i, a), (j, b)) in pa.iter().zip(&w) {
            assert_eq!(i, j);
            assert!((a - b).abs() < 1e-10);
        }
        Ok(())
    }

    #[test]
    fn layers_use_only_the_overlap_without_gaps_or_double_counting() -> Result<()> {
        let mut m = Meta {
            levels: vec![0.5, 2., 3.5],
            bounds_z: vec![[0., 1.], [1., 3.], [3., 4.]],
            z_unit: "km".into(),
            ..Meta::default()
        };
        let region = [0.25, 3.25];
        assert_eq!(weights(&m, Z, region)?, [(0, 750.), (1, 2000.), (2, 250.)]);
        for start in [0.75, 1.25] {
            m.bounds_z[1][0] = start;
            assert!(weights(&m, Z, region).is_err());
        }
        Ok(())
    }

    #[test]
    fn zonal_weights_cross_the_seam_and_visit_each_column_once() -> Result<()> {
        let m = Meta {
            lon: vec![0., 90., 180., 270.],
            cyclic: true,
            ..Meta::default()
        };
        let w = weights(&m, Lon, [315., 45.])?;
        assert_eq!(w.iter().map(|p| p.0).collect::<Vec<_>>(), [3, 0, 1]);
        let quarter = RADIUS * std::f64::consts::FRAC_PI_2;
        assert!((w[1].1 - 0.75 * quarter).abs() < 1e-8);
        let whole = weights(&m, Lon, [45., 405.])?;
        assert_eq!(whole.len(), 4);
        assert!(whole.iter().all(|(_, w)| (*w - quarter).abs() < 1e-8));
        Ok(())
    }

    #[test]
    fn accumulated_amounts_are_not_multiplied_by_seconds_again() -> Result<()> {
        let mut m = Meta {
            cell_methods: "time: sum".into(),
            bounds_time: vec![[0., 3600.], [3600., 10800.]],
            ..Meta::default()
        };
        m.times = vec![
            Stamp::default().add_seconds(3600, m.calendar)?,
            Stamp::default().add_seconds(10800, m.calendar)?,
        ]
        .into();
        assert_eq!(weights(&m, Time, [0., 10800.])?, [(0, 1.), (1, 1.)]);
        assert!(weights(&m, Time, [900., 8100.]).is_err());
        m.cell_methods = "time: mean".into();
        assert_eq!(weights(&m, Time, [900., 8100.])?, [(0, 2700.), (1, 4500.)]);
        m.cell_methods = "time: point".into();
        assert_eq!(
            weights(&m, Time, [3600., 10800.])?,
            [(0, 3600.), (1, 3600.)]
        );
        Ok(())
    }
}
