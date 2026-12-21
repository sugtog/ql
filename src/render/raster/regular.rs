//! 投影面の横・縦を独立に引ける場合。画素の間引きや値の近似はしない。
//! 4隅が同じ階級なら、三角形の内部の値も必ずその階級に入る。
//! 跨ぐ境界が1本なら、その境界との比較だけで色が決まる。
use super::{Band, Bands, Frame, Location, Pixel, Scale, contains, contour, pixel};
use crate::{render::geometry::Rect, theme::Theme};
use anyhow::Result;
use cairo::{Context, Format, ImageSurface};
use rayon::prelude::*;

/// 同じ2格子点の間にある連続画素。元格子上に一致した点は独立させ、隣の欠測を混ぜない。
struct Span {
    start: usize,
    end: usize,
    a: usize,
    b: usize,
}
fn spans(axis: &[Location], n: usize) -> Vec<Span> {
    let mut start = 0;
    axis.chunk_by(|a, b| a.index == b.index && (a.fraction == 0.) == (b.fraction == 0.))
        .map(|p| {
            let span = Span {
                start,
                end: start + p.len(),
                a: p[0].index as usize,
                b: p[0].neighbor(n),
            };
            start = span.end;
            span
        })
        .collect()
}

pub(super) struct Grid {
    pub cols: Vec<Location>,
    pub rows: Vec<Location>,
    x: Vec<Span>,
    y: Vec<Span>,
}

struct Paint<'a, C> {
    bands: Bands<C>,
    grid: &'a Grid,
    stride: usize,
    background: C,
    missing: C,
}
impl<C: Copy + Default> Paint<'_, C> {
    fn fill(&self, output: &mut [C], x0: usize, x1: usize, color: C) {
        if x1 > x0 {
            for row in output.chunks_mut(self.stride) {
                row[x0..x1].fill(color);
            }
        }
    }

    /// 原格子が画素より細かく、各セルが1画素にしか対応しない場合。
    fn scanline(&self, dst: &mut [C], y: f64, a: &[f32], b: &[f32], mesh: bool) {
        let sc = &self.bands;
        let mut band = Band::default();
        for ((p, span), col) in dst.iter_mut().zip(&self.grid.x).zip(&self.grid.cols) {
            let (i, ii) = (span.a, span.b);
            if i == u32::MAX as usize {
                *p = self.background;
                continue;
            }
            let value = if mesh {
                a[i] as f64
            } else {
                let v = [a[i], a[ii], b[ii], b[i]];
                contour::interpolate(v, col.fraction as f64, y, false)
            };
            if !value.is_finite() {
                *p = self.missing;
                continue;
            }
            if !band.includes(value) {
                band.set(sc, value);
            }
            *p = band.color;
        }
    }

    /// 同じ色が続く区間を最後にまとめて塗る。境界を含むセルだけ補間する。
    fn stripe(&self, output: &mut [C], ys: &[Location], a: &[f32], b: &[f32]) {
        let sc = &self.bands;
        let mut band = Band::default();

        let mut left = 0;
        for &Span {
            start,
            end,
            a: i,
            b: ii,
        } in &self.grid.x
        {
            if i == u32::MAX as usize {
                self.fill(output, left, start, band.color);
                self.fill(output, start, end, self.background);
                left = end;
                continue;
            }
            let v = [a[i], a[ii], b[ii], b[i]];
            if contains(band.lo, band.hi, v) {
                continue;
            }
            self.fill(output, left, start, band.color);
            let x = f64::from(v[0]);
            left = start;
            if !band.includes(x) {
                band.set(sc, x);
                if contains(band.lo, band.hi, v) {
                    continue;
                }
            }
            if x.is_finite() && v == [v[0]; 4] {
                continue;
            }
            let xs = &self.grid.cols[start..end];
            let Band {
                lo,
                hi,
                color,
                index: base,
            } = band;
            let cut = if contains(lo, sc.hi(base + 1), v) {
                Some((hi, color, sc.colors[base + 1]))
            } else if base > 0 && contains(sc.lo(base - 1), hi, v) {
                Some((lo, sc.colors[base - 1], color))
            } else {
                None
            };
            if let Some((threshold, below, above)) = cut {
                let interp = contour::finite_interpolator(v);
                for (row, y) in output.chunks_mut(self.stride).zip(ys) {
                    for (p, x) in row[start..end].iter_mut().zip(xs) {
                        *p = if interp(x.fraction as f64, y.fraction as f64) < threshold {
                            below
                        } else {
                            above
                        };
                    }
                }
            } else {
                for (row, y) in output.chunks_mut(self.stride).zip(ys) {
                    for (p, x) in row[start..end].iter_mut().zip(xs) {
                        let value =
                            contour::interpolate(v, x.fraction as f64, y.fraction as f64, false);
                        *p = if value.is_finite() {
                            sc.colors[sc.index(value)]
                        } else {
                            self.missing
                        };
                    }
                }
            }
            left = end;
        }
        self.fill(output, left, self.grid.cols.len(), band.color)
    }

    // 画面の色と転送する階級番号は同じ補間・欠測判定で求める。
    fn rows(&self, rows: &mut [C], left: usize, range: std::ops::Range<usize>, frame: &Frame) {
        let grid = self.grid;
        let (start, end) = (range.start, range.end);
        let right = left + grid.cols.len();
        let stride = self.stride;
        let field = &frame.layer(frame.view.var).values;
        let nx = frame.nx();
        for s in &grid.y[grid.y.partition_point(|r| r.end <= start)..] {
            if s.start >= end {
                break;
            }
            let from = s.start.max(start);
            let to = s.end.min(end);
            let dst = &mut rows[(from - start) * stride + left..(to - start - 1) * stride + right];
            if s.a == u32::MAX as usize {
                self.fill(dst, 0, grid.cols.len(), self.background);
            } else {
                let a = &field[s.a * nx..][..nx];
                let b = &field[s.b * nx..][..nx];
                if grid.x.len() == grid.cols.len() && to == from + 1 {
                    self.scanline(
                        dst,
                        grid.rows[from].fraction as f64,
                        a,
                        b,
                        frame.view.mode == crate::view::Mode::Mesh,
                    );
                } else {
                    self.stripe(dst, &grid.rows[from..to], a, b);
                }
            }
        }
    }
}
impl Grid {
    pub(super) fn classes<'a>(
        &'a self,
        frame: &'a Frame,
        sc: &Scale,
        canvas: u8,
        missing: u8,
    ) -> impl Fn(std::ops::Range<usize>, &mut [u8]) + Sync + 'a {
        let colors = (0..(sc.colors.len() + 2) as u8).collect();
        let paint = Paint {
            bands: Bands::with_colors(sc, colors),
            grid: self,
            stride: self.cols.len(),
            background: canvas,
            missing,
        };
        move |rows, output| paint.rows(output, 0, rows, frame)
    }

    pub fn new(cols: Vec<Location>, rows: Vec<Location>, frame: &Frame) -> Self {
        Self {
            x: spans(&cols, frame.nx()),
            y: spans(&rows, frame.ny()),
            cols,
            rows,
        }
    }
    pub fn draw(
        &self,
        img: &mut ImageSurface,
        rect: Rect,
        outline: &[Vec<[f64; 2]>],
        frame: &Frame,
        sc: &Scale,
        theme: &Theme,
    ) -> Result<()> {
        let stride = img.stride() as usize / 4;
        let (left, top) = (rect[0].floor() as usize, rect[1].floor() as usize);
        let (right, bottom) = (left + self.cols.len(), top + self.rows.len());
        let paint = Paint {
            bands: Bands::new(sc),
            grid: self,
            stride,
            background: pixel(theme.canvas),
            missing: pixel(theme.missing),
        };
        let mut bytes = img.data()?;
        let pixels = bytes.as_chunks_mut::<4>().0;
        // 行を分担し、余白と図を同じ最終バッファに書く。塗った面全体の二重転送を防ぐ。
        const TILE: usize = 16;
        pixels
            .par_chunks_mut(stride * TILE)
            .enumerate()
            .for_each(|(k, chunk)| {
                let first = k * TILE;
                let last = first + chunk.len() / stride;
                if last <= top || bottom <= first {
                    chunk.fill(paint.background);
                    return;
                }
                let start = first.max(top);
                let end = last.min(bottom);
                chunk[..(start - first) * stride].fill(paint.background);
                chunk[(end - first) * stride..].fill(paint.background);
                let rows = &mut chunk[(start - first) * stride..(end - first) * stride];
                for row in rows.chunks_mut(stride) {
                    row[..left].fill(paint.background);
                    row[right..].fill(paint.background);
                }
                let (start, end) = (start - top, end - top);
                paint.rows(rows, left, start..end, frame);
            });
        if rect.iter().any(|v| v.fract() != 0.) {
            drop(bytes);
            antialias(img, stride, rect, paint.background, outline)?;
        }
        Ok(())
    }
}

// 端の半透明画素だけ Cairo のクリップを通す。内部の大きな塗り画像は転送しない。
pub(super) fn antialias(
    img: &mut ImageSurface,
    stride: usize,
    [x, y, w, h]: Rect,
    bg: Pixel,
    outline: &[Vec<[f64; 2]>],
) -> Result<()> {
    let (left, top) = (x.floor() as usize, y.floor() as usize);
    let (right, bottom) = ((x + w).ceil() as usize - 1, (y + h).ceil() as usize - 1);
    let mut edges = Vec::with_capacity(4);
    {
        let mut bytes = img.data()?;
        let pixels = bytes.as_chunks_mut::<4>().0;
        for (x0, y0, n, inc) in [
            (left, top, right - left + 1, 1),
            (left, bottom, right - left + 1, 1),
            (left, top + 1, bottom - top - 1, stride),
            (right, top + 1, bottom - top - 1, stride),
        ] {
            if n == 0 {
                continue;
            }
            let (w, h) = if inc == 1 { (n, 1) } else { (1, n) };
            let data = (0..n)
                .map(|i| std::mem::replace(&mut pixels[y0 * stride + x0 + i * inc], bg))
                .collect::<Vec<_>>()
                .into_flattened();
            let edge = ImageSurface::create_for_data(
                data,
                Format::Rgb24,
                w as i32,
                h as i32,
                w as i32 * 4,
            )?;
            edges.push((x0 as f64, y0 as f64, edge));
        }
    }
    let cr = Context::new(img)?;
    for ring in outline {
        crate::render::path(&cr, ring, true);
    }
    cr.set_fill_rule(cairo::FillRule::EvenOdd);
    cr.clip();
    for (ex, ey, e) in edges {
        cr.set_source_surface(&e, ex, ey)?;
        cr.paint()?;
    }
    Ok(())
}
