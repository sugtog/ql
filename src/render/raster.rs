//! 塗りの高速経路。投影と格子検索は画角が変わったときだけ行う。
//! 階級化の前に、元の格子上でベクター出力と同じ等値境界を求める。
use super::geometry::{Geometry, cell_bounds, time_gap, time_step};
use crate::{
    color::{Scale, lower_cut, upper_cut},
    contour,
    projection::Projection,
    view::{Axis, Dimension, Frame, Mode},
};
use anyhow::Result;
use cairo::{Context, ImageSurface};
use rayon::prelude::*;
use std::sync::Arc;

mod gpu;
pub(super) mod pool;
mod regular;
mod wire;

pub(crate) use wire::Wire;

#[derive(Clone, Copy, Debug)]
struct Location {
    index: u32,
    fraction: f32,
}
impl Location {
    const OUT: Self = Self {
        index: u32::MAX,
        fraction: 0.,
    };

    // 格子端の半セルでは端の値を複製する。隣の行の欠測は影響させない。
    fn neighbor(self, len: usize) -> usize {
        let next = self.index as usize + usize::from(self.fraction > 0.);
        if next == len { 0 } else { next }
    }
}
struct Lookup<'a> {
    dim: &'a Dimension,
    limits: [f64; 2],
    ascending: bool,
    mesh: bool,
    time_step: f64,
}
impl<'a> Lookup<'a> {
    #[cfg(test)]
    fn new(dim: &'a Dimension, mesh: bool) -> Self {
        Self::with_step(dim, mesh, time_step(dim))
    }
    fn with_step(dim: &'a Dimension, mesh: bool, time_step: f64) -> Self {
        let ascending = dim.values.first() <= dim.values.last();
        let first = cell_bounds(dim, 0, time_step);
        let last = cell_bounds(dim, dim.values.len() - 1, time_step);
        let limits = if ascending {
            [first[0], last[1]]
        } else {
            [last[0], first[1]]
        };
        Self {
            dim,
            ascending,
            mesh,
            time_step,
            limits,
        }
    }
    fn at(&self, mut x: f64) -> Location {
        let v = &self.dim.values;
        let last = v.len() - 1;
        let [first_edge, end_edge] = self.limits;
        if self.dim.axis == Axis::Lon {
            x = first_edge + (x - first_edge).rem_euclid(360.);
        }
        if !self.dim.cyclic && (x < first_edge || x > end_edge) {
            return Location::OUT;
        }
        let idx = v.partition_point(|&a| if self.ascending { a <= x } else { a >= x });
        // 時間の欠落をまたがない。片側の標本の有効区間内だけは、その値を保つ。
        if self.mesh || (idx > 0 && idx <= last && time_gap(self.dim, idx, self.time_step)) {
            for i in [idx.saturating_sub(1), idx.min(last)] {
                let [a, b] = cell_bounds(self.dim, i, self.time_step);
                if a <= x && x <= b {
                    return Location {
                        index: i as u32,
                        fraction: 0.,
                    };
                }
            }
            return Location::OUT;
        }
        let (i, f) = if last == 0 {
            (0, 0.)
        } else if (idx == 0 || idx > last) && self.dim.cyclic {
            if idx == 0 {
                x += 360.
            }
            (last, (x - v[last]) / (v[0] + 360. - v[last]))
        } else if idx == 0 {
            (0, 0.)
        } else if idx > last {
            (last, 0.)
        } else {
            let d = v[idx] - v[idx - 1];
            (idx - 1, (x - v[idx - 1]) / d)
        };
        Location {
            index: i as u32,
            fraction: f.clamp(0., 1.) as f32,
        }
    }
}

/// 照会にも描画と同じ格子検索を使う。時間断面の等値線では最寄りの標本を返す。
pub fn nearest(d: &Dimension, loc: f64, mode: Mode) -> Option<usize> {
    nearest_with_step(d, loc, mode, time_step(d))
}
pub fn nearest_with_step(d: &Dimension, loc: f64, mode: Mode, step: f64) -> Option<usize> {
    if d.values.is_empty() {
        return None;
    }
    let p = Lookup::with_step(d, d.axis != Axis::Time || mode == Mode::Mesh, step).at(loc);
    if p.index == Location::OUT.index {
        None
    } else if p.fraction > 0.5 {
        Some(p.neighbor(d.values.len()))
    } else {
        Some(p.index as usize)
    }
}

#[derive(PartialEq)]
struct Key {
    region: [f64; 4],
    rect: [f64; 4],
    scales: [super::geometry::AxisScale; 2],
    center: Option<[f64; 2]>,
    parallels: Option<[f64; 2]>,
    projection: Option<Projection>,
    dims: [Dimension; 2],
    mesh: bool,
}
type Pixel = [u8; 4];
fn pixel([r, g, b]: [u8; 3]) -> Pixel {
    u32::from_be_bytes([255, r, g, b]).to_ne_bytes()
}

/// Scale::color と同じ半開区間にそろえる。最終階級だけは上限を含む。
struct Bands<C = Pixel> {
    cuts: Vec<f64>,
    colors: Vec<C>,
}
impl Bands {
    fn new(sc: &Scale) -> Self {
        let colors = std::iter::once(sc.under)
            .chain(sc.colors.iter().copied())
            .chain([sc.over])
            .map(pixel)
            .collect();
        Self::with_colors(sc, colors)
    }
}
impl<C> Bands<C> {
    fn with_colors(sc: &Scale, colors: Vec<C>) -> Self {
        let (&end, range) = sc.levels.split_last().unwrap();
        let mut cuts: Vec<_> = range.iter().copied().map(lower_cut).collect();
        cuts.push(upper_cut(end).next_up());
        Self { cuts, colors }
    }
    fn index(&self, v: f64) -> usize {
        self.cuts.partition_point(|&c| c <= v)
    }
    fn lo(&self, i: usize) -> f64 {
        if i == 0 {
            f64::NEG_INFINITY
        } else {
            self.cuts[i - 1]
        }
    }
    fn hi(&self, i: usize) -> f64 {
        self.cuts.get(i).copied().unwrap_or(f64::INFINITY)
    }
}

// 丸めが効く境界上の値は補間側に回す。欠測はこの条件を満たさない。
#[inline]
fn contains(lo: f64, hi: f64, v: [f32; 4]) -> bool {
    v.into_iter()
        .all(|x| lo < f64::from(x) && f64::from(x) < hi)
}

/// 走査中の階級。初期区間 [0, 0) は空なので、最初の値で必ず更新される。
#[derive(Default)]
struct Band<C = Pixel> {
    lo: f64,
    hi: f64,
    index: usize,
    color: C,
}
impl<C: Copy> Band<C> {
    fn includes(&self, value: f64) -> bool {
        self.lo <= value && value < self.hi
    }

    fn set(&mut self, sc: &Bands<C>, value: f64) {
        let i = sc.index(value);
        self.index = i;
        self.lo = sc.lo(i);
        self.hi = sc.hi(i);
        self.color = sc.colors[i];
    }
}

enum Samples {
    Regular(regular::Grid),
    Curved(Vec<[Location; 2]>),
}
pub struct Raster {
    key: Key,
    samples: Arc<Samples>,
    left: i32,
    top: i32,
    width: usize,
    height: usize,
}

/// 画面の Plate Carrée 塗りだけを階級 wire にする。非対応の投影・配色は
/// 既存の格子値 wire に戻し、保存・照会用の面をここでは変更しない。
pub(crate) fn wire(frame: &Frame, scale: &Scale, size: super::Size) -> Result<Option<Wire>> {
    if !matches!(frame.view.mode, Mode::Fill | Mode::Mesh)
        || frame.view.projection != Projection::PlateCarree
        || scale.cyclic
        || scale.colors.is_empty()
        || scale.levels.is_empty()
        || scale.levels.len() + 1 > 254
    {
        return Ok(None);
    }
    let g = size.geometry(frame)?;
    let mut cache = None;
    Raster::ensure(&mut cache, &g, frame);
    wire::encode(cache.as_ref().unwrap(), frame, scale)
}

impl Raster {
    pub fn ensure(cache: &mut Option<Self>, g: &Geometry, frame: &Frame) {
        let v = &frame.view;
        let mesh = v.mode == Mode::Mesh;
        let projection = g.map.as_ref().map(|m| m.projection);
        if let Some(Self { key: k, .. }) = cache
            && k.region == v.region
            && k.rect == g.rect
            && k.scales == g.scales
            && k.center == v.center
            && k.parallels == v.parallels
            && k.projection == projection
            && k.dims == frame.dims
            && k.mesh == mesh
        {
            return;
        }
        let key = Key {
            region: v.region,
            rect: g.rect,
            scales: g.scales,
            center: v.center,
            parallels: v.parallels,
            projection,
            dims: frame.dims.clone(),
            mesh,
        };
        let [x, y, w, h] = g.rect;
        let (left, top) = (x.floor() as i32, y.floor() as i32);
        let (width, height) = (
            (x + w).ceil() as usize - left as usize,
            (y + h).ceil() as usize - top as usize,
        );
        let lx = Lookup::with_step(&frame.dims[0], mesh, g.time_step);
        let ly = Lookup::with_step(&frame.dims[1], mesh, g.time_step);
        let px = |i: usize| left as f64 + i as f64 + 0.5;
        let py = |i: usize| top as f64 + i as f64 + 0.5;
        let samples = if projection.is_none() || projection == Some(Projection::PlateCarree) {
            let cols = (0..width)
                .map(|i| lx.at(g.scales[0].position((px(i) - x) / w)))
                .collect();
            let rows = (0..height)
                .map(|i| ly.at(g.scales[1].position(1. - (py(i) - y) / h)))
                .collect();
            Samples::Regular(regular::Grid::new(cols, rows, frame))
        } else {
            let mut cur = vec![[Location::OUT; 2]; height * width];
            cur.par_chunks_mut(width).enumerate().for_each(|(j, row)| {
                for (i, p) in row.iter_mut().enumerate() {
                    if let Some([a, b]) = g.inverse([px(i), py(j)]) {
                        *p = [lx.at(a), ly.at(b)]
                    }
                }
            });
            Samples::Curved(cur)
        };
        *cache = Some(Self {
            key,
            samples: Arc::new(samples),
            left,
            top,
            width,
            height,
        });
    }
    /// 矩形の描画面なら余白と塗りを一度に書く。風向は角度の折り返しが必要なため元の経路を使う。
    pub fn direct(
        &self,
        img: &mut ImageSurface,
        outline: &[Vec<[f64; 2]>],
        frame: &Frame,
        scale: &Scale,
        theme: &crate::theme::Theme,
    ) -> Result<bool> {
        let Samples::Regular(grid) = &*self.samples else {
            return Ok(false);
        };
        if scale.cyclic || scale.colors.is_empty() || self.width < 2 || self.height < 2 {
            return Ok(false);
        }
        if let Some(wire) = frame.display.as_ref().and_then(|d| d.raster.as_ref()) {
            wire.paint(img, self, scale, theme)?;
            if self.key.rect.iter().any(|v| v.fract() != 0.) {
                regular::antialias(
                    img,
                    img.stride() as usize / 4,
                    self.key.rect,
                    pixel(theme.canvas),
                    outline,
                )?;
            }
            return Ok(true);
        }
        if let Some(mut local) = self.gpu_image(frame, scale, theme)? {
            let stride = img.stride() as usize;
            let bg = pixel(theme.canvas);
            let mut target = img.data()?;
            for row in target.chunks_exact_mut(stride) {
                row.as_chunks_mut::<4>().0.fill(bg);
            }
            let local_stride = local.stride() as usize;
            let local = local.data()?;
            let (left, top) = (self.left.max(0) as usize, self.top.max(0) as usize);
            for (j, row) in local
                .chunks_exact(local_stride)
                .take(self.height)
                .enumerate()
            {
                let dst = (top + j) * stride + left * 4;
                target[dst..dst + self.width * 4].copy_from_slice(&row[..self.width * 4]);
            }
            drop(target);
            if self.key.rect.iter().any(|v| v.fract() != 0.) {
                regular::antialias(img, stride, self.key.rect, bg, outline)?;
            }
            return Ok(true);
        }
        grid.draw(img, self.key.rect, outline, frame, scale, theme)?;
        Ok(true)
    }

    fn gpu_image(
        &self,
        frame: &Frame,
        scale: &Scale,
        theme: &crate::theme::Theme,
    ) -> Result<Option<ImageSurface>> {
        gpu::paint(&gpu::Work {
            samples: &self.samples,
            width: self.width,
            height: self.height,
            field: &frame.layer(frame.view.var).values,
            nx: frame.nx(),
            ny: frame.ny(),
            mesh: self.key.mesh,
            scale,
            canvas: theme.canvas,
            missing: theme.missing,
        })
    }

    pub fn paint(
        &self,
        cr: &Context,
        frame: &Frame,
        scale: &Scale,
        theme: &crate::theme::Theme,
    ) -> Result<()> {
        let nx = frame.nx();
        let ny = frame.ny();
        let field = &frame.layer(frame.view.var).values;
        if let Some(img) = self.gpu_image(frame, scale, theme)? {
            cr.set_source_surface(&img, self.left as f64, self.top as f64)?;
            cr.paint()?;
            return Ok(());
        }
        let bands = (matches!(*self.samples, Samples::Curved(_))
            && !scale.cyclic
            && !scale.colors.is_empty())
        .then(|| Bands::new(scale));
        let get = |a: Location, b: Location, band: &mut Band| {
            if a.index == u32::MAX || b.index == u32::MAX {
                return pixel(theme.canvas);
            }
            let (i, j) = (a.index as usize, b.index as usize);
            let value = if self.key.mesh {
                field[j * nx + i] as f64
            } else {
                let ii = a.neighbor(nx);
                let jj = b.neighbor(ny);
                let v = [
                    field[j * nx + i],
                    field[j * nx + ii],
                    field[jj * nx + ii],
                    field[jj * nx + i],
                ];
                if bands.is_some() && contains(band.lo, band.hi, v) {
                    return band.color;
                }
                contour::interpolate(v, a.fraction as f64, b.fraction as f64, scale.cyclic)
            };
            if !value.is_finite() {
                pixel(theme.missing)
            } else if let Some(sc) = &bands {
                if !band.includes(value) {
                    band.set(sc, value)
                }
                band.color
            } else {
                pixel(scale.color(value))
            }
        };
        let mut img = pool::screen_image(self.width as u32, self.height as u32)?;
        img.data()?
            .as_chunks_mut::<4>()
            .0
            .par_chunks_mut(self.width)
            .enumerate()
            .for_each(|(j, row)| {
                let mut band = Band::default();
                match &*self.samples {
                    Samples::Regular(regular::Grid { cols, rows, .. }) => {
                        for (out, &col) in row.iter_mut().zip(cols) {
                            *out = get(col, rows[j], &mut band)
                        }
                    }
                    Samples::Curved(cur) => {
                        for (out, &[a, b]) in row.iter_mut().zip(&cur[j * self.width..]) {
                            *out = get(a, b, &mut band)
                        }
                    }
                }
            });
        cr.set_source_surface(&img, self.left as f64, self.top as f64)?;
        cr.paint()?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use cairo::Format;

    #[test]
    fn section_zoom_rebuilds_sampling_positions() -> Result<()> {
        let mut frame = Frame::default();
        frame.view.mode = Mode::Mesh;
        frame.view.axes = [Axis::Time, Axis::Z];
        frame.dims[0].axis = Axis::Time;
        frame.dims[0].values = vec![0., 1., 2., 3.];
        frame.dims[1].axis = Axis::Z;
        frame.dims[1].values = vec![1000., 850.];
        let mut cache = None;
        for (range, reverse, first) in [
            (None, false, 0),
            (Some([2., 3.]), false, 2),
            (Some([2., 3.]), true, 3),
        ] {
            frame.view.zoom[Axis::Time as usize] = range;
            frame.view.reverse_time = reverse;
            let g = Geometry::new(&frame, [0., 0., 80., 60.])?;
            Raster::ensure(&mut cache, &g, &frame);
            let Samples::Regular(grid) = &*cache.as_ref().unwrap().samples else {
                unreachable!()
            };
            assert_eq!(grid.cols[0].index, first);
        }
        Ok(())
    }

    /// 直接書き込みでも、欠測・日付変更線・閾値・小数画素の端を従来の経路とそろえる。
    #[test]
    fn direct_matches_clipped_raster() -> Result<()> {
        use crate::view::{Layer, View};
        let mut frame = Frame {
            view: View {
                region: [-30., 330., -90., 90.],
                ..Default::default()
            },
            dims: [
                Dimension {
                    axis: Axis::Lon,
                    values: vec![0., 90., 180., 270.],
                    cyclic: true,
                    ..Default::default()
                },
                Dimension {
                    axis: Axis::Lat,
                    values: vec![-70., -10., 0., 55.],
                    ..Default::default()
                },
            ],
            layers: vec![Layer {
                values: vec![
                    -1.5,
                    -1.,
                    -0.7,
                    -0.6,
                    0.,
                    f32::NAN,
                    0.12,
                    0.13,
                    0.2,
                    0.21,
                    0.19,
                    0.22,
                    f32::NAN,
                    f32::NAN,
                    0.7,
                    1.5,
                ]
                .into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let scale = crate::color::scale(
            &Default::default(),
            false,
            -1.5,
            1.5,
            None,
            Some([-0.7, 0.7, 0.1]),
        )?;
        let mut cache = None;
        for mode in [Mode::Fill, Mode::Mesh] {
            frame.view.mode = mode;
            for rect in [
                [5., 4., 170., 85.],
                [2.0791015625, 3.5, 162.953125, 92.],
                [10., 2., 2.9, 2.],
            ] {
                let g = Geometry::new(&frame, rect)?;
                let outline = g.outline();
                Raster::ensure(&mut cache, &g, &frame);
                let r = cache.as_ref().unwrap();
                let theme = crate::theme::theme(mode == Mode::Fill);
                let mut dest = pool::screen_image(180, 104)?;
                dest.data()?.fill(0x7f);
                assert!(r.direct(&mut dest, &outline, &frame, &scale, theme)?);
                let mut original = ImageSurface::create(Format::Rgb24, 180, 104)?;
                let cr = Context::new(&original)?;
                crate::render::rgb(&cr, theme.canvas);
                cr.paint()?;
                cr.set_fill_rule(cairo::FillRule::EvenOdd);
                for ring in &outline {
                    crate::render::path(&cr, ring, true);
                }
                cr.clip();
                r.paint(&cr, &frame, &scale, theme)?;
                drop(cr);
                assert!(
                    dest.data()?[..] == original.data()?[..],
                    "{mode:?} {rect:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn outer_half_cells_keep_the_valid_edge_row() -> Result<()> {
        use crate::view::{Layer, View};
        let f = Frame {
            view: View {
                region: [-0.5, 1.5, -0.5, 2.5],
                ..Default::default()
            },
            dims: [
                Dimension {
                    axis: Axis::Lon,
                    values: vec![0., 1.],
                    ..Default::default()
                },
                Dimension {
                    axis: Axis::Lat,
                    values: vec![0., 1., 2.],
                    ..Default::default()
                },
            ],
            layers: vec![Layer {
                values: vec![1., 1., f32::NAN, f32::NAN, 2., 2.].into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let scale = crate::color::scale(&Default::default(), false, 1., 2., None, None)?;
        let g = Geometry::new(&f, [0., 0., 4., 6.])?;
        let mut r = None;
        Raster::ensure(&mut r, &g, &f);
        let mut img = ImageSurface::create(Format::Rgb24, 4, 6)?;
        r.unwrap()
            .paint(&Context::new(&img)?, &f, &scale, crate::theme::theme(false))?;
        let data = img.data().unwrap();
        for (row, value) in [(0, 2.), (2, f64::NAN), (5, 1.)] {
            let offset = (row * 4 + 1) * 4;
            let [_, r, g, b] =
                u32::from_ne_bytes(data[offset..offset + 4].try_into()?).to_be_bytes();
            assert_eq!([r, g, b], scale.color(value));
        }
        Ok(())
    }
    #[test]
    fn monthly_and_missing_times() {
        let mut d = Dimension {
            axis: Axis::Time,
            values: vec![0., 31., 59.],
            ..Default::default()
        };
        let l = Lookup::new(&d, true);
        assert_eq!(l.at(15.45).index, 0);
        assert_eq!(l.at(15.55).index, 1);

        d.values = vec![0., 6., 12., 30., 36.];
        let l = Lookup::new(&d, true);
        assert_eq!(l.at(15.).index, 2);
        assert_eq!(l.at(15.1).index, Location::OUT.index);
        assert_eq!(l.at(27.).index, 3);
        assert_eq!(nearest(&d, 18., Mode::Mesh), None);
        assert_eq!(nearest(&d, 18., Mode::Fill), None);
        assert_eq!(Lookup::new(&d, false).at(18.).index, Location::OUT.index);

        d.bounds = vec![[0., 3.], [3., 9.], [9., 21.], [21., 33.], [33., 39.]];
        assert_eq!(Lookup::new(&d, true).at(18.).index, 2);
        // 明示した時間区間は中央値から推定した間隔より優先する。
        assert_eq!(nearest(&d, 18., Mode::Fill), Some(2));
        d.values = vec![0., 12.];
        d.bounds = vec![[0., 6.], [12., 18.]];
        for mode in [Mode::Fill, Mode::Mesh] {
            assert_eq!(nearest(&d, 0., mode), Some(0));
            assert_eq!(nearest(&d, 5., mode), Some(0));
            assert_eq!(nearest(&d, 9., mode), None);
            assert_eq!(nearest(&d, 12., mode), Some(1));
            assert_eq!(nearest(&d, 17., mode), Some(1));
        }
    }
    #[test]
    fn lookup_irregular_and_dateline() {
        let d = Dimension {
            axis: Axis::Lat,
            values: vec![-45., 0., 25., 80.],
            ..Default::default()
        };
        let l = Lookup::new(&d, false);
        assert_eq!(l.at(12.5).fraction, 0.5);
        assert_eq!(l.at(52.5).index, 2);
        let d = Dimension {
            axis: Axis::Lon,
            values: vec![0., 90., 180., 270.],
            cyclic: true,
            ..Default::default()
        };
        let l = Lookup::new(&d, false);
        assert_eq!(l.at(-22.5).index, 3);
        assert_eq!(l.at(-22.5).fraction, 0.75);
        let d = Dimension {
            axis: Axis::Z,
            values: vec![1000., 850., 700.],
            ..Default::default()
        };
        let l = Lookup::new(&d, false);
        assert_eq!(l.at(925.).fraction, 0.5);
        assert_eq!(Lookup::new(&d, true).at(870.).index, 1);
    }
}
