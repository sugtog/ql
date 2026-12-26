use super::screen::visible_line;
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use unicode_width::UnicodeWidthStr;

#[test]
fn raw_keys_and_bracketed_paste() {
    use KeyModifiers as M;
    let key = |code, mods| translate(Event::Key(KeyEvent::new(code, mods)));
    for (code, mods, k) in [
        (KeyCode::Char('C'), M::SHIFT, Key::Char('C')),
        (KeyCode::Char('c'), M::CONTROL, Key::Ctrl('c')),
        (KeyCode::Char('p'), M::CONTROL, Key::Ctrl('p')),
        (KeyCode::Char('d'), M::CONTROL, Key::Ctrl('d')),
        (KeyCode::Char('e'), M::CONTROL, Key::Ctrl('e')),
        (KeyCode::Char('h'), M::CONTROL, Key::Ctrl('h')),
        (KeyCode::Char('j'), M::CONTROL, Key::Ctrl('j')),
        (KeyCode::Char('k'), M::CONTROL, Key::Ctrl('k')),
        (KeyCode::Char('l'), M::CONTROL, Key::Ctrl('l')),
        (KeyCode::Char('m'), M::CONTROL, Key::Enter),
        (KeyCode::Char('q'), M::CONTROL, Key::Ctrl('q')),
        (KeyCode::Char(' '), M::NONE, Key::Char(' ')),
        (KeyCode::Right, M::NONE, Key::Right),
        (KeyCode::BackTab, M::SHIFT, Key::BackTab),
        (KeyCode::Enter, M::NONE, Key::Enter),
    ] {
        assert_eq!(key(code, mods), Some(k))
    }
    assert_eq!(key(KeyCode::Char('q'), M::ALT), None);
    assert_eq!(
        translate(Event::Key(KeyEvent::new_with_kind(
            KeyCode::Enter,
            M::NONE,
            KeyEventKind::Release
        ))),
        None
    );
    assert_eq!(
        translate(Event::Paste("q\ns".into())),
        Some(Key::Paste("q\ns".into()))
    );
}

#[test]
fn caret_uses_cells_not_bytes() {
    let text = "lon 60 気温";
    assert_eq!(visible_line(text, text.len(), 20), (text.into(), 11));
    assert_eq!(visible_line(text, 8, 20), (text.into(), 7));
    for width in 1..10 {
        for cursor in 0..=text.len() + 1 {
            let (part, x) = visible_line(text, cursor, width);
            assert!(part.width() <= width, "{width} {part:?}");
            assert!(x < width);
        }
    }
    let (part, x) = visible_line("気温\x1b[31m\n", usize::MAX, 24);
    assert!(!part.contains(char::is_control));
    assert_eq!(x, part.width());
}

#[test]
fn only_the_controller_provides_shortcut_hints() {
    let mut screen = Screen::default();
    let mut buf = Vec::new();
    screen.draw(&mut buf, &Prompt::default(), (80, 24)).unwrap();
    let blank = String::from_utf8(buf).unwrap();
    assert!(blank.contains("vl> "));
    assert!(!blank.contains("Tab") && !blank.contains("\r\n"));
    let mut buf = Vec::new();
    let prompt = Prompt {
        note: "Tab complete".into(),
        ..Default::default()
    };
    screen.draw(&mut buf, &prompt, (80, 24)).unwrap();
    let hint = String::from_utf8(buf).unwrap();
    assert_eq!(hint.matches("Tab complete").count(), 1);
}

#[test]
fn prompt_scrolls_only_on_submission() {
    let mut p = Prompt {
        status: "気温\x1b]52;c;ABC\x07".into(),
        line: "lon 60".into(),
        cursor: 4,
        menu: (0..60).map(|i| format!("候補 {i}")).collect(),
        selected: 45,
        note: "入力例\r\n\x1b[2J".into(),
        ..Default::default()
    };
    let mut screen = Screen::default();
    let mut buf = Vec::new();
    screen.draw(&mut buf, &p, (40, 8)).unwrap();
    let out = String::from_utf8(buf).unwrap();
    assert!(out.contains("候補 45"));
    assert!(!out.contains("候補 0"));
    assert!(!out.contains("\x1b]52") && !out.contains("\x1b[2J"));
    assert!(out.matches("\r\n").count() < 8);
    let mut buf = Vec::new();
    screen.draw(&mut buf, &p, (40, 8)).unwrap();
    assert!(buf.is_empty());
    p.accepted = Some("lev 850".into());
    screen.draw(&mut buf, &p, (40, 8)).unwrap();
    let out = String::from_utf8(buf).unwrap();
    assert!(out.contains("lev 850\r\n"));
    let mut buf = Vec::new();
    screen.resize(&mut buf, (20, 5)).unwrap();
    let out = String::from_utf8(buf).unwrap();
    assert!(!out.contains("lev 850"));
    assert!(out.contains("候補 45"));
}

#[test]
fn short_terminal_reserves_a_row_for_the_footer() {
    let prompt = Prompt {
        status: "重ね描き".into(),
        menu: ["描き方", "主変数", "等値線", "水平風"]
            .into_iter()
            .map(String::from)
            .collect(),
        selected: 4,
        footer: Some("この条件で描画".into()),
        note: "絞り込み".into(),
        ..Default::default()
    };
    let mut screen = Screen::default();
    let mut buf = Vec::new();
    screen.draw(&mut buf, &prompt, (84, 5)).unwrap();
    let out = String::from_utf8(buf).unwrap();
    assert!(out.contains("> この条件で描画"));
}

#[test]
fn interrupted_arrow_does_not_prevent_terminal_restore() -> Result<()> {
    use std::{
        fs::File,
        os::fd::{AsRawFd, FromRawFd},
        process::{Command, Stdio},
        ptr::null_mut,
        time::Instant,
    };
    // 子プロセスだけを擬似端末につなぎ、cargo test 自身の標準入出力は変更しない。
    const CHILD: &str = "VILOKA_TEST_PARTIAL_KEY";
    if std::env::var_os(CHILD).is_some() {
        // stdout は端末ではない。状態行は stderr の桁数に合わせる。
        assert_eq!(output_size(), (123, 37));
        let _tty = Terminal::start(|_| {})?;
        thread::sleep(Duration::from_millis(200));
        return Ok(());
    }
    let (mut master, mut slave) = (-1, -1);
    let mut size = libc::winsize {
        ws_row: 37,
        ws_col: 123,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: 2個の出力用記述子を渡し、成功後にそれぞれの所有権を File に移す。
    let (mut master, slave) = unsafe {
        if libc::openpty(&mut master, &mut slave, null_mut(), null_mut(), &mut size) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        (File::from_raw_fd(master), File::from_raw_fd(slave))
    };
    let flags = || {
        // SAFETY: slave は試験中開いたまま。成功時のみ termios を参照する。
        unsafe {
            let mut term = std::mem::MaybeUninit::uninit();
            assert_eq!(libc::tcgetattr(slave.as_raw_fd(), term.as_mut_ptr()), 0);
            let t = term.assume_init();
            (t.c_iflag, t.c_oflag, t.c_lflag, t.c_cflag, t.c_cc)
        }
    };
    let before = flags();
    let mut child = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "tty::tests::interrupted_arrow_does_not_prevent_terminal_restore",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .stdin(slave.try_clone()?)
        .stderr(slave.try_clone()?)
        .stdout(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    let mut sent = false;
    loop {
        if let Some(status) = child.try_wait()? {
            assert!(status.success() && sent);
            break;
        }
        if !sent && flags() != before {
            master.write_all(b"\x1b[")?;
            sent = true;
        }
        if start.elapsed() > Duration::from_secs(3) {
            child.kill()?;
            child.wait()?;
            panic!("矢印の途中で読み取りが止まり、端末を復元できません");
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(flags(), before);
    Ok(())
}
