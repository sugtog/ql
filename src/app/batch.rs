//! 時刻と鉛直座標を通常の time / lev と同じ規則で解釈する。
use super::*;
use crate::export::{self, Batch, Save};
use crate::view::Format;
use panel::Panel;

const EXAMPLE: &str = "一括保存の例　batch time #1 #8 png";

fn token(s: &str) -> (&str, &str) {
    let s = s.trim_start();
    s.split_once(char::is_whitespace).unwrap_or((s, ""))
}

impl Control {
    fn can_batch_axis(&self, axis: Axis) -> bool {
        Batch::available(&self.view, self.m(), axis)
    }

    pub fn can_batch(&self) -> bool {
        self.can_batch_axis(Axis::Time) || self.can_batch_axis(Axis::Z)
    }

    pub(super) fn batch_menu(&self) -> Panel {
        let en = self.english();
        let base = self.config.index_base;
        let time = self.can_batch_axis(Axis::Time);
        let mut fields = vec![];
        if time {
            let p = &self.playback;
            fields.push((
                tr(en, "時刻", "Time"),
                format!("#{} #{}", p.start + base, p.end + base),
            ));
        }
        if self.can_batch_axis(Axis::Z) {
            let end = base + commands::positions(&self.view, self.m(), Axis::Z) - 1;
            let range = if time {
                String::new()
            } else {
                format!("#{base} #{end}")
            };
            fields.push((tr(en, "高度・気圧面", "Level"), range));
        }
        fields.push((
            tr(en, "形式（PNG / PDF）", "Format (PNG / PDF)"),
            "PNG".into(),
        ));
        fields.push((tr(en, "フォルダ", "Folder"), self.batch_folder()));
        fields.push(("PNG dpi".into(), self.config.png_dpi.to_string()));
        let title = format!(
            "{}    {}",
            tr(en, "静止画の一括保存", "Export stills"),
            self.location()
        );
        Panel::form(
            Menu::Batch,
            title.trim(),
            &tr(
                en,
                "両端を空白で区切る。空欄は現在の位置",
                "Separate bounds with a space. Blank keeps the current position.",
            ),
            fields
                .iter()
                .map(|(label, text)| (label.as_str(), text.clone()))
                .collect(),
        )
    }

    fn batch_folder(&self) -> String {
        format!("{}_frames", export::stem(self.m()))
    }

    fn batch_range(&self, axis: Axis, text: &str) -> Result<[usize; 2]> {
        let m = self.m();
        let base = self.config.index_base;
        ensure!(
            self.can_batch_axis(axis),
            "この図で {} は一括保存の対象にできません",
            axis.name()
        );
        let (start, end) =
            commands::endpoints(axis, text)?.context("一括保存の範囲を確認してください")?;
        let last = commands::positions(&self.view, m, axis) - 1;
        if axis == Axis::Time {
            let [i, j] = commands::time_range(m, start, end, base, self.view.t)?;
            return Ok([i, if end.is_empty() { last } else { j }]);
        }
        let a = if start.is_empty() {
            0
        } else {
            commands::locate(m, axis, start, base)?
        };
        let b = if end.is_empty() {
            last
        } else {
            commands::locate(m, axis, end, base)?
        };
        Ok([a.min(b), a.max(b)])
    }

    fn batch_export(&self, batch: Batch, format: &str, dir: &str, dpi: &str) -> Result<Effect> {
        batch.validate(&self.view, self.m())?;
        let format = match format.to_ascii_lowercase().as_str() {
            "pdf" => Format::Pdf,
            "png" | "" => Format::Png,
            _ => anyhow::bail!("形式は PNG または PDF を指定してください"),
        };
        let dpi = if format == Format::Png && !dpi.is_empty() {
            dpi.parse::<u32>()
                .ok()
                .filter(|d| *d > 0)
                .context("dpi と幅は正の値を指定してください")?
        } else {
            self.config.png_dpi
        };
        let path = if dir.is_empty() {
            self.folder().join(self.batch_folder())
        } else {
            self.folder().join(dir)
        };
        Ok(Effect::Write(Save {
            path,
            format,
            dpi,
            inches: self.config.width_inches,
            theme: self.save_theme,
            playback: self.playback.clone(),
            movie_size: self.config.movie_size,
            overwrite: false,
            batch: Some(batch),
        }))
    }

    fn form_ranges(&self, values: &[String]) -> Result<Batch> {
        let mut batch = Batch::default();
        let mut args = values.iter();
        for (axis, range) in [(Axis::Time, &mut batch.time), (Axis::Z, &mut batch.level)] {
            if self.can_batch_axis(axis) {
                let text = args.next().context(EXAMPLE)?;
                if !text.is_empty() {
                    *range = Some(self.batch_range(axis, text)?);
                }
            }
        }
        batch.validate(&self.view, self.m())?;
        Ok(batch)
    }

    pub(super) fn batch_preview(&self, p: &Panel, prompt: &mut Prompt) {
        if let Ok(batch) = self.form_ranges(&p.values()) {
            let n = batch.count();
            let count = if self.english() {
                if n == 1 {
                    "1 file".to_owned()
                } else {
                    format!("{n} files")
                }
            } else {
                format!("{n} 枚")
            };
            prompt.note = format!("{count}    {}", prompt.note);
        }
    }

    pub(super) fn batch_form(&self, values: &[String]) -> Result<Effect> {
        let (coords, [fmt, dir, dpi]) = values.split_last_chunk::<3>().context(EXAMPLE)?;
        let batch = self.form_ranges(coords)?;
        self.batch_export(batch, fmt, dir, dpi)
    }

    pub fn batch_command(&mut self, args: &str) -> Result<Effect> {
        ensure!(
            self.can_batch(),
            "一括保存する時刻または層を指定してください"
        );
        if args.trim().is_empty() {
            self.open(Menu::Batch);
            return Ok(Effect::Idle);
        }
        // フォルダ名の空白を保持するため、形式より後の文字列は分割しない。
        let mut batch = Batch::default();
        let mut rest = args.trim();
        while !rest.is_empty() {
            let (word, tail) = token(rest);
            let (axis, range) = match word {
                "time" => (Axis::Time, &mut batch.time),
                "lev" | "plev" => (Axis::Z, &mut batch.level),
                s if matches!(s.to_ascii_lowercase().as_str(), "png" | "pdf") => {
                    return self.batch_export(batch, s, tail.trim(), "");
                }
                _ => anyhow::bail!("{EXAMPLE}"),
            };
            ensure!(range.is_none(), "{EXAMPLE}");
            // 日付と時刻が空白で区切られた場合も、次の軸または形式までを1範囲とする。
            rest = tail.trim_start();
            let start = rest;
            while !rest.is_empty() {
                let (word, next) = token(rest);
                if matches!(
                    word.to_ascii_lowercase().as_str(),
                    "time" | "lev" | "plev" | "png" | "pdf"
                ) {
                    break;
                }
                rest = next.trim_start();
            }
            let text = start[..start.len() - rest.len()].trim();
            *range = Some(self.batch_range(axis, if text.is_empty() { "all" } else { text })?);
        }
        self.batch_export(batch, "png", "", "")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Engine;
    use std::fs;

    #[test]
    fn batch_ranges_follow_display_axes_and_index_base() -> Result<()> {
        let engine = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
        let mut c = Control::new(Arc::new(engine.info), Config::default(), History::default());
        let original = c.view.clone();
        let Effect::Write(spec) = c.batch_command("time #2 #3 lev 850 925 pdf my maps")? else {
            panic!("expected a save")
        };
        assert_eq!(spec.format, Format::Pdf);
        assert!(spec.path.ends_with("my maps"));
        let batch = spec.batch.unwrap();
        let positions = (0..batch.count())
            .map(|i| batch.view(&c.view, c.m(), i).map(|v| (v.t, v.z)))
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(positions, [(1, 1), (2, 1), (1, 2), (2, 2)]);
        assert_eq!(c.view, original);
        let Effect::Write(open) = c.batch_command("time #-3: plev bottom~top png")? else {
            unreachable!()
        };
        assert_eq!(open.batch.unwrap().time, Some([5, 7]));
        assert_eq!(open.batch.unwrap().level, Some([0, 2]));
        let Effect::Write(clocks) =
            c.batch_command("time 2022-12-31 12:00Z~2023-01-01 00:00Z png")?
        else {
            unreachable!()
        };
        assert_eq!(clocks.batch.unwrap().time, Some([2, 4]));
        c.config.index_base = 0;
        let Effect::Write(zero) = c.batch_command("time #1 #2")? else {
            unreachable!()
        };
        assert_eq!(zero.batch.unwrap().time, batch.time);
        assert!(c.batch_command("time #2 #1").is_err());
        assert!(c.batch_command("lev 850 740").is_err());
        c.view.axes = [Axis::Time, Axis::Lat];
        assert!(c.batch_command("time #1 #2").is_err());
        assert!(c.batch_command("lev 1000 850").is_ok());
        let menu = c.save_menu(Menu::Save).prompt();
        assert!(
            menu.menu
                .iter()
                .all(|s| !s.starts_with("MP4") && s != "GIF")
        );
        c.view.axes = [Axis::Time, Axis::Z];
        assert!(!c.can_batch());
        Ok(())
    }

    #[test]
    fn export_keeps_each_completed_still_and_never_overwrites() -> Result<()> {
        let out = tempfile::tempdir()?;
        let mut engine = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
        let info = Arc::new(engine.info.clone());
        let mut c = Control::new(info.clone(), Config::default(), History::default());
        let Effect::Write(mut spec) = c.batch_command("time #1 #2")? else {
            unreachable!()
        };
        spec.path = out.path().join("maps");
        spec.dpi = 72;
        let batch = spec.batch.unwrap();
        let mut fetch = |i| {
            let v = batch.view(&c.view, c.m(), i)?;
            Ok(Arc::new(engine.frame(&v, &mut |_, _| Ok(()))?))
        };
        let first = spec.path.join("t_20221231T0000Z_1000hPa.png");
        let second = spec.path.join("t_20221231T0600Z_1000hPa.png");
        let canceled = export::batch_checked(&spec, &c.view, &info.fields, &mut fetch, &|| {
            ensure!(!first.exists(), "cancel");
            Ok(())
        });
        assert!(canceled.is_err() && !second.exists());
        let bytes = fs::read(&first)?;
        assert!(bytes.starts_with(b"\x89PNG"));
        fs::write(&first, b"original")?;
        export::batch_checked(&spec, &c.view, &info.fields, &mut fetch, &|| Ok(()))?;
        assert_eq!(fs::read(&first)?, b"original");
        assert_eq!(
            fs::read(spec.path.join("t_20221231T0000Z_1000hPa_2.png"))?,
            bytes
        );
        assert_ne!(fs::read(second)?, bytes);
        assert_eq!(fs::read_dir(spec.path)?.count(), 3);
        Ok(())
    }
}
