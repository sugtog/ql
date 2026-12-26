//! 同梱した Inter の正体・斜体と Noto Sans JP で画面・画像・PDF の文字位置をそろえる。
use anyhow::Result;
use cairo::{Context, FontFace, FontOptions, HintMetrics, HintStyle, freetype};
use std::{cell::OnceCell, fmt::Write, ops::Range, rc::Rc};
use unicode_width::UnicodeWidthChar;

struct Face {
    ft: freetype::Face,
    cairo: FontFace,
}

impl Face {
    fn open(lib: &freetype::Library, bytes: &[u8]) -> Result<Self> {
        let ft = lib.new_memory_face(bytes.to_vec(), 0)?;
        let cairo = FontFace::create_from_ft(&ft)?;
        Ok(Self { ft, cairo })
    }

    fn supports(&self, text: &str) -> bool {
        text.chars()
            .all(|c| !c.is_control() && self.ft.get_char_index(c as usize).is_some())
    }
}

struct Set {
    inter: Face,
    italic: Face,
    tabular: Face,
    jp: Face,
    command: Face,
    options: FontOptions,
}

/// 物理記号の斜体は全出力で共通。等幅数字は画面・動画の変わる欄だけに使う。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Output {
    Screen,
    Still,
    Movie,
}

#[derive(Clone)]
pub struct Fonts {
    faces: Rc<Set>,
    pub(crate) output: Output,
    tabular: bool,
    command: bool,
}

impl Fonts {
    pub fn new() -> Result<Self> {
        // FreeType の Face はスレッドをまたいで共用せず、同じスレッドでは再利用する。
        thread_local! {
            static FONTS: OnceCell<Rc<Set>> = const { OnceCell::new() };
        }
        FONTS.with(|cache| {
            if let Some(set) = cache.get() {
                return Ok(Self::screen(set.clone()));
            }
            let lib = freetype::Library::init()?;
            let mut options = FontOptions::new()?;
            options.set_hint_metrics(HintMetrics::Off);
            options.set_hint_style(HintStyle::None);
            let set = Rc::new(Set {
                inter: Face::open(
                    &lib,
                    include_bytes!("../assets/fonts/static/Inter-Regular.ttf"),
                )?,
                italic: Face::open(
                    &lib,
                    include_bytes!("../assets/fonts/static/Inter-Italic.ttf"),
                )?,
                tabular: Face::open(
                    &lib,
                    include_bytes!("../assets/fonts/static/Inter-Tabular.ttf"),
                )?,
                command: Face::open(
                    &lib,
                    include_bytes!("../assets/fonts/static/JetBrainsMono-Regular.ttf"),
                )?,
                jp: Face::open(
                    &lib,
                    include_bytes!("../assets/fonts/static/NotoSansJP-Regular.ttf"),
                )?,
                options,
            });
            Ok(Self::screen(cache.get_or_init(|| set).clone()))
        })
    }

    fn screen(faces: Rc<Set>) -> Self {
        Self {
            faces,
            output: Output::Screen,
            tabular: false,
            command: false,
        }
    }

    pub(crate) fn for_output(&self, output: Output) -> Self {
        Self {
            faces: self.faces.clone(),
            output,
            tabular: false,
            command: false,
        }
    }

    pub(crate) fn command(&self) -> Self {
        Self {
            command: self.output == Output::Screen,
            ..self.clone()
        }
    }

    /// コマごとに変わる数字だけ、Inter Regular の tnum 字形を使う。
    pub(crate) fn tabular(&self) -> Self {
        Self {
            tabular: self.output != Output::Still,
            ..self.clone()
        }
    }

    // 結合文字を基底文字と同じ書体で描く。同じ書体の部分はまとめて測る。
    fn runs(&self, mut s: &str, italic: &[Range<usize>]) -> Vec<(&FontFace, String)> {
        let mut runs: Vec<(&FontFace, String)> = Vec::new();
        let inter = &self.faces.inter;
        let jp = &self.faces.jp;
        let len = s.len();
        while !s.is_empty() {
            let offset = len - s.len();
            let n = s
                .char_indices()
                .skip(1)
                .find(|(_, c)| c.width() != Some(0))
                .map_or(s.len(), |(i, _)| i);
            let (cluster, rest) = s.split_at(n);
            s = rest;
            let (face, missing) = if self.command && self.faces.command.supports(cluster) {
                (&self.faces.command.cairo, false)
            } else if italic.iter().any(|r| r.contains(&offset))
                && self.faces.italic.supports(cluster)
            {
                (&self.faces.italic.cairo, false)
            } else if self.tabular && self.faces.tabular.supports(cluster) {
                (&self.faces.tabular.cairo, false)
            } else if inter.supports(cluster) {
                (&inter.cairo, false)
            } else if jp.supports(cluster) {
                (&jp.cairo, false)
            } else {
                (&inter.cairo, true)
            };
            if runs
                .last()
                .is_none_or(|(font, _)| !std::ptr::eq(*font, face))
            {
                runs.push((face, String::new()));
            }
            let text = &mut runs.last_mut().unwrap().1;
            if missing {
                for ch in cluster.chars() {
                    write!(text, "[U+{:04X}]", ch as u32).unwrap();
                }
            } else {
                text.push_str(cluster);
            }
        }
        runs
    }

    /// 文字列全体の送り幅。末尾の空白も含む。
    pub fn width(&self, cr: &Context, s: &str, size: f64) -> f64 {
        self.width_mixed(cr, s, size, &[])
    }

    /// 斜体区間を含む送り幅。区間は UTF-8 のバイト位置で指定する。
    pub fn width_mixed(&self, cr: &Context, s: &str, size: f64, italic: &[Range<usize>]) -> f64 {
        self.layout(cr, s, size, italic, None).unwrap_or_default()
    }

    /// 左端とベースラインを指定し、指定した変数記号だけを Inter Italic で描く。
    pub fn draw_mixed(
        &self,
        cr: &Context,
        [x, y]: [f64; 2],
        s: &str,
        size: f64,
        italic: &[Range<usize>],
    ) -> Result<()> {
        self.layout(cr, s, size, italic, Some((x, y, 0., false)))?;
        Ok(())
    }

    /// y はベースライン、align は左 0、中央 0.5、右 1。
    pub fn draw(&self, cr: &Context, x: f64, y: f64, s: &str, size: f64, align: f64) -> Result<()> {
        self.layout(cr, s, size, &[], Some((x, y, align, false)))?;
        Ok(())
    }

    /// 白縁用の輪郭だけを現在のパスに追加。文字本体は draw で出力する。
    pub fn path(&self, cr: &Context, x: f64, y: f64, s: &str, size: f64, align: f64) -> Result<()> {
        self.layout(cr, s, size, &[], Some((x, y, align, true)))?;
        Ok(())
    }

    fn layout(
        &self,
        cr: &Context,
        s: &str,
        size: f64,
        italic: &[Range<usize>],
        position: Option<(f64, f64, f64, bool)>,
    ) -> Result<f64> {
        cr.save()?;
        cr.set_font_options(&self.faces.options);
        cr.set_font_size(size);
        let runs = self.runs(s, italic);
        let mut width = 0.;
        for (face, text) in &runs {
            cr.set_font_face(face);
            width += cr.text_extents(text)?.x_advance();
        }
        if let Some((x, y, align, path)) = position {
            cr.move_to(x - width * align, y);
            for (face, text) in runs {
                cr.set_font_face(face);
                if path {
                    cr.text_path(&text);
                } else {
                    cr.show_text(&text)?;
                }
            }
        }
        cr.restore()?;
        Ok(width)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairo::{Format, ImageSurface, PdfSurface};

    #[test]
    fn command_font_is_confined_to_input() -> Result<()> {
        let f = Fonts::new()?.command();
        let runs = f.runs("vl> lev 850 あ", &[]);
        assert!(std::ptr::eq(runs[0].0, &f.faces.command.cairo));
        assert!(std::ptr::eq(runs[1].0, &f.faces.jp.cairo));
        let printed = f.for_output(Output::Still);
        assert!(std::ptr::eq(
            printed.runs("850", &[])[0].0,
            &f.faces.inter.cairo
        ));
        Ok(())
    }

    #[test]
    fn regular_inter_takes_precedence_within_mixed_labels() -> Result<()> {
        let fonts = Fonts::new()?;
        let inter = &fonts.faces.inter;
        let jp = &fonts.faces.jp;
        assert_eq!(
            inter.ft.postscript_name().as_deref(),
            Some("Inter-Regular-Viloka")
        );
        assert_eq!(
            jp.ft.postscript_name().as_deref(),
            Some("NotoSansJP-Regular")
        );
        // 両方に収録された文字も含め、単独で表示できる Inter の文字をすべて確認。
        for (code, _) in inter.ft.chars() {
            let Some(c) = char::from_u32(code as u32).filter(|c| !c.is_control()) else {
                continue;
            };
            let runs = fonts.runs(&c.to_string(), &[]);
            assert!(std::ptr::eq(runs[0].0, &inter.cairo), "{c:?}");
            assert_eq!(runs[0].1, c.to_string());
        }
        let label = "気温: 850 hPa, −1.5°C (150°E) / α²; ω ± 1 m s⁻¹。日本語! 42";
        let runs = fonts.runs(label, &[]);
        assert_eq!(
            runs.iter().map(|(_, s)| s.as_str()).collect::<String>(),
            label
        );
        for (face, text) in runs {
            for c in text.chars() {
                let expected = if inter.ft.get_char_index(c as usize).is_some() {
                    inter
                } else {
                    jp
                };
                assert!(std::ptr::eq(face, &expected.cairo), "{c:?}");
            }
        }
        Ok(())
    }

    #[test]
    fn metrics_match_across_surfaces_and_fallback() -> Result<()> {
        let fonts = Fonts::new()?;
        let image = ImageSurface::create(Format::ARgb32, 512, 128)?;
        let screen = Context::new(&image)?;
        let pdf = PdfSurface::for_stream(256., 64., Vec::<u8>::new())?;
        let paper = Context::new(&pdf)?;
        screen.scale(2., 2.);
        let measure = |s| fonts.width(&screen, s, 16.);
        assert!(measure("00:11") < measure("08:48"));
        let tabular = fonts.tabular();
        let time = |s| tabular.width(&screen, s, 16.);
        assert_eq!(time("00:11"), time("08:48"));
        assert_eq!(time("111 hPa"), time("850 hPa"));
        assert_eq!(time("850 hPa"), tabular.width(&paper, "850 hPa", 16.));
        assert_eq!(time("UTC"), measure("UTC"));
        assert_eq!(time("日本語"), measure("日本語"));
        assert_eq!(fonts.faces.tabular.ft.chars().count(), 10);
        let label = "気温 150°E 850 hPa −1.2 m s⁻¹";
        assert_eq!(measure(label), fonts.width(&paper, label, 16.));
        assert_eq!(measure("日本語"), 48.);
        assert_eq!(measure("\u{10ffff}"), measure("[U+10FFFF]"));
        assert_eq!(measure("A\0B"), measure("A[U+0000]B"));
        Ok(())
    }

    #[test]
    fn physical_symbols_stay_italic_in_stills_with_proportional_digits() -> Result<()> {
        let fonts = Fonts::new()?;
        let label = "気温 t 850 hPa · Temperature · ω [Pa s⁻¹]";
        let t = label.find(" t ").unwrap() + 1;
        let omega = label.find('ω').unwrap();
        let italic = [t..t + 1, omega..omega + 'ω'.len_utf8()];
        for output in [Output::Screen, Output::Movie, Output::Still] {
            let font = fonts.for_output(output);
            let runs = font.runs(label, &italic);
            let slanted: Vec<_> = runs
                .iter()
                .filter(|(face, _)| std::ptr::eq(*face, &font.faces.italic.cairo))
                .map(|(_, s)| s.as_str())
                .collect();
            assert_eq!(slanted, ["t", "ω"]);
        }
        let command = fonts.command();
        for (face, _) in command.runs("vars t u v", &[5..6, 7..8, 9..10]) {
            assert!(std::ptr::eq(face, &fonts.faces.command.cairo));
        }
        let fonts = fonts.for_output(Output::Still).tabular();
        let runs = fonts.runs("2024-06-01 00:00 UTC  850 hPa", &[]);
        assert_eq!(runs.len(), 1);
        assert!(std::ptr::eq(runs[0].0, &fonts.faces.inter.cairo));
        let pdf = PdfSurface::for_stream(400., 48., Vec::<u8>::new())?;
        let cr = Context::new(&pdf)?;
        let width = fonts.width_mixed(&cr, label, 16., &italic);
        fonts.draw_mixed(&cr, [12., 30.], label, 16., &italic)?;
        assert!((cr.current_point()?.0 - 12. - width).abs() < 0.02);
        cr.show_page()?;
        let bytes = pdf
            .finish_output_stream()
            .unwrap()
            .downcast::<Vec<u8>>()
            .unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("Inter-Regular-Viloka-Tabular"));
        for ps in [
            "Inter-Regular-Viloka",
            "Inter-Italic-Viloka",
            "NotoSansJP-Regular",
        ] {
            assert!(text.contains(ps), "missing embedded font {ps}");
        }
        Ok(())
    }

    #[test]
    fn halo_is_an_outline_but_pdf_labels_keep_embedded_text() -> Result<()> {
        let fonts = Fonts::new()?;
        let pdf = PdfSurface::for_stream(320., 48., Vec::<u8>::new())?;
        let cr = Context::new(&pdf)?;
        let label = "気温 850 hPa  −5°C  m s⁻¹";
        cr.set_source_rgb(1., 1., 1.);
        fonts.path(&cr, 160., 30., label, 16., 0.5)?;
        let (left, _, right, _) = cr.path_extents()?;
        assert!(((left + right) / 2. - 160.).abs() < 2.);
        cr.stroke()?;
        cr.set_source_rgb(0., 0., 0.);
        fonts.draw(&cr, 160., 30., label, 16., 0.5)?;
        cr.show_page()?;
        let bytes = pdf
            .finish_output_stream()
            .unwrap()
            .downcast::<Vec<u8>>()
            .unwrap();
        let parts = String::from_utf8_lossy(&bytes);
        assert!(parts.contains("Inter-Regular-Viloka") && parts.contains("NotoSansJP-Regular"));
        assert!(parts.matches("/FontFile2").count() >= 2);
        assert!(parts.matches("/ToUnicode").count() >= 2);
        assert!(!parts.contains("/Subtype /Image"));
        Ok(())
    }
}
