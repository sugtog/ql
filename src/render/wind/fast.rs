//! 矢印の周囲だけ被覆率を計算し、地図の上に合成する。
//! 重なる矢印、枠に掛かるもの、無風の記号は PDF と同じ Cairo パスに残す。
use super::{Arrow, HALO_ALPHA, HALO_RADIUS, Rect, polygon};
use crate::theme::{Color, pixel};
use ab_glyph_rasterizer::{Point, Rasterizer, point};
use anyhow::Result;
use rayon::prelude::*;

struct Patch {
    arrow: Arrow,
    vertices: [Point; 7],
    bounds: [usize; 4],
    cairo: bool,
}

pub(super) fn paint(
    img: &mut cairo::ImageSurface,
    arrows: &mut Vec<Arrow>,
    [x, y, w, h]: Rect,
    u: f64,
    ink: Color,
    halo: Color,
) -> Result<()> {
    let stride = img.stride() as usize / 4;
    let rows = img.height() as usize;
    let mut patches: Vec<_> = arrows
        .drain(..)
        .map(|arrow @ ([cx, cy], [dx, dy])| {
            let tiny = dx.hypot(dy) < u;
            // 無風の円も含め、縁と半透明の画素までの重なりを判定する。
            let v = if tiny {
                [[cx, cy]; 7]
            } else {
                polygon([cx, cy], [dx, dy], u)
            };
            let mut min = [cx, cy];
            let mut max = min;
            for p in v {
                for j in 0..2 {
                    min[j] = min[j].min(p[j]);
                    max[j] = max[j].max(p[j]);
                }
            }
            let pad = (HALO_RADIUS + if tiny { 2. } else { 0. }) * u;
            let bounds = [
                (min[0] - pad).floor(),
                (min[1] - pad).floor(),
                (max[0] + pad).ceil(),
                (max[1] + pad).ceil(),
            ];
            let [l, t, r, b] = bounds;
            Patch {
                arrow,
                vertices: v.map(|[a, b]| point((a - l) as f32, (b - t) as f32)),
                bounds: bounds.map(|n| n as usize),
                cairo: tiny
                    || l < x.max(0.)
                    || t < y.max(0.)
                    || r > (x + w).min(img.width() as f64)
                    || b > (y + h).min(rows as f64),
            }
        })
        .collect();
    patches.sort_unstable_by_key(|p| p.bounds[1]);
    for i in 0..patches.len() {
        let (seen, rest) = patches.split_at_mut(i + 1);
        let [x, _, r, b] = seen[i].bounds;
        for next in rest {
            let [l, t, right, _] = next.bounds;
            if t >= b {
                break;
            }
            if x < right && l < r {
                seen[i].cairo = true;
                next.cairo = true;
            }
        }
    }
    arrows.extend(patches.iter().filter(|p| p.cairo).map(|p| p.arrow));
    patches.retain(|p| !p.cairo);
    if patches.is_empty() {
        return Ok(());
    }
    let color = |c| pixel(c).to_ne_bytes().map(f32::from);
    // Cairo の RGB24 はネイティブ順の 0x00RRGGBB。
    let first = usize::from(cfg!(target_endian = "big"));
    let (ink, halo) = (color(ink), color(halo));
    let band_rows = rows.div_ceil((patches.len() / 64).clamp(1, 4));
    let mut bytes = img.data()?;
    let px = bytes.as_chunks_mut::<4>().0;
    px.par_chunks_mut(band_rows * stride)
        .enumerate()
        .for_each(|(i, band)| {
            let top = i * band_rows;
            let bottom = top + band.len() / stride;
            let mut fill = Vec::new();
            let mut raster = Rasterizer::new(0, 0);
            for p in &patches {
                let [x, y, r, b] = p.bounds;
                if b <= top || y >= bottom {
                    continue;
                }
                let (w, h) = (r - x, b - y);
                let vertices = p.vertices;
                raster.reset(w, h);
                let mut prev = vertices[6];
                for v in vertices {
                    raster.draw_line(prev, v);
                    prev = v;
                }
                fill.clear();
                fill.reserve(w * h);
                raster.for_each_pixel(|_, a| fill.push(a));
                raster.clear();
                outline(&mut raster, vertices, (HALO_RADIUS * u) as f32);
                raster.for_each_pixel(|idx, cov| {
                    if cov < 0.001 {
                        return;
                    }
                    let row = y + idx / w;
                    if row < top || row >= bottom {
                        return;
                    }
                    let pixel = &mut band[(row - top) * stride + x + idx % w];
                    let a = fill[idx].min(1.);
                    let b = cov.min(1.) * HALO_ALPHA as f32 * (1. - a);
                    for i in first..first + 3 {
                        pixel[i] =
                            (ink[i] * a + halo[i] * b + f32::from(pixel[i]) * (1. - a - b) + 0.5)
                                as u8;
                    }
                });
            }
        });
    Ok(())
}

fn unit(v: Point) -> Point {
    let k = (v.x * v.x + v.y * v.y).sqrt().recip();
    point(v.x * k, v.y * k)
}

// 辺の法線方向に半線幅だけ広げる。矢羽の付け根は交点、凸角は丸い継ぎ目。
fn outline(raster: &mut Rasterizer, v: [Point; 7], radius: f32) {
    let normal = std::array::from_fn::<_, 7, _>(|i| {
        let edge = v[(i + 1) % 7] - v[i];
        unit(point(-edge.y, edge.x))
    });
    let shift = |p: Point, n: Point| p + point(n.x * radius, n.y * radius);
    let mut prev = shift(v[6], normal[6]);
    for i in 0..7 {
        let mut emit = |n| {
            let p = shift(v[i], n);
            raster.draw_line(prev, p);
            prev = p;
        };
        let (a, b) = (normal[(i + 6) % 7], normal[i]);
        if i == 1 || i == 5 {
            let den = 1. + a.x * b.x + a.y * b.y;
            emit(point((a.x + b.x) / den, (a.y + b.y) / den));
        } else {
            let mid = unit(a + b);
            for n in [a, unit(a + mid), mid, unit(mid + b), b] {
                emit(n)
            }
        }
    }
}
