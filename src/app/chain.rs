//! 連続した表示範囲の指定はまとめて描き、保存などはその図の完成を待つ。
use super::{App, Control, Effect, Menu, Operation, VecDeque, tr};
use crate::editor::command_parts;
use anyhow::{Result, ensure};

fn command(part: &str) -> String {
    let line = part.trim_start();
    if line.starts_with('!') {
        return line.to_owned();
    }
    let line = line.trim_end();
    // 引用したパスと、区切りをエスケープしたパスは1つの引数として渡す。
    if matches!(
        line.split_whitespace().next(),
        Some("save" | "batch" | "add")
    ) {
        for q in ['\'', '"'] {
            if let Some((prefix, path)) = line.strip_suffix(q).and_then(|s| s.split_once(q))
                && prefix.ends_with(char::is_whitespace)
            {
                return format!("{prefix}{path}");
            }
        }
    }
    if line.contains([';', '|']) {
        let mut out = String::with_capacity(line.len());
        let mut chars = line.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\\' && matches!(chars.peek(), Some('\\' | ';' | '|')) {
                out.push(chars.next().unwrap());
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    line.to_owned()
}

// これらは View と照会点だけで確定し、新しい格子やメニューの応答を必要としない。
fn display_option(line: &str) -> bool {
    let Some((name, rest)) = line.split_once(char::is_whitespace) else {
        return matches!(line, "world" | "fit" | "log" | "reverse");
    };
    // time の期間変更は View だけでなく表示期間のメタデータも更新する。
    if name == "time"
        && !matches!(
            crate::commands::endpoints(super::Axis::Time, rest),
            Ok(None)
        )
    {
        return false;
    }
    matches!(
        name,
        "lon"
            | "lat"
            | "time"
            | "lev"
            | "plev"
            | "region"
            | "zoom"
            | "center"
            | "proj"
            | "style"
            | "land"
            | "cmap"
            | "range"
            | "scale"
    )
}

impl Control {
    pub fn submit_line(&mut self, line: &str) -> Result<Effect> {
        if !line.contains([';', '|']) || line.starts_with('!') {
            return self.submit_one(line);
        }
        let commands: VecDeque<_> = command_parts(line).map(command).collect();
        ensure!(
            commands.iter().all(|s| !s.is_empty() && s.trim() != "!"),
            tr(
                self.english(),
                "各区切りの前後にコマンドを入力してください",
                "Enter a command on each side of the separator"
            )
        );
        self.submit_chain(commands)
    }

    fn submit_chain(&mut self, mut commands: VecDeque<String>) -> Result<Effect> {
        let first = commands.pop_front().unwrap();
        let effect =
            if display_option(&first) && commands.front().is_some_and(|s| display_option(s)) {
                let saved = (self.view.clone(), self.anchor);
                let mut next = first;
                loop {
                    if let Err(error) = self.submit_one(&next) {
                        (self.view, self.anchor) = saved;
                        return Err(error.context(next));
                    }
                    if !commands.front().is_some_and(|s| display_option(s)) {
                        break;
                    }
                    next = commands.pop_front().unwrap();
                }
                Effect::Draw
            } else {
                let effect = self.submit_one(&first)?;
                // 保存背景を単独で切り替えたときだけ、従来どおり保存メニューへ戻る。
                if !commands.is_empty()
                    && self.panels.last().is_some_and(|p| p.id == Menu::Save)
                    && matches!(self.menu_command(&first), Some(Operation::SaveTheme(_)))
                {
                    self.panels.pop();
                }
                effect
            };
        if commands.is_empty() {
            return Ok(effect);
        }
        if !self.panels.is_empty() || self.picking.is_some() {
            self.panels.clear();
            self.picking = None;
            anyhow::bail!(tr(
                self.english(),
                "追加入力が必要な操作は最後に指定してください",
                "Place interactive actions last"
            ));
        }
        Ok(Effect::Chain(Box::new(effect), self.active, commands))
    }
}

impl App {
    pub(super) fn run_chain(&mut self) -> Result<()> {
        while !self.busy
            && !self.await_present
            && self.buffer.is_none()
            && !self.closed
            && !self.disconnected
        {
            let Some((side, commands)) = self.chain.take() else {
                break;
            };
            // 別の確認操作を挟んだ場合に、残っていたコマンドを後から実行しない。
            if !self.c.panels.is_empty() {
                break;
            }
            self.c.active = side;
            let result = self.c.submit_chain(commands);
            self.handle(result)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::Config,
        editor::{
            History,
            Key::{Enter, Paste},
        },
        engine::Engine,
    };
    use std::sync::Arc;

    #[test]
    fn chained_coordinates_commit_once_and_keep_one_history_entry() -> Result<()> {
        let info = Arc::new(Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?.info);
        for (side, sep) in [(0, "; "), (1, " | "), (1, "|")] {
            let mut c = Control::new(info.clone(), Config::default(), History::default());
            let line = format!("lon 120 150{sep}lat 25 55");
            c.key(Paste(line.clone()), side)?;
            assert!(matches!(c.key(Enter, side)?, Effect::Draw));
            assert_eq!(c.view.region, [120., 150., 25., 55.]);
            assert_eq!(c.history.get(0, 1), Some(line));
            assert_eq!(c.history.len(), 1);
            let before = c.view.clone();
            for bad in [
                "lon 100 170; lat abc",
                "lon 100 170||lat 10 20",
                "lon 100 170; !",
            ] {
                assert!(c.submit_line(bad).is_err());
                assert_eq!(c.view, before);
            }
        }
        Ok(())
    }

    #[test]
    fn chained_paths_and_shell_are_not_reparsed_as_plot_commands() -> Result<()> {
        let info = Arc::new(Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?.info);
        let mut c = Control::new(info, Config::default(), History::default());
        let cmd = "printf '日本 Ａ　Ｂ; |' | cat; echo x";
        c.key(Paste(format!("lon 100 170; !{cmd}")), 1)?;
        let Effect::Chain(first, 1, rest) = c.key(Enter, 1)? else {
            panic!()
        };
        assert!(matches!(*first, Effect::Draw));
        assert!(c.accepted.is_none() && c.history.is_empty());
        assert!(matches!(c.submit_chain(rest)?, Effect::Shell(text) if text == cmd));
        let Effect::Chain(_, _, rest) = c.submit_line("save theme dark; save 'out plot.png'")?
        else {
            panic!()
        };
        assert!(c.panels.is_empty());
        assert!(
            matches!(c.submit_chain(rest)?, Effect::Write(spec) if spec.theme == crate::config::ThemeMode::Dark)
        );
        for line in [r#"save "a;b|c.png""#, r"save a\;b\|c.png"] {
            assert!(
                matches!(c.submit_line(line)?, Effect::Write(spec) if spec.path.ends_with("a;b|c.png"))
            );
        }
        Ok(())
    }
}
