//! 一覧の検索と入力フォームは端末でも図でも同じ状態を使う。
use super::{Axis, Control, Description, Key, Menu, Operation, Prompt, commands, shortcuts, tr};
use crate::{render::labels, tty::RowHint};
use std::sync::Arc;

mod files;

#[derive(Default)]
struct Input {
    text: String,
    pos: usize,
    fresh: bool,
}
impl Input {
    fn preset(text: String) -> Self {
        Self {
            pos: text.len(),
            text,
            fresh: true,
        }
    }
    fn edit(&mut self, key: Key) {
        use Key::*;
        let new = match &key {
            Char(c) if !c.is_control() => Some(c.to_string()),
            Paste(s) if !s.contains(char::is_control) => Some(s.clone()),
            _ => None,
        };
        if let Some(s) = new {
            if self.fresh {
                self.text.clear();
                self.pos = 0
            }
            self.text.insert_str(self.pos, &s);
            self.pos += s.len();
        } else {
            let left = self.text[..self.pos]
                .char_indices()
                .next_back()
                .map_or(0, |(i, _)| i);
            let right = self.text[self.pos..]
                .chars()
                .next()
                .map_or(self.pos, |c| self.pos + c.len_utf8());
            match key {
                Left | Ctrl('b') => self.pos = left,
                Right | Ctrl('f') => self.pos = right,
                Home | Ctrl('a') => self.pos = 0,
                End | Ctrl('e') => self.pos = self.text.len(),
                Backspace => {
                    self.text.drain(left..self.pos);
                    self.pos = left
                }
                Delete | Ctrl('d') => {
                    self.text.drain(self.pos..right);
                }
                Ctrl('u') => {
                    self.text.clear();
                    self.pos = 0
                }
                Ctrl('q') => self.text.truncate(self.pos),
                _ => {}
            }
        }
        self.fresh = false;
    }
}

struct Row {
    name: String,
    hint: RowHint,
    op: Operation,
}

// 数十年分の時刻列も、表示する前後だけを文字列にして端末へ送る。
struct Coordinates {
    info: Arc<Description>,
    current: usize,
    var: usize,
    axis: Axis,
    n: usize,
    span: usize,
    base: usize,
}

impl Coordinates {
    fn start(&self, selected: usize) -> usize {
        selected.saturating_sub(16).min(self.n.saturating_sub(33))
    }

    fn rows(&self, selected: usize) -> (usize, Vec<String>, Vec<RowHint>) {
        let start = self.start(selected);
        let m = &self.info.fields[self.var];
        let (rows, hints) = (start..self.n.min(start + 33))
            .map(|i| {
                let at = |j: usize| {
                    if self.axis == Axis::Time {
                        m.times[j].to_string()
                    } else {
                        labels::level(m, j)
                    }
                };
                let mut label = at(i);
                if self.span > 0 {
                    label.push_str(" – ");
                    label.push_str(&at(i + self.span));
                }
                (
                    label,
                    RowHint {
                        key: format!("#{}", i + self.base),
                        ..Default::default()
                    },
                )
            })
            .unzip();
        (selected - start, rows, hints)
    }

    fn locate(&self, value: &str) -> anyhow::Result<usize> {
        let value = value.trim();
        let value = value
            .strip_prefix(self.axis.name())
            .and_then(|s| s.strip_prefix(' '))
            .unwrap_or(value);
        let m = &self.info.fields[self.var];
        let i = if self.axis == Axis::Time {
            commands::time_at(m, value, self.base, self.current)?
        } else {
            commands::locate(m, self.axis, value, self.base)?
        };
        anyhow::ensure!(i < self.n, "時刻または層が範囲外です");
        Ok(i)
    }
}

pub(super) struct Panel {
    pub id: Menu,
    pub title: String,
    pub hint: String,
    pub hint_italic: Vec<std::ops::Range<usize>>,
    pub required: bool,
    rows: Vec<Row>,
    // ルートの検索中だけ、子グループの操作にも直接アクセスできる。
    shown: usize,
    // 詳細だけは現在の変数と共通の座標情報を表示する。
    tabs: Vec<(String, std::ops::Range<usize>)>,
    tab: usize,
    coords: Option<Coordinates>,
    files: Option<Box<files::Files>>,
    fields: Vec<(String, Input)>,
    filter: Input,
    flip_color: bool,
    initial: usize,
    selected: usize,
    error: String,
}

impl Panel {
    pub fn list(id: Menu, title: &str, rows: Vec<(String, Operation)>) -> Self {
        let mut p = Self {
            id,
            title: title.to_owned(),
            hint: String::new(),
            hint_italic: vec![],
            required: false,
            rows: Vec::with_capacity(rows.len()),
            shown: 0,
            tabs: vec![],
            tab: 0,
            coords: None,
            files: None,
            fields: vec![],
            filter: Input::default(),
            flip_color: false,
            initial: 0,
            selected: 0,
            error: String::new(),
        };
        for (name, op) in rows {
            p.add("", name, "", op);
        }
        p
    }

    pub fn add(&mut self, group: &str, name: String, detail: &str, op: Operation) {
        let hint = RowHint {
            group: group.to_owned(),
            variable: false,
            detail: detail.to_owned(),
            key: shortcuts::hint(self.id, &op, self.rows.len() + 1),
            branch: matches!(op, Operation::Open(_) | Operation::ListVars(_))
                || matches!(&op, Operation::SetUnit(unit) if unit == "interval"),
        };
        self.rows.push(Row { name, op, hint });
        self.shown = self.rows.len();
    }
    pub fn colors(current: Option<&str>, en: bool) -> Self {
        let mut p = Self::list(
            Menu::Colors,
            &tr(en, "カラーマップ", "Colormap"),
            vec![(tr(en, "自動", "Automatic"), Operation::Palette(None))],
        );
        p.hint = tr(
            en,
            "Space で反転　Enter で確定",
            "Space to reverse   Enter to apply",
        );
        // 両方向のコマンドを登録し、一覧では選択中の向きを先にして1行にまとめる。
        for (i, mut pair) in crate::color::palette_pairs().enumerate() {
            if current == Some(pair[1]) {
                pair.swap(0, 1);
            }
            if current == Some(pair[0]) {
                p.initial = i + 1;
                p.selected = i + 1;
            }
            for name in pair {
                p.add("", name.into(), "", Operation::Palette(Some(name.into())));
            }
        }
        p.shown = 1 + crate::color::palettes().len();
        p
    }

    fn color_rows(&self) -> Vec<&Row> {
        let raw = self.filter.text.trim().to_ascii_lowercase();
        let arg = raw.strip_prefix("cmap ");
        let exact = arg.and_then(crate::color::palette_name);
        let query = arg.unwrap_or(&raw);
        let matches = |r: &Row| {
            if let Some(name) = exact {
                return r.name == name;
            }
            query.is_empty()
                || r.name.to_ascii_lowercase().contains(query)
                || r.hint.key.to_ascii_lowercase().contains(&raw)
        };
        let mut rows = Vec::with_capacity(self.shown);
        if matches(&self.rows[0]) {
            rows.push(&self.rows[0]);
        }
        for pair in self.rows[1..].as_chunks::<2>().0 {
            let Some(i) = pair.iter().position(matches) else {
                continue;
            };
            let flip = self.flip_color && self.selected == rows.len();
            rows.push(&pair[if flip { 1 - i } else { i }]);
        }
        rows
    }

    pub(super) fn reverse_color(&mut self) -> bool {
        if !matches!(self.selected(), Some(Operation::Palette(Some(_)))) {
            return false;
        }
        self.flip_color = !self.flip_color;
        true
    }

    pub fn layer_hints(mut self, control: &Control) -> Self {
        for row in &mut self.rows {
            if let Some(command) = control.layer_hint(&row.op) {
                row.hint.key = command;
            }
        }
        if matches!(
            self.id,
            Menu::Variables | Menu::MainVar | Menu::ContourVar | Menu::WindVar
        ) && self.hint.is_empty()
            && self.rows.iter().any(|r| r.hint.key.starts_with(':'))
        {
            self.hint = tr(
                control.english(),
                "一覧の :番号 でも選べます",
                "Type : and the row number to select",
            );
        }
        self
    }
    pub fn searchable(&mut self, panel: Self) {
        for mut row in panel.rows {
            row.hint.group.clone_from(&panel.title);
            // 番号での選択はその一覧を開いたときに限る。
            if !row.hint.key.starts_with(':') {
                self.rows.push(row)
            }
        }
    }
    pub fn end_variable(&mut self, name: String) {
        let start = self.tabs.last().map_or(0, |(_, r)| r.end);
        self.rows[start].hint.variable = true;
        self.tabs.push((name, start..self.rows.len()));
    }
    fn switch_tab(&mut self, i: usize) {
        self.tab = i;
        self.selected = 0;
    }
    pub fn shows(&self, op: &Operation) -> bool {
        (self.browsing() || self.id == Menu::Warnings && self.filter.text.is_empty())
            && self.rows[..self.shown].iter().any(|r| &r.op == op)
    }
    pub fn contains(&self, op: &Operation) -> bool {
        self.rows.iter().any(|r| &r.op == op)
    }
    pub fn browse(c: &Control, axis: Axis, title: &str) -> Self {
        if c.view.analysis.integrates(axis) {
            return c.analysis_form(Menu::IntegralRange(axis), axis);
        }
        let m = c.m();
        let n = commands::positions(&c.view, m, axis);
        let base = c.config.index_base;
        let mut p = Self::list(Menu::Browse(axis), title, vec![]);
        let span = if axis == Axis::Time {
            m.times.len()
        } else {
            m.levels.len()
        } - n;
        if span > 0 {
            let count = span + 1;
            let mean = if c.english() {
                format!("Mean of {count}")
            } else if axis == Axis::Time {
                format!("{count}時刻平均")
            } else {
                format!("{count}層平均")
            };
            p.title = format!("{title} · {mean}");
        }
        p.selected = c.view.pick(axis).first().min(n.saturating_sub(1));
        p.hint = format!(
            "{}    #{} – #{}",
            tr(
                c.english(),
                if axis == Axis::Time {
                    "日時または番号を入力  Enter で確定"
                } else {
                    "値または番号を入力"
                },
                if axis == Axis::Time {
                    "Type a time or index · Enter to apply"
                } else {
                    "Type a level or index"
                }
            ),
            base,
            n.saturating_sub(1) + base
        );
        p.coords = Some(Coordinates {
            info: c.info.clone(),
            current: c.view.t,
            var: c.view.var,
            axis,
            n,
            span,
            base,
        });
        p
    }
    pub fn form(id: Menu, title: &str, hint: &str, fields: Vec<(&str, String)>) -> Self {
        let mut page = Self::list(id, title, vec![]);
        page.fields = fields
            .into_iter()
            .map(|(n, x)| (n.into(), Input::preset(x)))
            .collect();
        page.hint = hint.into();
        page
    }
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }
    pub fn is_form(&self) -> bool {
        !self.fields.is_empty()
    }
    pub(super) fn has_footer(&self) -> bool {
        matches!(self.id, Menu::Build) && self.filter.text.trim().is_empty()
    }
    pub fn values(&self) -> Vec<String> {
        if self.files.is_some() {
            return vec![self.filter.text.clone()];
        }
        self.fields
            .iter()
            .map(|(_, f)| f.text.trim().to_owned())
            .collect()
    }
    pub(super) fn refresh_cache(&mut self, page: Panel) {
        if self.id == Menu::Cache && self.browsing() && self.selected == self.initial {
            self.selected = page.initial;
        }
        self.initial = page.initial;
        self.rows = page.rows;
        self.hint = page.hint;
    }

    pub fn select_op(mut self, op: Operation) -> Self {
        if let Some(i) = self.rows.iter().position(|row| row.op == op) {
            self.initial = i;
            self.selected = i;
        }
        self
    }
    fn browsing(&self) -> bool {
        !self.required && !self.is_form() && self.filter.text.is_empty()
    }
    pub fn select(&mut self, i: usize) {
        if i < self.len() && i != self.selected {
            self.flip_color = false;
            self.selected = i;
        }
    }
    pub fn select_footer(&mut self) {
        if self.has_footer() {
            self.selected = self.len().saturating_sub(1);
        }
    }
    pub fn fail(&mut self, s: String) {
        self.error = s
    }

    fn visible(&self) -> Vec<&Row> {
        if self.id == Menu::Colors {
            return self.color_rows();
        }
        let raw = self.filter.text.trim();
        let (main, shared): (&[Row], &[Row]) = if let Some((_, range)) = self.tabs.get(self.tab) {
            let common = self.tabs.last().unwrap().1.end;
            (&self.rows[range.clone()], &self.rows[common..])
        } else {
            let n = if raw.is_empty() {
                self.shown
            } else {
                self.rows.len()
            };
            (&self.rows[..n], &[])
        };
        let rows = main.iter().chain(shared);
        if raw.is_empty() {
            return rows.collect();
        }
        if matches!(
            self.id,
            Menu::Build
                | Menu::MainMode
                | Menu::Common
                | Menu::Variables
                | Menu::MainVar
                | Menu::ContourVar
                | Menu::WindVar
                | Menu::Convergence
                | Menu::Divergence
                | Menu::Curl
        ) && let Some(n) = raw.strip_prefix(':').and_then(|n| n.parse::<usize>().ok())
        {
            return n
                .checked_sub(1)
                .and_then(|i| self.rows.get(i))
                .into_iter()
                .collect();
        }
        // 起動時と同じカンマ区切りも使える。u v は q + (u, v) より風だけを優先する。
        let variable = match self.id {
            Menu::Variables => Some("vars"),
            Menu::WindVar => Some("wind"),
            Menu::Convergence | Menu::Divergence | Menu::Curl => {
                Some(super::analysis::wind_verb(self.id))
            }
            _ => None,
        }
        .map(|verb| {
            let args = raw
                .strip_prefix(verb)
                .and_then(|rest| rest.strip_prefix(char::is_whitespace))
                .unwrap_or(raw);
            let names = args
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            format!("{verb} {names}")
        });
        let query = raw.to_lowercase();
        let mut matches = vec![];
        for row in rows {
            let name = row.name.to_lowercase();
            let key = &row.hint.key;
            let command = key.split("  ").next().unwrap_or_default();
            let rank = if raw == key || raw == command || variable.as_deref() == Some(command) {
                0
            } else if raw.starts_with(':') {
                continue;
            } else if query == name
                || (query == "設定" && matches!(row.op, Operation::Open(Menu::Settings)))
            {
                1
            } else if name.starts_with(&query) {
                2
            } else if command.eq_ignore_ascii_case(&query) {
                3
            } else if name.contains(&query) || row.hint.detail.to_lowercase().contains(&query) {
                4
            } else if key.to_lowercase().contains(&query)
                || row.hint.group.to_lowercase().contains(&query)
            {
                5
            } else {
                continue;
            };
            matches.push((rank, row))
        }
        matches.sort_by_key(|(rank, _)| *rank);
        matches.into_iter().map(|(_, row)| row).collect()
    }
    fn len(&self) -> usize {
        if let Some(files) = &self.files {
            return files.visible.len();
        }
        let rows = if let Some(x) = &self.coords {
            x.n
        } else if self.is_form() {
            self.fields.len()
        } else if self.filter.text.is_empty() && self.tabs.is_empty() {
            self.shown
        } else {
            self.visible().len()
        };
        rows + usize::from(self.has_footer())
    }
    pub fn prompt(&self) -> Prompt {
        let mut p = Prompt {
            status: self.title.clone(),
            selected: self.selected,
            ..Default::default()
        };
        if let Some(files) = &self.files {
            files.present(&mut p, &self.filter, &self.error);
            return p;
        }
        if !self.tabs.is_empty() {
            let labels = self.tabs.iter().map(|(name, _)| name.clone()).collect();
            p.details = Some((labels, self.tab));
        }
        let line = if self.is_form() {
            p.menu = self
                .fields
                .iter()
                .map(|(n, f)| format!("{n}　{}", f.text))
                .collect();
            &self.fields[self.selected].1
        } else {
            if let Some(coords) = &self.coords {
                (p.selected, p.menu, p.rows) = coords.rows(self.selected);
                p.page = Some((coords.start(self.selected), coords.n));
            } else {
                for row in self.visible() {
                    p.menu.push(row.name.clone());
                    p.rows.push(row.hint.clone());
                }
            }
            &self.filter
        };
        p.note = if !self.error.is_empty() {
            self.error.clone()
        } else if p.menu.is_empty() {
            "一致する項目がありません".into()
        } else if self.tabs.len() > 1 {
            // 端末では先頭の変数名が画面外に移動しても現在のタブを示す。
            format!("[{}]    {}", self.tabs[self.tab].0, self.hint)
        } else {
            p.note_italic.clone_from(&self.hint_italic);
            self.hint.clone()
        };
        p.line.clone_from(&line.text);
        p.cursor = line.pos;
        p.error = !self.error.is_empty();
        p
    }
    // 検索語・ファイル名・保存名は日本語を受け付ける。数値や座標、形式は英数入力。
    pub fn allows_ime(&self) -> bool {
        match self.id {
            Menu::NameView | Menu::AddFile => true,
            Menu::SaveAs(_) => self.selected == 0,
            Menu::Batch => self.selected + 2 == self.fields.len(),
            Menu::Browse(_) => false,
            _ => !self.is_form(),
        }
    }

    pub fn selected(&self) -> Option<Operation> {
        if let Some(coords) = &self.coords {
            (self.selected < coords.n).then_some(Operation::Jump(coords.axis, self.selected))
        } else if self.is_form() {
            Some(Operation::Apply(self.id))
        } else if self.has_footer() && self.selected == self.visible().len() {
            Some(Operation::Accept(false))
        } else {
            self.visible().get(self.selected).map(|r| r.op.clone())
        }
    }
    pub fn click(&mut self, i: usize) -> Option<Operation> {
        if i == usize::MAX - 2 {
            return None;
        }
        if i == usize::MAX - 1 {
            return Some(Operation::Back);
        }
        if let Some(files) = &self.files {
            let row = files.start(self.selected).checked_add(i)?;
            if row < self.len() {
                self.select(row);
                return self.file_key(Key::Enter);
            }
            return None;
        }
        if i == usize::MAX {
            return self.selected();
        }
        if i == usize::MAX - 3 && self.has_footer() {
            self.selected = self.visible().len();
            return Some(Operation::Accept(false));
        }
        if !self.tabs.is_empty() {
            if i < self.tabs.len() {
                self.switch_tab(i);
            }
            return None;
        }
        let offset = self.coords.as_ref().map_or(0, |c| c.start(self.selected));
        let n = i.checked_add(offset)?;
        if n >= self.len() {
            return None;
        }
        self.select(n);
        if self.is_form() {
            if self.id == Menu::Contours && self.selected == 2
                || matches!(self.id, Menu::Grid | Menu::GridDefaults) && self.selected < 2
            {
                let field = &mut self.fields[self.selected].1;
                field.text = if field.text.eq_ignore_ascii_case("on") {
                    "off".into()
                } else {
                    "on".into()
                };
                field.pos = field.text.len();
                field.fresh = false;
                return None;
            }
            self.fields[self.selected].1.fresh = true;
            None
        } else {
            self.selected()
        }
    }

    fn move_by(&mut self, delta: isize, wrap: bool) {
        let n = self.len().max(1);
        let next = if wrap {
            (self.selected as isize + delta).rem_euclid(n as isize) as usize
        } else {
            self.selected.saturating_add_signed(delta).min(n - 1)
        };
        if next == self.selected && !wrap {
            return;
        }
        self.flip_color = false;
        self.selected = next;
        if self.is_form() {
            self.fields[self.selected].1.fresh = true;
        } else if self.coords.is_some() {
            self.filter = Input::default();
        }
    }
    pub fn scrub(&mut self, rect: super::Rect, px: f64) {
        if let Some(coords) = &self.coords
            && let Some(i) = crate::overlay::track_index(rect, px, coords.n)
        {
            self.selected = i;
            self.filter = Input::default();
            self.error.clear();
        }
    }
    pub fn scroll(&mut self, delta: isize) {
        self.move_by(delta, false);
    }
    pub fn key(&mut self, key: Key) -> Option<Operation> {
        use Key::*;
        self.error.clear();
        if self.files.is_some() {
            return self.file_key(key);
        }
        if self.tabs.len() > 1
            && (matches!(key, Tab | BackTab)
                || self.filter.text.is_empty() && matches!(key, Left | Right))
        {
            let n = self.tabs.len();
            let step = if matches!(key, Left | BackTab) {
                n - 1
            } else {
                1
            };
            self.switch_tab((self.tab + step) % n);
            return None;
        }
        match key {
            Char(' ')
                if self.id == Menu::Colors && !self.filter.text.eq_ignore_ascii_case("cmap") =>
            {
                self.reverse_color();
            }
            Esc if !self.filter.text.is_empty() => {
                self.flip_color = false;
                self.filter = Input::default();
                if self.coords.is_none() {
                    // 絞り込みを取り消すと、配色のプレビューも開いた時点に戻す。
                    self.selected = self.initial
                }
            }
            Esc => return Some(Operation::Back),
            Enter => {
                if let Some(coords) = &self.coords
                    && !self.filter.text.trim().is_empty()
                {
                    match coords.locate(&self.filter.text) {
                        Ok(i) => self.selected = i,
                        Err(e) => {
                            self.fail(e.to_string());
                            return None;
                        }
                    }
                }
                return self.selected();
            }
            Up | Down | Tab | BackTab | Ctrl('p' | 'n') => self.move_by(
                if matches!(key, Up | BackTab | Ctrl('p')) {
                    -1
                } else {
                    1
                },
                true,
            ),
            Left if !self.is_form() && self.filter.text.is_empty() => return Some(Operation::Back),
            Right if !self.is_form() && self.filter.text.is_empty() => return self.selected(),
            Left | Right if self.id == Menu::Contours && self.selected == 2 => {
                let field = &mut self.fields[self.selected].1;
                field.text = if field.text.eq_ignore_ascii_case("on") {
                    "off".into()
                } else {
                    "on".into()
                };
                field.pos = field.text.len();
                field.fresh = false;
            }
            _ if self.is_form() => self.fields[self.selected].1.edit(key),
            _ => {
                self.flip_color = false;
                self.filter.edit(key);
                if let Some(coords) = &self.coords {
                    if let Ok(i) = coords.locate(&self.filter.text) {
                        self.selected = i
                    }
                } else {
                    self.selected = 0
                }
            }
        }
        None
    }
}
