//! 保存を選んだ側だけで出力する。手元に動画を作る場合も一度に必要なのは1コマ。
use super::*;
use crate::{
    config::ThemeMode,
    export::{self, Save},
    render::labels::number,
    view::Format,
};
use crossbeam_channel::Sender;
use panel::Panel;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

fn codec(f: Format) -> &'static str {
    match f {
        Format::Png => "PNG",
        Format::Pdf => "PDF",
        Format::H264 => "MP4  /  H.264",
        Format::H265 => "MP4  /  H.265",
        Format::Gif => "GIF",
    }
}
fn code(f: Format) -> String {
    match f {
        Format::H265 => "h265",
        Format::Gif => "gif",
        _ => "h264",
    }
    .to_string()
}

/// Footer は先頭と末尾（接続先とファイル名）を残して中央だけ省略する。
fn middle_ellipsis(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars || max_chars < 3 {
        return text.to_owned();
    }
    let keep = (max_chars - 1) / 2;
    let head: String = text.chars().take(keep).collect();
    let tail: String = text
        .chars()
        .rev()
        .take(max_chars - keep - 1)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("{head}…{tail}")
}

impl Control {
    pub(super) fn location(&self) -> String {
        if !self.info.remote {
            return String::new();
        }
        if self.remote_save {
            tr(self.english(), "接続先", "Remote")
        } else {
            tr(self.english(), "手元", "Local")
        }
    }
    pub(super) fn folder(&self) -> PathBuf {
        if self.remote_save {
            self.info.cwd.clone()
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        }
    }
    pub(super) fn destination(&self) -> String {
        self.destination_path(&self.folder())
    }
    fn destination_path(&self, path: &std::path::Path) -> String {
        let path = path.display().to_string();
        if !self.remote_save {
            return path;
        }
        middle_ellipsis(&format!("{}:{path}", self.info.host), 72)
    }
    pub fn save_menu(&self, id: Menu) -> Panel {
        use Operation::*;
        let en = self.english();
        let s = |a: &str, b: &str| tr(en, a, b);
        let title = s("保存", "Save");
        let cfg = &self.config;
        let m = self.m();
        let mut formats = [Format::H264, Format::H265, Format::Gif];
        formats.sort_by_key(|&f| code(f) != cfg.movie);
        match id {
            Menu::Save => {
                let mut rows = vec![];
                for f in [Format::Png, Format::Pdf].into_iter().chain(formats) {
                    if f.movie()
                        && (self.view.varies(Axis::Time)
                            || self.playback.start >= self.playback.end
                            || m.nt() < 2)
                    {
                        continue;
                    }
                    rows.push((codec(f).to_string(), Open(Menu::SaveAs(f))));
                }
                if self.can_batch() {
                    rows.push((s("静止画の一括保存", "Export stills"), Open(Menu::Batch)));
                }
                rows.push((
                    format!(
                        "{}    {}",
                        s("背景", "Background"),
                        self.save_theme_label(self.save_theme)
                    ),
                    Open(Menu::SaveTheme),
                ));
                if self.info.remote {
                    rows.push((
                        format!("{}    {}   ⇄", s("保存先", "Save to"), self.location()),
                        Destination,
                    ))
                }
                let mut pane = Panel::list(id, &title, rows);
                pane.hint = self.destination();
                pane
            }
            Menu::Batch => self.batch_menu(),
            Menu::SaveAs(f) => {
                let stem = export::stem(m);
                let filename = format!("{stem}.{}", f.suffix());
                let path = s("ファイル名", "File");
                let width = s("幅（インチ）", "Width (in)");
                let edge = s("長辺（px）", "Long edge");
                let mut fields = vec![(path.as_str(), filename)];
                let mut hint = self.destination();
                if f.movie() {
                    fields.push((edge.as_str(), cfg.movie_size.to_string()));
                    let p = &self.playback;
                    let n = p.end - p.start + 1;
                    hint = format!(
                        "{} – {}    {n} × {} fps",
                        m.times[p.start],
                        m.times[p.end],
                        number(p.fps)
                    );
                    if f == Format::Gif
                        && let Ok([lo, hi]) = crate::movie::gif_delays(p.fps)
                    {
                        hint.push_str(&if lo == hi {
                            format!("   {} ms", u32::from(lo) * 10)
                        } else {
                            format!("   {}–{} ms", u32::from(lo) * 10, u32::from(hi) * 10)
                        })
                    }
                } else {
                    if f == Format::Png {
                        fields.push(("dpi", cfg.png_dpi.to_string()))
                    }
                    fields.push((width.as_str(), number(cfg.width_inches)));
                    let n = self
                        .view
                        .axes
                        .iter()
                        .map(|a| match a {
                            Axis::Z => m.nz(),
                            Axis::Time => m.nt(),
                            Axis::Lon => m.nx(),
                            Axis::Lat => m.ny(),
                        })
                        .product::<usize>();
                    if f == Format::Pdf && n >= 1_000_000 {
                        hint = if en {
                            format!("{n} cells · vector PDF may be large")
                        } else {
                            format!("{n} 格子。ベクター PDF は大きくなる場合があります")
                        }
                    }
                }
                Panel::form(
                    id,
                    &format!("{}    {}", codec(f), self.location()),
                    &hint,
                    fields,
                )
            }
            Menu::SaveDefaults => Panel::form(
                id,
                &s("保存の既定値", "Export defaults"),
                "",
                vec![
                    ("PNG dpi", cfg.png_dpi.to_string()),
                    (&s("幅（インチ）", "Width (in)"), number(cfg.width_inches)),
                    (
                        &s("動画長辺 px", "Long edge px"),
                        cfg.movie_size.to_string(),
                    ),
                    ("fps", cfg.fps.map(number).unwrap_or_default()),
                ],
            ),
            Menu::Codec => Panel::list(
                id,
                &s("動画の既定形式", "Default format"),
                formats
                    .into_iter()
                    .map(|f| (codec(f).into(), DefaultCodec(f)))
                    .collect(),
            ),
            Menu::Conflict => {
                let (old, new) = self.conflict.as_ref().unwrap();
                let mut p = Panel::list(
                    id,
                    &s("同じ名前のファイルがあります", "File already exists"),
                    vec![
                        (
                            format!(
                                "{}   {}",
                                s("別名で保存", "Save as"),
                                new.file_name().unwrap_or_default().to_string_lossy()
                            ),
                            Replace(false),
                        ),
                        (s("戻る", "Back"), Back),
                        (s("上書き保存", "Overwrite"), Replace(true)),
                    ],
                );
                p.hint = self.destination_path(&old.path);
                p
            }
            _ => unreachable!(),
        }
    }
    pub fn save_action(&mut self, op: Operation) -> Result<Effect> {
        match op {
            Operation::Destination => {
                self.previous_destination.get_or_insert(self.remote_save);
                self.remote_save = !self.remote_save;
                self.panels.pop();
                self.open(Menu::Save)
            }
            Operation::SaveTheme(mode) => {
                ensure!(matches!(mode, ThemeMode::Light | ThemeMode::Dark));
                self.save_theme = mode;
                if self.panels.last().is_some_and(|p| p.id == Menu::SaveTheme) {
                    self.panels.pop();
                }
                if self.panels.last().is_some_and(|p| p.id == Menu::Save) {
                    self.panels.pop();
                }
                self.panels.push(
                    self.menu(Menu::Save)
                        .select_op(Operation::Open(Menu::SaveTheme)),
                );
            }
            Operation::DefaultSaveTheme(mode) => {
                ensure!(matches!(mode, ThemeMode::Light | ThemeMode::Dark));
                let mut cfg = self.config.clone();
                cfg.save_theme = mode;
                cfg.save()?;
                self.config = cfg;
                self.save_theme = mode;
                self.panels.clear();
                self.notice = tr(
                    self.english(),
                    "保存図の背景を既定にしました",
                    "Saved export background as default",
                );
            }
            Operation::DefaultDestination(remote) => {
                let mut cfg = self.config.clone();
                cfg.save_remote = Some(remote);
                cfg.save()?;
                self.config = cfg;
                self.remote_save = self.info.remote && remote;
                self.previous_destination = None;
                self.panels.clear();
                self.notice = tr(
                    self.english(),
                    "保存先を既定にしました",
                    "Saved destination as default",
                );
            }
            Operation::DefaultCodec(f) => {
                let mut cfg = self.config.clone();
                cfg.movie = code(f);
                cfg.save()?;
                self.config = cfg;
                self.panels.clear();
            }
            Operation::Replace(overwrite) => {
                let (mut spec, new) = self.conflict.take().context("保存先を確認してください")?;
                if overwrite {
                    spec.overwrite = true
                } else {
                    spec.path = new
                }
                self.panels.pop();
                return Ok(Effect::Write(spec));
            }
            _ => unreachable!(),
        }
        Ok(Effect::Idle)
    }
    /// ファイル名があれば、他の設定は保存画面と同じ既定値を使う。
    pub(super) fn save_command(&mut self, rest: &str) -> Result<Effect> {
        let rest = rest.trim();
        let (token, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let (kind, path) = if matches!(
            token.to_ascii_lowercase().as_str(),
            "png" | "pdf" | "h264" | "h265" | "gif"
        ) {
            (token, tail.trim())
        } else {
            let ext = std::path::Path::new(rest)
                .extension()
                .and_then(|s| s.to_str());
            let kind = match ext.map(str::to_ascii_lowercase).as_deref() {
                Some("mp4") if self.config.movie == "h265" => "h265",
                Some("mp4") => "h264",
                Some("gif") => "gif",
                Some("pdf") => "pdf",
                Some("png") => "png",
                _ => anyhow::bail!("save <file.png | file.pdf | file.mp4 | file.gif>"),
            };
            (kind, rest)
        };
        let id = match self.menu_command(&format!("save {kind}")) {
            Some(Operation::Open(id @ Menu::SaveAs(_))) => id,
            _ => anyhow::bail!("この図では使用できない操作です"),
        };
        let mut values = self.save_menu(id).values();
        values[0] = path.to_owned();
        self.save_form(id, &values)
    }

    pub fn save_form(&mut self, id: Menu, values: &[String]) -> Result<Effect> {
        if id == Menu::Batch {
            return self.batch_form(values);
        }
        let mut cfg = self.config.clone();
        if id == Menu::SaveDefaults {
            cfg.png_dpi = values[0].parse()?;
            cfg.width_inches = values[1].parse()?;
            cfg.movie_size = values[2].parse()?;
            cfg.fps = if values[3].is_empty() {
                None
            } else {
                Some(values[3].parse()?)
            };
            cfg.save()?;
            if cfg.fps != self.config.fps {
                let p = &mut self.playback;
                p.fps = cfg
                    .fps
                    .unwrap_or_else(|| Playback::speed(p.end - p.start + 1));
                self.auto_fps = cfg.fps.is_none();
            }
            self.config = cfg;
            self.panels.clear();
            return Ok(Effect::Idle);
        }
        let Menu::SaveAs(f) = id else { unreachable!() };
        ensure!(!values[0].is_empty(), "保存ファイル名を確認してください");
        let mut path = self.folder().join(&values[0]);
        if path.extension().is_none() {
            path.set_extension(f.suffix());
        }
        ensure!(
            path.extension()
                .is_some_and(|x| x.eq_ignore_ascii_case(f.suffix())),
            "拡張子は .{} を指定してください",
            f.suffix()
        );
        if f.movie() {
            ensure!(
                !self.view.varies(Axis::Time),
                "時刻軸を含む図は動画にできません"
            );
            cfg.movie_size = values[1].parse()?;
            if f == Format::Gif {
                crate::movie::gif_delays(self.playback.fps)?;
            }
        } else {
            if f == Format::Png {
                cfg.png_dpi = values[1].parse()?
            }
            cfg.width_inches = values.last().unwrap().parse()?;
        }
        cfg.validate()?;
        Ok(Effect::Write(Save {
            path,
            format: f,
            theme: self.save_theme,
            dpi: cfg.png_dpi,
            inches: cfg.width_inches,
            playback: self.playback.clone(),
            movie_size: cfg.movie_size,
            overwrite: false,
            batch: None,
        }))
    }
}

pub(super) struct Writing {
    pub spec: Save,
    pub dialogs: Vec<Panel>,
    pub events: Receiver<Reply>,
    pub feed: Sender<Arc<Frame>>,
    cancel: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Drop for Writing {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(thread) = self.worker.take() {
            // フレーム要求で待つスレッドを起こし、一時ファイルの片付けを保証する。
            let (sender, _) = unbounded();
            self.feed = sender;
            let _ = thread.join();
        }
    }
}
impl App {
    pub fn write(&mut self, spec: Save) -> Result<()> {
        ensure!(
            !self.busy && !self.await_present,
            "描画が終わるまでお待ちください"
        );
        let picture = self
            .screen
            .picture
            .as_ref()
            .context("表示する図がありません")?;
        let remote = self.c.remote_save;
        self.playing = None;
        self.id += 1;
        let id = self.id;
        let (tx, events) = unbounded();
        let (feed, rx) = unbounded();
        let mut task = Writing {
            spec: spec.clone(),
            dialogs: vec![],
            events,
            feed,
            cancel: Arc::new(AtomicBool::new(false)),
            worker: None,
        };
        if remote {
            self.client
                .tx
                .send(Request::Save(id, self.c.view.clone(), spec))?;
        } else {
            if let Some(other) = export::alternative(&spec)? {
                self.c.conflict = Some((spec, other));
                self.c.open(Menu::Conflict);
                return Ok(());
            }
            let keep = task.cancel.clone();
            let frame = picture.frame.clone();
            let info = picture.info.clone();
            task.worker = Some(std::thread::spawn(move || {
                let current = || {
                    ensure!(!keep.load(Ordering::Acquire), "保存を中止しました");
                    Ok(())
                };
                let mut fetch = |t| {
                    current()?;
                    tx.send(Reply::Need(id, t))?;
                    wake();
                    Ok(rx.recv()?)
                };
                let result = if spec.batch.is_some() {
                    export::batch_checked(&spec, &frame.view, &info.fields, fetch, &current)
                } else if spec.format.movie() {
                    crate::movie::write_checked(&spec, &info.fields, &mut fetch, &current)
                } else {
                    let raw = if frame.display.is_some() {
                        fetch(frame.view.t)
                    } else {
                        Ok(frame)
                    };
                    raw.and_then(|f| export::still_checked(&spec, &f, &info.fields, &current))
                };
                let _ = tx.send(match result {
                    Ok(()) => Reply::Saved(id, spec.path.display().to_string()),
                    Err(e) => Reply::Error(id, format!("{e:#}")),
                });
                wake();
            }));
        }
        task.dialogs = std::mem::take(&mut self.c.panels);
        self.writing = Some(task);
        self.busy = true;
        self.c.notice = tr(
            self.c.english(),
            "保存中: Ctrl+C で中止",
            "Saving: Ctrl+C to cancel",
        );
        Ok(())
    }
    pub fn movie_frame(&mut self, t: usize) -> Result<()> {
        let task = self
            .writing
            .as_ref()
            .context("保存ファイル名を確認してください")?;
        let (v, index, count) = if let Some(batch) = task.spec.batch {
            (
                batch.view(&self.c.view, self.c.m(), t)?,
                t + 1,
                batch.count(),
            )
        } else if !task.spec.format.movie() {
            (self.c.view.clone(), 1, 1)
        } else {
            let p = &task.spec.playback;
            let mut v = self.c.view.clone();
            commands::at(&mut v, self.c.m(), Axis::Time, t)?;
            (v, t + 1 - p.start, p.end + 1 - p.start)
        };
        self.c.notice = format!(
            "{}   {index} / {count}",
            tr(self.c.english(), "保存中", "Saving")
        );
        if let Some(frame) = self.cache.get(&v).filter(|f| f.display.is_none()) {
            task.feed.send(frame)?
        } else {
            self.client.tx.send(Request::Fetch(self.id, v))?
        }
        Ok(())
    }
    pub fn saved(&mut self, path: String) {
        let batch = self.writing.as_ref().and_then(|task| task.spec.batch);
        self.writing = None;
        self.busy = false;
        self.progress = None;
        self.c.panels.clear();
        self.c.notice = if let Some(batch) = batch {
            let n = batch.count();
            if self.c.english() {
                format!(
                    "Saved {n} {}    {path}",
                    if n == 1 { "file" } else { "files" }
                )
            } else {
                format!("{n} 枚保存しました    {path}")
            }
        } else {
            format!(
                "{}    {path}",
                tr(self.c.english(), "保存しました", "Saved")
            )
        };
        // 保存に成功した側をこのセッションでは引き続き使う。
        self.c.previous_destination = None;
    }
}

#[cfg(test)]
mod tests {
    use super::middle_ellipsis;

    #[test]
    fn destination_footer_keeps_both_ends() {
        assert_eq!(middle_ellipsis("/short/path", 32), "/short/path");
        assert_eq!(
            middle_ellipsis("server:/a/very/long/path/to/file", 18),
            "server:/…h/to/file"
        );
    }
}
