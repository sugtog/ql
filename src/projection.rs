//! 1次元の緯度経度格子から画面・保存図に共通の地図座標を作る。
//! 領域は [西端, 東端, 南端, 北端]、描画枠は [左, 上, 幅, 高さ]。
mod clip;
pub mod graticule;
mod math;
#[cfg(test)]
mod tests;

use Projection::*;
use anyhow::{Result, ensure};
use math::Transform;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

pub type Point = [f64; 2];
type Bounds = [f64; 4];
const EPS: f64 = 1e-8;

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, Hash)]
pub enum Projection {
    #[default]
    PlateCarree,
    Mollweide,
    Robinson,
    EqualEarth,
    LambertConformal,
    NorthPolarStereo,
    SouthPolarStereo,
    LambertAzimuthalEqualArea,
    Orthographic,
}

impl Projection {
    pub const ALL: [Self; 9] = [
        PlateCarree,
        Mollweide,
        Robinson,
        EqualEarth,
        LambertConformal,
        NorthPolarStereo,
        SouthPolarStereo,
        LambertAzimuthalEqualArea,
        Orthographic,
    ];

    pub fn name(self) -> &'static str {
        match self {
            PlateCarree => "PlateCarree",
            Mollweide => "Mollweide",
            Robinson => "Robinson",
            EqualEarth => "EqualEarth",
            LambertConformal => "LambertConformal",
            NorthPolarStereo => "NorthPolarStereo",
            SouthPolarStereo => "SouthPolarStereo",
            LambertAzimuthalEqualArea => "LambertAzimuthalEqualArea",
            Orthographic => "Orthographic",
        }
    }

    /// 中央経度は全図法で指定できる。緯度の指定を受けるのはこの3図法。
    pub fn uses_center_latitude(self) -> bool {
        matches!(
            self,
            LambertConformal | LambertAzimuthalEqualArea | Orthographic
        )
    }

    pub fn default_center(self, [w, e, s, n]: Bounds) -> Point {
        let lat = match self {
            NorthPolarStereo => 90.,
            SouthPolarStereo => -90.,
            _ => (s + n) * 0.5,
        };
        [(w + e) * 0.5, lat]
    }

    pub fn default_parallels(center_lat: f64) -> Point {
        if center_lat < 0. {
            [-33., -45.]
        } else {
            [33., 45.]
        }
    }
}
impl std::fmt::Display for Projection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}
impl FromStr for Projection {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|p| p.name().eq_ignore_ascii_case(s))
            .ok_or_else(|| anyhow::anyhow!("未対応の図法です: {s}"))
    }
}

#[derive(Clone, Debug)]
pub struct Map {
    pub projection: Projection,
    /// 投影で実際に表示できる範囲。切替前の要求領域は呼び出し側で保持する。
    pub region: Bounds,
    pub rect: Bounds,
    pub center: Point,
    pub parallels: Point,
    raw: Transform,
    origin: Point,
    scale: f64,
    rings: Vec<Vec<Point>>,
}

fn inside([x, y]: Point, [w, e, s, n]: Bounds) -> bool {
    x >= w - EPS && x <= e + EPS && y >= s - EPS && y <= n + EPS
}
fn shift(lon: f64, west: f64) -> f64 {
    if lon >= west - EPS && lon <= west + 360. + EPS {
        lon.clamp(west, west + 360.)
    } else {
        west + (lon - west).rem_euclid(360.)
    }
}

impl Map {
    pub fn new(
        projection: Projection,
        region: Bounds,
        rect: Bounds,
        center: Option<Point>,
    ) -> Result<Self> {
        Self::with_parallels(projection, region, rect, center, None)
    }

    /// LambertConformal で標準緯線の組を指定する場合。南半球では両方を負とする。
    pub fn with_parallels(
        projection: Projection,
        region: Bounds,
        rect: Bounds,
        center: Option<Point>,
        parallels: Option<Point>,
    ) -> Result<Self> {
        let [mut w, mut e, mut s, mut n] = region;
        let [x, y, width, height] = rect;
        ensure!(
            region.iter().all(|v| v.is_finite())
                && 0. < e - w
                && e - w <= 360. + EPS
                && s >= -90.
                && n <= 90.
                && s < n,
            "経緯度の指定範囲を確認してください"
        );
        ensure!(
            rect.iter().all(|v| v.is_finite()) && width > 0. && height > 0.,
            "描画領域がありません"
        );
        let default = projection.default_center(region);
        let mut center = center.unwrap_or(default);
        ensure!(
            center[0].is_finite() && center[1].abs() <= 90.,
            "投影中心の経緯度を確認してください"
        );
        center[0] = shift(center[0], default[0] - 180.);
        if !projection.uses_center_latitude() {
            center[1] = default[1];
        }
        if e - w >= 360. - EPS {
            w = center[0] - 180.;
            e = center[0] + 180.;
        }
        let parallels = parallels.unwrap_or_else(|| Projection::default_parallels(center[1]));
        match projection {
            NorthPolarStereo => {
                if s <= -90. + EPS {
                    s = 0.;
                }
            }
            SouthPolarStereo => {
                if n >= 90. - EPS {
                    n = 0.;
                }
            }
            Orthographic => {
                // 地平線より外の緯度だけを指定したとき、空の図を作らない。
                s = s.max(center[1].max(0.) - 90.);
                n = n.min(center[1].min(0.) + 90.);
            }
            LambertConformal => {
                let sum = parallels[0] + parallels[1];
                ensure!(
                    parallels.iter().all(|p| p.abs() < 90.) && sum.abs() > 1e-6,
                    "標準緯線を確認してください"
                );
                ensure!(
                    center[1] * sum.signum() > -90.,
                    "投影中心の経緯度を確認してください"
                );
                if sum < 0. {
                    n = n.min(30.);
                } else {
                    s = s.max(-30.);
                }
            }
            _ => {}
        }
        ensure!(n > s, "この図法に指定範囲が含まれません");
        let mut map = Self {
            projection,
            region: [w, e, s, n],
            rect,
            center,
            parallels,
            raw: Transform::new(projection, center, parallels),
            origin: [0., 0.],
            scale: (width / (e - w).to_radians()).min(height / (n - s).to_radians()),
            rings: vec![],
        };
        let mut rings = map.boundary();
        let (mut left, mut right, mut bottom, mut top) = (
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        );
        for &[x, y] in rings.iter().flatten() {
            left = left.min(x);
            right = right.max(x);
            bottom = bottom.min(y);
            top = top.max(y);
        }
        ensure!(
            right > left && top > bottom,
            "この図法では指定範囲を表示できません"
        );
        map.scale = (width / (right - left)).min(height / (top - bottom));
        let w = map.scale * (right - left);
        let h = map.scale * (top - bottom);
        let a = x + (width - w) * 0.5;
        let b = y + (height - h) * 0.5;
        map.rect = [a, b, w, h];
        map.origin = [a - map.scale * left, b + map.scale * top];
        for p in rings.iter_mut().flatten() {
            *p = map.screen(*p);
        }
        map.rings = rings;
        Ok(map)
    }

    fn screen(&self, [x, y]: Point) -> Point {
        [
            self.origin[0] + self.scale * x,
            self.origin[1] - self.scale * y,
        ]
    }

    fn projected(&self, [x, y]: Point) -> Point {
        [
            (x - self.origin[0]) / self.scale,
            (self.origin[1] - y) / self.scale,
        ]
    }

    // Plate Carrée は経度方向の平行移動で済むため、地域図を継ぎ目で二分しない。
    fn west_seam(&self) -> f64 {
        if self.projection == PlateCarree {
            self.region[0]
        } else {
            self.center[0] - 180.
        }
    }

    pub fn forward(&self, lon: f64, lat: f64) -> Option<Point> {
        let lon = shift(lon, self.region[0]);
        if !inside([lon, lat], self.region) {
            return None;
        }
        let lon = shift(lon, self.west_seam());
        self.raw
            .forward([lon, lat.clamp(-90., 90.)])
            .map(|p| self.screen(p))
    }

    pub fn inverse(&self, x: f64, y: f64) -> Option<Point> {
        let [a, b, w, h] = self.rect;
        if !inside([x, y], [a, a + w, b, b + h]) {
            return None;
        }
        let [w, e, s, n] = self.region;
        let [lon, lat] = self.raw.inverse(self.projected([x, y]))?;
        let lon = shift(lon, w);
        if !inside([lon, lat], self.region) {
            return None;
        }
        Some([lon.clamp(w, e), lat.clamp(s, n)])
    }

    /// 描画単位の長さ1の向き。東西の物理距離には緯度の余弦を考慮する。
    pub fn direction(&self, lon: f64, lat: f64, u: f64, v: f64) -> Option<Point> {
        let speed = u.hypot(v);
        if speed == 0. || !speed.is_finite() || lat.abs() > 89.999999 {
            return None;
        }
        self.forward(lon, lat)?;
        let lon = shift(lon, self.center[0] - 180.);
        let dx = u / speed * 1e-6 / lat.to_radians().cos();
        let dy = v / speed * 1e-6;
        let delta = |sign: f64| self.raw.forward([lon + sign * dx, lat + sign * dy]);
        let origin = self.raw.forward([lon, lat])?;
        let p = delta(1.).unwrap_or(origin);
        let q = delta(-1.).unwrap_or(origin);
        let (x, y) = (p[0] - q[0], q[1] - p[1]);
        let d = x.hypot(y);
        (d > 1e-14).then_some([x / d, y / d])
    }

    /// even-odd 規則で切り抜く。極域のうち極を含まない範囲では内外2つの境界を返す。
    pub fn outline(&self) -> Vec<Vec<Point>> {
        self.rings.clone()
    }

    pub fn selection(&self, a: Point, b: Point) -> Option<Bounds> {
        let [x, y, w, h] = self.rect;
        let (left, right) = (a[0].min(b[0]).max(x), a[0].max(b[0]).min(x + w));
        let (top, bottom) = (a[1].min(b[1]).max(y), a[1].max(b[1]).min(y + h));
        if right - left < EPS || bottom - top < EPS {
            return None;
        }
        let [west, east, south, north] = self.region;
        if left <= x + EPS && top <= y + EPS && right >= x + w - EPS && bottom >= y + h - EPS {
            return Some(self.region);
        }
        if self.projection == PlateCarree {
            let [w, s] = self.inverse(left, bottom)?;
            let [e, n] = self.inverse(right, top)?;
            return Some([w, e, s, n]);
        }
        let mut points = Vec::new();
        let mut visit = |x: f64, y: f64| {
            if let Some(p) = self.inverse(x, y) {
                points.push(p);
            }
        };
        // 矩形の外周を逆投影し、地平線や投影枠だけが内部にある場合も含める。
        let area = [left, right, top, bottom];
        for k in 0..=256 {
            let t = k as f64 / 256.;
            let u = left + t * (right - left);
            let v = top + t * (bottom - top);
            visit(u, top);
            visit(u, bottom);
            visit(left, v);
            visit(right, v);
        }
        for &p in self.rings.iter().flatten() {
            if inside(p, area) {
                visit(p[0], p[1]);
            }
        }
        // 円環では極そのものは表示外でも、極を囲む矩形は全経度を選ぶ。
        let mut all = false;
        if matches!(
            self.projection,
            NorthPolarStereo
                | SouthPolarStereo
                | LambertAzimuthalEqualArea
                | Orthographic
                | LambertConformal
        ) {
            for lat in [-90., 90.] {
                if let Some(p) = self.raw.forward([self.center[0], lat]) {
                    let [px, py] = self.screen(p);
                    if px > left && px < right && py > top && py < bottom {
                        all = true;
                        if lat >= south && lat <= north {
                            points.push([(west + east) * 0.5, lat]);
                        }
                    }
                }
            }
        }
        if points.len() < 2 {
            return None;
        }
        let mut w = east;
        let mut e = west;
        let mut s = north;
        let mut n = south;
        for &[u, v] in &points {
            w = w.min(u);
            e = e.max(u);
            s = s.min(v);
            n = n.max(v);
        }
        if all {
            w = west;
            e = east;
        } else if east - west >= 360. - EPS
            && e - w > 180.
            && matches!(
                self.projection,
                NorthPolarStereo | SouthPolarStereo | LambertAzimuthalEqualArea | Orthographic
            )
        {
            // 経度の継ぎ目をまたいだ選択では、値が存在しない最長の弧を除く。
            points.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]));
            let mut gap = w + 360. - e;
            for pair in points.windows(2) {
                let g = pair[1][0] - pair[0][0];
                if g > gap {
                    gap = g;
                    w = pair[1][0];
                    e = pair[0][0] + 360.;
                }
            }
        }
        (e - w > EPS && n - s > EPS).then_some([w, e, s, n])
    }
}
