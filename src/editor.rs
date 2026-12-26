//! 端末と図で共通の行編集。各入力先が下書きを持ち、実行済みの履歴だけを共有する。
use crate::model::Meta;
use serde::{Deserialize, Serialize};

mod completion;
mod history;
use completion::Completion;
pub use history::History;

/// Viloka の区切りは引用・エスケープの外だけ。! で始まる末尾はシェルに委ねる。
pub(crate) fn command_parts(line: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(line);
    std::iter::from_fn(move || {
        let part = rest.take()?;
        if !part.trim_start().starts_with('!') {
            let mut quote = None;
            let mut chars = part.char_indices();
            while let Some((i, ch)) = chars.next() {
                if ch == '\\' && quote != Some('\'') {
                    chars.next();
                } else if quote == Some(ch) {
                    quote = None;
                } else if quote.is_none() {
                    if matches!(ch, ';' | '|') {
                        rest = Some(&part[i + 1..]);
                        return Some(&part[..i]);
                    }
                    if matches!(ch, '\'' | '"')
                        && (i == 0 || part[..i].ends_with(char::is_whitespace))
                    {
                        quote = Some(ch);
                    }
                }
            }
        }
        Some(part)
    })
}

pub(crate) fn current_command(prefix: &str) -> &str {
    if prefix.contains([';', '|']) {
        command_parts(prefix).last().unwrap()
    } else {
        prefix
    }
}

// IME から確定済みの全角英数が届く端末でもコマンドを入力できるようにする。
fn narrow(c: char) -> char {
    match c {
        // シェル実行は明示的な半角 ! だけで受け付ける。
        '＂'..='～' => (b'"' + (c as u32 - '＂' as u32) as u8) as char,
        '　' => ' ',
        '−' => '-',
        _ => c,
    }
}

fn accepts_path(cmd: &str) -> bool {
    matches!(
        cmd,
        "add" | "save" | "png" | "pdf" | "h264" | "h265" | "gif"
    )
}

// save は形式を省略できるため、最初の引数からパスとして全角文字や #番号 を守る。
fn command_end(text: &str) -> usize {
    let input = text.trim_start();
    if input.starts_with('!') {
        return text.len() - input.len();
    }
    let Some((cmd, _)) = input.split_once(char::is_whitespace) else {
        return text.len();
    };
    if accepts_path(cmd) {
        return text.len() - input.len() + cmd.len();
    }
    if cmd == "batch" {
        let mut pos = 0;
        for word in text.split_inclusive(char::is_whitespace) {
            let token = word.trim_end();
            if token.len() != word.len()
                && (token.eq_ignore_ascii_case("png") || token.eq_ignore_ascii_case("pdf"))
            {
                return pos;
            }
            pos += word.len();
        }
    }
    text.len()
}

fn accepts_ranges(cmd: &str) -> bool {
    matches!(
        cmd,
        "lon"
            | "lat"
            | "time"
            | "lev"
            | "plev"
            | "ts"
            | "batch"
            | "period"
            | "playback"
            | "axes"
            | "zoom"
            | "inspect"
            | "region"
            | "coords"
            | "mean"
            | "integral"
    )
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Key {
    Char(char),
    Paste(String),
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Ctrl(char),
    Tab,
    BackTab,
    Enter,
    Esc,
    Backspace,
    Delete,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Action {
    None,
    Submit(String),
    Shortcut(Key),
    Menu,
}

#[derive(Default, Clone, Debug)]
struct Line {
    text: String,
    cursor: usize, // UTF-8 の文字境界を指すバイト位置
}

impl Line {
    fn insert(&mut self, s: &str) {
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
    }

    fn paste(&mut self, s: &str) {
        let mut start = 0;
        for (i, ch) in s.char_indices().filter(|(_, c)| narrow(*c) != *c) {
            self.insert(&s[start..i]);
            let part = current_command(&self.text[..self.cursor]);
            if part.trim_start().starts_with('!') {
                return self.insert(&s[i..]);
            }
            let value = if command_end(part) < part.len() {
                ch
            } else {
                narrow(ch)
            };
            self.insert(value.encode_utf8(&mut [0; 4]));
            start = i + ch.len_utf8();
        }
        self.insert(&s[start..]);
    }

    fn prev(&self) -> usize {
        self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        self.cursor
            + self.text[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8)
    }

    fn renumber(&mut self, old: usize, new: usize) {
        self.cursor = history::renumber(&mut self.text, self.cursor, old, new);
    }
}

#[derive(Default, Clone, Debug)]
pub struct Editor {
    line: Line,
    feedback: String,
    error: bool,
    completion: Option<Completion>,
    recall: Option<(usize, Line)>,
}

impl Editor {
    pub fn line(&self) -> &str {
        &self.line.text
    }
    pub(crate) fn in_path(&self) -> bool {
        let text = current_command(&self.line.text[..self.line.cursor]);
        command_end(text) < text.len()
    }
    pub fn cursor(&self) -> usize {
        self.line.cursor
    }
    pub fn feedback(&self) -> &str {
        &self.feedback
    }
    pub fn is_error(&self) -> bool {
        self.error
    }
    pub fn clear(&mut self) {
        *self = Self::default()
    }
    pub fn set_line(&mut self, text: impl Into<String>) {
        self.clear();
        self.line.insert(&text.into());
    }

    pub fn set_error(&mut self, message: impl Into<String>) {
        self.completion = None;
        self.feedback = message.into();
        self.error = true;
    }

    pub fn renumber(&mut self, old: usize, new: usize) {
        if old == new {
            return;
        }
        self.line.renumber(old, new);
        if let Some((_, draft)) = &mut self.recall {
            draft.renumber(old, new)
        }
        if let Some(choices) = &mut self.completion {
            if choices.renumber(old, new) {
                self.feedback = choices.feedback(None)
            }
        } else if self.error {
            self.feedback.clear();
            self.error = false;
        }
    }

    /// 次の操作が手元にない履歴を必要とするときだけ、起動先に1行を要求する。
    pub fn needs_older(&self, k: &Key, h: &History) -> bool {
        h.can_fetch()
            && self.completion.is_none()
            && (*k == Key::Ctrl('p') || (*k == Key::Up && !self.line.text.is_empty()))
            && self
                .recall
                .as_ref()
                .map_or(h.is_empty(), |(i, _)| *i <= h.positions().start)
    }

    fn recall(&mut self, older: bool, h: &History, base: usize) {
        if !older && self.recall.is_none() {
            return;
        }
        if h.is_empty() {
            self.feedback = "まだ履歴がありません".into();
            return;
        }
        let slots = h.positions();
        let (i, _) = self
            .recall
            .get_or_insert_with(|| (slots.end, self.line.clone()));
        *i = if older {
            i.saturating_sub(1).max(slots.start)
        } else {
            (*i + 1).max(slots.start)
        };
        if *i >= slots.end {
            self.line = self.recall.take().unwrap().1;
        } else {
            let text = h.get(slots.end - 1 - *i, base).unwrap();
            self.line = Line {
                cursor: text.len(),
                text,
            };
        }
    }

    fn complete(&mut self, meta: &Meta, base: usize, reverse: bool, fields: &[String]) {
        if let Some(c) = &mut self.completion {
            c.cycle(reverse);
        } else {
            let Some(mut c) = Completion::start(&self.line, meta, base, fields) else {
                self.feedback = "一致する候補がありません".into();
                return;
            };
            if reverse || c.len() == 1 {
                c.cycle(reverse)
            }
            self.completion = Some(c);
        }
        let c = self.completion.as_ref().unwrap();
        self.line = c.line(meta);
        if c.len() == 1 {
            self.completion = None
        } else {
            self.feedback = c.feedback(Some(meta))
        }
    }

    /// 送信時は行を残す。実行側が受理したら clear、訂正が必要なら set_error を呼ぶ。
    pub fn key(&mut self, k: Key, h: &History, meta: &Meta, base: usize) -> Action {
        self.key_with_fields(k, h, meta, base, &[])
    }

    pub(crate) fn key_with_fields(
        &mut self,
        k: Key,
        h: &History,
        meta: &Meta,
        base: usize,
        fields: &[String],
    ) -> Action {
        use Key::*;
        let k = match k {
            Char(c) if !c.is_ascii() && !self.in_path() => Char(narrow(c)),
            k => k,
        };
        let empty = self.line.text.is_empty();
        let choices = self.completion.is_some();
        if k == Ctrl('c') {
            return Action::Shortcut(k);
        }
        if empty && !choices {
            match k {
                Left | Right | Up | Down | Char(' ' | 'q' | '+') | Ctrl('d') => {
                    return Action::Shortcut(k);
                }
                Esc if self.feedback.is_empty() => return Action::Shortcut(Esc),
                Ctrl(c)
                    if !matches!(c, 'p' | 'n') && crate::app::shortcuts::hotkey(c).is_some() =>
                {
                    return Action::Shortcut(k);
                }
                _ => {}
            }
        }
        self.feedback.clear();
        self.error = false;
        if matches!(k, Tab | BackTab) || (choices && matches!(k, Up | Down | Ctrl('p' | 'n'))) {
            self.complete(meta, base, matches!(k, BackTab | Up | Ctrl('p')), fields);
            return Action::None;
        }
        let completion = self.completion.take();
        match k {
            Enter => {
                let line = self.line.text.trim_start();
                let line = if current_command(line).trim_start().starts_with('!') {
                    line
                } else {
                    line.trim_end()
                };
                if line.is_empty() {
                    self.clear();
                    return Action::Menu;
                }
                return Action::Submit(line.to_owned());
            }
            Esc => {
                if let Some(c) = completion {
                    self.line = c.before
                } else {
                    self.clear()
                }
            }
            Up | Down | Ctrl('p' | 'n') => self.recall(matches!(k, Up | Ctrl('p')), h, base),
            Left | Ctrl('b') => self.line.cursor = self.line.prev(),
            Right | Ctrl('f') => self.line.cursor = self.line.next(),
            Home | Ctrl('a') => self.line.cursor = 0,
            End | Ctrl('e') => self.line.cursor = self.line.text.len(),
            _ => {
                let l = &mut self.line;
                match k {
                    Char(c) if !c.is_control() => {
                        l.text.insert(l.cursor, c);
                        l.cursor += c.len_utf8();
                    }
                    Paste(s) if s.contains(char::is_control) => {
                        self.set_error("改行や制御文字を含めず、1行ずつ貼り付けてください")
                    }
                    Paste(s) => l.paste(&s),
                    Backspace => {
                        let i = l.prev();
                        l.text.drain(i..l.cursor);
                        l.cursor = i;
                    }
                    Delete | Ctrl('d') => {
                        l.text.drain(l.cursor..l.next());
                    }
                    Ctrl('q') => l.text.truncate(l.cursor),
                    Ctrl('u') => {
                        l.text.drain(..l.cursor);
                        l.cursor = 0;
                    }
                    Ctrl('w') => {
                        let prefix = l.text[..l.cursor].trim_end();
                        let i = prefix.trim_end_matches(|c: char| !c.is_whitespace()).len();
                        l.text.drain(i..l.cursor);
                        l.cursor = i;
                    }
                    _ => {}
                }
            }
        }
        Action::None
    }
}

#[test]
fn shell_line_keeps_quoted_and_fullwidth_text() {
    let line = "!Ａ '＃２　気温' \"Ｂ\" 末尾\\ ";
    let history = History::default();
    let meta = Meta::default();
    for keys in [
        vec![Key::Paste(line.into())],
        line.chars().map(Key::Char).collect(),
    ] {
        let mut editor = Editor::default();
        for key in keys {
            editor.key(key, &history, &meta, 1);
        }
        assert_eq!(
            editor.key(Key::Enter, &history, &meta, 1),
            Action::Submit(line.into())
        );
    }
    assert_eq!(narrow('！'), '！');
}

#[cfg(test)]
mod tests;
