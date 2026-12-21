//! 位置は格子の添字で表す。非等間隔の軸や図法への変換は描画側で行う。
//! 画面の補間とベクターの境界は同じ三角形と同じ中心値を使う。
#[cfg(test)]
mod tests;

/// 自動の階級範囲外にある値。通常の階級は 0 以上、境界数−1 未満。
pub const UNDER: usize = usize::MAX - 1;
pub const OVER: usize = usize::MAX;

#[inline]
fn angle(v: f64) -> f64 {
    if (0.0..360.0).contains(&v) {
        return v;
    }
    let x = v.rem_euclid(360.);
    if x == 360. { 0. } else { x }
}

/// 頂点は左下、右下、右上、左上の順。欠測が1つなら残り3点だけを使う。
struct Cell {
    v: [f64; 4],
    missing: Option<usize>,
}

impl Cell {
    #[inline]
    fn new(input: [f32; 4], cyclic: bool) -> Option<Self> {
        let mut v = input.map(f64::from);
        let mut missing = None;
        for (i, x) in v.iter().enumerate() {
            if !x.is_finite() && missing.replace(i).is_some() {
                return None;
            }
        }
        if cyclic {
            let start = missing.map_or(0, |i| (i + 1) % 4);
            let n = 4 - usize::from(missing.is_some());
            let mut shift = 0.;
            let mut prev = angle(v[start]);
            for i in 1..=n {
                let j = if i == n { start } else { (start + i) % 4 };
                let a = angle(v[j]);
                if a - prev > 180. {
                    shift -= 360.
                }
                if a - prev < -180. {
                    shift += 360.
                }
                v[j] = a + shift;
                prev = a;
            }
            // 一周で角度が戻らない特異点を横断する補間はしない。
            if shift != 0. {
                return None;
            }
        }
        Some(Self { v, missing })
    }

    #[inline]
    fn center(&self) -> f64 {
        let [a, b, c, d] = self.v;
        ((a + c) + (b + d)) * 0.25
    }

    #[inline]
    fn value(&self, x: f64, y: f64) -> f64 {
        let [a, b, c, d] = self.v;
        if let Some(i) = self.missing {
            let ox = (i + 2) % 4;
            let dx = if ox == 1 || ox == 2 { 1. - x } else { x };
            let dy = if ox >= 2 { 1. - y } else { y };
            if dx + dy > 1. {
                return f64::NAN;
            }
            let p = self.v[ox];
            return p + dx * (self.v[ox ^ 1] - p) + dy * (self.v[ox ^ 3] - p);
        }
        let m = self.center();
        // 対角線で4分割した各三角形の重心座標。
        if x >= y {
            if x + y <= 1. {
                a + (x - y) * (b - a) + 2. * y * (m - a)
            } else {
                b + (x + y - 1.) * (c - b) + 2. * (1. - x) * (m - b)
            }
        } else if x + y >= 1. {
            c + (y - x) * (d - c) + 2. * (1. - y) * (m - c)
        } else {
            d + (1. - x - y) * (a - d) + 2. * x * (m - d)
        }
    }
}

/// `v=[00,10,11,01]`、`x,y` はセル内の位置（0〜1）。風向は度で最短方向に補間。
#[inline]
pub fn interpolate(v: [f32; 4], x: f64, y: f64, cyclic: bool) -> f64 {
    let Some(cell) = Cell::new(v, cyclic) else {
        return f64::NAN;
    };
    let z = cell.value(x, y);
    if cyclic { angle(z) } else { z }
}

/// 値の範囲を判定済みの非循環セル。各画素で4隅の欠測を調べ直さない。
#[inline]
pub(crate) fn finite_interpolator(v: [f32; 4]) -> impl Fn(f64, f64) -> f64 {
    debug_assert!(v.iter().all(|x| x.is_finite()));
    let cell = Cell {
        v: v.map(f64::from),
        missing: None,
    };
    move |x, y| cell.value(x, y)
}

mod mesh;
mod paths;
mod stitch;
pub(crate) use mesh::mesh;
pub(crate) use paths::band_strips;
pub use paths::{bands, isolines};
