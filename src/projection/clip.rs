//! 経度の継ぎ目・指定領域は経緯度上で切り、地平線・反対点は方位図法の円周で閉じる。
use super::{Bounds, EPS, Map, Point, Projection::*};
use std::borrow::Cow;
use std::f64::consts::TAU;

fn close(a: Point, b: Point) -> bool {
    (a[0] - b[0]).abs() < 1e-12 && (a[1] - b[1]).abs() < 1e-12
}
fn lerp(a: Point, b: Point, t: f64) -> Point {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

fn continuous(line: &[Point]) -> Cow<'_, [Point]> {
    let mut result = Cow::Borrowed(line);
    let mut offset = 0.;
    for i in 1..line.len() {
        let delta = line[i][0] - line[i - 1][0];
        if delta.abs() > 180. && delta.abs() < 360. - EPS {
            offset -= 360_f64.copysign(delta);
        }
        if offset != 0. {
            result.to_mut()[i][0] += offset;
        }
    }
    result
}

fn segment(a: Point, b: Point, [w, e, s, n]: Bounds) -> Option<[Point; 2]> {
    let (mut t0, mut t1) = (0_f64, 1_f64);
    for (i, lo, hi) in [(0, w, e), (1, s, n)] {
        let (u, v) = (a[i], b[i]);
        if u.min(v) < lo {
            if u.max(v) < lo {
                return None;
            }
            let f = (lo - u) / (v - u);
            if u < v {
                t0 = t0.max(f);
            } else {
                t1 = t1.min(f);
            }
        }
        if u.max(v) > hi {
            if u.min(v) > hi {
                return None;
            }
            let f = (hi - u) / (v - u);
            if u < v {
                t1 = t1.min(f);
            } else {
                t0 = t0.max(f);
            }
        }
    }
    (t1 > t0).then(|| [lerp(a, b, t0), lerp(a, b, t1)])
}

fn crop_ring(mut line: Vec<Point>, [w, e, s, n]: Bounds) -> Vec<Point> {
    let mut tmp = vec![];
    for (i, limit, less) in [(0, w, false), (0, e, true), (1, s, false), (1, n, true)] {
        if line.len() < 3 {
            return vec![];
        }
        let mut prev = *line.last().unwrap();
        let valid = |p: Point| if less { p[i] <= limit } else { p[i] >= limit };
        for &p in &line {
            if valid(prev) != valid(p) {
                let mut crossing = lerp(prev, p, (limit - prev[i]) / (p[i] - prev[i]));
                crossing[i] = limit;
                tmp.push(crossing);
            }
            if valid(p) {
                tmp.push(p);
            }
            prev = p;
        }
        std::mem::swap(&mut line, &mut tmp);
        tmp.clear();
    }
    line
}

fn signed_area(points: &[Point]) -> f64 {
    let mut a = 0.;
    if let Some(&[x, y]) = points.first() {
        for p in points.windows(2) {
            a += (p[0][0] - x) * (p[1][1] - y) - (p[1][0] - x) * (p[0][1] - y);
        }
    }
    a
}

fn circle(r: f64) -> Vec<Point> {
    (0..=720)
        .map(|i| {
            let (s, c) = (TAU * i as f64 / 720.).sin_cos();
            [r * c, r * s]
        })
        .collect()
}

impl Map {
    fn ranges(&self) -> impl Iterator<Item = Bounds> {
        let [w, e, s, n] = self.region;
        let seam = self.west_seam();
        [-360., 0., 360.].into_iter().filter_map(move |dx| {
            let a = (w + dx).max(seam);
            let b = (e + dx).min(seam + 360.);
            (b - a > EPS).then_some([a, b, s, n])
        })
    }

    /// 閉じた投影境界を作ってから枠に合わせる。極域の円環では子午線の継ぎ目を描かない。
    pub(super) fn boundary(&self) -> Vec<Vec<Point>> {
        let [w, e, s, n] = self.region;
        if e - w >= 360. - EPS {
            if matches!(self.projection, NorthPolarStereo | SouthPolarStereo)
                || (matches!(self.projection, LambertAzimuthalEqualArea | Orthographic)
                    && self.center[1].abs() >= 90. - EPS)
            {
                return [s, n]
                    .into_iter()
                    .filter_map(|lat| {
                        let r = self
                            .raw
                            .forward([self.center[0], lat])
                            .map(|[x, y]| x.hypot(y))
                            .unwrap_or(2.);
                        (r > EPS).then(|| circle(r))
                    })
                    .collect();
            }
            if matches!(self.projection, LambertAzimuthalEqualArea | Orthographic) {
                // 東西端は同一子午線。外周には含めず、南北それぞれの緯線だけを投影する。
                let mut parts = vec![];
                if s > -90. + EPS {
                    parts.extend(self.trace(&[[w, s], [e, s]]));
                }
                if n < 90. - EPS {
                    parts.extend(self.trace(&[[e, n], [w, n]]));
                }
                let mut rings = self.join_rim(parts, 1.);
                // 可視な緯線が切り抜く領域の内周だけなら地平線が外周となる。
                if (rings.is_empty() && s <= self.center[1] && n >= self.center[1])
                    || rings.iter().map(|p| signed_area(p)).sum::<f64>() < -1e-14
                {
                    rings.push(circle(self.radius()));
                }
                return rings;
            }
        }
        self.ranges()
            .flat_map(|[w, e, s, n]| self.closed(&[[w, s], [e, s], [e, n], [w, n]]))
            .collect()
    }

    /// 緯度経度の折れ線を投影する。継ぎ目・投影外の点をまたぐ線を引かない。
    pub fn polyline(&self, line: &[Point]) -> Vec<Vec<Point>> {
        self.paths(line, false)
    }

    /// 地理座標の閉領域を投影する。先頭頂点の重複は任意。各リングを同じ even-odd パスに渡す。
    pub fn polygon(&self, line: &[Point]) -> Vec<Vec<Point>> {
        self.paths(line, true)
    }

    fn paths(&self, line: &[Point], closed: bool) -> Vec<Vec<Point>> {
        let mut result = vec![];
        if line.len() < if closed { 3 } else { 2 } || line.iter().flatten().any(|v| !v.is_finite())
        {
            return result;
        }
        let line = continuous(line);
        let mut bb = [
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ];
        for &[u, v] in line.iter() {
            bb = [bb[0].min(u), bb[1].max(u), bb[2].min(v), bb[3].max(v)];
        }
        for bounds in self.ranges() {
            let [w, e, s, n] = bounds;
            if bb[3] < s || bb[2] > n {
                continue;
            }
            let start = ((w - bb[1]) / 360.).ceil() as i64;
            let end = ((e - bb[0]) / 360.).floor() as i64;
            for k in start..=end {
                let dx = 360. * k as f64;
                if closed && (bb[1] + dx <= w || bb[0] + dx >= e || bb[2] >= n || bb[3] <= s) {
                    continue;
                }
                let shifted = |p: Point| [p[0] + dx, p[1]];
                if closed {
                    let mut poly: Vec<_> = line.iter().copied().map(shifted).collect();
                    if bb[0] + dx < w || bb[1] + dx > e || bb[2] < s || bb[3] > n {
                        poly = crop_ring(poly, bounds);
                    }
                    if poly.len() >= 3 {
                        result.extend(self.closed(&poly));
                    }
                } else {
                    let mut run = vec![];
                    for pair in line.windows(2) {
                        if let Some([a, b]) = segment(shifted(pair[0]), shifted(pair[1]), bounds) {
                            if run.last().is_some_and(|&p| !close(p, a)) {
                                result.extend(self.trace(&run));
                                run.clear();
                            }
                            if run.is_empty() {
                                run.push(a);
                            }
                            run.push(b);
                        }
                    }
                    if run.len() >= 2 {
                        result.extend(self.trace(&run));
                    }
                }
            }
        }
        for p in result.iter_mut().flatten() {
            *p = self.screen(*p);
        }
        result
    }

    // 直線の経緯度補間。投影後の曲がりが大きいところだけ細かく標本化する。
    fn sample(&self, a: Point, b: Point, steps: u8, out: &mut Vec<Point>) {
        let dx = (a[0] - b[0]).abs();
        let dy = (a[1] - b[1]).abs();
        if steps > 0 {
            let m = lerp(a, b, 0.5);
            let refine = if dx.max(dy) > 2. {
                true
            } else {
                match (
                    self.raw.forward(a),
                    self.raw.forward(b),
                    self.raw.forward(m),
                ) {
                    (Some(p), Some(q), Some(r)) => {
                        let mid = lerp(p, q, 0.5);
                        let error = (r[0] - mid[0]).hypot(r[1] - mid[1]);
                        error * self.scale.max(500.) > 0.035
                    }
                    (None, None, Some(_)) | (Some(_), Some(_), None) => true,
                    _ => false,
                }
            };
            if refine {
                self.sample(a, m, steps - 1, out);
                self.sample(m, b, steps - 1, out);
                return;
            }
        }
        out.push(b);
    }

    fn crossing(&self, mut visible: Point, mut hidden: Point) -> Point {
        // 反対点の子午線をたどると、LAEA の円周とは真北か真南で交わる。
        // 数値的に方向を求めると、同じ交点の丸め誤差が円周一周分の弧になり得る。
        if self.projection == LambertAzimuthalEqualArea
            && visible[0] == hidden[0]
            && ((visible[0] - self.center[0]).abs() - 180.).abs() < EPS
        {
            return [0., 2_f64.copysign(visible[1] + self.center[1])];
        }
        for _ in 0..46 {
            let p = lerp(visible, hidden, 0.5);
            if self.raw.forward(p).is_some() {
                visible = p;
            } else {
                hidden = p;
            }
        }
        self.raw.forward(visible).unwrap()
    }

    fn trace(&self, line: &[Point]) -> Vec<Vec<Point>> {
        if self.projection == PlateCarree {
            return vec![
                line.iter()
                    .copied()
                    .filter_map(|p| self.raw.forward(p))
                    .collect(),
            ];
        }
        let mut samples = Vec::with_capacity(line.len());
        samples.push(line[0]);
        // LAEA の反対点付近では、短い子午線の一部が円周の半分に広がる。
        // 曲がりが残る場合は、反対点の判定精度（360° / 2^36 ≈ 10^-10 rad）まで細分する。
        let steps = if self.projection == LambertAzimuthalEqualArea {
            36
        } else {
            16
        };
        for edge in line.windows(2) {
            let (a, b) = (edge[0], edge[1]);
            // 斜軸 LAEA の反対点は ±180° の端にあり、そこをまたぐ経線は円周で二つに切る。
            if self.projection == LambertAzimuthalEqualArea
                && ((a[0] - self.center[0]).abs() - 180.).abs() < EPS
                && (a[0] - b[0]).abs() < EPS
                && (a[1] + self.center[1]) * (b[1] + self.center[1]) < 0.
            {
                let anti = [a[0], -self.center[1]];
                self.sample(a, anti, steps, &mut samples);
                self.sample(anti, b, steps, &mut samples);
            } else {
                self.sample(a, b, steps, &mut samples);
            }
        }
        let mut parts = vec![];
        let mut run = vec![];
        let mut prev = samples[0];
        if let Some(p) = self.raw.forward(prev) {
            run.push(p);
        }
        for &p in &samples[1..] {
            if let Some(xy) = self.raw.forward(p) {
                if run.is_empty() {
                    run.push(self.crossing(p, prev));
                }
                run.push(xy);
            } else if !run.is_empty() {
                run.push(self.crossing(prev, p));
                parts.push(std::mem::take(&mut run));
            }
            prev = p;
        }
        if run.len() >= 2 {
            parts.push(run);
        }
        parts
    }

    fn closed(&self, poly: &[Point]) -> Vec<Vec<Point>> {
        let mut ring = poly.to_vec();
        if !close(ring[0], *ring.last().unwrap()) {
            ring.push(ring[0]);
        }
        let mut parts = self.trace(&ring);
        if !matches!(self.projection, Orthographic | LambertAzimuthalEqualArea) {
            return parts;
        }
        if parts.is_empty() {
            if contains(&ring, self.center) {
                return vec![circle(self.radius())];
            }
            return vec![];
        }
        if parts.len() > 1 && self.raw.forward(ring[0]).is_some() {
            let mut tail = parts.pop().unwrap();
            tail.extend_from_slice(&parts[0][1..]);
            parts[0] = tail;
        }
        let sign = signed_area(&ring).signum();
        let mut paths = self.join_rim(parts, sign);
        // 表示半球の全周を含む大域的な閉領域では、可視な辺が極の1点に
        // 潰れるか、穴だけが残る場合がある。元のリングの向きから外周を補う。
        let (west, east) = ring
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(w, e), p| {
                (w.min(p[0]), e.max(p[0]))
            });
        if east - west >= 180. - EPS {
            let area = paths.iter().map(|p| signed_area(p)).sum::<f64>() * sign;
            if area < -1e-12 || (area.abs() < 1e-12 && contains(&ring, self.center)) {
                paths.push(circle(self.radius()));
            }
        }
        paths
    }

    fn radius(&self) -> f64 {
        if self.projection == Orthographic {
            1.
        } else {
            2.
        }
    }

    // 投影不能な部分を円周の弧で補う。リングの向きを保って次の進入点へつなぐ。
    fn join_rim(&self, parts: Vec<Vec<Point>>, sign: f64) -> Vec<Vec<Point>> {
        let radius = self.radius();
        // 初めから閉じている緯線を別の曲線の円周上の端と結ばない。
        let (mut out, mut open): (Vec<_>, Vec<_>) = parts
            .into_iter()
            .partition(|p| close(p[0], *p.last().unwrap()));
        while let Some(mut p) = open.pop() {
            let start = p[0];
            loop {
                let last = *p.last().unwrap();
                if close(last, start) {
                    break;
                }
                let angle = last[1].atan2(last[0]);
                let mut i_next = None;
                let arc = |q: Point| ((q[1].atan2(q[0]) - angle) * sign).rem_euclid(TAU);
                let mut delta = arc(start);
                for (i, path) in open.iter().enumerate() {
                    let d = arc(path[0]);
                    if d < delta {
                        i_next = Some(i);
                        delta = d;
                    }
                }
                let n = (delta * 720. / TAU).ceil() as usize;
                for j in 1..n {
                    let (s, c) = (angle + sign * delta * j as f64 / n as f64).sin_cos();
                    p.push([radius * c, radius * s]);
                }
                if let Some(i) = i_next {
                    p.extend(open.swap_remove(i));
                } else {
                    p.push(start);
                    break;
                }
            }
            if signed_area(&p).abs() > 1e-20 {
                out.push(p);
            }
        }
        out
    }
}

fn contains(poly: &[Point], [x, y]: Point) -> bool {
    let mut result = false;
    for p in poly.windows(2) {
        let ([x0, y0], [x1, y1]) = (p[0], p[1]);
        if (y0 > y) != (y1 > y) && x < (x1 - x0) / (y1 - y0) * (y - y0) + x0 {
            result = !result;
        }
    }
    result
}
