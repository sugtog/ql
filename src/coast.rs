//! Natural Earth の海岸線。時刻・層を送る間は、同じ投影の線画を再利用する。
mod pdf;

use crate::{
    projection::{Map, Projection},
    render::{path, rgb},
    theme::luminance,
};
use anyhow::Result;
use cairo::{Context, Format, ImageSurface, LineCap, LineJoin};
use flate2::read::ZlibDecoder;
use rayon::prelude::*;
use std::collections::HashMap;
use std::io::Read;
use std::sync::OnceLock;

type Lines = Vec<Vec<[f64; 2]>>;
type Rings = Vec<Vec<[f64; 2]>>;
const RASTER_PATH_TOLERANCE: f64 = 0.25;
const LINE_WIDTH: f64 = 0.86;

/// 塗りの各階級に対するコントラスト比で線の明るさを決める。
/// すでに読みやすい階級の寄与は 4.5 で打ち切り、ほかの階級での見やすさを優先する。
pub(crate) fn line_gray<'a>(colors: impl IntoIterator<Item = &'a [u8; 3]>) -> u8 {
    let light: Vec<_> = colors.into_iter().map(|&c| luminance(c) + 0.05).collect();
    let mut best = (0., 0., 0);
    for gray in 0..=255 {
        let line = luminance([gray; 3]) + 0.05;
        let mut total = 0.;
        let mut weakest: f64 = 21.;
        for &fill in &light {
            let ratio = fill.max(line) / fill.min(line);
            total += ratio.min(4.5);
            weakest = weakest.min(ratio);
        }
        if (total, weakest) > (best.0, best.1) {
            best = (total, weakest, gray);
        }
    }
    best.2
}

/// 全球でも 1:50,000,000 以上。地域図と書き出しは 1:10,000,000。
pub fn resolution(width_deg: f64, height_deg: f64, high_res: bool) -> u8 {
    if width_deg.min(height_deg) <= 50. || high_res {
        10
    } else {
        50
    }
}

#[derive(PartialEq)]
pub(crate) struct Key {
    projection: Projection,
    rect: [f64; 4],
    region: [f64; 4],
    center: [f64; 2],
    parallels: [f64; 2],
    resolution: u8,
    export: bool,
    gray: u8,
    u: f64,
    land: Option<[u8; 3]>,
}

impl Key {
    pub(crate) fn new(map: &Map, u: f64, export: bool, gray: u8, land: Option<[u8; 3]>) -> Self {
        let [w, e, s, n] = map.region;
        Self {
            projection: map.projection,
            rect: map.rect,
            region: map.region,
            center: map.center,
            parallels: map.parallels,
            resolution: resolution(e - w, n - s, export),
            export,
            gray,
            u,
            land,
        }
    }

    fn render(&self, map: &Map, direct: bool) -> Result<ImageSurface> {
        let [x, y, width, height] = map.rect;
        let (left, top, w, h) = if direct {
            (x.round(), y.round(), width.round(), height.round())
        } else {
            (
                x.floor(),
                y.floor(),
                (x + width).ceil() - x.floor(),
                (y + height).ceil() - y.floor(),
            )
        };
        let mut image = ImageSurface::create(Format::ARgb32, w as i32, h as i32)?;
        if self.land.is_none() && !self.export && map.projection == Projection::PlateCarree {
            self.stripes(map, &mut image, left, top)?;
            return Ok(image);
        }
        let layer = Context::new(&image)?;
        layer.translate(-left, -top);
        fill(&layer, map, self, RASTER_PATH_TOLERANCE)?;
        stroke(&layer, map, self, RASTER_PATH_TOLERANCE)?;
        Ok(image)
    }

    // 横幅を保って整数行ごとに切ると、Cairo の走査線と被覆率を保ったまま
    // 並列に描ける。帯の外まで線幅を含め、境界で継ぎ目を作らない。
    fn stripes(&self, map: &Map, image: &mut ImageSurface, left: f64, top: f64) -> Result<()> {
        const ROWS: usize = 32;
        let width = image.width() as usize;
        let height = image.height() as usize;
        let parts: Vec<_> = lines(self.resolution)
            .par_iter()
            .flat_map_iter(|line| projected(map, line, RASTER_PATH_TOLERANCE))
            .collect();
        let pad = 0.5 * LINE_WIDTH * self.u + 1.;
        let n = height.div_ceil(ROWS);
        let mut bands = vec![Vec::new(); n];
        for part in parts {
            for (i, edge) in part.windows(2).enumerate() {
                let (a, b) = (edge[0], edge[1]);
                let lo = (a[1].min(b[1]) - top - pad) as usize / ROWS;
                let hi = (a[1].max(b[1]) - top + pad) as usize / ROWS;
                for band in &mut bands[lo..(hi + 1).min(n)] {
                    band.push((a, b, i == 0));
                }
            }
        }
        image
            .data()?
            .par_chunks_mut(width * ROWS * 4)
            .zip(&bands)
            .enumerate()
            .try_for_each(|(k, (out, segments))| -> Result<()> {
                if segments.is_empty() {
                    return Ok(());
                }
                let rows = out.len() / (width * 4);
                let stripe = ImageSurface::create(Format::ARgb32, width as i32, rows as i32)?;
                let cr = Context::new(&stripe)?;
                cr.translate(-left, -top - (k * ROWS) as f64);
                let mut last = None;
                for &(a, b, first) in segments {
                    if first || last != Some(a) {
                        cr.move_to(a[0], a[1]);
                    }
                    cr.line_to(b[0], b[1]);
                    last = Some(b);
                }
                ink(&cr, self)?;
                drop(cr);
                out.copy_from_slice(&stripe.take_data()?);
                Ok(())
            })
    }
}

// 同時に保持するのは直近の1枚。曲線図法では元の境界で画像を切り抜く。
#[derive(Default)]
pub(crate) enum Cache {
    #[default]
    Empty,
    Image(Key, ImageSurface),
    Sparse(Key, usize, Vec<(u32, u32)>),
}

impl Cache {
    pub fn draw(&mut self, cr: &Context, map: &Map, key: Key, vector: bool) -> Result<()> {
        let [x, y, width, height] = map.rect;
        // PDF は常にパスを出力。超高解像度の保存では一時画像を追加しない。
        if vector {
            return pdf::draw(cr, map, &key);
        }
        if width * height > 12_000_000. {
            fill(cr, map, &key, RASTER_PATH_TOLERANCE)?;
            return stroke(cr, map, &key, RASTER_PATH_TOLERANCE);
        }
        cr.set_source_surface(self.image(map, key)?, x.floor(), y.floor())?;
        cr.paint()?;
        Ok(())
    }

    fn image(&mut self, map: &Map, key: Key) -> Result<&ImageSurface> {
        if !matches!(self, Self::Image(prior, _) if *prior == key) {
            let image = key.render(map, false)?;
            *self = Self::Image(key, image);
        }
        let Self::Image(_, image) = self else {
            unreachable!()
        };
        Ok(image)
    }

    /// 枠が整数画素に合うときだけ、海岸線がかかった画素の位置と色に絞る。
    pub fn prepare(
        &mut self,
        stride: usize,
        map: &Map,
        u: f64,
        export: bool,
        gray: u8,
    ) -> Result<()> {
        let key = Key::new(map, u, export, gray, None);
        if map.rect.iter().any(|x| x.fract() != 0.) {
            self.image(map, key)?;
            return Ok(());
        }
        if !matches!(self, Self::Sparse(prior, step, _) if *prior == key && *step == stride) {
            let [x, y, w, _] = map.rect.map(|v| v.round() as usize);
            debug_assert_eq!(map.projection, Projection::PlateCarree);
            debug_assert!((x + w) * 4 <= stride);
            let image = key.render(map, true)?;
            let data = image.take_data()?;
            let mut points = Vec::new();
            for (j, row) in data.as_chunks::<4>().0.chunks_exact(w).enumerate() {
                let start = (y + j) * (stride / 4) + x;
                for (i, bytes) in row.iter().enumerate() {
                    let argb = u32::from_ne_bytes(*bytes);
                    if argb != 0 {
                        points.push(((start + i) as u32, argb));
                    }
                }
            }
            *self = Self::Sparse(key, stride, points);
        }
        Ok(())
    }

    pub fn blend(
        &mut self,
        pixels: &mut [u8],
        stride: usize,
        map: &Map,
        u: f64,
        export: bool,
        gray: u8,
    ) -> Result<()> {
        self.prepare(stride, map, u, export, gray)?;
        let Self::Sparse(_, _, points) = self else {
            unreachable!()
        };
        let out = pixels.as_chunks_mut::<4>().0;
        for &(i, src) in points.iter() {
            let px = &mut out[i as usize];
            *px = over(src, u32::from_ne_bytes(*px)).to_ne_bytes();
        }
        Ok(())
    }
}

// Cairo と同じ前乗算済み ARGB の source-over。RGB24 の未使用バイトは不透明とする。
fn over(src: u32, dst: u32) -> u32 {
    let inv = 255 - (src >> 24);
    let dim = |n: u32| {
        let p = (n & 255) * inv + 128;
        (p + (p >> 8)) >> 8
    };
    0xff00_0000 | ((src & 0x00ff_ffff) + ((dim(dst >> 16) << 16) | (dim(dst >> 8) << 8) | dim(dst)))
}

// 画素数より過密な輪郭では、端点を結ぶ線分から小さな誤差に収まる中間点を省く。
// 投影後の紙面で 0.08 pt（300 dpi で 1/3 画素）、ラスターでは 1/4 画素。
fn simplify(line: &mut [[f64; 2]], low: usize, high: usize, out: &mut usize, tolerance: f64) {
    let [x, y] = line[low];
    let [dx, dy] = [line[high][0] - x, line[high][1] - y];
    let len2 = dx * dx + dy * dy;
    let scale = if len2 == 0. { 0. } else { len2.recip() };
    let mut max = tolerance * tolerance;
    let mut split = None;
    for (i, &[px, py]) in line[low + 1..high].iter().enumerate() {
        let (u, v) = (px - x, py - y);
        let r = ((u * dx + v * dy) * scale).clamp(0., 1.);
        let (a, b) = (u - r * dx, v - r * dy);
        let d = a * a + b * b;
        if d > max {
            max = d;
            split = Some(low + 1 + i);
        }
    }
    if let Some(mid) = split {
        simplify(line, low, mid, out, tolerance);
        simplify(line, mid, high, out, tolerance);
    } else {
        line[*out] = line[high];
        *out += 1;
    }
}

fn projected(map: &Map, line: &[[f64; 2]], tolerance: f64) -> Lines {
    let mut out = map.polyline(line);
    for part in &mut out {
        if part.len() > 2 {
            let mut n = 1;
            let end = part.len() - 1;
            simplify(part, 0, end, &mut n, tolerance);
            part.truncate(n);
        }
    }
    out
}

fn projected_polygon(map: &Map, line: &[[f64; 2]], tolerance: f64) -> Lines {
    let mut out = map.polygon(line);
    for part in &mut out {
        if part.len() > 2 {
            let mut n = 1;
            let end = part.len() - 1;
            simplify(part, 0, end, &mut n, tolerance);
            part.truncate(n);
            if part.first() != part.last() {
                part.push(part[0]);
            }
        }
    }
    out
}

fn fill(cr: &Context, map: &Map, key: &Key, tolerance: f64) -> Result<()> {
    let Some(color) = key.land else {
        return Ok(());
    };
    cr.new_path();
    for ring in rings(key.resolution) {
        for part in projected_polygon(map, ring, tolerance) {
            path(cr, &part, true);
        }
    }
    cr.set_fill_rule(cairo::FillRule::EvenOdd);
    rgb(cr, color);
    cr.fill()?;
    Ok(())
}

fn stroke(cr: &Context, map: &Map, key: &Key, tolerance: f64) -> Result<()> {
    cr.new_path();
    for line in lines(key.resolution) {
        for part in projected(map, line, tolerance) {
            path(cr, &part, false)
        }
    }
    ink(cr, key)
}

fn set_pen(cr: &Context, key: &Key) {
    cr.set_line_join(LineJoin::Round);
    cr.set_line_cap(LineCap::Round);
    rgb(cr, [key.gray; 3]);
    cr.set_line_width(LINE_WIDTH * key.u);
}

fn ink(cr: &Context, key: &Key) -> Result<()> {
    set_pen(cr, key);
    cr.stroke()?;
    Ok(())
}

/// 180°で分かれた折れ線。各点は `[経度, 緯度]`（度）。
pub fn lines(resolution: u8) -> &'static [Vec<[f64; 2]>] {
    static COARSE: OnceLock<Lines> = OnceLock::new();
    static MEDIUM: OnceLock<Lines> = OnceLock::new();
    static FINE: OnceLock<Lines> = OnceLock::new();
    match resolution {
        110 => COARSE.get_or_init(|| decode(include_bytes!("../assets/coast/110m.zlib"))),
        50 => MEDIUM.get_or_init(|| decode(include_bytes!("../assets/coast/50m.zlib"))),
        10 => FINE.get_or_init(|| decode(include_bytes!("../assets/coast/10m.zlib"))),
        _ => panic!("unsupported Natural Earth scale: {resolution}"),
    }
}

/// マスク用に海岸線を閉じる。海岸線そのものの描画には元の折れ線を使う。
pub fn rings(resolution: u8) -> &'static [Vec<[f64; 2]>] {
    static COARSE: OnceLock<Rings> = OnceLock::new();
    static MEDIUM: OnceLock<Rings> = OnceLock::new();
    static FINE: OnceLock<Rings> = OnceLock::new();
    match resolution {
        110 => COARSE.get_or_init(|| build_rings(lines(110))),
        50 => MEDIUM.get_or_init(|| build_rings(lines(50))),
        10 => FINE.get_or_init(|| build_rings(lines(10))),
        _ => panic!("unsupported Natural Earth scale: {resolution}"),
    }
}

type Coord = (i32, i32);
fn coord([lon, lat]: [f64; 2]) -> Coord {
    ((lon * 1e6).round() as i32, (lat * 1e6).round() as i32)
}

fn seam(p: [f64; 2]) -> bool {
    p[0].abs() >= 179.999_f64
}

fn build_rings(coast: &[Vec<[f64; 2]>]) -> Rings {
    // 分割された大陸は、元データで端点が正確に一致する線だけをたどる。
    // 180°の東西では緯度がわずかにずれるため、各側をその経線上で閉じる。
    let mut endpoints: HashMap<Coord, Vec<(usize, bool)>> = HashMap::new();
    for (i, line) in coast.iter().enumerate() {
        if line.first() != line.last() {
            endpoints
                .entry(coord(line[0]))
                .or_default()
                .push((i, false));
            endpoints
                .entry(coord(*line.last().unwrap()))
                .or_default()
                .push((i, true));
        }
    }
    let mut used = vec![false; coast.len()];
    let mut rings = Vec::new();
    for (i, line) in coast.iter().enumerate() {
        if used[i] {
            continue;
        }
        used[i] = true;
        let mut ring = line.clone();
        // 最初の断片が列の途中にあっても両端までつなぐ。
        for _ in 0..2 {
            while ring.first() != ring.last() {
                let Some(&(j, reverse)) = endpoints
                    .get(&coord(*ring.last().unwrap()))
                    .and_then(|parts| parts.iter().find(|(j, _)| !used[*j]))
                else {
                    break;
                };
                used[j] = true;
                if reverse {
                    ring.extend(coast[j].iter().rev().skip(1).copied());
                } else {
                    ring.extend_from_slice(&coast[j][1..]);
                }
            }
            if ring.first() == ring.last() {
                break;
            }
            ring.reverse();
        }
        if ring.first() != ring.last() {
            let end = ring.len() - 1;
            if !seam(ring[0]) || !seam(ring[end]) {
                continue;
            }
            let west = 180_f64.copysign(ring[0][0]);
            let east = 180_f64.copysign(ring[end][0]);
            ring[0][0] = west;
            ring[end][0] = east;
            if west != east {
                // 南極大陸の海岸線は全経度を一周する。南極点までを陸地とする。
                ring.extend([[east, -90.], [west, -90.]]);
            }
            ring.push(ring[0]);
        }
        if ring.len() >= 4 {
            rings.push(ring);
        }
    }
    rings
}

fn decode(bytes: &[u8]) -> Lines {
    let mut raw = Vec::new();
    ZlibDecoder::new(bytes)
        .read_to_end(&mut raw)
        .expect("invalid embedded coastline");
    // assets/coast/build.py で各折れ線を点数、始点、以後の差分の順に格納。
    let (data, rem) = raw.as_chunks::<4>();
    assert!(rem.is_empty());
    let mut words = data.iter().copied().map(i32::from_le_bytes);
    let mut coast = Vec::new();
    while let Some(n) = words.next() {
        let mut line = Vec::with_capacity(n as usize);
        let (mut x, mut y) = (0, 0);
        for _ in 0..n {
            x += words.next().unwrap();
            y += words.next().unwrap();
            line.push([f64::from(x) / 1e6, f64::from(y) / 1e6]);
        }
        coast.push(line);
    }
    coast
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_matches_cairo_across_grays_and_strides() -> Result<()> {
        let mut cache = Cache::default();
        let map = Map::new(
            Projection::PlateCarree,
            crate::view::WORLD,
            [20., 8., 480., 240.],
            None,
        )?;
        for (width, gray) in [(524, 0), (524, 255), (532, 127), (532, 127)] {
            let stride = width * 4;
            let mut pixels = 0xff94_b6ee_u32.to_ne_bytes().repeat(width * 260);
            let surface = ImageSurface::create_for_data(
                pixels.clone(),
                Format::Rgb24,
                width as i32,
                260,
                stride as i32,
            )?;
            let cr = Context::new(&surface)?;
            Cache::default().draw(&cr, &map, Key::new(&map, 1., false, gray, None), false)?;
            drop(cr);
            cache.blend(&mut pixels, stride, &map, 1., false, gray)?;
            let reference = surface.take_data()?;
            assert!(pixels == *reference);
        }
        Ok(())
    }

    #[test]
    fn screen_stripes_match_one_cairo_path() -> Result<()> {
        for (region, rect, u) in [
            (crate::view::WORLD, [11.5, 5.75, 987., 493.5], 1.),
            ([112., 151., 13., 48.], [2.7, 4.1, 893., 851.], 1.4),
        ] {
            let map = Map::new(Projection::PlateCarree, region, rect, None)?;
            let mut cache = Cache::default();
            cache.prepare(4096, &map, u, false, 127)?;
            let Cache::Image(key, layer) = cache else {
                panic!("小数座標の枠には透過画像を用意する");
            };
            let reference = ImageSurface::create(Format::ARgb32, layer.width(), layer.height())?;
            let cr = Context::new(&reference)?;
            cr.translate(-map.rect[0].floor(), -map.rect[1].floor());
            stroke(&cr, &map, &key, RASTER_PATH_TOLERANCE)?;
            drop(cr);
            assert!(*layer.take_data()? == *reference.take_data()?);
        }
        Ok(())
    }

    #[test]
    fn choose_scale_from_smaller_span() {
        for (lon, lat, screen, export) in [
            (360., 180., 50, 10),
            (50.01, 90., 50, 10),
            (50., 90., 10, 10),
            (180., 15.01, 10, 10),
            (180., 15., 10, 10),
            (2., 2., 10, 10),
        ] {
            assert_eq!(resolution(lon, lat, false), screen);
            assert_eq!(resolution(lon, lat, true), export);
        }
    }

    #[test]
    fn bundled_geometry_matches_source_parts_and_never_crosses_world() {
        // 先頭の折れ線の2点目を原図と比較し、始点・差分・単位を検査する。
        for (scale, parts, points, second) in [
            (110, 134, 5128, [-163.105801, -78.223339]),
            (50, 1429, 60416, [179.848145, -16.214258]),
            (10, 4133, 410713, [59.678559, -67.394138]),
        ] {
            let coast = lines(scale);
            assert!(std::ptr::eq(coast, lines(scale)));
            assert_eq!(coast.len(), parts);
            assert_eq!(coast[0][1], second);
            assert_eq!(coast.iter().map(Vec::len).sum::<usize>(), points);
            for part in coast {
                assert!(part.len() >= 2);
                assert!(part.iter().all(|[x, y]| x.abs() <= 180. && y.abs() <= 90.));
                assert!(
                    part.windows(2)
                        .all(|p| p[0] != p[1] && (p[0][0] - p[1][0]).abs() < 10.)
                );
            }
        }
    }

    #[test]
    fn land_rings_are_closed_at_the_dateline() {
        for scale in [110, 50, 10] {
            let rings = rings(scale);
            assert!(!rings.is_empty());
            assert!(rings.iter().all(|ring| {
                ring.len() >= 4
                    && ring.first() == ring.last()
                    && ring.iter().flatten().all(|v| v.is_finite())
            }));
        }
        // 高解像度でも南極点までつないで閉じる。
        assert!(rings(10).iter().any(|ring| {
            ring.iter()
                .any(|[lon, lat]| *lat == -90. && lon.abs() == 180.)
                && ring.len() > 5000
        }));
    }

    #[test]
    fn laea_antipode_does_not_invert_land_and_sea() -> Result<()> {
        for center in [[120., -45.], [120., -30.], [120., -12.], [0.001, 89.999]] {
            let map = Map::new(
                Projection::LambertAzimuthalEqualArea,
                crate::view::WORLD,
                [0., 0., 600., 600.],
                Some(center),
            )?;
            for export in [false, true] {
                let key = Key::new(&map, 1., export, 0, Some([1, 2, 3]));
                let image = ImageSurface::create(Format::ARgb32, 600, 600)?;
                fill(&Context::new(&image)?, &map, &key, RASTER_PATH_TOLERANCE)?;
                let pixels = image.take_data()?;
                for (lon, lat, land) in [
                    (20., 20., true),
                    (95., 45., true),
                    (80., -20., false),
                    (-150., -45., false),
                ] {
                    let [x, y] = map.forward(lon, lat).unwrap();
                    let i = (y as usize * 600 + x as usize) * 4;
                    let alpha = u32::from_ne_bytes(pixels[i..i + 4].try_into()?) >> 24;
                    assert_eq!(
                        alpha,
                        if land { 255 } else { 0 },
                        "{lon}, {lat}, {:?}",
                        map.center
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn continents_and_antarctica_are_filled_at_both_output_resolutions() -> Result<()> {
        let map = Map::new(
            Projection::PlateCarree,
            crate::view::WORLD,
            [0., 0., 1440., 720.],
            None,
        )?;
        for export in [false, true] {
            let key = Key::new(&map, 1., export, 0, Some([1, 2, 3]));
            let image = ImageSurface::create(Format::ARgb32, 1440, 720)?;
            let cr = Context::new(&image)?;
            fill(&cr, &map, &key, RASTER_PATH_TOLERANCE)?;
            drop(cr);
            let pixels = image.take_data()?;
            let land = |[lon, lat]: [f64; 2]| {
                let [x, y] = map.forward(lon, lat).unwrap();
                let i = (y as usize * 1440 + x as usize) * 4;
                u32::from_ne_bytes(pixels[i..i + 4].try_into().unwrap()) == 0xff01_0203
            };
            for p in [
                [95., 45.],
                [20., 20.],
                [-110., 40.],
                [-60., -10.],
                [130., -25.],
                [0., -88.],
                [140., -88.],
                [-100., -88.],
                [-178., 67.],
                [178., 67.],
            ] {
                assert!(land(p), "陸 {p:?} export={export}");
            }
            for p in [
                [80., -20.],
                [-150., -45.],
                [177., 0.],
                [-150., -67.],
                [0., -60.],
            ] {
                assert!(!land(p), "海 {p:?} export={export}");
            }
        }
        Ok(())
    }

    #[test]
    fn coastline_contrasts_with_light_dark_and_split_palettes() {
        assert_eq!(line_gray(&[[248, 254, 239], [240; 3]]), 0);
        assert_eq!(line_gray(&[[8, 15, 20], [32; 3]]), 255);
        let middle = line_gray(&[[0; 3], [255; 3]]);
        assert!((116..=119).contains(&middle));
        assert_eq!(middle, line_gray(&[[255; 3], [0; 3]]));
    }

    #[test]
    fn coastline_has_one_gray_stroke_on_every_output() -> Result<()> {
        let map = Map::new(
            Projection::PlateCarree,
            [115., 155., 15., 55.],
            [0., 0., 400., 400.],
            None,
        )?;
        for (export, vector) in [(false, false), (true, false), (true, true)] {
            let image = ImageSurface::create(Format::ARgb32, 400, 400)?;
            let cr = Context::new(&image)?;
            let key = Key::new(&map, 1., export, 0, None);
            Cache::default().draw(&cr, &map, key, vector)?;
            drop(cr);
            let pixels = image.take_data()?;
            assert!(pixels.iter().any(|&v| v != 0));
            for pixel in pixels.as_chunks::<4>().0 {
                let [_, r, g, b] = u32::from_ne_bytes(*pixel).to_be_bytes();
                assert_eq!([r, g, b], [0; 3], "export={export}, vector={vector}");
            }
        }
        Ok(())
    }

    #[test]
    fn mask_keeps_the_coastline_visible_over_land() -> Result<()> {
        let map = Map::new(
            Projection::PlateCarree,
            [115., 155., 15., 55.],
            [0., 0., 512., 512.],
            None,
        )?;
        for (export, vector) in [(false, false), (true, false), (true, true)] {
            let image = ImageSurface::create(Format::ARgb32, 512, 512)?;
            let cr = Context::new(&image)?;
            let key = Key::new(&map, 1., export, 0, Some([0, 255, 0]));
            Cache::default().draw(&cr, &map, key, vector)?;
            drop(cr);
            let pixels = image.take_data()?;
            // 緑のマスクに黒の線を重ねると、線がかかった画素だけ緑成分が被覆率を下回る。
            let mut coast = false;
            let mut land = false;
            for pixel in pixels.as_chunks::<4>().0 {
                let [a, r, g, b] = u32::from_ne_bytes(*pixel).to_be_bytes();
                assert_eq!([r, b], [0, 0]);
                land |= g == 255;
                coast |= a == 255 && g < 128;
            }
            assert!(land && coast, "export={export}, vector={vector}");
        }
        Ok(())
    }

    #[test]
    fn land_mask_handles_dateline_and_polar_regions() -> Result<()> {
        for (projection, region) in [
            (Projection::PlateCarree, [170., 190., -20., 20.]),
            (Projection::NorthPolarStereo, [-30., 330., 40., 80.]),
            (Projection::SouthPolarStereo, [-30., 330., -80., -40.]),
        ] {
            let map = Map::new(projection, region, [10., 20., 1000., 600.], None)?;
            let image = ImageSurface::create(Format::Rgb24, 1024, 640)?;
            let cr = Context::new(&image)?;
            Cache::default().draw(
                &cr,
                &map,
                Key::new(&map, 1., false, 0, Some([1, 2, 3])),
                false,
            )?;
            drop(cr);
            assert!(image.take_data()?.iter().any(|&byte| byte != 0));
        }
        Ok(())
    }
}
