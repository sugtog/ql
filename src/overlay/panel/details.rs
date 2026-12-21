//! 詳細は変数ごとの読み取り専用の表。タブだけを選択可能にする。
use super::*;

struct Property<'a> {
    key: &'a str,
    lines: Vec<&'a str>,
    top: f64,
    variable: bool,
}

impl Paint<'_> {
    fn lines<'a>(&self, mut value: &'a str, width: f64) -> Vec<&'a str> {
        let mut lines = Vec::new();
        // ファイルパスや標準名は区切りを優先して折り返す。
        loop {
            let prefix = &value[..value.floor_char_boundary(value.len().min(256))];
            let mut i = self.fit(prefix, 14., width);
            if i == value.len() || i == 0 {
                break;
            }
            if let Some(split) = value[..i].rfind([' ', '/', '_'])
                && split >= i / 2
            {
                i = split + 1;
            }
            lines.push(value[..i].trim_end());
            value = value[i..].trim_start();
        }
        lines.push(value);
        lines
    }

    fn tabs(
        &self,
        p: &Prompt,
        [left, top, width]: [f64; 3],
        names: &[String],
        active: usize,
        hits: &mut Vec<Hit>,
    ) -> Result<()> {
        let t = self.theme;
        let tab = width / names.len() as f64;
        rgb(self.cr, t.dock);
        self.rounded([left, top, width, 40.], 11.);
        self.cr.fill()?;
        for (i, name) in names.iter().enumerate() {
            let x = left + i as f64 * tab;
            hits.push((i, [x, top, tab, 40.]));
            let ink = if i == active {
                rgb(self.cr, t.selected);
                self.rounded([x + 3., top + 3., tab - 6., 34.], 8.);
                self.cr.fill()?;
                t.accent_text
            } else {
                t.muted
            };
            let spans = crate::render::names::spans(name, &p.symbols);
            let text = self.fonts.width_mixed(self.cr, name, BODY, &spans);
            let pad = ((tab - text) / 2.).max(10.);
            self.mixed(
                [x + pad, top + 25., tab - 2. * pad + 1.],
                name,
                BODY,
                ink,
                &spans,
            )?;
        }
        Ok(())
    }

    pub(super) fn details(
        &self,
        p: &Prompt,
        [x, y, w]: [f64; 3],
        tabs: &[String],
        active: usize,
    ) -> Result<(Vec<Hit>, Option<Rect>)> {
        let t = self.theme;
        let multi = tabs.len() > 1;
        let header = HEAD + if multi { 50. } else { 0. };
        let left = x + INSET;
        let width = w - 2. * INSET;
        let column = (width * 0.33).min(144.);
        let budget = self.height - y - header - 32.;
        let mut rows = Vec::new();
        let mut h = 0.;
        // タブの変数名が省略される場合と検索結果では、本文にも名前を残す。
        let skip = usize::from(
            multi
                && p.line.is_empty()
                && self.fonts.width_mixed(
                    self.cr,
                    &tabs[active],
                    BODY,
                    &crate::render::names::spans(&tabs[active], &p.symbols),
                ) <= width / tabs.len() as f64 - 20.,
        );
        for (i, text) in p.menu.iter().enumerate().skip(skip) {
            if i > skip && p.rows[i - 1].group != p.rows[i].group {
                h += 13.;
            }
            let (key, value) = text.split_once(": ").unwrap_or(("", text));
            let top = h;
            let lines = self.lines(
                value,
                if key.is_empty() {
                    width
                } else {
                    width - column
                },
            );
            h += 28. + (lines.len() - 1) as f64 * 19.;
            rows.push(Property {
                key,
                lines,
                top,
                variable: p.rows[i].variable,
            });
        }
        let total = if rows.is_empty() { 28. } else { h.min(budget) };
        let rect = [x, y, w, header + total + 16.];
        let mut hits = vec![];
        self.surface(rect)?;
        self.title(rect, p, false, &mut hits)?;
        if multi {
            self.tabs(p, [left, y + HEAD, width], tabs, active, &mut hits)?;
        }
        if rows.is_empty() {
            self.label(
                [left, y + header + 19., width],
                &p.note,
                SMALL,
                self.hint(p),
            )?;
        } else {
            // 読み取り専用の表は選択枠を描かず、最初のスクロールから本文を動かす。
            let fraction = p.selected as f64 / (p.menu.len() - 1).max(1) as f64;
            let top = ((h - total) * fraction).round();
            let visible = (y + header + 12.)..=(y + header + total - 4.);
            for row in &rows {
                let base = y + header + row.top - top + 19.;
                if visible.contains(&base) {
                    self.label([left, base, column - 10.], row.key, SMALL, t.muted)?;
                }
                let dx = if row.key.is_empty() { 0. } else { column };
                for (line, text) in row.lines.iter().enumerate() {
                    let baseline = base + line as f64 * 19.;
                    if visible.contains(&baseline) {
                        let rect = [left + dx, baseline, width - dx];
                        if row.variable {
                            let italic = crate::render::names::spans(text, &p.symbols);
                            self.mixed(rect, text, 14., t.text, &italic)?;
                        } else {
                            self.label(rect, text, 14., t.text)?;
                        }
                    }
                }
            }
            if h > budget {
                let len = (total * total / h).max(16.);
                let from = (total - len) * fraction;
                rgb(self.cr, t.border);
                self.rounded([x + w - 7., y + header + from, 3., len], 1.5);
                self.cr.fill()?;
            }
        }
        hits.push((usize::MAX - 2, rect));
        Ok((hits, None))
    }
}
