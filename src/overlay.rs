//! 操作中だけ図に重ねる入力欄・一覧・通知。印刷用の描画とは分ける。
use crate::{
    color,
    render::{Size, geometry::Rect, rgb},
    text::Fonts,
    theme::{Color, Theme, theme},
    tty::Prompt,
};
use anyhow::Result;
use cairo::Context;
use std::{
    f64::consts::{FRAC_PI_2, TAU},
    ops::Range,
};

mod status;
pub(crate) use status::{Reading, Status};
mod console;
pub(crate) use console::Console;
mod panel;

/// 反転ボタンの幅。色見本自体をクリックした場合は従来どおりその行を確定する。
pub(crate) const REVERSE_WIDTH: f64 = 40.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Input,
    Menu,
    Form,
    Message,
}

type Hit = (usize, Rect);

const THUMB: f64 = 10.;

/// 範囲の端にあるときも、つまみの外側半分までつかめるようにする。
pub(crate) fn on_track([x, y, w, h]: Rect, pos: [f64; 2], scale: f64) -> bool {
    let pad = THUMB * scale;
    crate::render::geometry::inside([x - pad, y, w + 2. * pad, h], pos)
}

fn thumb_x([x, _, w, _]: Rect, at: usize, count: usize) -> f64 {
    let last = count.saturating_sub(1).max(1);
    x + w * at.min(last) as f64 / last as f64
}

pub(crate) fn thumb_offset(r: Rect, at: usize, count: usize, x: f64, scale: f64) -> f64 {
    let dx = x - thumb_x(r, at, count);
    if dx.abs() <= THUMB * scale { dx } else { 0. }
}

/// スライダーの横座標を実在する添字へ丸める。端点は必ず両端の添字になる。
/// ドラッグ終了点がバーの外へ出ても、呼び出し側で開始点を判定した後なら
/// この関数で安全に端へ寄せられる。
pub(crate) fn track_index([x, _, w, _]: Rect, px: f64, count: usize) -> Option<usize> {
    if count < 2 || !x.is_finite() || !w.is_finite() || w <= 0. || !px.is_finite() {
        return None;
    }
    let fraction = ((px - x) / w).clamp(0., 1.);
    Some((fraction * (count - 1) as f64).round() as usize)
}

pub(crate) const INPUT_MAX_HEIGHT: f64 = 64.;

/// 図の下に確保する論理ピクセル数。補完候補やエラーがあれば2行にする。
pub fn height(p: &Prompt) -> f64 {
    if p.note.is_empty() {
        40.
    } else {
        INPUT_MAX_HEIGHT
    }
}

pub(crate) fn dock_height(p: &Prompt, size: Size) -> f64 {
    if let (Some(_), Some((_, total))) = (&p.shell_output, p.page) {
        console::Layout::new(size).height(total)
    } else {
        height(p)
    }
}

struct Paint<'a> {
    cr: &'a Context,
    fonts: &'a Fonts,
    theme: &'a Theme,
    width: f64,
    height: f64,
}

impl Paint<'_> {
    fn rounded(&self, [x, y, w, h]: [f64; 4], r: f64) {
        self.cr.new_sub_path();
        for (i, [cx, cy]) in [
            [x + w - r, y + r],
            [x + w - r, y + h - r],
            [x + r, y + h - r],
            [x + r, y + r],
        ]
        .into_iter()
        .enumerate()
        {
            let angle = i as f64 * FRAC_PI_2;
            self.cr.arc(cx, cy, r, angle - FRAC_PI_2, angle);
        }
        self.cr.close_path();
    }

    // 端末と違い書体は可変幅。日本語を含めて実際の字幅で収まる位置を求める。
    fn fit(&self, s: &str, size: f64, w: f64) -> usize {
        self.fit_mixed(s, size, w, &[])
    }

    fn fit_mixed(&self, s: &str, size: f64, w: f64, italic: &[Range<usize>]) -> usize {
        if self.fonts.width_mixed(self.cr, s, size, italic) <= w {
            return s.len();
        }
        let (mut lo, mut hi) = (0, s.len());
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if self
                .fonts
                .width_mixed(self.cr, &s[..s.floor_char_boundary(mid)], size, italic)
                <= w
            {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        s.floor_char_boundary(lo)
    }

    fn label(&self, rect: [f64; 3], text: &str, size: f64, color: Color) -> Result<()> {
        self.mixed(rect, text, size, color, &[])
    }

    fn mixed(
        &self,
        [x, y, w]: [f64; 3],
        text: &str,
        size: f64,
        color: Color,
        mut italic: &[Range<usize>],
    ) -> Result<()> {
        let mut s = text.replace(char::is_control, " ");
        if self.fonts.width_mixed(self.cr, &s, size, italic) > w {
            let space = w - self.fonts.width(self.cr, "…", size);
            let end = self.fit_mixed(&s, size, space, italic);
            s.truncate(end);
            // 省略後も語頭を単文字の記号と取り違えず、… は常に正体にする。
            italic = &italic[..italic.partition_point(|r| r.end <= end)];
            s.push('…');
        }
        rgb(self.cr, color);
        self.fonts.draw_mixed(self.cr, [x, y], &s, size, italic)
    }

    fn edit(&self, [x, y, w]: [f64; 3], p: &Prompt, size: f64) -> Result<()> {
        let (before, after) = p.line.split_at(p.line.floor_char_boundary(p.cursor));
        // 長いパスを貼り付けても、カーソル近くの表示候補だけを測る。
        let limit = (2. * w).ceil() as usize;
        let before = &before[before.ceil_char_boundary(before.len().saturating_sub(limit))..];
        let after = &after[..after.floor_char_boundary(limit)];
        let width = |s| self.fonts.width(self.cr, s, size);
        let hidden = width(before) + width(after).min(0.24 * w) + 4. - w;
        let mut line = if hidden > 0. {
            let cut = self.fit(before, size, hidden + width("…"));
            format!("…{}", &before[before.ceil_char_boundary(cut + 1)..])
        } else {
            before.to_owned()
        };
        let pos = x + width(&line);
        line.push_str(after);
        self.label([x, y, w], &line, size, self.theme.text)?;
        rgb(self.cr, self.theme.accent);
        self.cr
            .rectangle(pos - 0.7, y - size * 0.89, 1.4, size * 1.13);
        self.cr.fill()?;
        Ok(())
    }

    fn hint(&self, p: &Prompt) -> Color {
        if p.error {
            self.theme.error
        } else {
            self.theme.muted
        }
    }

    fn input(&self, p: &Prompt, size: Size) -> Result<()> {
        let h = dock_height(p, size);
        let y = self.height - h;
        let cr = self.cr;
        rgb(cr, self.theme.dock);
        cr.rectangle(0., y, self.width, h);
        cr.fill()?;
        rgb(cr, self.theme.accent_text);
        let mono = self.fonts.command();
        let input = Paint {
            fonts: &mono,
            ..*self
        };
        let layout = console::Layout::new(size);
        let baseline = if p.shell_output.is_some() {
            layout.baseline
        } else {
            25.
        };
        mono.draw(cr, 19., y + baseline, "vl>", 16., 0.)?;
        let x = 19. + mono.width(cr, "vl>", 16.) + 10.;
        if let (Some(output), Some(page)) = (&p.shell_output, p.page) {
            return input.console([x, y], p, output, page, layout);
        }
        input.edit([x, y + 25., self.width - x - 19.], p, 16.)?;
        if !p.note.is_empty() {
            self.label([19., y + 49., self.width - 38.], &p.note, 13., self.hint(p))?;
        }
        Ok(())
    }

    fn message(&self, p: &Prompt) -> Result<()> {
        let text = if p.note.is_empty() {
            &p.status
        } else {
            &p.note
        };
        if text.is_empty() {
            return Ok(());
        }
        // 最上部は図の見出しより上の余白。下辺の凡例と目盛を隠さない。
        let w = (self
            .fonts
            .width_mixed(self.cr, text, 13., &p.note_italic)
            .ceil()
            + 26.)
            .min(self.width - 16.);
        let x = (self.width - w) * 0.5;
        rgb(self.cr, self.theme.dock);
        self.rounded([x, 1., w, 20.], 4.);
        self.cr.fill()?;
        self.mixed(
            [x + 12., 16., w - 24.],
            text,
            13.,
            self.hint(p),
            &p.note_italic,
        )
    }

    // 一覧に表示中のページではなく、開いた全時刻を左端から右端に対応させる。
    fn timeline(&self, rect: Rect, at: usize, count: usize) -> Result<()> {
        let [x, top, w, h] = rect;
        let y = top + h * 0.5;
        let pos = thumb_x(rect, at, count);
        let cr = self.cr;
        // 選択済みの区間だけ色を付ける。離散的な位置はすぐ下の一覧で読める。
        for (left, width, ink) in [
            (x, pos - x - THUMB - 2., self.theme.accent),
            (
                pos + THUMB + 2.,
                x + w - pos - THUMB - 2.,
                self.theme.border,
            ),
        ] {
            if width > 0. {
                rgb(cr, ink);
                self.rounded([left, y - 2., width, 4.], (width / 2.).min(2.));
                cr.fill()?;
            }
        }
        rgb(cr, self.theme.tick);
        self.rounded([pos - THUMB, y - 7., THUMB * 2., 14.], 7.);
        cr.fill().map_err(Into::into)
    }

    fn swatch(&self, x: f64, y: f64, w: f64, name: &str) -> Result<()> {
        // 図と同じ色表から9階級を取り、発散色の中心色と降水の全階級を残す。
        let scale = color::scale(
            &Default::default(),
            false,
            0.,
            9.,
            Some(name),
            Some([0., 9., 1.]),
        )?;
        let strip = cairo::LinearGradient::new(x, y, x + w, y);
        for (i, c) in scale.colors.into_iter().enumerate() {
            let [r, g, b] = c.map(|v| v as f64 / 255.);
            for edge in [i, i + 1] {
                strip.add_color_stop_rgb(edge as f64 / 9., r, g, b);
            }
        }
        self.cr.set_source(&strip)?;
        self.rounded([x, y, w, 12.], 2.5);
        self.cr.fill()?;
        Ok(())
    }
}

/// 一覧とフォームの各行を物理ピクセルの [左, 上, 幅, 高さ] で返す。
/// パネルの余白・戻る・確定は行番号と重ならないよう MAX-2, MAX-1, MAX を使う。
pub fn draw(
    cr: &Context,
    fonts: &Fonts,
    size: Size,
    p: &Prompt,
    style: Style,
    dark: bool,
) -> Result<Vec<Hit>> {
    let (hits, _) = draw_scaled(cr, fonts, size, dark, |paint| {
        match style {
            Style::Input => paint.input(p, size)?,
            Style::Message => paint.message(p)?,
            Style::Menu | Style::Form => return paint.panel(p, style == Style::Form, None, false),
        }
        Ok((vec![], None))
    })?;
    Ok(hits)
}

/// 時刻一覧と配色一覧だけに付ける操作。時刻バーの矩形も行と同じ物理座標で返す。
pub fn draw_menu(
    cr: &Context,
    fonts: &Fonts,
    size: Size,
    p: &Prompt,
    dark: bool,
    timeline: Option<(usize, usize)>,
    colors: bool,
) -> Result<(Vec<Hit>, Option<Rect>)> {
    draw_scaled(cr, fonts, size, dark, |paint| {
        paint.panel(p, false, timeline, colors)
    })
}

fn draw_scaled(
    cr: &Context,
    fonts: &Fonts,
    size: Size,
    dark: bool,
    draw: impl FnOnce(&Paint<'_>) -> Result<(Vec<Hit>, Option<Rect>)>,
) -> Result<(Vec<Hit>, Option<Rect>)> {
    if size.width == 0 || size.height == 0 {
        return Ok((vec![], None));
    }
    let u = size.scale;
    let paint = Paint {
        cr,
        fonts,
        theme: theme(dark),
        width: size.width as f64 / u,
        height: size.height as f64 / u,
    };
    cr.save()?;
    cr.new_path();
    cr.scale(u, u);
    let result = draw(&paint);
    cr.restore()?;
    let (mut hits, track) = result?;
    for (_, r) in &mut hits {
        *r = r.map(|v| v * u);
    }
    Ok((hits, track.map(|r| r.map(|v| v * u))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairo::{Format, ImageSurface};

    fn snapshot(p: &Prompt, style: Style, dark: bool, s: Size) -> (Vec<Hit>, Vec<u8>) {
        let mut image =
            ImageSurface::create(Format::Rgb24, s.width as i32, s.height as i32).unwrap();
        let cr = Context::new(&image).unwrap();
        cr.set_source_rgb(1., 1., 1.);
        cr.paint().unwrap();
        let matrix = cr.matrix();
        let hits = draw(&cr, &Fonts::new().unwrap(), s, p, style, dark).unwrap();
        assert_eq!(cr.matrix(), matrix);
        drop(cr);
        let data = image.data().unwrap().to_vec();
        (hits, data)
    }

    #[test]
    fn dock_keeps_plot_pixels_and_scrolls_to_caret() {
        let s = Size::screen(940, 600, 2.);
        let mut p = Prompt {
            line: "lon 60 150".into(),
            cursor: 6,
            ..Default::default()
        };
        let (_, empty) = snapshot(&Prompt::default(), Style::Message, false, s);
        for (extra, logical_height) in [("", 40), ("850  925  1000 hPa", 64)] {
            p.note = extra.into();
            assert_eq!(height(&p), f64::from(logical_height));
            let (hits, pixels) = snapshot(&p, Style::Input, false, s);
            assert!(hits.is_empty());
            let split = 4 * (s.width * (s.height - logical_height * 2)) as usize;
            assert!(empty[..split] == pixels[..split]);
            assert!(empty[split..] != pixels[split..]);
        }
        p.line = "時刻".repeat(120);
        p.cursor = p.line.len();
        let (_, end) = snapshot(&p, Style::Input, true, s);
        p.cursor -= 3;
        let (_, before_end) = snapshot(&p, Style::Input, true, s);
        assert!(end != before_end);
    }

    #[test]
    fn notice_stays_in_margin_even_on_small_screens() {
        let size = Size::screen(390, 300, 1.);
        let p = Prompt {
            note: "統計を計算中…".into(),
            ..Default::default()
        };
        let (_, blank) = snapshot(&Prompt::default(), Style::Message, true, size);
        let (hits, pixels) = snapshot(&p, Style::Message, true, size);
        let split = size.width as usize * (22. * size.scale).ceil() as usize * 4;
        assert!(hits.is_empty());
        assert!(blank[..split] != pixels[..split]);
        assert!(blank[split..] == pixels[split..]);
    }

    #[test]
    fn menu_indices_and_form_actions_follow_physical_pixels() {
        let p = Prompt {
            status: "変数".into(),
            menu: (0..30).map(|i| format!("t{i}　K")).collect(),
            selected: 23,
            line: "気温".into(),
            cursor: 3,
            note: "Tab".into(),
            ..Default::default()
        };
        let mut prev: Vec<Hit> = vec![];
        for dpi in [1, 2] {
            let size = Size::screen(470 * dpi, 300 * dpi, dpi as f64);
            let (mut menu, _) = snapshot(&p, Style::Menu, false, size);
            let (mut form, _) = snapshot(&p, Style::Form, true, size);
            for hits in [&menu, &form] {
                assert!(hits.iter().any(|(i, _)| *i == p.selected));
                for (_, [x, y, w, h]) in hits {
                    assert!(*x >= 0. && *y >= 0. && *w > 0. && *h > 0.);
                    assert!(x + w <= size.width as f64 && y + h <= size.height as f64);
                }
            }
            for hits in [&mut menu, &mut form] {
                let (background, _) = hits.pop().unwrap();
                assert_eq!(background, usize::MAX - 2);
            }
            assert_eq!(form[form.len() - 2].0, usize::MAX - 1);
            assert_eq!(form.last().unwrap().0, usize::MAX);
            assert!(menu.iter().all(|(i, _)| *i < p.menu.len()));
            if dpi == 2 {
                for ((i, r), (j, t)) in prev.iter().zip(&form) {
                    assert_eq!(i, j);
                    assert_eq!(&r.map(|v| v * 2.), t);
                }
            }
            prev = form;
        }
    }

    #[test]
    fn breadcrumb_and_group_headings_keep_real_row_indices() {
        let size = Size::screen(810, 560, 1.);
        let mut p = Prompt {
            status: "変数と描き方".into(),
            menu: vec!["q + (u, v)".into(), "t + (u, v)".into(), "q".into()],
            rows: ["重ね描き", "重ね描き", "単一変数"]
                .map(|group| crate::tty::RowHint {
                    group: group.into(),
                    ..Default::default()
                })
                .into(),
            ..Default::default()
        };
        let (choices, _) = snapshot(&p, Style::Menu, true, size);
        assert_eq!(choices.len(), 4);
        let [(0, a), (1, b), (2, c), (_, surface)] = choices[..] else {
            panic!("見出しは選択行に含めない");
        };
        assert_eq!(a[1] + a[3], b[1]);
        assert!(b[1] + b[3] < c[1]);

        p.trail.push("操作".into());
        p.menu.truncate(1);
        p.rows.clear();
        let (form, _) = snapshot(&p, Style::Form, false, size);
        assert_eq!(form[0].0, usize::MAX - 1);
        assert!(form[0].1[1] + form[0].1[3] <= form[1].1[1]);
        assert_eq!(form.last().unwrap().1[..3], surface[..3]);
    }

    #[test]
    fn coordinate_indices_keep_the_last_digit_in_narrow_windows() {
        let size = Size::screen(470, 300, 1.);
        let mut p = Prompt {
            menu: vec!["2022-12-31 06:00Z".into()],
            rows: vec![crate::tty::RowHint {
                key: "#61".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let (_, a) = snapshot(&p, Style::Menu, true, size);
        p.rows[0].key = "#62".into();
        let (_, b) = snapshot(&p, Style::Menu, true, size);
        // 計測時と描画時の数字が異なると、どちらも「#…」に省略される。
        assert!(a != b);
    }

    fn pixel(img: &mut ImageSurface, x: f64, y: f64) -> Color {
        let i = (y as i32 * img.stride() + 4 * x as i32) as usize;
        let data = img.data().unwrap();
        let [_, r, g, b] = u32::from_ne_bytes(data[i..i + 4].try_into().unwrap()).to_be_bytes();
        [r, g, b]
    }

    #[test]
    fn timeline_uses_full_range_and_keeps_legend_visible() {
        let p = Prompt {
            status: "time".into(),
            menu: (0..64).map(|i| format!("#{i}")).collect(),
            selected: 42,
            ..Default::default()
        };
        let fonts = Fonts::new().unwrap();
        for (at, n) in [(0, 8), (3, 8), (7, 8), (9123, 30000), (0, 1)] {
            let s = Size::screen(940, 600, 2.);
            let mut img = ImageSurface::create(Format::Rgb24, 940, 600).unwrap();
            let (hits, bar) = draw_menu(
                &Context::new(&img).unwrap(),
                &fonts,
                s,
                &p,
                false,
                Some((at, n)),
                false,
            )
            .unwrap();
            assert!(hits.iter().any(|(i, _)| *i == 42));
            assert!(hits.last().unwrap().1[1] + hits.last().unwrap().1[3] <= 600. - 65. * s.scale);
            if n == 1 {
                assert!(bar.is_none());
            } else {
                let [x, y, w, h] = bar.unwrap();
                assert!(h >= 22. * s.scale && y + h <= hits[0].1[1]);
                assert_eq!(
                    pixel(&mut img, x + w * at as f64 / (n - 1) as f64, y + h / 2.),
                    theme(false).tick
                );
            }
        }
    }

    #[test]
    fn track_index_clamps_drag_endpoints_and_rounds_samples() {
        let bar = [10., 20., 100., 26.];
        assert_eq!(track_index(bar, 10., 8), Some(0));
        assert_eq!(track_index(bar, 110., 8), Some(7));
        assert_eq!(track_index(bar, -20., 8), Some(0));
        assert_eq!(track_index(bar, 140., 8), Some(7));
        assert_eq!(track_index(bar, 10. + 100. * 3.5 / 7., 8), Some(4));
        assert_eq!(track_index(bar, 10., 1), None);
        assert_eq!(track_index([10., 20., 0., 26.], 10., 8), None);
    }

    #[test]
    fn coordinate_page_selection_moves_the_timeline_thumb() {
        let p = Prompt {
            status: "時刻".into(),
            menu: (0..8).map(|i| format!("#{i}")).collect(),
            selected: 3,
            page: Some((10, 20)),
            ..Default::default()
        };
        let s = Size::screen(940, 600, 1.);
        let mut image = ImageSurface::create(Format::Rgb24, 940, 600).unwrap();
        let (hits, bar) = draw_menu(
            &Context::new(&image).unwrap(),
            &Fonts::new().unwrap(),
            s,
            &p,
            false,
            Some((0, 20)),
            false,
        )
        .unwrap();
        assert!(hits.iter().any(|(i, _)| *i == p.selected));
        let [x, y, w, h] = bar.unwrap();
        let thumb = x + w * 13. / 19.;
        assert_eq!(pixel(&mut image, thumb, y + h / 2.), theme(false).tick);
        assert_eq!(
            pixel(&mut image, x + w / 4., y + h / 2.),
            theme(false).accent
        );
        assert_eq!(
            pixel(&mut image, x + w * 17. / 19., y + h / 2.),
            theme(false).border
        );
    }

    #[test]
    fn swatches_match_bundled_colors_and_skip_automatic() {
        let p = Prompt {
            status: "Colormap".into(),
            menu: vec![
                "Automatic".into(),
                "kochi.jma_precip".into(),
                "mpl.viridis".into(),
                "cmocean.phase".into(),
                "mpl.gray".into(),
                "mpl.gray_r".into(),
            ],
            selected: 1,
            ..Default::default()
        };
        let mut img = ImageSurface::create(Format::Rgb24, 700, 460).unwrap();
        let s = Size::screen(700, 460, 1.);
        let (mut hits, bar) = draw_menu(
            &Context::new(&img).unwrap(),
            &Fonts::new().unwrap(),
            s,
            &p,
            true,
            None,
            true,
        )
        .unwrap();
        assert!(bar.is_none());
        assert_eq!(hits.pop().unwrap().0, usize::MAX - 2);
        assert_eq!(hits.len(), p.menu.len());
        for (i, [x, y, w, h]) in hits {
            let expected = if i == 0 {
                vec![theme(true).face; 9]
            } else {
                crate::color::scale(
                    &Default::default(),
                    false,
                    0.,
                    9.,
                    Some(&p.menu[i]),
                    Some([0., 9., 1.]),
                )
                .unwrap()
                .colors
            };
            for (k, c) in expected.into_iter().enumerate() {
                let column = x + w - REVERSE_WIDTH - 12. - 90. + 5. + 10. * k as f64;
                assert_eq!(pixel(&mut img, column, y + h / 2.), c);
            }
        }
    }

    #[test]
    fn portrait_preview_leaves_center_of_plot_clear() {
        let p = Prompt {
            status: "time".into(),
            menu: (0..8)
                .map(|i| format!("#{}    2023-01-01 {:02}:00Z", i + 1, i * 3))
                .collect(),
            selected: 4,
            ..Default::default()
        };
        let img = ImageSurface::create(Format::Rgb24, 550, 900).unwrap();
        let fonts = Fonts::new().unwrap();
        let s = Size::screen(550, 900, 1.);
        for (time, colors) in [(Some((4, 8)), false), (None, true)] {
            let (hits, _) = draw_menu(
                &Context::new(&img).unwrap(),
                &fonts,
                s,
                &p,
                false,
                time,
                colors,
            )
            .unwrap();
            assert!(hits.iter().any(|(i, _)| *i == 4));
            assert!(hits.iter().all(|(_, [_, y, _, h])| y + h < 270.));
        }
    }
}
