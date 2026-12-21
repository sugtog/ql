//! 球面上の水平微分。入力は経度・緯度が昇順の水平面。風の成分は東向き・北向きの順。
use super::{Analysis, RADIUS};
use crate::{
    model::{Meta, Plane},
    view::Axis,
};
use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;

/// i を通る二次補間の微分を、隣接点と i の差の線形結合で表す。
/// こうすると不等間隔でも定数場の微分は厳密に 0 で、中心が欠測なら結果も欠測になる。
pub(super) struct Difference {
    pub(super) a: usize,
    pub(super) b: usize,
    wa: f64,
    wb: f64,
}

impl Difference {
    fn new(degrees: &[f64], i: usize, cyclic: bool) -> Self {
        Self::along(degrees.len(), i, cyclic, |j| degrees[j].to_radians())
    }

    pub(super) fn along(n: usize, i: usize, cyclic: bool, x: impl Fn(usize) -> f64) -> Self {
        if n == 2 {
            // 2点だけの非周期軸は両端で同じ一次差分。
            let a = 1 - i;
            let wa = 1. / (x(a) - x(i));
            return Self {
                a,
                b: i,
                wa,
                wb: 0.,
            };
        }
        let (a, b) = if cyclic {
            ((i + n - 1) % n, (i + 1) % n)
        } else if i == 0 {
            (1, 2)
        } else if i == n - 1 {
            (i - 2, i - 1)
        } else {
            (i - 1, i + 1)
        };
        let mut ha = x(a) - x(i);
        let mut hb = x(b) - x(i);
        if cyclic && i == 0 {
            ha -= std::f64::consts::TAU;
        }
        if cyclic && i == n - 1 {
            hb += std::f64::consts::TAU;
        }
        let wa = hb / (ha * (hb - ha));
        let wb = -ha / (hb * (hb - ha));
        Self { a, b, wa, wb }
    }

    pub(super) fn apply(&self, center: f32, at: impl Fn(usize) -> f32) -> f64 {
        self.difference(center, at(self.a), at(self.b))
    }

    pub(super) fn difference(&self, center: f32, a: f32, b: f32) -> f64 {
        let v = f64::from(center);
        self.wa * (f64::from(a) - v) + self.wb * (f64::from(b) - v)
    }
}

pub(super) fn horizontal(
    op: Analysis,
    m: &Meta,
    first: &[f32],
    second: Option<&[f32]>,
) -> Result<Plane> {
    use Analysis::{Convergence, Curl, Divergence, GradMag, Gradient};
    let (nx, ny) = (m.nx(), m.ny());
    let u = first;
    let v = match op {
        Convergence(_) | Divergence(_) | Curl(_) => second.context("南北風が必要です")?,
        Gradient(Axis::Lon | Axis::Lat) | GradMag => first,
        _ => bail!("水平方向の微分を指定してください"),
    };
    ensure!(
        nx > 0 && ny > 0 && u.len() == nx * ny && v.len() == u.len(),
        "水平面の格子が一致しません"
    );
    let lon = if matches!(op, Gradient(Axis::Lat)) {
        Vec::new()
    } else {
        ensure!(nx >= 2, "経度方向の微分には2点以上必要です");
        ensure!(!m.cyclic || nx >= 3, "周期経度の微分には3点以上必要です");
        (0..nx)
            .map(|i| Difference::new(&m.lon, i, m.cyclic))
            .collect()
    };
    let use_lat = !matches!(op, Gradient(Axis::Lon));
    ensure!(!use_lat || ny >= 2, "緯度方向の微分には2点以上必要です");

    let mut out = vec![0.; u.len()];
    let differentiate_row = |(j, row): (usize, &mut [f32])| {
        // 極では局所的な東・北の向きが一意に定まらない。
        if m.lat[j].abs() >= 90. {
            row.fill(f32::NAN);
            return;
        }
        let (sin, cos) = m.lat[j].to_radians().sin_cos();
        let east = 1. / (RADIUS * cos);
        let curvature = sin * east;
        let lat = use_lat.then(|| Difference::new(&m.lat, j, false));
        for (i, dst) in row.iter_mut().enumerate() {
            let k = j * nx + i;
            let dx = |f: &[f32]| lon[i].apply(f[k], |x| f[j * nx + x]) * east;
            let dy = |f: &[f32]| lat.as_ref().unwrap().apply(f[k], |y| f[y * nx + i]) / RADIUS;
            // 緯線の長さの変化に伴う項は発散で −v tanφ/R、鉛直渦度で +u tanφ/R。
            let value = match op {
                Gradient(Axis::Lon) => dx(u),
                Gradient(Axis::Lat) => dy(u),
                GradMag => dx(u).hypot(dy(u)),
                Divergence(_) | Convergence(_) => {
                    let div = dx(u) + dy(v) - f64::from(v[k]) * curvature;
                    if matches!(op, Convergence(_)) {
                        -div
                    } else {
                        div
                    }
                }
                Curl(_) => dx(v) - dy(u) + f64::from(u[k]) * curvature,
                _ => unreachable!(),
            } as f32;
            *dst = if value.is_finite() { value } else { f32::NAN };
        }
    };
    // 各行の参照先は入力のまま。領域を分けても隣接緯度を片側差分にしない。
    if u.len() >= 512 * 1024
        && let threads @ 2.. = crate::runtime::bulk_threads()
    {
        out.par_chunks_exact_mut(nx)
            .enumerate()
            .with_min_len((ny / threads).max(1))
            .for_each(differentiate_row);
    } else {
        out.chunks_exact_mut(nx)
            .enumerate()
            .for_each(differentiate_row);
    }
    Ok(out.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use Analysis::{Convergence, Curl, Divergence, GradMag, Gradient};

    #[test]
    fn nonuniform_grid_uses_metres_and_one_sided_edges() -> Result<()> {
        let m = Meta {
            lon: vec![350., 355., 363., 376.],
            lat: vec![-60., -12., 10., 30.],
            ..Meta::default()
        };
        let field: Vec<_> = m
            .lat
            .iter()
            .flat_map(|y| {
                m.lon
                    .iter()
                    .map(move |x| ((x - 360.).powi(2) + y.powi(2)) as f32)
            })
            .collect();
        let x = horizontal(Gradient(Axis::Lon), &m, &field, None)?;
        let y = horizontal(Gradient(Axis::Lat), &m, &field, None)?;
        let mag = horizontal(GradMag, &m, &field, None)?;
        for (i, value) in mag.iter().enumerate() {
            let lat = m.lat[i / m.nx()];
            let dx =
                (2. * (m.lon[i % m.nx()] - 360.)).to_degrees() / (RADIUS * lat.to_radians().cos());
            let dy = (2. * lat).to_degrees() / RADIUS;
            assert_eq!(x[i], dx as f32);
            assert_eq!(y[i], dy as f32);
            assert_eq!(*value, dx.hypot(dy) as f32);
        }
        Ok(())
    }

    #[test]
    fn wind_derivatives_include_the_spherical_metric() -> Result<()> {
        let m = Meta {
            lon: vec![0., 1., 2.],
            lat: vec![59., 60., 61.],
            ..Meta::default()
        };
        // 中心は北緯60°。u=10+2λ+3(φ−60)、v=4−λ+5(φ−60)（角度は度）。
        let u = [7., 9., 11., 10., 12., 14., 13., 15., 17.];
        let v = [-1., -2., -3., 4., 3., 2., 9., 8., 7.];
        let run = |op| horizontal(op, &m, &u, Some(&v)).map(|p| p[4]);
        let div = (9_f64.to_degrees() - 3. * 3_f64.sqrt()) / RADIUS;
        let curl = (-5_f64.to_degrees() + 12. * 3_f64.sqrt()) / RADIUS;
        assert_eq!(run(Divergence(1))?, div as f32);
        assert_eq!(run(Convergence(1))?, -div as f32);
        assert_eq!(run(Curl(1))?, curl as f32);
        Ok(())
    }

    #[test]
    fn cyclic_longitude_preserves_missing_centres_and_excludes_poles() -> Result<()> {
        let m = Meta {
            lon: vec![0., 90., 180., 270.],
            lat: vec![-90., 0., 90.],
            cyclic: true,
            ..Meta::default()
        };
        let mut field = [0., 1., 0., -1.].repeat(3);
        let dx = horizontal(Gradient(Axis::Lon), &m, &field, None)?;
        assert!(dx[..4].iter().chain(&dx[8..]).all(|x| x.is_nan()));
        let slope = (1. / (RADIUS * 90_f64.to_radians())) as f32;
        assert_eq!(&dx[4..8], &[slope, 0., -slope, 0.]);
        field[7] = f32::NAN;
        let dx = horizontal(Gradient(Axis::Lon), &m, &field, None)?;
        assert!(dx[4].is_nan() && dx[6].is_nan() && dx[7].is_nan());
        assert_eq!(dx[5], 0.);
        Ok(())
    }
}
