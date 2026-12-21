//! 一覧は読み取り側から受け取る。入力中の名前の絞り込みは画面側だけで行う。
use super::{Input, Key, Menu, Operation, Panel, Prompt, RowHint, tr};
use crate::{
    app::sources::{Role, Want},
    channel::Directory,
};
use std::path::Path;

pub(super) struct Files {
    english: bool,
    list: Option<Directory>,
    pub(super) visible: Vec<usize>,
}

fn split(text: &str) -> (&str, &str) {
    text.split_at(text.rfind('/').map_or(0, |i| i + 1))
}

impl Files {
    fn filter(&mut self, name: &str) {
        self.visible.clear();
        if let Some(list) = &self.list {
            for (i, (entry, _)) in list.entries.iter().enumerate() {
                if entry.starts_with(name)
                    && (entry == ".." || !name.is_empty() || !entry.starts_with('.'))
                {
                    self.visible.push(i);
                }
            }
            // foo と foo.nc の両方があれば、入力が一致する foo を先に選ぶ。
            if let Some(i) = self.visible.iter().position(|&i| list.entries[i].0 == name) {
                self.visible[..=i].rotate_right(1);
            }
        }
    }
    // 大量のファイル名を端末へ送るのは避け、選択前後だけを描画する。
    pub(super) fn start(&self, selected: usize) -> usize {
        selected
            .saturating_sub(16)
            .min(self.visible.len().saturating_sub(33))
    }
    pub(super) fn present(&self, p: &mut Prompt, input: &Input, error: &str) {
        p.line.clone_from(&input.text);
        p.cursor = input.pos;
        p.error = !error.is_empty();
        p.note = if p.error {
            error.to_owned()
        } else if self.list.is_none() {
            tr(self.english, "一覧を読み込み中…", "Loading directory…")
        } else if self.visible.is_empty() {
            tr(
                self.english,
                "パスまたはワイルドカードを入力して Enter",
                "Enter a path or wildcard and press Enter",
            )
        } else {
            tr(
                self.english,
                "↑ ↓ で選択　Tab で補完　Enter で開く",
                "↑ ↓ Select    Tab Complete    Enter Open",
            )
        };
        let Some(list) = &self.list else { return };
        let group = if list.host.is_empty() {
            list.path.clone()
        } else {
            format!("{}  ·  {}", list.host, list.path)
        };
        let start = self.start(p.selected);
        p.selected -= start;
        for &i in self.visible.iter().skip(start).take(33) {
            let (name, dir) = &list.entries[i];
            p.menu.push(if *dir {
                format!("{name}/")
            } else {
                name.clone()
            });
            p.rows.push(RowHint {
                group: group.clone(),
                branch: *dir,
                ..Default::default()
            });
        }
    }
}

impl Panel {
    pub(crate) fn files(english: bool) -> Self {
        let mut panel = Self::list(
            Menu::AddFile,
            &tr(english, "ファイルを追加", "Add a file"),
            vec![],
        );
        panel.files = Some(Box::new(Files {
            english,
            list: None,
            visible: vec![],
        }));
        panel
    }

    pub(crate) fn directory(&self) -> Option<String> {
        self.files.as_ref()?;
        let dir = split(&self.filter.text).0;
        Some(if dir.is_empty() {
            ".".into()
        } else {
            dir.to_owned()
        })
    }

    pub(crate) fn set_directory(&mut self, mut list: Directory) {
        let Some(files) = &mut self.files else { return };
        if Path::new(&list.path).parent().is_some() {
            list.entries.insert(0, ("..".into(), true));
        }
        files.list = Some(list);
        files.filter(split(&self.filter.text).1);
        self.error.clear();
        self.selected = 0;
    }

    pub(super) fn file_key(&mut self, key: Key) -> Option<Operation> {
        use Key::*;
        let files = self.files.as_mut()?;
        let (dir, name) = split(&self.filter.text);
        let previous = dir.to_owned();
        match key {
            Esc => return Some(Operation::Back),
            Up | Down | BackTab | Ctrl('p' | 'n') => {
                self.move_by(
                    if matches!(key, Up | BackTab | Ctrl('p')) {
                        -1
                    } else {
                        1
                    },
                    true,
                );
                return None;
            }
            Enter | Tab => {
                let row = files.list.as_ref().and_then(|list| {
                    let (entry, is_dir) = list.entries.get(*files.visible.get(self.selected)?)?;
                    Some((list, entry, *is_dir))
                });
                let Some((list, entry, is_dir)) = row else {
                    // 完全なパスやワイルドカードは一覧の到着を待たずに確定できる。
                    return (key == Enter && !name.is_empty())
                        .then_some(Operation::Apply(Menu::AddFile));
                };
                let text = if entry == ".." {
                    let parent = Path::new(&list.path).parent()?.to_str()?;
                    format!("{}/", parent.trim_end_matches('/'))
                } else if is_dir {
                    format!("{dir}{entry}/")
                } else if key == Tab {
                    format!("{dir}{entry}")
                } else {
                    let path = Path::new(&list.path).join(entry);
                    return Some(Want::op(Role::Path, vec![path.to_str()?.to_owned()]));
                };
                self.filter = Input {
                    pos: text.len(),
                    text,
                    fresh: false,
                };
            }
            _ => self.filter.edit(key),
        }
        let (dir, name) = split(&self.filter.text);
        if dir != previous {
            files.list = None;
        }
        files.filter(name);
        self.selected = 0;
        None
    }
}
