//! 図の上端の余白で、操作の進み具合と格子値を出し分ける。
use super::{Color, Context, Fonts, Paint, Result, Size, draw_scaled, rgb};
use crate::render::{names::Label, rgba};

pub(crate) struct Reading {
    pub name: Label,
    pub value: String,
    pub unit: String,
    pub detail: String,
}

pub(crate) enum Status {
    Progress {
        title: String,
        fields: Label,
        context: String,
        step: usize,
        count: usize,
        suffix: String,
        cancel: String,
    },
    Values {
        coord: String,
        time_series: bool,
        fields: Vec<Reading>,
    },
}

fn grouped(n: usize) -> String {
    let mut s = n.to_string();
    for i in (1..s.len()).rev().skip(2).step_by(3) {
        s.insert(i, ',');
    }
    s
}

impl Status {
    // 端末では従来どおり1行で読み上げられる表記を使う。
    pub fn text(&self) -> String {
        match self {
            Self::Progress {
                title,
                fields,
                context,
                step,
                count,
                suffix,
                cancel,
            } => {
                let mut text = format!("{title}  {}{context}", fields.text);
                if *count > 1 {
                    text.push_str(&format!("  {step} / {count}"));
                }
                format!("{text}{suffix}  Ctrl+C{cancel}")
            }
            Self::Values { coord, fields, .. } => {
                let mut text = coord.clone();
                for f in fields {
                    text.push_str("     ");
                    if !f.name.text.is_empty() {
                        text.push_str(&f.name.text);
                        text.push_str("  ");
                    }
                    text.push_str(&f.value);
                    if !f.unit.is_empty() {
                        text.push(' ');
                        text.push_str(&f.unit);
                    }
                    text.push_str(&f.detail);
                }
                text
            }
        }
    }

    pub fn draw(&self, cr: &Context, fonts: &Fonts, size: Size, dark: bool) -> Result<()> {
        draw_scaled(cr, fonts, size, dark, |paint| {
            let digits = fonts.tabular();
            let p = Paint {
                fonts: &digits,
                ..*paint
            };
            if p.width > 50. {
                match self {
                    Self::Progress { .. } => p.progress(self)?,
                    Self::Values {
                        coord,
                        time_series,
                        fields,
                    } => p.values(coord, *time_series, fields)?,
                }
            }
            Ok((vec![], None))
        })?;
        Ok(())
    }
}

impl Paint<'_> {
    fn strip(&self, width: f64) -> Result<f64> {
        let w = (width.ceil() + 22.).min(self.width - 12.);
        let x = ((self.width - w) * 0.5).floor();
        self.rounded([x, 1., w, 21.], 7.);
        rgb(self.cr, self.theme.dock);
        self.cr.fill_preserve()?;
        rgba(self.cr, self.theme.border, 0.28);
        self.cr.set_line_width(0.7);
        self.cr.stroke()?;
        self.cr.rectangle(x + 6., 1., w - 12., 21.);
        self.cr.clip();
        Ok(x + 11.)
    }

    fn separator(&self, x: f64) -> Result<()> {
        rgba(self.cr, self.theme.border, 0.52);
        self.cr.rectangle(x.round(), 5., 1., 13.);
        self.cr.fill()?;
        Ok(())
    }

    fn status_text(&self, x: f64, s: &str, size: f64, color: Color) -> Result<()> {
        rgb(self.cr, color);
        self.fonts.draw(self.cr, x, 11.5 + size * 0.36, s, size, 0.)
    }

    fn progress(&self, status: &Status) -> Result<()> {
        let Status::Progress {
            title,
            fields,
            context,
            step,
            count,
            suffix,
            cancel,
        } = status
        else {
            unreachable!()
        };
        let t = self.theme;
        let cr = self.cr;
        let width = |s: &str, size| self.fonts.width(cr, s, size).ceil();
        let avail = self.width - 34.;
        let title_width = width(title, 13.);
        let name_width = self
            .fonts
            .width_mixed(cr, &fields.text, 13., &fields.italic)
            .ceil();
        let hint_width = width("Ctrl+C", 11.5) + 10.;
        let cancel_width = hint_width + width(cancel, 12.) + 22.;
        let count_width = width(&grouped(*count), 12.);
        let tail = format!(" / {}{suffix}", grouped(*count));
        let counts = count_width + width(&tail, 12.) + 10.;
        let percent_width = width("100%", 13.);
        let fraction = (*step as f64 / (*count).max(1) as f64).min(1.);
        let percent = format!("{}%", (fraction * 100.).floor() as usize);
        let detailed = *count > 1;
        // 進捗に応じて帯の幅や開始位置が揺れないよう、数字の最大幅を先に確保する。
        let core = title_width + name_width + 9. + if detailed { percent_width + 22. } else { 0. };
        let cancel_width = if core + cancel_width + 48. <= avail {
            cancel_width
        } else {
            0.
        };
        let counts = if detailed && core + cancel_width + counts + 56. <= avail {
            counts
        } else {
            0.
        };
        let extra = width(context, 12.);
        let extra = if core + cancel_width + counts + extra + 64. <= avail {
            extra
        } else {
            0.
        };
        let bar = if detailed {
            (avail - core - counts - cancel_width - extra).clamp(0., 100.)
        } else {
            0.
        };
        let lead = (avail
            - counts
            - cancel_width
            - bar
            - extra
            - if detailed { percent_width + 22. } else { 0. })
        .max(0.);
        let name = name_width.min((lead - title_width.min(70.) - 9.).max(0.));
        let title_width = title_width.min((lead - name - 9.).max(0.));
        let mut x = self.strip(
            title_width
                + 9.
                + name
                + extra
                + counts
                + cancel_width
                + if detailed {
                    bar + percent_width + 22.
                } else {
                    0.
                },
        )?;
        if title_width > 14. {
            self.label([x, 16., title_width], title, 13., t.text)?;
        }
        x += title_width + 9.;
        if name > 8. {
            self.mixed(
                [x, 16., name],
                &fields.text,
                13.,
                t.accent_text,
                &fields.italic,
            )?;
        }
        x += name;
        if extra > 0. {
            self.status_text(x, context, 12., t.muted)?;
            x += extra;
        }
        if detailed {
            x += 14.;
            if bar >= 8. {
                self.rounded([x, 9., bar, 5.], 2.5);
                rgba(cr, t.border, 0.35);
                cr.fill_preserve()?;
                cr.save()?;
                cr.clip();
                rgb(cr, t.accent);
                let filled = bar * fraction;
                if filled > 0. {
                    self.rounded([x, 9., filled, 5.], (filled * 0.5).min(2.5));
                    cr.fill()?;
                }
                cr.restore()?;
            }
            x += bar + 8.;
            rgb(cr, t.accent_text);
            self.fonts
                .draw(cr, x + percent_width, 16., &percent, 13., 1.)?;
            x += percent_width;
            if counts > 0. {
                x += 10. + count_width;
                rgb(cr, t.text);
                self.fonts.draw(cr, x, 16., &grouped(*step), 12., 1.)?;
                self.status_text(x, &tail, 12., t.muted)?;
                x += counts - 10. - count_width;
            }
        }
        if cancel_width > 0. {
            self.separator(x + 11.)?;
            x += 22.;
            self.rounded([x, 4., hint_width, 15.], 4.);
            rgba(cr, t.border, 0.17);
            cr.fill()?;
            self.status_text(x + 5., "Ctrl+C", 11.5, t.muted)?;
            self.status_text(x + hint_width, cancel, 12., t.muted)?;
        }
        Ok(())
    }

    fn values(&self, coord: &str, series: bool, fields: &[Reading]) -> Result<()> {
        let cr = self.cr;
        let t = self.theme;
        let measure = |s: &str, size| self.fonts.width(cr, s, size).ceil();
        let width = |r: &Reading| {
            let name = self
                .fonts
                .width_mixed(cr, &r.name.text, 13., &r.name.italic)
                .ceil();
            let value = measure(&r.value, 14.);
            let unit = measure(&r.unit, 12.5);
            let detail = measure(&r.detail, 12.);
            (name, value, unit, detail)
        };
        // 数値が途中で切れると桁を誤読する。収まらないときは補足、変数名、
        // 続く変数の順に省略し、値と単位は必ず組で表示する。
        let available = (self.width - 52.).max(0.);
        let coord_max = measure(coord, 13.);
        let mut total = 0.;
        let mut sizes = Vec::new();
        let more = measure("  …", 13.);
        for (i, r) in fields.iter().enumerate() {
            let (name, value, unit, detail) = width(r);
            let reserved = if i + 1 < fields.len() { more } else { 0. };
            let room = available - total - reserved - coord_max.min(62.);
            let fixed = 22. + 7. + value + if unit > 0. { 4. + unit } else { 0. };
            if room < fixed + name.min(18.) {
                break;
            }
            let name = name.min(room - fixed);
            let detail = if fixed + name + detail <= room {
                detail
            } else {
                0.
            };
            total += fixed + name + detail;
            sizes.push((name, value, unit, detail));
        }
        let truncated = sizes.len() < fields.len();
        if truncated {
            total += more;
        }
        let coord_width = coord_max.min((available - total).max(0.));
        let mut x = self.strip(18. + coord_width + total)?;
        // 時刻・地点を示す図形と、変数ごとの読み取り値を分ける。
        let (cx, cy) = (x + 5.5, 11.5);
        cr.set_line_width(1.3);
        cr.set_line_cap(cairo::LineCap::Round);
        rgb(cr, t.muted);
        cr.arc(cx, cy, if series { 5.3 } else { 4.2 }, 0., super::TAU);
        cr.stroke()?;
        if series {
            cr.move_to(cx, cy - 3.);
            cr.line_to(cx, cy);
            cr.line_to(cx + 2.3, cy + 1.4);
        } else {
            for (dx, dy) in [(1., 0.), (-1., 0.), (0., 1.), (0., -1.)] {
                cr.move_to(cx + dx * 3., cy + dy * 3.);
                cr.line_to(cx + dx * 6., cy + dy * 6.);
            }
        }
        cr.stroke()?;
        x += 18.;
        self.label([x, 16., coord_width], coord, 13., t.muted)?;
        x += coord_width;
        for (r, (name, value, unit, detail)) in fields.iter().zip(sizes) {
            self.separator(x + 11.)?;
            x += 22.;
            self.mixed(
                [x, 16., name],
                &r.name.text,
                13.,
                t.accent_text,
                &r.name.italic,
            )?;
            x += name + 7.;
            self.status_text(x, &r.value, 14., t.text)?;
            x += value;
            if unit > 0. {
                self.status_text(x + 4., &r.unit, 12.5, t.muted)?;
                x += 4. + unit;
            }
            if detail > 0. {
                self.status_text(x, &r.detail, 12., t.muted)?;
                x += detail;
            }
        }
        if truncated {
            self.status_text(x, "  …", 13., t.muted)?;
        }
        Ok(())
    }
}
