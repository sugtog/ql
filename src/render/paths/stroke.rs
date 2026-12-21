//! 画面の等値線。丸い端点と折れ点、縁と線をPDFと同じ順序で合成する。
use super::Point;
use crate::{render::outline_color, theme::Color, view::ContourStyle};
use anyhow::Result;
use cairo::{Context, Format, ImageSurface, SurfaceType};
use rayon::prelude::*;

/// 論理画素から出力先の座標への変換を1回だけ行い、画面・PDF・PNGで共有する。
#[derive(Clone, Copy)]
pub(super) struct Stroke {
    pub ink: Color,
    pub outline: Color,
    pub halo: f64,
    pub dash: [f64; 2],
    normal: f64,
}

impl Stroke {
    pub fn new(style: ContourStyle, unit: f64) -> Self {
        // 太線でも丸い端点の間に十分な空白を残し、負の破線をつなげない。
        let extra = (style.width - 1.).max(0.);
        Self {
            ink: style.color,
            outline: outline_color(style.color),
            halo: 0.65 * unit,
            dash: [(5.5 + extra) * unit, (4. + extra) * unit],
            normal: style.width * unit,
        }
    }

    pub fn width(self, level: f64) -> f64 {
        // 既定では通常線を0.85 px、ゼロ線を1.25 pxにする。
        if level == 0. {
            self.normal * (1.25 / 0.85)
        } else {
            self.normal
        }
    }
}

// 隣接する行の交点は近いため、各スレッドが小さい帯を担当する。
const ROWS: usize = 48;
#[derive(Clone, Copy)]
struct Segment {
    a: [f32; 2],
    b: [f32; 2],
    radius: f32,
    line: u32,
}

pub(super) struct Lines {
    origin: Point,
    width: usize,
    height: usize,
    stroke: Stroke,
    line: u32,
    bands: Vec<Vec<Segment>>,
}
impl Lines {
    pub fn new(cr: &Context, [x, y, w, h]: [f64; 4], stroke: Stroke) -> Option<Self> {
        if cr.target().type_() != SurfaceType::Image
            || cr.matrix() != cairo::Matrix::identity()
            || w * h > 12_000_000.
        {
            return None;
        }
        let origin = [x.floor(), y.floor()];
        let width = ((x + w).ceil() - origin[0]) as usize;
        let height = ((y + h).ceil() - origin[1]) as usize;
        Some(Self {
            line: 0,
            origin,
            width,
            height,
            stroke,
            bands: vec![Vec::new(); height.div_ceil(ROWS)],
        })
    }

    pub fn add(&mut self, paths: &[Vec<Point>], level: f64) {
        self.line += 1;
        let radius = (self.stroke.width(level) * 0.5) as f32;
        // 画素中心からの距離を計算できるよう原点を半画素ずらす。
        let at = |[x, y]: Point| {
            [
                (x - self.origin[0] - 0.5) as f32,
                (y - self.origin[1] - 0.5) as f32,
            ]
        };
        let pad = radius + self.stroke.halo as f32 + 0.5;
        let mut push = |a, b| {
            let (a, b) = (at(a), at(b));
            let top = ((a[1].min(b[1]) - pad) as usize / ROWS).min(self.bands.len());
            let end = ((a[1].max(b[1]) + pad) as usize / ROWS + 1).min(self.bands.len());
            for band in &mut self.bands[top..end] {
                band.push(Segment {
                    a,
                    b,
                    radius,
                    line: self.line,
                });
            }
        };
        for path in paths {
            if level >= 0. {
                for edge in path.windows(2) {
                    push(edge[0], edge[1]);
                }
            } else {
                let reach = (self.width + self.height) as f64 + f64::from(pad);
                dashes(path, self.stroke.dash, self.origin, reach, &mut push);
            }
        }
    }

    pub fn paint(self, cr: &Context) -> Result<()> {
        if self.bands.iter().all(Vec::is_empty) {
            return Ok(());
        }
        let w = self.width;
        let mut img = ImageSurface::create(Format::ARgb32, w as i32, self.height as i32)?;
        let stroke = self.stroke;
        let halo = stroke.halo as f32;
        img.data()?
            .par_chunks_mut(w * ROWS * 4)
            .zip(&self.bands)
            .enumerate()
            .for_each_init(
                || vec![f32::INFINITY; w * ROWS],
                |mask, (i, (bytes, band))| {
                    let px = bytes.as_chunks_mut::<4>().0;
                    for path in band.chunk_by(|a, b| a.line == b.line) {
                        let mut spans = [(w, 0); ROWS];
                        let r = path[0].radius;
                        for &line in path {
                            line.distances(i * ROWS, w, halo, &mut mask[..px.len()], &mut spans);
                        }
                        // 線分のない範囲は読み出しも初期化も不要。
                        for (j, (x, end)) in spans.into_iter().enumerate() {
                            if end > x {
                                let span = j * w + x..j * w + end;
                                blend(&mut mask[span.clone()], &mut px[span], r, stroke);
                            }
                        }
                    }
                },
            );
        cr.set_source_surface(&img, self.origin[0], self.origin[1])?;
        cr.paint()?;
        Ok(())
    }
}

// 負の等値線。折れ点で破線の位相をリセットしない。
fn dashes(
    path: &[Point],
    pattern: [f64; 2],
    origin: Point,
    reach: f64,
    push: &mut impl FnMut(Point, Point),
) {
    let mut ink = true;
    let mut left = pattern[0];
    for edge in path.windows(2) {
        let [x, y] = edge[0];
        let (dx, dy) = (edge[1][0] - x, edge[1][1] - y);
        let total = dx.hypot(dy);
        let (mut offset, mut len) = (0., total);
        if total > reach {
            // 断面を拡大すると線分が図外まで伸びる。見えない完全な周期を
            // 両端から取り除けば、図内の位相を変えずに処理量を抑えられる。
            let period = pattern[0] + pattern[1];
            let skip = |[x, y]: Point, limit: f64| {
                let gap = (x - origin[0]).hypot(y - origin[1]) - reach;
                (gap.clamp(0., limit) / period).floor() * period
            };
            offset = skip(edge[0], total);
            len = (total - offset).max(0.);
            len -= skip(edge[1], len);
        }
        let mut start = 0.;
        let p = |s: f64| {
            let t = (offset + s) / total;
            [x + dx * t, y + dy * t]
        };
        while start + left <= len {
            if ink {
                push(p(start), p(start + left));
            }
            start += left;
            ink = !ink;
            left = pattern[usize::from(!ink)];
        }
        if ink && start < len {
            push(p(start), p(len));
        }
        left -= len - start;
    }
}

impl Segment {
    fn distances(
        self,
        base: usize,
        width: usize,
        halo: f32,
        mask: &mut [f32],
        spans: &mut [(usize, usize)],
    ) {
        let [x, y] = self.a;
        let [x1, y1] = self.b;
        let pad = self.radius + halo + 0.5;
        let left = ((x.min(x1) - pad).ceil() as usize).min(width);
        let right = ((x.max(x1) + pad) as usize).saturating_add(1).min(width);
        let top = ((y.min(y1) - pad).ceil() as usize).max(base);
        let bottom = ((y.max(y1) + pad) as usize)
            .saturating_add(1)
            .min(base + mask.len() / width);
        let (dx, dy) = (x1 - x, y1 - y);
        let inv = (dx * dx + dy * dy).max(f32::MIN_POSITIVE).recip();
        for j in top..bottom {
            let py = j as f32 - y;
            let row = (j - base) * width;
            let span = &mut spans[j - base];
            span.0 = span.0.min(left);
            span.1 = span.1.max(right);
            // 4画素ずつまとめると同じ行の射影をベクトル化できる。
            let update = |m: &mut f32, px: f32| {
                let t = ((px * dx + py * dy) * inv).clamp(0., 1.);
                let (u, v) = (px - t * dx, py - t * dy);
                *m = m.min(u * u + v * v);
            };
            let (quads, tail) = mask[row + left..row + right].as_chunks_mut::<4>();
            let mut start = left as f32 - x;
            for quad in quads {
                for (i, m) in quad.iter_mut().enumerate() {
                    update(m, start + i as f32);
                }
                start += 4.;
            }
            for (i, m) in tail.iter_mut().enumerate() {
                update(m, start + i as f32);
            }
        }
    }
}

fn blend(mask: &mut [f32], pixels: &mut [[u8; 4]], r: f32, stroke: Stroke) {
    let edge = r + stroke.halo as f32 + 0.5;
    for (m, p) in mask.iter_mut().zip(pixels) {
        let d = std::mem::replace(m, f32::INFINITY);
        if d >= edge * edge {
            continue;
        }
        let dist = d.sqrt();
        // 境界の前後半画素で被覆率を補間し、乗算済み ARGB32 に合成。
        let ink = (0.5 + r - dist).clamp(0., 1.).min(2. * r);
        let border = (edge - dist).clamp(0., 1.) * (1. - ink);
        let alpha = ink + border;
        let old = u32::from_ne_bytes(*p);
        let a = (alpha * 255. + (1. - alpha) * (old >> 24) as f32 + 0.5) as u32;
        let channel = |i: usize, shift: u32| {
            let prev = ((old >> shift) & 255) as f32;
            (ink * f32::from(stroke.ink[i])
                + border * f32::from(stroke.outline[i])
                + (1. - alpha) * prev
                + 0.5) as u32
        };
        *p = ((a << 24) | (channel(0, 16) << 16) | (channel(1, 8) << 8) | channel(2, 0))
            .to_ne_bytes();
    }
}

#[cfg(test)]
#[test]
fn screen_strokes_keep_dash_phase_halo_and_order_across_bands() -> Result<()> {
    let mut img = ImageSurface::create(Format::Rgb24, 128, 77)?;
    let cr = Context::new(&img)?;
    cr.set_source_rgb(0., 0., 1.);
    cr.paint()?;
    let mut lines = Lines::new(
        &cr,
        [0., 0., 128., 77.],
        Stroke::new(ContourStyle::default(), 2.),
    )
    .unwrap();
    let y = ROWS as f64 - 0.5;
    lines.add(&[vec![[-189999.5, y], [8.5, y], [110.5, y]]], -1.);
    lines.add(&[vec![[90.5, 0.5], [90.5, 76.5]]], 0.);
    lines.add(&[vec![[0.5, 15.5], [127.5, 15.5]]], 1.);
    lines.paint(&cr)?;
    drop(cr);
    let data = img.data()?;
    let px =
        |x: usize, y: usize| u32::from_ne_bytes(data.as_chunks::<4>().0[y * 128 + x]) & 0xffffff;
    assert_eq!(px(5, ROWS - 1), 0);
    assert_eq!(px(15, ROWS - 1), 0xff);
    assert_eq!(px(23, ROWS - 1), 0);
    // 2倍表示では通常線の中心から2画素目まで白縁が薄く残り、3画素目は背景になる。
    let fringe = px(5, ROWS + 1);
    assert!((150..=180).contains(&(fringe >> 16)));
    assert_eq!(fringe & 255, 255);
    assert_eq!(px(5, ROWS + 2), 0xff);
    // ゼロ線は2.5画素幅。中心の隣は75%の黒、通常線と交わるところは縁が上。
    assert_eq!(px(91, ROWS), 0x404040);
    assert_eq!(px(90, 13), 0xa6a6a6);
    assert_eq!(px(90, 15), 0);
    Ok(())
}

#[cfg(test)]
#[test]
fn custom_colours_keep_their_channels_and_wide_dashes_keep_a_gap() {
    let pen = Stroke::new(
        ContourStyle {
            color: [255, 204, 68],
            width: 6.,
            labels: false,
        },
        1.,
    );
    assert!(pen.dash[1] > pen.width(-1.) + 2. * pen.halo);
    assert_eq!(pen.outline, [12, 19, 30]);
    let mut pixels = [[0; 4]; 3];
    let mut mask = [0., 9., 25.];
    blend(&mut mask, &mut pixels, 3., pen);
    assert_eq!(u32::from_ne_bytes(pixels[0]), 0xffffcc44);
    // 線の境界では、黄色と暗い縁色の各成分を半分ずつ混ぜる。
    assert_eq!(u32::from_ne_bytes(pixels[1]), 0xff867031);
    assert_eq!(pixels[2], [0; 4]);
}
