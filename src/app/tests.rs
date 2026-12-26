//! 本物の格子とラスタライザを使い、入力 → 画面への反映をウィンドウサーバーなしで検査。
use super::*;
use crate::{
    channel::{self, Server},
    engine::Engine,
};
use Key::*;
mod interactions;
mod palette;
mod sources;

struct Session {
    app: App,
    engine: Engine,
    server: Server,
    last: Option<Pixels>,
}
fn center([x, y, w, h]: Rect) -> [f64; 2] {
    [x + w / 2., y + h / 2.]
}

impl Session {
    fn new() -> Result<Self> {
        Self::open("tests/data/temp_6h.nc")
    }
    fn open(file: &str) -> Result<Self> {
        let mut s = Self::before_window(file)?;
        s.event(Event::Resize {
            width: 1100,
            height: 700,
            fixed: 0,
            gained: 0,
            scale: 1.,
        })?;
        Ok(s)
    }
    fn before_window(file: &str) -> Result<Self> {
        Self::before_window_args(&[file.into()])
    }
    fn before_window_args(args: &[String]) -> Result<Self> {
        let mut engine = Engine::open(args, false, None)?;
        engine.info.registered.clear();
        let c = Control::new(
            Arc::new(engine.info.clone()),
            Config::default(),
            History::default(),
        );
        let (client, server) = channel::pair();
        let app = App::new(
            client,
            false,
            None,
            crossbeam_channel::never(),
            c,
            Instant::now(),
        )?;
        Ok(Self {
            app,
            server,
            engine,
            last: None,
        })
    }
    fn event(&mut self, e: Event) -> Result<()> {
        let out = self.app.event(e)?;
        if out.pixels.is_some() {
            self.last = out.pixels;
            self.app.event(Event::Presented)?;
        }
        if out.extra_height != self.app.screen.extra {
            self.event(Event::Resize {
                width: 1100,
                height: 700 + out.extra_height,
                fixed: 0,
                gained: out.extra_height,
                scale: 1.,
            })?;
        }
        Ok(())
    }
    fn keys(&mut self, keys: impl IntoIterator<Item = Key>) -> Result<()> {
        for k in keys {
            self.event(Event::Key(k))?
        }
        Ok(())
    }
    fn command(&mut self, cmd: &str) -> Result<()> {
        self.keys(cmd.chars().map(Char).chain([Enter]))?;
        ensure!(
            !self.app.c.editors[1].is_error(),
            "{cmd}: {}",
            self.app.c.editors[1].feedback()
        );
        self.wait()
    }
    fn terminal(&mut self, keys: impl IntoIterator<Item = Key>) -> Result<()> {
        self.app.queued.extend(keys.into_iter().map(|k| (k, 0)));
        self.event(Event::Tick)
    }
    fn reply(&mut self, reverse: bool) -> Result<()> {
        let mut sent = Vec::new();
        for req in self.server.rx.try_iter() {
            if let Request::Scale(key, bounds) = req {
                self.engine.remember_bounds(key, *bounds);
            } else if let Request::Fetch(id, v) = req {
                let f = self.engine.frame_source(&v, None, &mut |_, _| Ok(()))?;
                if v.layers()
                    .iter()
                    .any(|&i| !crate::units::native(&self.engine.info.fields[i], &v, i))
                {
                    sent.push(Reply::Source(id, Arc::new(f)));
                } else {
                    sent.push(Reply::Frame(id, Arc::new(f), false));
                }
            }
        }
        if reverse {
            sent.reverse()
        }
        for msg in sent {
            self.server.tx.send(msg)?
        }
        Ok(())
    }
    fn wait(&mut self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(6);
        while self.app.busy || self.app.await_present || !self.app.queued.is_empty() {
            self.reply(false)?;
            ensure!(
                Instant::now() < deadline,
                "画面を更新できません {}",
                self.app.c.notice
            );
            self.event(Event::Tick)?;
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            self.app.screen.picture.as_ref().unwrap().frame.view,
            self.app.c.view
        );
        Ok(())
    }
    fn wait_theme(&mut self, dark: bool) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self
            .app
            .screen
            .picture
            .as_ref()
            .is_none_or(|p| p.dark != dark)
        {
            ensure!(Instant::now() < deadline, "テーマが反映されません");
            self.event(Event::Tick)?;
            std::thread::sleep(Duration::from_millis(1));
        }
        let data = &self.last.as_ref().unwrap().bytes;
        let origin = u32::from_ne_bytes(data[..4].try_into()?) & 0xffffff;
        assert_eq!(
            origin,
            crate::theme::pixel(crate::theme::theme(dark).canvas)
        );
        Ok(())
    }
    fn layout(&self) -> &Layout {
        &self.app.screen.picture.as_ref().unwrap().layout
    }
    fn click_row(&mut self, i: usize) -> Result<()> {
        let r = self
            .app
            .screen
            .hits
            .iter()
            .find(|(n, _)| *n == i)
            .unwrap()
            .1;
        self.event(Event::Click(center(r)))
    }
    fn snapshot(&self, name: &str) -> Result<()> {
        let Some(dir) = std::env::var_os("VILOKA_TEST_OUT") else {
            return Ok(());
        };
        std::fs::create_dir_all(&dir)?;
        let p = self.last.as_ref().unwrap();
        let img = cairo::ImageSurface::create_for_data(
            p.bytes.to_vec(),
            cairo::Format::Rgb24,
            p.width as i32,
            p.height as i32,
            p.width as i32 * 4,
        )?;
        let file = std::fs::File::create(std::path::Path::new(&dir).join(format!("{name}.png")))?;
        crate::export::png(&img, 96, file)
    }
}

#[cfg(target_os = "macos")]
#[test]
fn first_paint_is_reused_only_at_the_actual_size() -> Result<()> {
    for (width, dark) in [(900, false), (1100, true), (1100, false)] {
        let mut s = Session::before_window("tests/data/temp_6h.nc")?;
        s.app.request(false)?;
        let id = s.app.id;
        s.reply(false)?;
        let first = s.app.paint_id;
        s.event(Event::Prepare {
            size: (width, 700).into(),
            scale: 1.,
            dark,
        })?;
        assert_eq!(s.app.paint_id, first + 1);
        assert!(s.app.ready.is_none() && s.last.is_none() && s.server.rx.is_empty());
        s.event(Event::Resize {
            width: 1100,
            height: 700,
            fixed: 0,
            gained: 0,
            scale: 1.,
        })?;
        s.wait()?;
        assert_eq!(s.app.id, id);
        assert_eq!(s.app.paint_id, first + 1 + u64::from(width != 1100 || dark));
        let pic = s.app.screen.picture.as_ref().unwrap();
        assert_eq!(pic.size.width, 1100);
        assert!(!pic.dark);
    }
    Ok(())
}

#[test]
fn first_fetch_overlaps_window_creation_without_a_repeat() -> Result<()> {
    let mut s = Session::before_window("tests/data/temp_6h.nc")?;
    s.app.request(false)?;
    assert!(s.app.busy);
    let id = s.app.id;
    s.reply(false)?;
    s.event(Event::Resize {
        width: 1100,
        height: 700,
        fixed: 0,
        gained: 0,
        scale: 1.,
    })?;
    assert!(s.server.rx.is_empty());
    assert_eq!(s.app.id, id);
    s.wait()?;
    assert_eq!(s.last.as_ref().unwrap().width, 1100);
    Ok(())
}

#[test]
#[ignore = "python tools/fixtures.py で合成 netCDF を生成してから実行"]
fn all_missing_frames_keep_time_navigation_and_missing_range() -> Result<()> {
    let mut s = Session::open(".qa/fixtures/missing.nc")?;
    s.wait()?;
    let picture = s.app.screen.picture.as_ref().unwrap();
    let layer = picture.frame.layer(0);
    assert!(layer.values.iter().all(|value| !value.is_finite()));
    assert_eq!(trace_range(layer), "missing");
    assert!(
        crate::render::scale(&picture.frame, &picture.info.fields, 0)?
            .levels
            .is_empty()
    );

    s.keys([Right])?;
    s.wait()?;
    assert_eq!(s.app.c.view.t, 1);
    let picture = s.app.screen.picture.as_ref().unwrap();
    assert_eq!(picture.frame.view.t, 1);
    assert!(
        picture
            .frame
            .layer(0)
            .values
            .iter()
            .all(|value| !value.is_finite())
    );
    Ok(())
}

#[test]
fn pointer_targets_follow_panel_and_thumb_without_selecting_the_plot() -> Result<()> {
    use window::Pointer;
    let mut s = Session::new()?;
    s.wait()?;
    let plot = center(s.layout().geometry.rect);
    assert_eq!(s.app.event(Event::Hover(plot))?.pointer, Pointer::Plot);
    for frame in [s.layout().time, s.layout().level, s.layout().bar] {
        assert_eq!(
            s.app.event(Event::Hover(center(frame)))?.pointer,
            Pointer::Button
        );
    }
    s.event(Event::Click(center(s.layout().time)))?;
    let r = s.app.screen.timeline.unwrap();
    let edge = [r[0] - 6., center(r)[1]];
    assert_eq!(
        s.app.event(Event::Hover(edge))?.pointer,
        Pointer::Slider(-6.)
    );
    s.event(Event::Selecting(Some((edge, center(r)))))?;
    assert_eq!(s.app.c.view.t, 0);
    assert!(s.app.screen.selection.is_none());
    s.snapshot("slider-light")?;
    s.event(Event::Dark(true))?;
    s.wait_theme(true)?;
    s.snapshot("slider-dark")?;
    let row = s
        .app
        .screen
        .hits
        .iter()
        .find(|(i, _)| *i < usize::MAX - 2)
        .unwrap()
        .1;
    assert_eq!(
        s.app.event(Event::Hover(center(row)))?.pointer,
        Pointer::Button
    );
    assert_eq!(s.app.event(Event::Leave)?.pointer, Pointer::Plain);
    s.event(Event::Drag(edge, [r[0] + r[2] + 100., r[1] + 80.]))?;
    s.wait()?;
    // 時刻のリリースは候補だけを動かし、Enter まで図を変えない。
    assert_eq!(s.app.c.view.t, 0);
    let p = s.app.c.menu_prompt(s.app.c.panels.last().unwrap());
    assert_eq!(p.selected + p.page.unwrap().0, s.app.c.m().nt() - 1);
    s.keys([Enter])?;
    s.wait()?;
    assert_eq!(s.app.c.view.t, s.app.c.m().nt() - 1);

    // Esc はドラッグ中の候補を開始位置へ戻し、確定済みの図を保つ。
    s.event(Event::Click(center(s.layout().time)))?;
    let r = s.app.screen.timeline.unwrap();
    let from = center(r);
    let to = [r[0] + 0.1, from[1]];
    s.event(Event::Selecting(Some((from, to))))?;
    assert_eq!(s.app.c.view.t, s.app.c.m().nt() - 1);
    s.event(Event::Selecting(None))?;
    let p = s.app.c.menu_prompt(s.app.c.panels.last().unwrap());
    assert_eq!(p.selected + p.page.unwrap().0, s.app.c.view.t);
    s.keys([Esc])?;
    assert!(s.app.c.panels.is_empty());
    assert_eq!(s.app.c.view.t, s.app.c.m().nt() - 1);
    Ok(())
}

#[test]
fn appearance_changes_preserve_data_navigation_and_drafts() -> Result<()> {
    use crate::config::ThemeMode;
    let mut s = Session::new()?;
    s.wait()?;
    s.wait_theme(false)?;
    let before = s.app.id;
    let shown = s.app.c.shown.as_ref().unwrap().clone();
    let white = s.last.as_ref().unwrap().bytes.clone();
    s.keys([Enter])?;
    s.snapshot("light-actions")?;
    s.event(Event::Dark(true))?;
    s.wait_theme(true)?;
    s.snapshot("dark-actions")?;
    s.keys([Esc])?;
    s.snapshot("dark")?;
    s.keys([Char('l'), Char('e'), Tab, Tab])?;
    s.snapshot("dark-completion")?;
    s.app.c.config.theme = ThemeMode::Light;
    s.event(Event::Tick)?;
    s.wait_theme(false)?;
    assert_eq!(s.app.c.editors[1].line(), "lev ");
    s.keys([Esc, Esc])?; // 補完を取り消し、下書きも閉じる。
    assert_eq!(s.app.screen.extra, 0);
    assert!(white[..] == s.last.as_ref().unwrap().bytes[..]);
    s.app.c.config.theme = ThemeMode::Dark;
    s.event(Event::Dark(false))?;
    s.wait_theme(true)?;
    assert_eq!(s.app.id, before);
    assert!(Arc::ptr_eq(&shown, s.app.c.shown.as_ref().unwrap()));
    // 時刻送りと同時にシステム設定に戻しても、最後の時刻とテーマで完成する。
    s.keys([Right])?;
    s.app.c.config.theme = ThemeMode::System;
    s.event(Event::Tick)?;
    s.wait()?;
    s.wait_theme(false)?;
    assert_eq!(s.app.c.view.t, 1);
    Ok(())
}

#[test]
fn theme_changes_while_the_next_frame_is_still_loading() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    let shown = s.app.c.shown.clone().unwrap();
    s.keys([Right])?;
    let id = s.app.id;
    s.server.tx.send(Reply::Progress(id, 2, 8))?;
    // 次の格子を渡さず、表示中の図だけが新しいテーマになることを確かめる。
    s.event(Event::Dark(true))?;
    s.wait_theme(true)?;
    assert!(s.app.busy && s.app.id == id);
    assert_eq!(s.app.progress, Some(Progress::Reading(2, 8)));
    assert!(Arc::ptr_eq(&shown, s.app.c.shown.as_ref().unwrap()));
    assert_eq!(s.app.screen.picture.as_ref().unwrap().frame.view.t, 0);
    s.wait()?;
    s.wait_theme(true)?;
    assert_eq!(s.app.id, id);
    assert_eq!(s.app.c.shown.as_ref().unwrap().view.t, 1);
    Ok(())
}

#[test]
fn read_progress_ends_before_transfer_and_drawing() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.keys([Right])?;
    let id = s.app.id;
    s.server.tx.send(Reply::Progress(id, 10592, 10958))?;
    s.server.tx.send(Reply::Transferring(id - 1))?;
    s.event(Event::Tick)?;
    assert!(s.app.c.notice.contains("10593 / 10958"));
    s.server.tx.send(Reply::Transferring(id))?;
    s.event(Event::Tick)?;
    assert!(s.app.c.notice.contains("データを転送中"));
    assert!(!s.app.c.notice.contains("10958"));
    s.snapshot("transfer")?;
    s.reply(false)?;
    s.app.receive()?;
    assert!(s.app.busy && s.app.c.notice.contains("描画中"));
    assert!(s.app.c.notice.contains("Ctrl+C"));
    s.wait()?;
    assert!(s.app.progress.is_none());
    assert!(!s.app.c.notice.contains("描画中"));
    Ok(())
}

#[test]
fn shell_pipeline_shows_only_explicit_window_input() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    let before = s.last.as_ref().unwrap().bytes.clone();
    let line = r"!printf '%s\n' temperature wind humidity precipitation pressure vorticity cloud | tr a-z A-Z";

    // データ読取側から送られたキーを、手元の端末入力として実行しない。
    for key in [Paste(line.into()), Enter] {
        s.server.tx.send(Reply::Key(key))?;
    }
    s.event(Event::Tick)?;
    assert_eq!(s.app.shell_id, 0);

    s.app.client = crate::service::local(vec!["tests/data/temp_6h.nc".into()]);
    s.keys([Paste(line.into()), Enter])?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while s.app.shell_window.is_some() {
        ensure!(Instant::now() < deadline, "シェルの応答がありません");
        s.event(Event::Tick)?;
        std::thread::sleep(Duration::from_millis(1));
    }
    let size = s.app.screen.size;
    let prompt = s.app.screen.console.as_mut().unwrap().prompt(size);
    assert_eq!(prompt.line, line);
    assert_eq!(
        prompt.shell_output.as_deref(),
        Some("TEMPERATURE\nWIND\nHUMIDITY\nPRECIPITATION\nPRESSURE")
    );
    assert!(s.app.c.history.is_empty());
    assert!(s.last.as_ref().unwrap().bytes[..before.len()] == before[..]);
    s.snapshot("shell-window")?;
    let id = s.app.id;
    s.event(Event::Scroll([280., 755.], -1.))?;
    s.keys([Down])?;
    let scrolled = s.app.screen.console.as_mut().unwrap().prompt(size);
    assert_eq!(scrolled.page, Some((2, 7)));
    assert!(scrolled.shell_output.unwrap().ends_with("CLOUD"));
    s.snapshot("shell-scrolled")?;
    s.event(Event::PageScroll(-1))?;
    assert_eq!(s.app.screen.console.as_mut().unwrap().prompt(size), prompt);
    assert_eq!(s.app.id, id);
    s.keys([Esc])?;
    assert!(s.last.as_ref().unwrap().bytes[..] == before[..]);
    Ok(())
}

#[test]
fn newest_request_wins_and_disconnect_preserves_only_the_last_picture() -> Result<()> {
    let mut s = Session::new()?;
    s.terminal([
        Paste("lon 60 150".into()),
        Enter,
        Paste("lev 850".into()),
        Enter,
        Right,
    ])?;
    // 最初の面を最後に届け、表示を巻き戻さないことを確認。
    s.reply(true)?;
    s.wait()?;
    let v = &s.app.c.shown.as_ref().unwrap().view;
    assert_eq!((v.t, v.z), (1, 2));
    assert_eq!(v.region, [60., 150., -90., 90.]);
    s.snapshot("narrow")?;
    let saved = v.clone();
    s.keys([Right])?;
    s.app.recalling = Some(1);
    s.server.tx.send(Reply::End("EOF".into()))?;
    s.reply(false)?;
    s.event(Event::Tick)?;
    assert!(s.app.disconnected);
    assert_eq!(s.app.c.view, saved);
    s.keys([Up, Char('q')])?;
    assert!(s.app.closed);
    Ok(())
}

#[test]
fn drag_autorange_matches_region_and_keeps_fixed_levels() -> Result<()> {
    let levels = |s: &Session| -> Result<_> {
        let p = s.app.screen.picture.as_ref().unwrap();
        Ok(crate::render::scale(&p.frame, &p.info.fields, p.frame.view.var)?.levels)
    };
    let mut mouse = Session::new()?;
    let mut typed = Session::new()?;
    for s in [&mut mouse, &mut typed] {
        s.wait()?;
        s.command("time #2")?;
    }
    let mut previous = levels(&mouse)?;
    for (name, [w, e, s, n]) in [
        ("asia", [60., 150., -30., 30.]),
        ("tropics", [91., 134., -10., 10.]),
    ] {
        let g = &mouse.layout().geometry;
        let a = g.project([w, n]).unwrap();
        let b = g.project([e, s]).unwrap();
        mouse.event(Event::Drag(a, b))?;
        mouse.wait()?;
        typed.command(&format!("region {w} {e} {s} {n}"))?;
        mouse.snapshot(name)?;
        typed.snapshot(&format!("{name}-command"))?;
        let current = levels(&mouse)?;
        assert_eq!(current, levels(&typed)?);
        assert_ne!(current, previous);
        previous = current;
        let v = &mouse.app.c.view;
        assert_eq!(v.range_region, Some(v.region));
        assert_eq!(v.range_at, Some(v.t));
    }
    mouse.keys([Right])?;
    mouse.wait()?;
    assert_eq!(levels(&mouse)?, previous);

    // OFF は直前の領域の外へ移動しても固定。数値指定は ON より優先する。
    for auto in [false, true] {
        mouse.app.c.config.autorange = auto;
        mouse.command("world")?;
        if auto {
            mouse.command("range 200 320 20")?;
            previous = levels(&mouse)?;
        }
        let g = &mouse.layout().geometry;
        let a = g.project([100., 60.]).unwrap();
        let b = g.project([160., 30.]).unwrap();
        mouse.event(Event::Drag(a, b))?;
        mouse.wait()?;
        assert_eq!(levels(&mouse)?, previous);
    }
    Ok(())
}

#[test]
fn keyboard_and_mouse_keep_the_same_view_and_independent_drafts() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.snapshot("default")?;
    let g = &s.layout().geometry;
    let (a, b) = (
        g.project([60., 30.]).unwrap(),
        g.project([150., -30.]).unwrap(),
    );
    s.event(Event::Selecting(Some((a, b))))?;
    s.snapshot("selection")?;
    s.event(Event::Drag(a, b))?;
    s.wait()?;
    assert!(s.app.screen.selection.is_none());
    for (x, y) in s.app.c.view.region.into_iter().zip([60., 150., -30., 30.]) {
        assert!((x - y).abs() < 1e-8)
    }
    let before = s.app.id;
    s.keys([Char('l'), Char('e'), Tab, Tab])?;
    assert_eq!(s.app.id, before);
    assert_eq!(s.app.c.editors[1].line(), "lev ");
    assert!(s.app.screen.extra > 0);
    s.snapshot("completion")?;
    s.event(Event::Focus(false))?;
    assert_eq!(s.app.screen.extra, 0);
    s.terminal([Paste("time #2".into()), Enter])?;
    s.wait()?;
    s.event(Event::Focus(true))?;
    assert_eq!(s.app.c.editors[1].line(), "lev ");
    s.keys([Paste("850".into()), Enter])?;
    s.wait()?;
    assert_eq!(s.app.screen.extra, 0);
    assert_eq!(s.app.c.view.z, 2);
    s.terminal([Ctrl('p')])?;
    assert_eq!(s.app.c.editors[0].line(), "lev 850");
    s.terminal([Esc])?;
    s.event(Event::Preedit("変換".into()))?;
    s.keys([Paste("q".into()), Right])?;
    assert!(!s.app.closed && s.app.screen.preedit.is_empty());
    assert_eq!(s.app.c.editors[1].line(), "q");
    assert_eq!(s.app.c.view.t, 1);
    s.keys([Esc, Paste("lev 970".into()), Enter])?;
    assert!(s.app.c.editors[1].is_error());
    assert_eq!(s.app.c.view.z, 2);
    s.snapshot("edit-error")?;
    s.keys([Esc])?;
    s.event(Event::Click(center(s.layout().level)))?;
    s.snapshot("levels")?;
    s.click_row(1)?;
    s.wait()?;
    assert_eq!(s.app.c.view.z, 1);
    s.event(Event::Click(center(s.layout().time)))?;
    s.snapshot("times")?;
    let [x, y, w, h] = s.app.screen.timeline.unwrap();
    s.event(Event::Drag([x, y], [x + w - 1., y + h / 2.]))?;
    s.wait()?;
    assert_eq!(s.app.c.view.t, 1);
    s.keys([Enter])?;
    s.wait()?;
    assert_eq!(s.app.c.view.t, 7);
    let pt = center(s.layout().geometry.rect);
    s.event(Event::Click(pt))?;
    let ij = s.app.c.inspect.unwrap();
    s.keys([Right])?;
    assert_eq!(s.app.c.inspect.unwrap()[0], ij[0] + 1);
    s.snapshot("value")?;
    s.keys([Esc])?;
    s.event(Event::Click(center(s.layout().bar)))?;
    s.event(Event::Dark(true))?;
    s.wait_theme(true)?;
    s.keys([Down])?;
    s.snapshot("palette")?;
    s.keys([Esc])?;
    assert!(s.app.c.view.palette.is_none());
    s.event(Event::Dark(false))?;
    s.wait_theme(false)?;
    s.event(Event::Context(pt))?;
    assert_eq!(s.app.c.panels.last().unwrap().id, Menu::Root);
    s.snapshot("actions")?;
    s.keys([Esc, Ctrl('s')])?;
    s.click_row(0)?;
    s.snapshot("save")?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("test.png");
    s.keys([
        Paste(path.to_string_lossy().into()),
        Tab,
        Paste("90".into()),
    ])?;
    s.click_row(usize::MAX)?;
    s.wait()?;
    let data = std::fs::read(path)?;
    assert_eq!(&data[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&data[16..20], &720u32.to_be_bytes());
    Ok(())
}

#[test]
fn explicit_range_survives_a_change_of_quantity_until_the_region_moves() -> Result<()> {
    let mut s = Session::new()?;
    let c = &mut s.app.c;
    c.submit_line("range exact")?;
    for op in ["clim", "anomaly", "smooth", "anomaly"] {
        c.submit_line(op)?;
        assert!(c.view.exact_range, "{op}");
    }
    let before = c.view.clone();
    let mut next = before.clone();
    next.region = [120., 160., 20., 50.];
    c.normalize_range_link(&before, &mut next);
    assert!(!next.exact_range);
    assert_eq!(next.range_region, Some(next.region));
    Ok(())
}

#[test]
fn rescale_this_region_cancels_expensive_full_period_scans() -> Result<()> {
    let mut s = Session::new()?;
    let c = &mut s.app.c;
    c.view.exact_range = true;
    c.view.all_levels = true;
    c.view.t = 4;
    c.view.region = [120., 160., 20., 50.];
    c.submit_line("range region")?;
    assert!(!c.view.exact_range && !c.view.all_levels);
    assert_eq!(c.view.range_region, Some(c.view.region));
    c.submit_line("range auto")?;
    assert_eq!(c.view.range_region, Some(c.view.region));
    Ok(())
}

#[test]
fn startup_key_restores_the_first_confirmed_plot_without_consuming_commands() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    let first = s.app.c.view.clone();
    let initial = s.last.as_ref().unwrap().bytes.clone();
    s.command("period #2 #7")?;
    s.command("time #3")?;
    s.command("lev 850")?;
    s.command("region 120 150 25 55")?;
    s.command("cmap jet")?;
    s.command("grid on")?;
    let changed = s.app.c.view.clone();
    assert_eq!(changed.t, 2);
    assert_eq!(changed.z, 2);
    assert!(changed.grid.enabled);
    assert!(changed.palette.is_some());
    for line in ["clim", "center", "contour", "cmap", "save c.png"] {
        s.keys(line.chars().map(Char))?;
        assert!(s.app.startup_key.is_none());
        assert_eq!(s.app.c.editors[1].line(), line);
        s.keys([Esc])?;
    }
    s.keys([Paste("c".into())])?;
    assert!(s.app.startup_key.is_none());
    assert_eq!(s.app.c.editors[1].line(), "c");
    s.keys([Esc, Enter, Char('c')])?;
    assert!(s.app.startup_key.is_none());
    s.keys([Esc, Esc])?;
    assert!(s.app.c.panels.is_empty());
    assert_eq!(s.app.c.view, changed);
    s.keys([Char('c')])?;
    let due = &mut s.app.startup_key.as_mut().unwrap().1;
    *due = Instant::now();
    s.event(Event::Tick)?;
    s.wait()?;
    assert_eq!(s.app.c.view, first);
    assert_eq!(s.app.c.m().nt(), 8);
    assert!(s.last.as_ref().unwrap().bytes[..] == initial[..]);
    s.keys([Ctrl('b')])?;
    s.wait()?;
    assert_eq!(s.app.c.view, changed);
    s.terminal([Char('c'), Enter])?;
    s.wait()?;
    assert_eq!(s.app.c.view, first);
    assert!(s.app.startup_key.is_none());
    Ok(())
}
