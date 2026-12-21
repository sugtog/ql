//! 球面を半径1とし、図法ごとの座標は東・北が正。画面座標への変換は Map 側で行う。
//! 数値照合の基準は PROJ の各球面図法 (+R=1)。
use super::{Point, Projection, Projection::*};
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI, SQRT_2};

#[derive(Clone, Debug)]
pub(super) struct Transform {
    kind: Projection,
    origin: f64,
    sin0: f64,
    cos0: f64,
    n: f64,
    factor: f64,
    rho0: f64,
}

const TOL: f64 = 1e-10;
fn tan_lat(phi: f64) -> f64 {
    // 浮動小数点の tan(π/2) は有限値。低緯度の標準緯線でも北極の半径を0にする。
    if phi == FRAC_PI_2 {
        f64::INFINITY
    } else {
        (FRAC_PI_4 + phi * 0.5).tan()
    }
}

impl Transform {
    pub fn new(kind: Projection, center: Point, parallels: Point) -> Self {
        let (sin0, cos0) = center[1].to_radians().sin_cos();
        let mut out = Self {
            kind,
            origin: center[0],
            sin0,
            cos0,
            n: 0.,
            factor: 0.,
            rho0: 0.,
        };
        if kind == LambertConformal {
            let [a, b] = parallels.map(f64::to_radians);
            let n = if (a - b).abs() < 1e-10 {
                a.sin()
            } else {
                (a.cos() / b.cos()).ln() / (tan_lat(b) / tan_lat(a)).ln()
            };
            out.n = n;
            out.factor = a.cos() * tan_lat(a).powf(n) / n;
            out.rho0 = out.factor / tan_lat(center[1].to_radians()).powf(n);
        }
        out
    }

    // 正射・ランベルト正積方位に共通の、中心に対する東、北、手前方向成分。
    fn tangent(&self, lon: f64, lat: f64) -> [f64; 3] {
        let (sl, cl) = (lon - self.origin).to_radians().sin_cos();
        let (sp, cp) = lat.to_radians().sin_cos();
        [
            cp * sl,
            self.cos0 * sp - self.sin0 * cp * cl,
            self.sin0 * sp + self.cos0 * cp * cl,
        ]
    }

    pub fn forward(&self, [lon, lat]: Point) -> Option<Point> {
        let dl = (lon - self.origin).to_radians();
        let phi = lat.to_radians();
        let xy = match self.kind {
            PlateCarree => [dl, phi],
            Mollweide => {
                let theta = moll_angle(phi);
                [2. * SQRT_2 / PI * dl * theta.cos(), SQRT_2 * theta.sin()]
            }
            Robinson => {
                let [x, y, _] = robin(lat.abs());
                [dl * x, y.copysign(lat)]
            }
            EqualEarth => {
                let theta = (EQ_M * phi.sin()).asin();
                let [y, dy] = equal_earth(theta);
                [dl * theta.cos() / (EQ_M * dy), y]
            }
            NorthPolarStereo | SouthPolarStereo => {
                let r = 2. * (FRAC_PI_4 - self.sin0 * phi * 0.5).tan();
                [r * dl.sin(), -self.sin0 * r * dl.cos()]
            }
            LambertConformal => {
                let r = self.factor / tan_lat(phi).powf(self.n);
                let (s, c) = (self.n * dl).sin_cos();
                [r * s, self.rho0 - r * c]
            }
            LambertAzimuthalEqualArea | Orthographic => {
                let [east, north, front] = self.tangent(lon, lat);
                if self.kind == Orthographic {
                    if front < -1e-13 {
                        return None;
                    }
                    [east, north]
                } else {
                    // 反対点付近では 1+cos(c) が桁落ちするため方向と長さを分ける。
                    let scale = if front < -0.9 {
                        let dir = east.hypot(north);
                        if dir < 1e-10 {
                            return None;
                        }
                        (2. * (1. - front)).sqrt() / dir
                    } else {
                        (2. / (1. + front)).sqrt()
                    };
                    [east * scale, north * scale]
                }
            }
        };
        xy.iter().all(|v| v.is_finite()).then_some(xy)
    }

    pub fn inverse(&self, [x, y]: Point) -> Option<Point> {
        let (dl, phi) = match self.kind {
            PlateCarree => (x, y),
            Mollweide => {
                if y.abs() > SQRT_2 + TOL {
                    return None;
                }
                let theta = (y / SQRT_2).clamp(-1., 1.).asin();
                let phi = ((2. * theta + (2. * theta).sin()) / PI)
                    .clamp(-1., 1.)
                    .asin();
                let lon = if theta.cos().abs() < 1e-10 && x.abs() < 1e-8 {
                    0.
                } else {
                    x * PI / (2. * SQRT_2 * theta.cos())
                };
                (lon, phi)
            }
            Robinson => {
                let ay = y.abs();
                if ay > 1.3523 + TOL {
                    return None;
                }
                let mut lat = ay * 90. / 1.3523;
                for _ in 0..6 {
                    let [_, v, dv] = robin(lat.min(90.));
                    let change = (ay - v) / dv;
                    lat = (lat + change).clamp(0., 90.);
                    if change.abs() < 1e-11 {
                        break;
                    }
                }
                (x / robin(lat)[0], lat.copysign(y).to_radians())
            }
            EqualEarth => {
                let mut theta = y / 1.340264;
                for _ in 0..6 {
                    let [v, dv] = equal_earth(theta);
                    let change = (y - v) / dv;
                    theta += change;
                    if change.abs() < 1e-13 {
                        break;
                    }
                }
                if theta.abs() > PI / 3. + TOL {
                    return None;
                }
                (
                    x * EQ_M * equal_earth(theta)[1] / theta.cos(),
                    (theta.sin() / EQ_M).clamp(-1., 1.).asin(),
                )
            }
            NorthPolarStereo | SouthPolarStereo => {
                let r = x.hypot(y);
                let lon = if r < TOL { 0. } else { x.atan2(-self.sin0 * y) };
                (lon, self.sin0 * (FRAC_PI_2 - 2. * (r / 2.).atan()))
            }
            LambertConformal => {
                let dy = self.rho0 - y;
                let r = x.hypot(dy).copysign(self.n);
                if r.abs() < 1e-14 {
                    (0., FRAC_PI_2.copysign(self.n))
                } else {
                    let a = self.n.signum();
                    (
                        (a * x).atan2(a * dy) / self.n,
                        2. * (self.factor / r).powf(1. / self.n).atan() - FRAC_PI_2,
                    )
                }
            }
            LambertAzimuthalEqualArea | Orthographic => {
                let r = x.hypot(y);
                let (cos, sin) = if self.kind == Orthographic {
                    if r > 1. + TOL {
                        return None;
                    }
                    ((1. - r * r).max(0.).sqrt(), r.min(1.))
                } else {
                    if r > 2. + TOL {
                        return None;
                    }
                    (1. - 0.5 * r * r, r * (1. - 0.25 * r * r).max(0.).sqrt())
                };
                if r < 1e-14 {
                    (0., self.sin0.asin())
                } else {
                    let phi = (cos * self.sin0 + y / r * sin * self.cos0)
                        .clamp(-1., 1.)
                        .asin();
                    let dl = (x * sin).atan2(r * self.cos0 * cos - y * self.sin0 * sin);
                    (dl, phi)
                }
            }
        };
        // Plate Carrée の地域図は中央経度から180°を越えても連続する。
        let limit = if self.kind == PlateCarree {
            2. * PI
        } else {
            PI
        };
        if dl.abs() > limit + TOL
            || phi.abs() > FRAC_PI_2 + TOL
            || !dl.is_finite()
            || !phi.is_finite()
        {
            return None;
        }
        Some([
            self.origin + dl.clamp(-limit, limit).to_degrees(),
            phi.clamp(-FRAC_PI_2, FRAC_PI_2).to_degrees(),
        ])
    }
}

fn moll_angle(phi: f64) -> f64 {
    if phi.abs() >= FRAC_PI_2 - 1e-10 {
        return FRAC_PI_2.copysign(phi);
    }
    let target = PI * phi.sin();
    let mut a = phi;
    for _ in 0..32 {
        let delta = (a + a.sin() - target) / (1. + a.cos());
        a -= delta;
        if delta.abs() < 1e-13 {
            break;
        }
    }
    a * 0.5
}

const EQ_M: f64 = 0.8660254037844386;
fn equal_earth(theta: f64) -> Point {
    let t2 = theta * theta;
    let t6 = t2 * t2 * t2;
    let (a, b, c, d) = (1.340264, -0.081106, 0.000893, 0.003796);
    [
        theta * (a + b * t2 + t6 * (c + d * t2)),
        a + 3. * b * t2 + t6 * (7. * c + 9. * d * t2),
    ]
}

// Robinson の5°刻みの規格化した横幅・高さと各勾配。勾配は PROJ 9.7.1
// の +proj=robin +R=1 で各区間を4点ずつ評価し、両側の3次補間の微分を平均した。
const ROBIN: [[f64; 4]; 19] = [
    [1.0000, 0.0000, 0.000000000, 0.012400000],
    [0.9986, 0.0620, -0.000482243, 0.012399997],
    [0.9954, 0.1240, -0.000831030, 0.012400010],
    [0.9900, 0.1860, -0.001353639, 0.012399915],
    [0.9822, 0.2480, -0.001674421, 0.012400180],
    [0.9730, 0.3100, -0.002148681, 0.012399215],
    [0.9600, 0.3720, -0.003050848, 0.012402860],
    [0.9427, 0.4340, -0.003827922, 0.012389345],
    [0.9216, 0.4958, -0.004677461, 0.012319760],
    [0.8962, 0.5571, -0.005362229, 0.012191617],
    [0.8679, 0.6176, -0.006093632, 0.011993824],
    [0.8350, 0.6769, -0.006983249, 0.011712988],
    [0.7986, 0.7346, -0.007553380, 0.011354073],
    [0.7597, 0.7903, -0.007983240, 0.010910719],
    [0.7186, 0.8435, -0.008513670, 0.010343102],
    [0.6732, 0.8936, -0.009862091, 0.009696852],
    [0.6213, 0.9394, -0.010417988, 0.008409473],
    [0.5722, 0.9761, -0.009066024, 0.006165268],
    [0.5322, 1.0000, -0.006777972, 0.003289475],
];

fn robin(lat: f64) -> [f64; 3] {
    let i = ((lat / 5.) as usize).min(17);
    let t = (lat - 5. * i as f64) / 5.;
    let a = ROBIN[i];
    let b = ROBIN[i + 1];
    let cubic = |j: usize| {
        let diff = b[j] - a[j];
        let m = 5. * a[j + 2];
        let p = 3. * diff - 2. * m - 5. * b[j + 2];
        let q = m + 5. * b[j + 2] - 2. * diff;
        (
            a[j] + t * (m + t * (p + t * q)),
            (m + t * (2. * p + 3. * t * q)) / 5.,
        )
    };
    let (y, dy) = cubic(1);
    [0.8487 * cubic(0).0, 1.3523 * y, 1.3523 * dy]
}
