//! 画面、PNG、PDF で図のレイアウトと数値から色への対応を共有する。
pub mod geometry;
pub mod labels;
pub mod names;
mod paths;
mod raster;
mod reference;
pub(crate) mod series;
#[cfg(test)]
mod tests;
pub mod wind;

use crate::{
    coast,
    color::{self, AutoScale, Scale},
    model::Meta,
    text::{Fonts, Output},
    theme::{Color, Theme, theme},
    view::{Frame, Land, Mode, View},
};
use anyhow::{Result, ensure};
use cairo::{Context, Format, ImageSurface};
use geometry::{Geometry, Point, Rect};
use raster::Raster;
pub(crate) use raster::pool::screen_image;
pub(crate) use raster::{Wire, wire};
pub use raster::{nearest, nearest_with_step};

// 明るい線や矢印も白背景の出力で読めるよう、相対輝度から縁色を決める。
fn outline_color(ink: [u8; 3]) -> [u8; 3] {
    let [r, g, b] = ink.map(|value| {
        let c = f64::from(value) / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    if 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.18 {
        [12, 19, 30]
    } else {
        [255; 3]
    }
}

pub fn rgb(cr: &Context, [r, g, b]: [u8; 3]) {
    cr.set_source_rgb(
        f64::from(r) / 255.,
        f64::from(g) / 255.,
        f64::from(b) / 255.,
    );
}
pub(crate) fn rgba(cr: &Context, [r, g, b]: Color, alpha: f64) {
    cr.set_source_rgba(
        f64::from(r) / 255.,
        f64::from(g) / 255.,
        f64::from(b) / 255.,
        alpha,
    );
}

/// 図の注記に限った描画条件。データ、階級、投影キャッシュから切り離す。
#[derive(Clone, Copy)]
pub(crate) struct Pen<'a> {
    pub fonts: &'a Fonts,
    pub theme: &'static Theme,
    pub u: f64,
    dark: bool,
}
impl<'a> Pen<'a> {
    pub fn new(fonts: &'a Fonts, u: f64, dark: bool) -> Self {
        Self {
            fonts,
            theme: theme(dark),
            u,
            dark,
        }
    }

    pub(crate) fn stroke_grid(self, cr: &Context, style: crate::view::GridStyle) -> Result<()> {
        cr.set_dash(&[4. * self.u, 4. * self.u], 0.);
        cr.set_line_width(style.width * self.u);
        if style.color == crate::view::GridStyle::default().color {
            rgb(cr, style.color);
        } else {
            // 個別に指定した色は従来の透過率を保つ。
            rgba(cr, style.color, 0.62);
        }
        cr.stroke()?;
        Ok(())
    }
}
pub fn path(cr: &Context, points: &[Point], close: bool) {
    if let Some((p, rest)) = points.split_first() {
        cr.move_to(p[0], p[1]);
        for &[x, y] in rest {
            cr.line_to(x, y)
        }
        if close {
            cr.close_path()
        }
    }
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub geometry: Geometry,
    pub level: Rect,
    pub time: Rect,
    pub bar: Rect,
}
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Size {
    pub width: u32,
    pub height: u32,
    /// 全画面の入力欄用の余白。画面バッファを小さくせず、作図領域からだけ除く。
    pub bottom: u32,
    pub scale: f64,
}
impl Size {
    // 元の中央位置で凡例と入力欄が収まるなら、その位置を保つ。
    fn center(self, rect: &mut Rect, height: f64) -> bool {
        let space = rect[3] - height;
        if space <= 0.1 {
            return false;
        }
        rect[1] += space.min((space + f64::from(self.bottom)) * 0.5);
        rect[3] = height;
        true
    }
    pub(crate) fn geometry(self, frame: &Frame) -> Result<Geometry> {
        let mut rect = self.view_rect(&frame.view)?;
        let mut g = Geometry::new(frame, rect)?;
        if self.center(&mut rect, g.rect[3]) {
            g = Geometry::new(frame, rect)?;
        }
        Ok(g)
    }
    fn view_rect(self, view: &View) -> Result<Rect> {
        let (w, h, u) = (self.width as f64, self.height as f64, self.scale);
        let (left, pad) = padding(view, u);
        let right = if view.axes[0] == crate::view::Axis::Time {
            54.
        } else {
            44.
        };
        let rect = [
            left,
            62. * u,
            w - left - right * u,
            h - pad - f64::from(self.bottom),
        ];
        ensure!(rect[2] > 1. && rect[3] > 1., "描画領域が小さすぎます");
        Ok(rect)
    }
    pub fn screen(width: u32, height: u32, scale: f64) -> Self {
        let unit = scale.min(width as f64 / 470.).min(height as f64 / 300.);
        Self {
            width,
            height,
            bottom: 0,
            scale: unit,
        }
    }
    pub fn image(frame: &Frame, width: u32) -> Self {
        let aspect = aspect(frame);
        let w = if aspect >= 1. {
            1090.
        } else {
            (690. * aspect + 106.).max(480.)
        };
        let unit = width as f64 / w;
        let h = (w - 106.) / aspect + padding(&frame.view, 1.).1;
        Self {
            width,
            height: (h * unit).round() as u32,
            bottom: 0,
            scale: unit,
        }
    }
}

pub fn aspect(frame: &Frame) -> f64 {
    let v = &frame.view;
    if v.series {
        return 2.1;
    }
    if !v.map() {
        return 1.6;
    }
    if let Ok(m) = geometry::map_for(v, [0., 0., 1000., 1000.]) {
        return (m.rect[2] / m.rect[3]).clamp(0.35, 5.);
    }
    2.
}
fn padding(view: &View, u: f64) -> (f64, f64) {
    let more = if view.axes[0] == crate::view::Axis::Time || view.axes[0] == crate::view::Axis::Z {
        30.
    } else {
        0.
    };
    let h = if matches!(view.mode, Mode::Fill | Mode::Mesh)
        || view.wind.is_some() && view.vertical_section()
    {
        155.
    } else {
        111.
    };
    (
        (if view.axes[1] == crate::view::Axis::Time {
            104.
        } else {
            68.
        }) * u,
        (h + more) * u,
    )
}

/// 階級の対象と同じ格子点だけを数える。転送用の画像は圧縮前の件数を使う。
pub(crate) fn outside_counts(frame: &Frame, scale: &Scale, id: usize) -> [usize; 2] {
    if id == frame.view.var
        && let Some(w) = frame.display.as_ref().and_then(|d| d.raster.as_ref())
    {
        return w.outside.map(|n| n as usize);
    }
    let values = &frame.layer(id).values;
    let nx = frame.nx();
    if let Some(r) = frame.view.range_region
        && values.len() == nx.saturating_mul(frame.ny())
    {
        let [cols, rows] = frame
            .dims
            .each_ref()
            .map(|d| crate::engine::contributing_indices(d, r));
        return scale.outside_iter(
            rows.iter()
                .flat_map(|&j| cols.iter().map(move |&i| values[j * nx + i])),
        );
    }
    scale.outside_counts(values)
}

pub fn scale(frame: &Frame, fields: &[Meta], id: usize) -> Result<Scale> {
    let view = &frame.view;
    let layer = frame.layer(id);
    let primary = id == view.var;
    let color_min = layer.color_min.unwrap_or(layer.min);
    let color_max = layer.color_max.unwrap_or(layer.max);
    let mut scale = color::plot_scale(
        &fields[id],
        view,
        primary,
        [color_min, color_max],
        if layer.trimmed {
            AutoScale::Trimmed
        } else {
            AutoScale::Standard
        },
    )?;
    if (layer.sampled || layer.color_min.is_some()) && !scale.cyclic && !scale.levels.is_empty() {
        let counts = if layer.sampled {
            outside_counts(frame, &scale, id)
        } else {
            // 短い系列は全時刻の範囲を共用する。端の三角形も通期の極値に合わせる。
            scale.outside_counts(&[layer.min as f32, layer.max as f32])
        };
        scale.extend = [counts[0] > 0, counts[1] > 0 && !scale.rain_bins()];
    }
    Ok(scale)
}

// 画面用の画像は、Cairo の描画コンテキストを作る前に画素を直接書き込める。
enum Target<'a> {
    Image(&'a mut ImageSurface),
    Context(&'a Context),
}
impl Target<'_> {
    fn context(&self) -> Result<Context> {
        match self {
            Self::Image(img) => Ok(Context::new(&**img)?),
            Self::Context(cr) => Ok((*cr).clone()),
        }
    }
}

pub struct Renderer {
    pub fonts: Fonts,
    dark: bool,
    export_dark: bool,
    raster: Option<Raster>,
    coast: coast::Cache,
}
impl Renderer {
    pub fn new() -> Result<Self> {
        Ok(Self {
            fonts: Fonts::new()?,
            dark: false,
            export_dark: false,
            raster: None,
            coast: coast::Cache::default(),
        })
    }
    // 変数を選んでいる間や最初の面の受信中に海岸線を用意する。
    // 実際の投影・寸法・配色が異なれば coast::Key の比較で再計算される。
    pub(crate) fn prepare_map(&mut self, view: &View, size: Size, dark: bool) -> Result<()> {
        let mut rect = size.view_rect(view)?;
        let mut map = geometry::map_for(view, rect)?;
        if size.center(&mut rect, map.rect[3]) {
            map = geometry::map_for(view, rect)?;
        }
        if view.land == Land::Off && map.rect[2] * map.rect[3] <= 12_000_000. {
            self.coast.prepare(
                Format::Rgb24.stride_for_width(size.width)? as usize,
                &map,
                size.scale,
                false,
                if matches!(view.mode, Mode::Fill | Mode::Mesh) {
                    0
                } else {
                    theme(dark).axis[0]
                },
            )?;
        }
        Ok(())
    }

    pub fn set_dark(&mut self, dark: bool) {
        self.dark = dark;
    }
    /// 保存図の配色は画面テーマと独立して指定する。
    pub fn set_export_dark(&mut self, dark: bool) {
        self.export_dark = dark;
    }
    pub fn raster(
        &mut self,
        frame: &Frame,
        fields: &[Meta],
        size: Size,
        export: bool,
    ) -> Result<(ImageSurface, Layout)> {
        let output = if export {
            Output::Still
        } else {
            Output::Screen
        };
        self.raster_for(frame, fields, size, output)
    }
    pub(crate) fn raster_for(
        &mut self,
        frame: &Frame,
        fields: &[Meta],
        size: Size,
        output: Output,
    ) -> Result<(ImageSurface, Layout)> {
        let mut img = if output != Output::Screen {
            ImageSurface::create(
                Format::Rgb24,
                size.width.try_into()?,
                size.height.try_into()?,
            )?
        } else {
            screen_image(size.width, size.height)?
        };
        let layout = self.draw(Target::Image(&mut img), frame, fields, size, false, output)?;
        Ok((img, layout))
    }
    pub fn paint(
        &mut self,
        cr: &Context,
        frame: &Frame,
        fields: &[Meta],
        size: Size,
        vector: bool,
        export: bool,
    ) -> Result<Layout> {
        let output = if export {
            Output::Still
        } else {
            Output::Screen
        };
        self.draw(Target::Context(cr), frame, fields, size, vector, output)
    }
    fn draw(
        &mut self,
        mut target: Target<'_>,
        frame: &Frame,
        fields: &[Meta],
        size: Size,
        vector: bool,
        output: Output,
    ) -> Result<Layout> {
        let fonts = self.fonts.for_output(output);
        let export = output != Output::Screen;
        let v = &frame.view;
        let m = &fields[v.var];
        let (w, h, u) = (size.width as f64, size.height as f64, size.scale);
        ensure!(w > 0. && h > 0. && u > 0., "描画寸法が不正です");
        // 保存図のテーマは画面のテーマと独立して指定する。
        let dark = if export { self.export_dark } else { self.dark };
        let theme = theme(dark);
        let land = match v.land {
            Land::Off => None,
            Land::Auto => Some(crate::theme::LAND),
            Land::Color(color) | Land::Configured(color) => Some(color),
        };
        ensure!(
            !export || frame.display.is_none(),
            "保存には元の格子値が必要です"
        );
        if v.series {
            let rect = size.view_rect(v)?;
            let cr = &target.context()?;
            rgb(cr, theme.canvas);
            cr.paint()?;
            return series::draw(cr, Pen::new(&fonts, u, dark), frame, fields, rect);
        }
        let g = size.geometry(frame)?;
        let outline = g.outline();
        let has_color = matches!(v.mode, Mode::Fill | Mode::Mesh);
        let sc = scale(frame, fields, v.var)?;
        let all_missing = if v.mode == Mode::Wind && v.overlay.is_none() {
            wind::no_pairs(frame)
        } else if let Some(wire) = frame.display.as_ref().and_then(|d| d.raster.as_ref()) {
            wire.all_missing
                && frame
                    .layers
                    .iter()
                    .filter(|l| l.var != v.var)
                    .all(|l| l.values.iter().all(|x| !x.is_finite()))
        } else {
            frame
                .layers
                .iter()
                .all(|l| l.values.iter().all(|x| !x.is_finite()))
        };
        let gray = if has_color && g.map.is_some() {
            if sc.colors.is_empty() || all_missing {
                coast::line_gray([&theme.missing].into_iter().chain(land.as_ref()))
            } else if let Some(mask) = &land {
                // 海側の全階級と陸側の単色を同じ重みで評価する。
                coast::line_gray(sc.coast_colors().flat_map(|c| [c, mask]))
            } else {
                coast::line_gray(sc.coast_colors())
            }
        } else if let Some(mask) = &land {
            coast::line_gray([&theme.canvas, mask])
        } else {
            theme.axis[0]
        };
        let mut filled = false;
        let mut coast_done = false;
        if has_color && !vector {
            Raster::ensure(&mut self.raster, &g, frame);
            if let Target::Image(img) = &mut target {
                filled = self
                    .raster
                    .as_ref()
                    .unwrap()
                    .direct(img, &outline, frame, &sc, theme)?;
                if filled
                    && land.is_none()
                    && let Some(map) = &g.map
                    && g.rect.iter().all(|x| x.fract() == 0.)
                    && g.rect[2] * g.rect[3] <= 12_000_000.
                {
                    let stride = img.stride() as usize;
                    self.coast
                        .blend(&mut img.data()?[..], stride, map, u, export, gray)?;
                    coast_done = true;
                }
            }
        }
        let mut context = target.context()?;
        let cr = &context;
        if !filled {
            rgb(cr, theme.canvas);
            cr.paint()?;
        }
        cr.save()?;
        cr.set_fill_rule(cairo::FillRule::EvenOdd);
        for ring in &outline {
            path(cr, ring, true)
        }
        cr.clip();
        if has_color && !filled {
            if vector {
                paths::fill(cr, &g, frame, &sc, theme.missing, export)?;
            } else {
                self.raster.as_ref().unwrap().paint(cr, frame, &sc, theme)?;
            }
        }
        if land.is_none()
            && !coast_done
            && let Some(map) = &g.map
        {
            self.coast
                .draw(cr, map, coast::Key::new(map, u, export, gray, None), vector)?;
        }
        // 曲線の図枠は PDF の各等値線が届く部分だけをクリップに使う。
        cr.restore()?;
        let pen = Pen::new(&fonts, u, dark);
        let mut line_labels = Vec::new();
        if v.mode == Mode::Lines {
            line_labels = paths::lines(cr, &g, frame, v.var, &sc, pen, &outline)?;
        }
        if let Some(id) = v.overlay {
            let sc = scale(frame, fields, id)?;
            line_labels.extend(paths::lines(cr, &g, frame, id, &sc, pen, &outline)?);
        }
        if v.wind.is_some() {
            cr.status()?;
            drop(context);
            wind::paint(&mut target, &g, frame, fields, pen, &line_labels)?;
            context = target.context()?;
        }
        let cr = &context;
        if let Some(map) = &g.map {
            if land.is_some() {
                // 等値線や矢印を陸地で覆ってから、実際の海岸線だけを重ねる。
                cr.save()?;
                cr.set_fill_rule(cairo::FillRule::EvenOdd);
                for ring in &outline {
                    path(cr, ring, true)
                }
                cr.clip();
                self.coast
                    .draw(cr, map, coast::Key::new(map, u, export, gray, land), vector)?;
                cr.restore()?;
            }
            crate::projection::graticule::draw_styled(cr, pen, map, v.grid)?;
        }
        if all_missing {
            let ink = if dark && !has_color {
                theme.text
            } else {
                crate::theme::MISSING_TEXT
            };
            rgb(cr, ink);
            fonts.draw(
                cr,
                w * 0.5,
                g.rect[1] + g.rect[3] * 0.5,
                "No data",
                18. * u,
                0.5,
            )?
        }
        for ring in &outline {
            path(cr, ring, true)
        }
        rgb(cr, theme.outline);
        cr.set_line_width(0.8 * u);
        cr.stroke()?;
        labels::axes_styled(cr, pen, frame, m, &g, &[])?;
        reference::draw(cr, &g, frame, m, pen)?;
        let (level, time) = labels::heading_styled(cr, pen, frame, fields, &g)?;
        let [x, y, gw, gh] = g.rect;
        let mut bar = [0.; 4];
        if has_color && !sc.colors.is_empty() {
            let label = crate::units::unit(m, v, v.var);
            let units = label.as_str();
            let key = if v.wind.is_some() {
                wind::key_width(v) * u
            } else {
                0.
            };
            let reserve = fonts.width(cr, units, 14. * u) + 50. * u + key;
            let bw = (gw * 0.74)
                .clamp(305. * u, 575. * u)
                .min(w - reserve - 42. * u);
            let by = if matches!(v.axes[0], crate::view::Axis::Time | crate::view::Axis::Z) {
                76.
            } else {
                43.
            };
            bar = [
                (x + gw * 0.5 - bw * 0.5).min(w - reserve - bw),
                y + gh + by * u,
                bw,
                13. * u,
            ];
            color::bar::draw_styled(cr, pen, &sc, units, bar)?;
        }
        cr.status()?;
        Ok(Layout {
            geometry: g,
            level,
            time,
            bar,
        })
    }
}
