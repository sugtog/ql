use super::Prompt;
use crossterm::{
    cursor::{MoveToColumn, MoveUp},
    queue,
    style::{Attribute, Color, SetBackgroundColor, SetForegroundColor},
    terminal::{Clear, ClearType},
};
use std::{
    env,
    io::{self, Write},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

// 端末が扱える色数に合わせ、選択行の前景と背景だけを対にして指定する。
fn selection(dark: bool, term: &str, depth: &str) -> Option<(Color, Color)> {
    if matches!(term, "" | "dumb") {
        return None;
    }
    if matches!(depth, "truecolor" | "24bit") || term.ends_with("-direct") {
        let rgb = |[r, g, b]: [u8; 3]| Color::Rgb { r, g, b };
        let t = crate::theme::theme(dark);
        Some((rgb(t.accent), rgb(t.selected)))
    } else if term.contains("256color") {
        let (ink, bg) = if dark { (111, 236) } else { (25, 255) };
        Some((Color::AnsiValue(ink), Color::AnsiValue(bg)))
    } else {
        None
    }
}

#[test]
fn menu_accent_uses_only_supported_terminal_colors() {
    assert_eq!(selection(true, "dumb", "truecolor"), None);
    assert_eq!(selection(false, "vt100", ""), None);
    for dark in [false, true] {
        let (ink, bg) = selection(dark, "xterm-256color", "truecolor").unwrap();
        let t = crate::theme::theme(dark);
        assert_eq!(ink, Color::from((t.accent[0], t.accent[1], t.accent[2])));
        assert_eq!(
            bg,
            Color::from((t.selected[0], t.selected[1], t.selected[2]))
        );
        assert!(matches!(
            selection(dark, "screen-256color", ""),
            Some((Color::AnsiValue(_), Color::AnsiValue(_)))
        ));
    }
}

// 図の注記や遠隔ホストのファイル名を端末の制御列として解釈させない。
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control()
                || matches!(c, '\u{3000}'|'\u{2028}'|'\u{2029}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            {
                ' '
            } else {
                c
            }
        })
        .collect()
}

#[test]
fn terminal_replaces_fullwidth_spaces_with_ascii_spaces() {
    assert_eq!(clean("集計中　1 / 10"), "集計中 1 / 10");
}

fn clip(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.into();
    }
    if width == 0 {
        return String::new();
    }
    let mut left = width - 1;
    let mut out = String::new();
    for c in text.chars() {
        let Some(next) = left.checked_sub(c.width().unwrap_or(0)) else {
            break;
        };
        left = next;
        out.push(c);
    }
    out.push('…');
    out
}

fn title(prompt: &Prompt, width: usize) -> String {
    let mut status = clean(&prompt.status);
    if let Some(row) = prompt.rows.get(prompt.selected)
        && !row.group.is_empty()
    {
        let full = format!("{status}  ›  {}", clean(&row.group));
        if full.width() <= width {
            status = full;
        }
    }
    for part in prompt.trail.iter().rev() {
        let full = format!("{}  ›  {status}", clean(part));
        if full.width() > width {
            break;
        }
        status = full;
    }
    clip(&status, width)
}

fn menu_row(prompt: &Prompt, i: usize, width: usize, detail_col: usize) -> String {
    let mark = if i == prompt.selected { "> " } else { "  " };
    let mut label = format!("{mark}{}", clean(&prompt.menu[i]));
    let Some(hint) = prompt.rows.get(i) else {
        return clip(&label, width);
    };
    if !hint.detail.is_empty() {
        label.push_str(&" ".repeat(detail_col.saturating_sub(label.width()).max(2)));
        label.push_str(&clean(&hint.detail));
    }
    let mut suffix = clean(&hint.key);
    if hint.branch {
        suffix.push_str("  ›");
    }
    if suffix.is_empty() || width < suffix.width() + 10 {
        return clip(&label, width);
    }
    let col = width.min(76).max(suffix.width() + 10) - suffix.width();
    let left = clip(&label, col - 2);
    format!("{left}{}{suffix}", " ".repeat(col - left.width()))
}

/// バイト位置を端末の表示桁に換算し、入力位置が常に見える範囲へスクロールする。
pub(super) fn visible_line(text: &str, cursor: usize, width: usize) -> (String, usize) {
    if width == 0 {
        return (String::new(), 0);
    }
    let (before, after) = text.split_at(text.floor_char_boundary(cursor));
    let mut head = clean(before);
    if head.width() >= width {
        let mut room = width.saturating_sub(2);
        let mut first = head.len();
        for (i, c) in head.char_indices().rev() {
            let Some(next) = room.checked_sub(c.width().unwrap_or(0)) else {
                break;
            };
            room = next;
            first = i;
        }
        head.drain(..first);
        if width > 1 {
            head.insert(0, '…')
        }
    }
    let col = head.width();
    head.push_str(&clip(&clean(after), width - col));
    (head, col)
}

#[derive(Default)]
pub(super) struct Screen {
    last: Option<Prompt>,
    size: (u16, u16),
    above: u16,
}

impl Screen {
    pub fn resize(&mut self, out: impl Write, size: (u16, u16)) -> io::Result<()> {
        if let Some(last) = self.last.take() {
            self.draw(out, &last, size)?
        }
        Ok(())
    }

    pub fn draw(
        &mut self,
        mut out: impl Write,
        prompt: &Prompt,
        size: (u16, u16),
    ) -> io::Result<()> {
        if size == self.size && self.last.as_ref() == Some(prompt) {
            return Ok(());
        }
        let (cols, rows) = size;
        // 自動改行でスクロールしないよう右端の1桁は使わない。
        let width = usize::from(cols.saturating_sub(1).max(1));
        let height = usize::from(rows.max(1));
        let mut buf = Vec::new();
        buf.push(b'\r');
        let up = self.above.min(rows.saturating_sub(1));
        if up != 0 {
            queue!(&mut buf, MoveUp(up))?
        }
        queue!(&mut buf, Clear(ClearType::FromCursorDown))?;
        if let Some(cmd) = &prompt.accepted {
            write!(buf, "ql> {}\r\n", clean(cmd))?;
        }
        if let Some(output) = &prompt.shell_output {
            for line in output.lines() {
                write!(buf, "{}\r\n", clean(line))?;
            }
        }

        let note = !prompt.note.is_empty() && height > 1;
        let mut room = height - 1 - usize::from(note);
        if !prompt.status.is_empty() && room > usize::from(!prompt.menu.is_empty()) {
            write!(buf, "{}\r\n", title(prompt, width))?;
            room -= 1;
        }
        if !prompt.menu.is_empty() {
            // 「この条件で描画」は独立したフッターなので、短い端末でも
            // 現在位置が入力行の下へ隠れないよう先に1行確保する。
            let menu_room = room.saturating_sub(usize::from(prompt.footer.is_some()));
            let n = prompt.menu.len().min(menu_room).min(8);
            let footer_selected = prompt.footer.is_some() && prompt.selected >= prompt.menu.len();
            let chosen = prompt.selected.min(prompt.menu.len() - 1);
            let start = chosen.saturating_sub(n / 2).min(prompt.menu.len() - n);
            let detail_col = (start..start + n)
                .filter(|&i| prompt.rows.get(i).is_some_and(|h| !h.detail.is_empty()))
                .map(|i| prompt.menu[i].width() + 5)
                .max()
                .unwrap_or(0)
                .min(width.min(76) / 2);
            for i in start..start + n {
                let row = menu_row(prompt, i, width, detail_col);
                if i == chosen && !footer_selected {
                    if env::var_os("NO_COLOR").is_none()
                        && let Some((ink, bg)) = selection(
                            prompt.dark,
                            &env::var("TERM").unwrap_or_default(),
                            &env::var("COLORTERM").unwrap_or_default(),
                        )
                    {
                        queue!(buf, SetForegroundColor(ink), SetBackgroundColor(bg))?;
                    } else {
                        write!(buf, "{}", Attribute::Reverse)?;
                    }
                    write!(buf, "{row}{}\r\n", Attribute::Reset)?;
                } else {
                    write!(buf, "{row}\r\n")?
                }
            }
            room -= n;
        }
        if let Some(footer) = &prompt.footer
            && room > 0
        {
            let selected = prompt.selected >= prompt.menu.len();
            let mark = if selected { "> " } else { "  " };
            let row = clip(&format!("{mark}{}", clean(footer)), width);
            if selected {
                if env::var_os("NO_COLOR").is_none()
                    && let Some((ink, bg)) = selection(
                        prompt.dark,
                        &env::var("TERM").unwrap_or_default(),
                        &env::var("COLORTERM").unwrap_or_default(),
                    )
                {
                    queue!(buf, SetForegroundColor(ink), SetBackgroundColor(bg))?;
                } else {
                    write!(buf, "{}", Attribute::Reverse)?;
                }
                write!(buf, "{row}{}\r\n", Attribute::Reset)?;
            } else {
                write!(buf, "{row}\r\n")?;
            }
            room -= 1;
        }
        if note {
            let mark = if prompt.error { "! " } else { "" };
            write!(
                buf,
                "{}\r\n",
                clip(&format!("{mark}{}", clean(&prompt.note)), width)
            )?;
        }
        let prefix = if width >= 6 { "ql> " } else { "" };
        let (line, col) = visible_line(&prompt.line, prompt.cursor, width - prefix.len());
        write!(buf, "{}{prefix}{}{line}", Attribute::Bold, Attribute::Reset)?;
        queue!(&mut buf, MoveToColumn((prefix.len() + col) as u16))?;
        out.write_all(&buf)?;
        out.flush()?;
        self.above = (height - 1 - room) as u16;
        self.size = size;
        let mut cache = prompt.clone();
        cache.accepted = None;
        cache.shell_output = None;
        self.last = Some(cache);
        Ok(())
    }
}

#[test]
fn shell_output_is_cleaned_and_printed_once() -> io::Result<()> {
    let mut screen = Screen::default();
    let prompt = Prompt {
        shell_output: Some("出力１\r\n出力２\x1b[2J\n".into()),
        ..Default::default()
    };
    let mut buf = Vec::new();
    screen.draw(&mut buf, &prompt, (80, 24))?;
    screen.resize(&mut buf, (40, 10))?;
    let text = String::from_utf8(buf).unwrap();
    assert_eq!(text.matches("出力１\r\n出力２").count(), 1);
    assert!(!text.contains("\x1b[2J"));
    Ok(())
}
