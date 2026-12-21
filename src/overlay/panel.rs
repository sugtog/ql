//! キーボード選択とクリックの位置は同じ行レイアウトから求める。
use super::*;
use crate::tty::RowHint;
use std::ops::Range;
mod details;

const HEAD: f64 = 52.;
const PAD: f64 = 10.;
const INSET: f64 = PAD + 12.;
const BODY: f64 = 15.;
const SMALL: f64 = 13.;

fn heading(p: &Prompt, first: usize, i: usize) -> Option<(&str, f64)> {
    let group = p.rows.get(i)?.group.as_str();
    (!group.is_empty() && (i == first || p.rows[i - 1].group != group))
        .then_some((group, if i == first { 26. } else { 34. }))
}

// 見出しだけを一覧の末尾に残さない。途中から表示するときは先頭の所属を再掲する。
fn visible(p: &Prompt, budget: f64, limit: usize, row_height: f64) -> (Range<usize>, f64) {
    let n = p.menu.len();
    let active = p.selected.min(n.saturating_sub(1));
    for count in (1..=n.min(limit)).rev() {
        let first = p.menu_start.map_or_else(
            || active.saturating_sub(count / 2).min(n - count),
            |first| first.clamp((active + 1).saturating_sub(count), active.min(n - count)),
        );
        let rows = first..first + count;
        let headers: f64 = rows
            .clone()
            .filter_map(|i| heading(p, first, i).map(|(_, h)| h))
            .sum();
        let height = row_height * count as f64 + headers;
        if height <= budget || count == 1 {
            return (rows, height);
        }
    }
    (0..0, 0.)
}

impl Paint<'_> {
    fn surface(&self, rect: Rect) -> Result<()> {
        let [x, y, w, h] = rect;
        // 中央まで何度も塗り重ねず、四辺と四隅にだけ影を付ける。
        let cr = self.cr;
        let shade = |gradient: &cairo::Gradient, [a, b, width, height]: Rect| -> Result<()> {
            for (d, alpha) in [
                (0., 0.16),
                (0.25, 0.072),
                (0.5, 0.027),
                (0.75, 0.007),
                (1., 0.),
            ] {
                gradient.add_color_stop_rgba(d, 0.015, 0.032, 0.071, alpha);
            }
            cr.set_source(gradient)?;
            cr.rectangle(a, b, width, height);
            cr.fill()?;
            Ok(())
        };
        cr.save()?;
        cr.translate(x, y + 3.);
        cr.set_antialias(cairo::Antialias::None);
        let (r, outer) = (18., 34.);
        for sign in [-1., 1.] {
            let a = if sign < 0. { r } else { w - r };
            let b = if sign < 0. { r } else { h - r };
            let edge = sign * outer;
            shade(
                &cairo::LinearGradient::new(a + sign * r, 0., a + edge, 0.),
                [a, r, edge, h - 2. * r],
            )?;
            shade(
                &cairo::LinearGradient::new(0., b + sign * r, 0., b + edge),
                [r, b, w - 2. * r, edge],
            )?;
            for (cy, height) in [(r, -outer), (h - r, outer)] {
                shade(
                    &cairo::RadialGradient::new(a, cy, r, a, cy, outer),
                    [a, cy, edge, height],
                )?;
            }
        }
        cr.restore()?;
        self.rounded(rect, r);
        rgb(self.cr, self.theme.face);
        self.cr.fill()?;
        Ok(())
    }

    fn chevron(&self, x: f64, y: f64, width: f64, ink: Color) -> Result<()> {
        let cr = self.cr;
        rgb(cr, ink);
        cr.set_line_width(1.5);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        cr.move_to(x - width / 2., y - width.abs());
        cr.line_to(x + width / 2., y);
        cr.line_to(x - width / 2., y + width.abs());
        cr.stroke()?;
        Ok(())
    }

    fn title(&self, [x, y, w, _]: Rect, p: &Prompt, form: bool, hits: &mut Vec<Hit>) -> Result<()> {
        let t = self.theme;
        let mut left = x + INSET;
        let mut right = x + w - INSET;
        let cy = y + HEAD / 2. + 1.;
        let width = |s: &str, size| self.fonts.width(self.cr, s, size);
        let searching = !form && !p.line.is_empty();
        if searching || !form && !p.filter_hint.is_empty() {
            let sw = if searching {
                w * 0.34
            } else {
                width(&p.filter_hint, SMALL)
            };
            let sx = right - sw;
            let cr = self.cr;
            rgb(cr, if searching { t.accent } else { t.muted });
            cr.set_line_width(1.4);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.new_sub_path();
            cr.arc(sx - 15., cy - 1., 5., 0., TAU);
            cr.move_to(sx - 11.5, cy + 2.5);
            cr.line_to(sx - 7.5, cy + 6.5);
            cr.stroke()?;
            if searching {
                self.edit([sx, cy + 5., sw], p, BODY)?;
            } else {
                self.label([sx, cy + 4.5, sw], &p.filter_hint, SMALL, t.muted)?;
            }
            right = sx - 36.;
        }
        if !p.trail.is_empty() {
            self.chevron(left, cy, -5., t.text)?;
            left += 19.;
            // 狭い場合は手前の階層と現在位置を優先する。
            let room = (right - left - width(&p.status, 17.) - 24.).max(0.);
            let mut ancestors = String::new();
            for title in p.trail.iter().rev() {
                let next = if ancestors.is_empty() {
                    title.clone()
                } else {
                    format!("{title}   ›   {ancestors}")
                };
                if width(&next, SMALL) > room {
                    break;
                }
                ancestors = next;
            }
            if !ancestors.is_empty() {
                let n = width(&ancestors, SMALL);
                self.label([left, cy + 4.5, n], &ancestors, SMALL, t.muted)?;
                left += n + 12.;
                self.chevron(left, cy, 3.5, t.muted)?;
                left += 12.;
            }
            hits.push((
                usize::MAX - 1,
                [x + 3., y + 6., (left - x - 6.).max(40.), HEAD - 12.],
            ));
        }
        self.label([left, cy + 6., right - left], &p.status, 17., t.text)
    }

    fn entry(
        &self,
        rect: Rect,
        p: &Prompt,
        i: usize,
        field_column: Option<f64>,
        colors: bool,
        branches: bool,
    ) -> Result<()> {
        let [x, y, w, h] = rect;
        let cy = y + h / 2.;
        let t = self.theme;
        let active = i == p.selected;
        if active {
            rgb(self.cr, t.selected);
            self.rounded([x, y + 1., w, h - 2.], 8.);
            self.cr.fill()?;
        }
        let ink = if active { t.accent_text } else { t.text };
        let secondary = if active { t.accent_text } else { t.muted };
        let label = &p.menu[i];
        let mut left = x + 12.;
        let mut right = x + w - 12.;
        let base = cy + 5.5;
        if let Some(column) = field_column {
            let (name, value) = label.split_once('　').unwrap_or((label, ""));
            self.label([left, base, column - left - 12.], name, 14., ink)?;
            let field = [column, base, right - column];
            if active {
                return self.edit(field, p, BODY);
            }
            return self.label(field, value, BODY, t.text);
        }
        let blank = RowHint::default();
        let hint = p.rows.get(i).unwrap_or(&blank);
        if hint.branch {
            self.chevron(right - 4., cy, 4., secondary)?;
        }
        if branches {
            right -= 22.;
        }
        // 図法名・配色名がそのまま引数になる行は一度だけ書く。
        // 接頭辞を控えめに添え、色見本は常に右端の同じ位置にそろえる。
        if let Some((cmd @ ("proj" | "cmap"), arg)) = hint.key.split_once(' ')
            && (colors || arg.eq_ignore_ascii_case(label))
        {
            let width = self.fonts.width(self.cr, cmd, SMALL);
            self.label([left, base, width], cmd, SMALL, secondary)?;
            left += width + 9.;
            if colors && arg == "auto" {
                let width = self.fonts.width(self.cr, label, SMALL);
                self.label([right - width, base, width], label, SMALL, secondary)?;
                return self.label([left, base, right - left - width - 16.], arg, BODY, ink);
            }
        } else if !hint.key.is_empty() {
            let key = &hint.key;
            let key_w = self.fonts.width(self.cr, key, SMALL).min(w * 0.42);
            self.label([right - key_w, cy + 4.5, key_w], key, SMALL, secondary)?;
            right -= key_w + 18.;
        }
        if colors && color::palette_name(label).is_some() {
            // 向きの違う2本の矢印。フォントによらず、色見本の右にそろえる。
            let cx = x + w - REVERSE_WIDTH / 2. - 2.;
            let cr = self.cr;
            rgb(cr, secondary);
            cr.set_line_width(1.5);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_line_join(cairo::LineJoin::Round);
            for d in [-1., 1.] {
                let y = cy - 3. * d;
                cr.move_to(cx - 8. * d, y);
                cr.line_to(cx + 8. * d, y);
                cr.line_to(cx + 4. * d, y - 4. * d);
            }
            cr.stroke()?;
            right -= REVERSE_WIDTH;
            let width = (w * 0.24).min(90.);
            self.swatch(right - width, cy - 6., width, label)?;
            right -= width + 16.;
        } else if !hint.detail.is_empty() {
            // ヘルプは説明と操作例の2列、変数選択では描き方に加え右端にキーを置く。
            let split = if hint.key.is_empty() {
                left + (right - left) * 0.54
            } else {
                left + w * 0.37
            };
            self.label([split, base, right - split], &hint.detail, 14., secondary)?;
            right = split - 14.;
        }
        let italic = crate::render::names::spans(label, &p.symbols);
        self.mixed([left, base, right - left], label, BODY, ink, &italic)
    }

    pub(super) fn panel(
        &self,
        p: &Prompt,
        form: bool,
        timeline: Option<(usize, usize)>,
        colors: bool,
    ) -> Result<(Vec<Hit>, Option<Rect>)> {
        // 時刻・高度一覧では、ページ全体の添字を選択行から求める。
        // `timeline` に渡された現在の図の時刻だけを使うと、パネル内で
        // 矢印やスクロールを動かしたときにつまみが取り残される。
        let timeline = p
            .page
            .map(|(start, n)| (start.saturating_add(p.selected).min(n.saturating_sub(1)), n))
            .or(timeline);
        let preview = colors || timeline.is_some();
        let timeline = timeline.filter(|&(_, n)| n > 1);
        let t = self.theme;
        // 項目数や検索結果によって変わるのは下端だけ。上端と横位置は全ページ共通。
        let w = (self.width - 32.).min(480.);
        let x = ((self.width - w) * 0.5).round();
        let y = (16. + 0.17 * (self.height - 300.))
            .min(16. + (self.width - self.height).max(0.) * 0.4)
            .clamp(16., 144.)
            .round();
        let track_height = if self.width < self.height { 34. } else { 40. };
        let header = HEAD
            + if timeline.is_some() {
                track_height - 4.
            } else {
                0.
            };
        if let Some((tabs, active)) = &p.details {
            return self.details(p, [x, y, w], tabs, *active);
        }
        let mut split = self.fit_mixed(&p.note, SMALL, w - 2. * INSET, &p.note_italic);
        if split < p.note.len()
            && let Some(last_space) = p.note[..split].rfind(' ')
            && last_space > split * 3 / 4
        {
            split = last_space;
        }
        let note = if p.note.is_empty() {
            0.
        } else if split < p.note.len() {
            46.
        } else {
            27.
        };
        // layers の確定はパラメータ行と独立した下部ボタンにする。
        let footer = note + if form || p.footer.is_some() { 62. } else { PAD };
        let bottom = if preview { 65. } else { 16. };
        let limit = if preview && self.width < self.height {
            4
        } else {
            12
        };
        // 最小の窓でも再生の開始・終了・速度の3欄が同時に収まる行間にする。
        let row_height = if self.height < 350. { 36. } else { 40. };
        // 縦横比や領域で移動するカラーバーに、パネルの影まで重ならない高さに収める。
        let edge =
            (self.height - bottom).min(p.legend_top.map_or(self.height, |y| f64::from(y) - 20.));
        let budget = edge - y - header - footer;
        let (rows, total) = visible(p, budget, limit, row_height);
        let h = header + total + footer;
        let rect = [x, y, w, h];
        let mut hits = Vec::with_capacity(rows.len() + 4);
        self.surface(rect)?;
        self.title(rect, p, form, &mut hits)?;
        let track = if let Some((at, n)) = timeline {
            let margin = INSET + THUMB;
            let bar = [x + margin, y + HEAD - 5., w - 2. * margin, track_height];
            self.timeline(bar, at, n)?;
            Some(bar)
        } else {
            None
        };
        let branches = p.rows.iter().any(|r| r.branch);
        // 入力中の値やスクロール位置で列が動かないよう、全欄の見出しから一度だけ決める。
        let field_column = form.then(|| {
            let field_width = w - 2. * PAD;
            let need = p
                .menu
                .iter()
                .filter_map(|line| line.split_once('　'))
                .map(|(name, _)| self.fonts.width(self.cr, name, 14.) + 24.)
                .fold(0., f64::max);
            x + PAD + need.clamp(field_width * 0.39, field_width * 0.55).ceil()
        });
        let mut top = y + header;
        for i in rows.clone() {
            if let Some((name, height)) = heading(p, rows.start, i) {
                top += height;
                self.label([x + INSET, top - 9., w - 2. * INSET], name, SMALL, t.muted)?;
            }
            let row = [x + PAD, top, w - 2. * PAD, row_height];
            hits.push((i, row));
            self.entry(row, p, i, field_column, colors, branches)?;
            top += row_height;
        }
        let (offset, n) = p.page.unwrap_or((0, p.menu.len()));
        if n > rows.len() {
            let len = (total * rows.len() as f64 / n as f64).max(16.);
            let from = (total - len) * (offset + rows.start) as f64 / (n - rows.len()) as f64;
            rgb(self.cr, t.border);
            self.rounded([x + w - 7., y + header + from, 3., len], 1.5);
            self.cr.fill()?;
        }
        if !p.note.is_empty() {
            let text = [x + INSET, top + 21., w - 2. * INSET];
            self.mixed(text, &p.note[..split], SMALL, self.hint(p), &p.note_italic)?;
            if split < p.note.len() {
                let rest = p.note[split..].trim_start();
                let start = p.note.len() - rest.len();
                let italic: Vec<_> = p
                    .note_italic
                    .iter()
                    .filter(|r| r.start >= start)
                    .map(|r| r.start - start..r.end - start)
                    .collect();
                self.mixed(
                    [text[0], text[1] + 19., text[2]],
                    rest,
                    SMALL,
                    self.hint(p),
                    &italic,
                )?;
            }
        }
        if form {
            for (id, label, left, bg, fg) in [
                (usize::MAX - 1, "Esc", x + w - 176., t.dock, t.text),
                (usize::MAX, "OK", x + w - 94., t.accent_text, t.face),
            ] {
                let top = y + h - 52.;
                rgb(self.cr, bg);
                self.rounded([left, top + 2., 74., 36.], 10.);
                self.cr.fill()?;
                rgb(self.cr, fg);
                self.fonts
                    .draw(self.cr, left + 37., top + 25., label, 14., 0.5)?;
                hits.push((id, [left, top, 74., 40.]));
            }
        }
        if let Some(label) = &p.footer {
            let top = y + h - 52.;
            let available = (w - 2. * PAD).max(0.);
            let width = (self.fonts.width(self.cr, label, 14.) + 38.)
                .min(available)
                .max(available.min(112.));
            let left = x + w - PAD - width;
            let active = p.selected == p.menu.len();
            rgb(self.cr, if active { t.accent_text } else { t.dock });
            self.rounded([left, top + 2., width, 36.], 10.);
            self.cr.fill()?;
            rgb(self.cr, if active { t.face } else { t.text });
            self.fonts
                .draw(self.cr, left + width / 2., top + 25., label, 14., 0.5)?;
            hits.push((usize::MAX - 3, [left, top, width, 40.]));
        }
        // 行の後で判定する。パネル内の余白だけを押した場合は閉じない。
        hits.push((usize::MAX - 2, rect));
        Ok((hits, track))
    }
}
