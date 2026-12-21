//! 履歴を保管するのは起動側だけ。番号は入力時の基準を記録し、呼び出し時に換算する。
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const LIMIT: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    line: String,
    base: usize,
}

// 以前の履歴は読み返せるようにし、新しい案内と Tab 候補には出さない。
fn current_command(line: &str) -> &str {
    let line = line.trim();
    if line == "m" {
        return "menu";
    }
    let Some(arg) = line
        .strip_prefix("m ")
        .or_else(|| line.strip_prefix("menu "))
    else {
        return line;
    };
    match arg.trim() {
        "fill" => "style contourf",
        "mesh" => "style pcolormesh",
        "lines" => "style contour",
        "auto" => "range auto",
        "rescale" => "range region",
        "levels" => "range levels",
        "point" => "ts point",
        "area" => "ts area",
        "here" => "ts here",
        "coords" => "ts coords",
        "png" => "save png",
        "pdf" => "save pdf",
        "h264" => "save h264",
        "h265" => "save h265",
        "gif" => "save gif",
        word => word,
    }
}

impl Entry {
    fn at(&self, base: usize) -> String {
        let mut line = current_command(&self.line).to_owned();
        let end = line.len();
        renumber(&mut line, end, self.base, base);
        line
    }
}

#[derive(Debug, Default)]
pub struct History {
    entries: Vec<Entry>,
    dropped: usize,
    path: Option<PathBuf>,
    remote_more: bool,
}

impl History {
    pub fn load(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        let entries =
            read(&path).with_context(|| format!("履歴を読めません {}", path.display()))?;
        Ok(Self {
            entries,
            path: Some(path),
            ..Self::default()
        })
    }

    /// SSH 先にある過去の履歴が最大 LIMIT 行あっても、閲覧中の通し番号は動かさない。
    pub fn remote() -> Self {
        Self {
            dropped: LIMIT,
            remote_more: true,
            ..Self::default()
        }
    }

    pub(super) fn can_fetch(&self) -> bool {
        self.remote_more && self.len() < LIMIT
    }

    /// 起動先が返した1行を先頭に加える。履歴ファイルへの再保存はしない。
    pub fn prepend(&mut self, line: String, base: usize) {
        if !self.can_fetch() {
            return;
        }
        if base > 1 || line.is_empty() || line.contains(char::is_control) {
            self.finish_remote();
            return;
        }
        self.dropped -= 1;
        self.entries.insert(0, Entry { line, base });
    }

    /// 起動先が「これ以上なし」を返した後は、先頭でキーを繰り返しても通信しない。
    pub fn finish_remote(&mut self) {
        self.remote_more = false;
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// もう一方の入力先で履歴を追加しても、閲覧中の位置が変わらない通し番号。
    pub(super) fn positions(&self) -> std::ops::Range<usize> {
        self.dropped..self.dropped + self.len()
    }

    /// depth = 0 が直前の行。遠隔表示にも必要な1行だけを渡せる。
    pub fn get(&self, depth: usize, base: usize) -> Option<String> {
        self.entries.iter().rev().nth(depth).map(|e| e.at(base))
    }

    /// 受理されたコマンドだけを呼び出し側が登録する。保存失敗時にもセッション内には残す。
    pub fn push(&mut self, line: &str, base: usize) -> Result<()> {
        let line = line.trim();
        ensure!(
            base <= 1 && !line.contains(char::is_control),
            "不正な履歴です"
        );
        if line.is_empty() || self.get(0, base).as_deref() == Some(line) {
            return Ok(());
        }
        let entry = Entry {
            line: line.to_owned(),
            base,
        };
        if self.len() == LIMIT {
            self.dropped += 1
        }
        append(&mut self.entries, entry.clone());
        if let Some(path) = &self.path {
            save(path, entry)
                .with_context(|| format!("履歴を保存できません {}", path.display()))?;
        }
        Ok(())
    }
}

fn append(entries: &mut Vec<Entry>, entry: Entry) {
    entries.push(entry);
    if entries.len() > LIMIT {
        entries.remove(0);
    }
}

fn read(path: &Path) -> Result<Vec<Entry>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut entries: Vec<Entry> = serde_json::from_slice(&bytes)?;
    entries.drain(..entries.len().saturating_sub(LIMIT));
    ensure!(
        entries
            .iter()
            .all(|e| e.base <= 1 && !e.line.contains(char::is_control)),
        "不正な履歴です"
    );
    Ok(entries)
}

fn save(path: &Path, entry: Entry) -> Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    // 同時に複数の図を開いても、先に終了した操作を古い履歴で上書きしない。
    let mut lockname = path.as_os_str().to_owned();
    lockname.push(".lock");
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(lockname)?;
    lock.lock()?;
    let mut entries = read(path)?;
    if entries
        .last()
        .is_some_and(|last| last.at(entry.base) == entry.line)
    {
        return Ok(());
    }
    append(&mut entries, entry);
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&serde_json::to_vec(&entries)?)?;
    tmp.persist(path)?;
    Ok(())
}

/// 位置を表す #番号だけを変更する。桁数が変わる場合も入力位置を保つ。
pub(super) fn renumber(line: &mut String, cursor: usize, old: usize, new: usize) -> usize {
    if old == new || !line.contains([';', '|']) {
        return renumber_one(line, cursor, old, new);
    }
    let original = std::mem::take(line);
    let mut start = 0;
    let mut position = cursor;
    for part in super::command_parts(&original) {
        let mut cmd = part.to_owned();
        let pos = renumber_one(&mut cmd, cursor.saturating_sub(start), old, new);
        if cursor >= start {
            position = line.len() + pos;
        }
        line.push_str(&cmd);
        start += part.len();
        if let Some(&separator) = original.as_bytes().get(start) {
            line.push(separator as char);
            start += 1;
        }
    }
    position
}

fn renumber_one(line: &mut String, mut cursor: usize, old: usize, new: usize) -> usize {
    let cmd = line.split_whitespace().next().unwrap_or_default();
    if old == new || !super::accepts_ranges(cmd) {
        return cursor;
    }
    let mut limit = super::command_end(line);
    while let Some(pos) = line[..limit].rfind('#') {
        limit = pos;
        let prefix = &line[..pos];
        if !(prefix.ends_with(char::is_whitespace)
            || prefix.ends_with("..")
            || prefix.ends_with([':', '~']))
        {
            continue;
        }
        let start = pos + 1;
        // #-1 などの末尾基準の番号には開始番号を適用しない。
        let digits = line[start..]
            .split(|c: char| c.is_whitespace() || matches!(c, ':' | '~'))
            .next()
            .unwrap()
            .split("..")
            .next()
            .unwrap();
        let Some(i) = digits
            .parse::<usize>()
            .ok()
            .and_then(|i| i.checked_sub(old))
            .and_then(|i| i.checked_add(new))
        else {
            continue;
        };
        let end = start + digits.len();
        let label = i.to_string();
        if cursor >= end {
            cursor = cursor - digits.len() + label.len()
        } else if cursor > start {
            cursor = cursor.min(start + label.len())
        }
        line.replace_range(start..end, &label);
    }
    cursor
}
