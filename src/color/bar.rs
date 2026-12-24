//! 画面とベクター PDF で同じ階級位置・数値・書体を使う横カラーバー。
use super::Scale;
use crate::{
    render::{Pen, rgb},
    text::Fonts,
};
use anyhow::Result;
use cairo::Context;

const LABEL_SIZE: f64 = 14.;

struct Label {
    x: f64,
    width: f64,
    text: String,
}

// 小さい値の目盛に指数を繰り返さず、単位の横に1回だけ置く。
fn exponent(s: &Scale) -> i32 {
    let magnitude = s.ticks[0].abs().max(s.ticks.last().unwrap().abs());
    if magnitude == 0. || (0.01..100_000.).contains(&magnitude) {
        0
    } else {
        (magnitude.log10().floor() as i32).max(-307)
    }
}

fn units(s: &Scale, unit: &str) -> String {
    let exp = exponent(s);
    let name = unit.trim();
    if exp == 0 {
        return if name.is_empty() {
            String::new()
        } else {
            format!("[{name}]")
        };
    }
    let power: String = exp
        .to_string()
        .chars()
        .map(|c| match c.to_digit(10) {
            Some(i) => ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'][i as usize],
            None => '⁻',
        })
        .collect();
    if name.is_empty() || name == "1" {
        format!("×10{power}")
    } else {
        format!("[10{power} {name}]")
    }
}

fn number(v: f64) -> String {
    if v == 0. {
        return "0".into();
    }
    let sign = if v < 0. { "−" } else { "" };
    let precision = (7. - v.abs().log10().floor()) as usize;
    let digits = format!("{:.precision$}", v.abs());
    format!(
        "{sign}{}",
        digits.trim_end_matches('0').trim_end_matches('.')
    )
}

// 降水強度や 0 の両側をまとめた場合は、各階級を等幅に描く。
fn fraction(s: &Scale, i: usize, value: f64) -> f64 {
    let n = s.colors.len();
    if s.merged_zero() || s.rain_bins() {
        i as f64 / n as f64
    } else {
        (value - s.levels[0]) / (s.levels[n] - s.levels[0])
    }
}

fn labels(cr: &Context, fonts: &Fonts, s: &Scale, w: f64, unit: f64) -> Vec<Label> {
    let merged = s.merged_zero();
    let last = s.ticks.len() - 1;
    let divisor = 10f64.powi(exponent(s));
    let label = |i: usize| {
        let value = s.ticks[i];
        let mut text = number(value / divisor);
        if s.rain_bins() && i == last {
            text.push('+');
        }
        Label {
            x: if last == 0 {
                w * 0.5
            } else {
                // 0 を境界から除いた分、正の目盛を1区間左に寄せる。
                let boundary = i - usize::from(merged && value > 0.);
                fraction(s, boundary, value) * w
            },
            width: fonts.width(cr, &text, LABEL_SIZE * unit),
            text,
        }
    };
    if last == 0 {
        return vec![label(0)];
    }
    // 0 を含む元の刻みで左右対称に間引き、中立色の内側の 0 だけ表示しない。
    let zero = s.ticks.iter().position(|&v| v == 0.);
    let visible = |&i: &usize| !merged || Some(i) != zero;
    let fits = |ls: &[Label]| {
        ls.windows(2)
            .all(|p| p[1].x - p[0].x >= (p[0].width + p[1].width) * 0.5 + 5. * unit)
    };
    let limit = last.min((w / (LABEL_SIZE * unit)).floor() as usize);
    for count in (2..=limit).rev() {
        if !last.is_multiple_of(count) {
            continue;
        }
        let step = last / count;
        if zero.is_some_and(|i| !i.is_multiple_of(step)) {
            continue;
        }
        let selected: Vec<_> = (0..=last)
            .step_by(step)
            .filter(visible)
            .map(label)
            .collect();
        if fits(&selected) {
            return selected;
        }
    }
    // 等分できないときは、両端に加えて0または中央付近の目盛を残す。
    let middle = zero.filter(|&i| i > 0 && i < last).unwrap_or(last / 2);
    let selected: Vec<_> = [0, middle, last]
        .into_iter()
        .filter(visible)
        .map(label)
        .collect();
    if fits(&selected) {
        selected
    } else {
        vec![label(0), label(last)]
    }
}

// 延長三角形を含む凡例全体を一筆書きにする。各色帯の境界は描かないため、
// PDF の拡大表示でも隣接する帯の間に線や白い継ぎ目を作らない。
fn outline(
    cr: &Context,
    theme: &'static crate::theme::Theme,
    rect: [f64; 4],
    under: f64,
    over: f64,
    unit: f64,
) -> Result<()> {
    let [x, y, w, h] = rect;
    let start = x + under;
    let end = x + w - over;
    cr.new_path();
    if under > 0. {
        cr.move_to(x, y + h * 0.5);
        cr.line_to(start, y);
    } else {
        cr.move_to(x, y);
    }
    cr.line_to(if over > 0. { end } else { x + w }, y);
    if over > 0. {
        cr.line_to(x + w, y + h * 0.5);
        cr.line_to(end, y + h);
    } else {
        cr.line_to(x + w, y + h);
    }
    cr.line_to(if under > 0. { start } else { x }, y + h);
    if under > 0. {
        cr.line_to(x, y + h * 0.5);
    }
    cr.close_path();
    rgb(cr, theme.tick);
    cr.set_line_width(unit);
    cr.set_line_join(cairo::LineJoin::Round);
    cr.stroke()?;
    Ok(())
}

/// rect は色帯の [左, 上, 幅, 高さ]。数値は下辺の下、単位は右に置く。
pub fn draw(
    cr: &Context,
    fonts: &Fonts,
    scale: &Scale,
    unit_label: &str,
    rect: [f64; 4],
    unit: f64,
) -> Result<()> {
    draw_styled(cr, Pen::new(fonts, unit, false), scale, unit_label, rect)
}
pub(crate) fn draw_styled(
    cr: &Context,
    Pen {
        fonts,
        u: unit,
        theme,
        ..
    }: Pen<'_>,
    scale: &Scale,
    unit_label: &str,
    [x, y, w, h]: [f64; 4],
) -> Result<()> {
    if scale.colors.is_empty() || w <= 0. || h <= 0. || unit <= 0. {
        return Ok(());
    }
    cr.save()?;
    // 凡例全体の幅と単位の位置は変えず、端の三角形の付け根を境界の目盛に合わせる。
    let cap = h.min(w * 0.06);
    let [under, over] = scale.extend.map(|on| if on { cap } else { 0. });
    let (start, end) = (x + under, x + w - over);
    let width = end - start;
    let mut left = start;
    for (i, &color) in scale.colors.iter().enumerate() {
        let right = start + width * fraction(scale, i + 1, scale.levels[i + 1]);
        rgb(cr, color);
        // 隣接する長方形を少し重ね、PDF 閲覧時の白い継ぎ目を防ぐ。
        cr.rectangle(left, y, (right + unit).min(end) - left, h);
        cr.fill()?;
        left = right;
    }
    for (base, dx, edge) in [(start, -under, scale.under), (end, over, scale.over)] {
        if dx != 0. {
            rgb(cr, edge);
            let overlap = dx.signum() * 0.5 * unit;
            cr.move_to(base - overlap, y);
            cr.line_to(base + dx, y + h * 0.5);
            cr.line_to(base - overlap, y + h);
            cr.fill()?;
        }
    }
    outline(cr, theme, [x, y, w, h], under, over, unit)?;
    rgb(cr, theme.tick);
    let labels = labels(cr, fonts, scale, width, unit);
    let mut size = LABEL_SIZE * unit;
    if let [a, b] = labels.as_slice() {
        size *= ((b.x - a.x) / ((a.width + b.width) * 0.5 + 5. * unit)).min(1.);
    }
    for l in labels {
        fonts.draw(cr, start + l.x, y + h + 19. * unit, &l.text, size, 0.5)?;
    }
    let label = units(scale, unit_label);
    if !label.is_empty() {
        let size = LABEL_SIZE * unit;
        let width = fonts.width(cr, &label, size);
        let room = (fonts.width(cr, unit_label, size) + 36. * unit).min(110. * unit);
        let fit = size * (room / width).min(1.);
        fonts.draw(
            cr,
            x + w + 9. * unit,
            y + h * 0.5 + 0.35 * fit,
            &label,
            fit,
            0.,
        )?;
    }
    cr.restore()?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{color::scale, model::Meta};
    use cairo::{Format, ImageSurface, PdfSurface};

    fn pixel(data: &[u8], width: usize, x: usize, y: usize) -> [u8; 3] {
        let k = (y * width + x) * 4;
        let [_, r, g, b] = u32::from_ne_bytes(data[k..k + 4].try_into().unwrap()).to_be_bytes();
        [r, g, b]
    }

    fn wind() -> Scale {
        let m = Meta {
            name: "u".into(),
            ..Meta::default()
        };
        scale(&m, false, -10., 10., None, None).unwrap()
    }

    #[test]
    fn merged_neutral_is_one_band_labeled_only_at_its_edges() -> Result<()> {
        let fonts = Fonts::new()?;
        let mut image = ImageSurface::create(Format::Rgb24, 500, 48)?;
        let s = wind();
        assert_eq!(s.levels, [-10., -8., -6., -4., -2., 2., 4., 6., 8., 10.]);
        {
            let cr = Context::new(&image)?;
            draw(&cr, &fonts, &s, "m s⁻¹", [20., 4., 450., 13.], 1.)?;
            let ticks = labels(&cr, &fonts, &s, 450., 1.);
            assert_eq!(ticks.len(), s.levels.len());
            for (i, tick) in ticks.iter().enumerate() {
                assert_eq!(tick.text, number(s.levels[i]));
                assert!((tick.x - 50. * i as f64).abs() < 1e-8, "{}", tick.text);
            }
            let manual = scale(
                &Meta::default(),
                true,
                -10.,
                10.,
                None,
                Some([-10., 10., 2.]),
            )?;
            let ticks = labels(&cr, &fonts, &manual, 450., 1.);
            assert_eq!(ticks.len(), manual.levels.len());
            assert!(ticks.iter().all(|l| l.text != "0"));
            assert_eq!(ticks[4].x, 200.);
            assert_eq!(ticks[5].x, 250.);
        }
        let data = image.data().unwrap();
        for i in 1..449 {
            assert_eq!(pixel(&data, 500, 20 + i, 10), s.colors[i / 50], "x={i}");
        }
        Ok(())
    }

    #[test]
    fn triangle_ends_only_on_exceeded_sides() -> Result<()> {
        let fonts = Fonts::new()?;
        for (min, max) in [(0., 5.), (-1., 5.), (0., 6.), (-1., 6.)] {
            let s = scale(&Meta::default(), false, min, max, None, Some([0., 5., 1.]))?;
            let mut image = ImageSurface::create(Format::Rgb24, 240, 48)?;
            {
                let cr = Context::new(&image)?;
                rgb(&cr, [255; 3]);
                cr.paint()?;
                draw(&cr, &fonts, &s, "", [20., 5., 200., 12.], 1.)?;
            }
            let data = image.data().unwrap();
            let pixel = |x: usize, y: usize| {
                let k = (y * 240 + x) * 4;
                let [_, r, g, b] =
                    u32::from_ne_bytes(data[k..k + 4].try_into().unwrap()).to_be_bytes();
                [r, g, b]
            };
            for (x, on, value, bound) in [(24, min < 0., min, 0.), (215, max > 5., max, 5.)] {
                assert_eq!(pixel(x, 11), s.color(value));
                let y = if on { 5 } else { 6 };
                assert_eq!(pixel(x, y), if on { [255; 3] } else { s.color(bound) });
            }
        }
        Ok(())
    }

    #[test]
    fn narrow_bar_keeps_endpoints_without_collisions() -> Result<()> {
        let fonts = Fonts::new()?;
        let image = ImageSurface::create(Format::Rgb24, 340, 48)?;
        let cr = Context::new(&image)?;
        let ticks = labels(&cr, &fonts, &wind(), 160., 1.);
        assert_eq!(ticks.first().unwrap().text, "−10");
        assert_eq!(ticks.last().unwrap().text, "10");
        assert!(ticks.iter().all(|l| l.text != "0"));
        for group in ticks.windows(3) {
            assert!((group[2].x - 2. * group[1].x + group[0].x).abs() < 1e-8);
        }
        for pair in ticks.windows(2) {
            assert!(pair[1].x - pair[0].x >= (pair[0].width + pair[1].width) / 2. + 4.);
        }
        // 19色では0を含む元の刻みで間引き、片側だけに目盛を残さない。
        let dense = crate::color::scale_transform(
            &Meta::default(),
            true,
            [-0.5, 0.5],
            None,
            None,
            false,
            super::super::AutoScale::Trimmed,
        )?;
        assert_eq!(dense.colors.len(), 19);
        let ticks = labels(&cr, &fonts, &dense, 550., 1.);
        assert_eq!(ticks.len(), 10);
        for (left, right) in ticks.iter().zip(ticks.iter().rev()).take(5) {
            assert_eq!(left.text, format!("−{}", right.text));
            assert!((left.x + right.x - 550.).abs() < 1e-8);
        }
        let small = scale(&Meta::default(), true, -0.0021, 0.0022, None, None)?;
        let small_labels = labels(&cr, &fonts, &small, 630., 1.);
        assert!(small_labels.iter().all(|l| !l.text.contains('e')));
        assert_eq!(small_labels.len(), 12);
        assert_eq!(small_labels[0].text, "−2.4");
        assert_eq!(units(&small, "Pa s⁻¹"), "[10⁻³ Pa s⁻¹]");
        assert_eq!(units(&small, ""), "×10⁻³");
        let rain = Meta {
            name: "pr".into(),
            units: "mm/hr".into(),
            ..Default::default()
        };
        let s = scale(&rain, false, 0., 85., None, None)?;
        let ticks = labels(&cr, &fonts, &s, 405., 1.);
        assert_eq!(ticks.len(), 9);
        assert_eq!(ticks[8].text, "80+");
        assert_eq!(ticks[8].x, 360.);
        let constant = scale(&rain, false, 0., 0., None, None)?;
        let ticks = labels(&cr, &fonts, &constant, 405., 1.);
        assert_eq!(ticks.len(), 1);
        assert_eq!(ticks[0].x, 202.5);
        Ok(())
    }

    #[test]
    fn outline_covers_the_bar_and_both_extensions_in_each_theme() -> Result<()> {
        let fonts = Fonts::new()?;
        for dark in [false, true] {
            for (min, max, edge) in [(0., 5., false), (-1., 6., true)] {
                let s = scale(&Meta::default(), false, min, max, None, Some([0., 5., 1.]))?;
                assert_eq!(s.extend, [edge, edge]);
                let mut image = ImageSurface::create(Format::Rgb24, 260, 80)?;
                {
                    let cr = Context::new(&image)?;
                    rgb(&cr, crate::theme::theme(dark).canvas);
                    cr.paint()?;
                    cr.set_antialias(cairo::Antialias::None);
                    draw_styled(
                        &cr,
                        Pen::new(&fonts, 2., dark),
                        &s,
                        "",
                        [24., 8., 200., 16.],
                    )?;
                }
                let data = image.data().unwrap();
                let ink = crate::theme::theme(dark).tick;
                for (x, y) in [(124, 8), (124, 23), (24, 16), (223, 16)] {
                    assert_eq!(
                        pixel(&data, 260, x, y),
                        ink,
                        "dark={dark}, {min}..{max}, ({x},{y})"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn outline_is_written_to_the_vector_pdf_surface() -> Result<()> {
        let fonts = Fonts::new()?;
        let s = scale(&Meta::default(), false, -1., 6., None, Some([0., 5., 1.]))?;
        let pdf = PdfSurface::for_stream(260., 80., Vec::<u8>::new())?;
        let cr = Context::new(&pdf)?;
        draw_styled(
            &cr,
            Pen::new(&fonts, 1., false),
            &s,
            "",
            [24., 8., 200., 16.],
        )?;
        cr.show_page()?;
        let bytes = pdf
            .finish_output_stream()
            .unwrap()
            .downcast::<Vec<u8>>()
            .unwrap();
        assert!(
            !bytes
                .windows(b"/Subtype /Image".len())
                .any(|part| { part == b"/Subtype /Image" })
        );
        Ok(())
    }
}
