use super::*;
use crate::time::Stamp;
use Key::*;

fn fixture() -> Meta {
    Meta {
        levels: vec![1000., 925., 850.],
        z_unit: "hPa".into(),
        times: (0..8)
            .map(|i| Stamp {
                year: 2025,
                month: 1,
                day: i / 4 + 1,
                hour: (i % 4) * 6,
                ..Default::default()
            })
            .collect::<Vec<_>>()
            .into(),
        ..Meta::default()
    }
}

fn edit(editor: &mut Editor, keys: impl IntoIterator<Item = Key>) {
    let history = History::default();
    let meta = fixture();
    for k in keys {
        assert_eq!(editor.key(k, &history, &meta, 1), Action::None)
    }
}

#[test]
fn shortcuts_only_when_not_editing() {
    let mut e = Editor::default();
    let meta = fixture();
    let h = History::default();
    for k in [
        Left,
        Right,
        Up,
        Down,
        Char(' '),
        Char('q'),
        Char('+'),
        Esc,
        Ctrl('d'),
    ]
    .into_iter()
    .chain("bftsacgoyxrueq".chars().map(Ctrl))
    {
        assert_eq!(e.key(k.clone(), &h, &meta, 1), Action::Shortcut(k));
    }
    for c in ('!'..='~').filter(|c| !matches!(*c, 'q' | '+')) {
        edit(&mut e, [Char(c)]);
        assert_eq!(e.line(), c.to_string());
        e.clear();
    }
    assert_eq!(e.key(Enter, &h, &meta, 1), Action::Menu);
    edit(
        &mut e,
        [
            Paste("q".into()),
            Char(' '),
            Char('a'),
            Char('C'),
            Char('s'),
            Char('c'),
            Char('q'),
            Left,
        ],
    );
    assert_eq!(e.line(), "q aCscq");
    let caret = e.cursor();
    edit(&mut e, [Paste("time #3\nq".into())]);
    assert_eq!((e.line(), e.cursor()), ("q aCscq", caret));
    assert!(e.is_error());
    edit(&mut e, [Esc]);
    assert!(!e.is_error());
    edit(
        &mut e,
        [Paste("気温".into()), Left, Char('図'), Right, Backspace],
    );
    assert_eq!((e.line(), e.cursor()), ("気図", 6));
    edit(
        &mut e,
        [
            Home,
            Delete,
            End,
            Ctrl('h'),
            Ctrl('j'),
            Ctrl('a'),
            Ctrl('k'),
            Ctrl('l'),
        ],
    );
    assert_eq!(e.line(), "図");
    e.set_line("気温図");
    edit(&mut e, [Home, Ctrl('e')]);
    assert_eq!(e.cursor(), "気温図".len());
    e.set_line("気温図");
    edit(&mut e, [Home, Ctrl('q')]);
    assert_eq!(e.line(), "");
    e.set_line("気温図");
    edit(&mut e, [Backspace]);
    assert_eq!(e.line(), "気温");
    edit(&mut e, [End, Ctrl('u')]);
    assert_eq!(e.line(), "");
}

#[test]
fn quick_commands_complete_as_typed() {
    let mut meta = fixture();
    meta.units = "K".into();
    meta.lon = vec![60., 70., 80.];
    meta.lat = vec![-10., 0., 10.];
    let h = History::default();
    for (start, expected) in [
        ("t", "time "),
        ("ple", "plev "),
        ("plev to", "plev top"),
        ("lev bo", "lev bottom"),
        ("time late", "time latest"),
        ("time ea", "time earliest"),
        ("time #2:late", "time #2:latest"),
        ("time 2025-01-02 12:", "time 2025-01-02 12:00Z"),
        ("time 2025-01-02 12:0", "time 2025-01-02 12:00Z"),
        ("time #1 2025-01-02 12:0", "time #1 2025-01-02 12:00Z"),
        ("time all", "time all"),
        ("period late", "period latest"),
        ("time :#8", "time :#8"),
        ("time #2~#-", "time #2~#-"),
        (
            "time 2025-01-01:2025-01-02 12",
            "time 2025-01-01:2025-01-02 12:00Z",
        ),
        (
            "time 2025-01-01 2025-01-02 12",
            "time 2025-01-01 2025-01-02 12:00Z",
        ),
        ("lon west", "lon westernmost"),
        ("lon ea", "lon easternmost"),
        ("lon al", "lon all"),
        ("lat north", "lat northernmost"),
        ("lat sou~nor", "lat sou~northernmost"),
        ("axes lon time sou", "axes lon time southernmost"),
        ("integral lev bottom:to", "integral lev bottom:top"),
        ("ts", "ts "),
        ("ts 6", "ts 60"),
        ("ts 60 -", "ts 60 -10"),
        ("ts 60..8", "ts 60..80"),
        ("ts 60 -10 8", "ts 60 -10 850"),
        ("ts p", "ts point"),
        ("ts a", "ts area"),
        ("ts h", "ts here"),
        ("ts c", "ts coords"),
        ("the", "theme "),
        ("theme d", "theme dark"),
        ("language e", "language en"),
        ("index 0", "index 0"),
        ("proj moll", "proj mollweide"),
        ("codec g", "codec gif"),
        ("style p", "style pcolormesh"),
        ("save pn", "save png"),
        ("range r", "range region"),
        ("cmap au", "cmap auto"),
        ("axes m", "axes map"),
        ("axes lo", "axes lon "),
        ("axes lon t", "axes lon time "),
        ("axes lon time -10..1", "axes lon time -10..10"),
        ("axes lon time 0 8", "axes lon time 0 850"),
        ("region 60 70 -", "region 60 70 -10"),
        ("period a", "period all"),
        ("period #1 2025-01-02-12", "period #1 2025-01-02-1200Z"),
        ("playback #1 2025-01-02-06", "playback #1 2025-01-02-0600Z"),
        ("he", "help"),
        ("fil", "filter "),
        ("filter t", "filter time "),
        ("filter time l", "filter time lanczos "),
        ("filter time lanczos b", "filter time lanczos bandpass "),
        (
            "filter time lanczos lowpass 1",
            "filter time lanczos lowpass 10d ",
        ),
        ("filter off t", "filter off time "),
        ("mat", "math "),
        ("math re", "math reset"),
        ("unit c", "unit °C"),
        ("unit n", "unit native"),
        ("vector sp", "vector spacing "),
        ("vector color blu", "vector color blue"),
        ("vector 28 1.5 wh", "vector 28 1.5 white"),
        ("con", "contour "),
        ("conv", "convergence "),
        ("integ", "integral "),
        ("integral le", "integral lev "),
        ("mean lev 925..8", "mean lev 925..850"),
        ("contour l", "contour labels "),
        ("contour labels of", "contour labels off"),
        ("contour color blu", "contour color blue"),
        ("contour 0.7 blu", "contour 0.7 blue"),
        ("contour 0.7 blue of", "contour 0.7 blue off"),
        ("bac", "back"),
        ("fo", "forward"),
        ("bat", "batch "),
        ("batch t", "batch time "),
        ("batch time #1 #8 le", "batch time #1 #8 lev "),
        ("batch time #1 #8 lev 925 8", "batch time #1 #8 lev 925 850"),
        ("batch time #1..#8 pd", "batch time #1..#8 pdf "),
        ("batch time #1:#8 pd", "batch time #1:#8 pdf "),
        ("batch time late", "batch time latest"),
        ("batch time 2025-01-01-06", "batch time 2025-01-01-0600Z"),
    ] {
        let mut editor = Editor::default();
        for k in start.chars().map(Char).chain([Tab]) {
            assert_eq!(editor.key(k, &h, &meta, 1), Action::None);
        }
        assert_eq!(editor.line(), expected, "{start}");
        assert_eq!(
            editor.key(Enter, &h, &meta, 1),
            Action::Submit(expected.trim().into())
        );
    }
}

#[test]
fn menu_completion_and_shortcuts_share_the_command_list() {
    let mut editor = Editor::default();
    let commands = crate::app::shortcuts::menu_commands();
    assert!(!commands.iter().any(|cmd| cmd == "m"));
    for cmd in commands {
        editor.set_line(&cmd);
        edit(&mut editor, [Tab]);
        assert_eq!(editor.line().trim(), cmd);
        assert!(editor.feedback().is_empty(), "{cmd}");
    }
}

#[test]
fn normalize_command_but_keep_path_and_colors_intact() {
    let mut e = Editor::default();
    edit(&mut e, "ｌｅｖ　＃２".chars().map(Char));
    assert_eq!(e.line(), "lev #2");
    e.clear();
    edit(
        &mut e,
        [
            Paste("ｂａｔｃｈ　ｔｉｍｅ　＃１．．＃８　ｌｅｖ　＃３　＃２　ＰＮＧ　Ａ　#2 ".into()),
            Char('３'),
        ],
    );
    assert_eq!(e.line(), "batch time #1..#8 lev #3 #2 PNG Ａ　#2 ３");
    let mut history = History::default();
    history.push(e.line(), 1).unwrap();
    assert_eq!(
        history.get(0, 0).as_deref(),
        Some("batch time #0..#7 lev #2 #1 PNG Ａ　#2 ３")
    );
    history.push("vector color #123", 1).unwrap();
    assert_eq!(history.get(0, 0).as_deref(), Some("vector color #123"));
    history.push("ts #2..#4 #3", 1).unwrap();
    assert_eq!(history.get(0, 0).as_deref(), Some("ts #1..#3 #2"));
    e.set_line("batch time #1..#");
    edit(&mut e, [Tab, BackTab]);
    assert_eq!(e.line(), "batch time #1..#8");
    e.renumber(1, 0);
    e.key(Tab, &history, &fixture(), 0);
    assert_eq!(e.line(), "batch time #0..#0");
}

#[test]
fn only_coordinate_indices_change_when_recalling_or_editing() {
    let mut history = History::default();
    for (line, expected) in [
        ("period #1 #10", "period #0 #9"),
        ("playback #1 #10 2 fps", "playback #0 #9 2 fps"),
        ("axes lon time #1..#10 850", "axes lon time #0..#9 850"),
        ("zoom #1..#10 850..700", "zoom #0..#9 850..700"),
        ("inspect #1 #2", "inspect #0 #1"),
        ("region #1 #2 #3 #4", "region #0 #1 #2 #3"),
        ("coords #1..#10 #2", "coords #0..#9 #1"),
        (
            "time #100:; lon :#500 | plev #1~#-1",
            "time #99:; lon :#499 | plev #0~#-1",
        ),
        ("time 2025-01-01T12:00Z:#8", "time 2025-01-01T12:00Z:#7"),
        (
            "time #-2:#-1; !printf '#2:#3'",
            "time #-2:#-1; !printf '#2:#3'",
        ),
    ] {
        history.push(line, 1).unwrap();
        assert_eq!(history.get(0, 0).unwrap(), expected);
    }
    let mut e = Editor::default();
    for prefix in ["save", "save png", "png", "pdf", "h264", "h265", "gif"] {
        e.clear();
        edit(&mut e, [Paste(format!("{prefix} Ａ　＃３ #2..#4 #1 "))]);
        assert!(e.in_path());
        edit(&mut e, [Char('Ｂ'), Char('　'), Char('２')]);
        let expected = format!("{prefix} Ａ　＃３ #2..#4 #1 Ｂ　２");
        assert_eq!(e.line(), expected);
        history.push(e.line(), 1).unwrap();
        e.renumber(1, 0);
        assert_eq!(e.line(), expected);
        assert_eq!(history.get(0, 0).unwrap(), expected);
    }
}

#[test]
fn server_and_window_share_only_accepted_history() {
    let mut tty = Editor::default();
    let mut fig = Editor::default();
    let mut h = History::default();
    let m = fixture();
    for (e, line) in [(&mut tty, "lon 60 150"), (&mut fig, "lev 850")] {
        e.set_line(line);
        assert_eq!(e.key(Enter, &h, &m, 1), Action::Submit(line.into()));
        assert_eq!(e.line(), line);
        h.push(line, 1).unwrap();
        e.clear();
    }
    tty.set_line("time #5");
    fig.set_line("lev 851");
    fig.set_error("選べない層");
    assert!(fig.is_error());
    assert_eq!(fig.line(), "lev 851");
    edit(&mut tty, [Left]);
    for (k, want) in [
        (Ctrl('p'), "lev 850"),
        (Up, "lon 60 150"),
        (Down, "lev 850"),
        (Ctrl('n'), "time #5"),
    ] {
        assert_eq!(tty.key(k, &h, &m, 1), Action::None);
        assert_eq!(tty.line(), want);
    }
    assert_eq!(tty.cursor(), 6);
    assert_eq!(fig.line(), "lev 851");
    assert_eq!(h.len(), 2);
}

#[test]
fn completion_cycle_and_cancel() {
    let mut e = Editor::default();
    edit(&mut e, [Char('l'), Tab]);
    for cmd in ["lat", "lev", "lon"] {
        assert!(e.feedback().contains(cmd))
    }
    edit(&mut e, [BackTab]);
    assert_eq!(e.line(), "language ");
    edit(&mut e, [Tab]);
    assert_eq!(e.line(), "lat ");
    edit(&mut e, [Tab, Tab]);
    assert_eq!(e.line(), "lon ");
    edit(&mut e, [Esc, Char('e'), Tab]);
    assert_eq!(e.line(), "lev ");
    edit(&mut e, [Tab]);
    for unit in ["hPa", "850", "925", "1000"] {
        assert!(e.feedback().contains(unit))
    }
    edit(&mut e, [Tab, Down]);
    assert_eq!(e.line(), "lev 925");
    edit(&mut e, [Up, Esc, Char('8'), Tab]);
    assert_eq!(e.line(), "lev 850");
    assert!(e.feedback().is_empty());
    e.set_line("lo 60 150");
    edit(&mut e, [Home, Right, Right, Tab]);
    assert_eq!(e.line(), "lon 60 150");
    assert_eq!(e.cursor(), 4);
    e.set_line("time 2025-01-02 12");
    edit(&mut e, [Tab]);
    assert_eq!(e.line(), "time 2025-01-02 12:00Z");
}

#[test]
fn base_change_applies_to_choices_drafts_and_history() {
    let mut e = Editor::default();
    let mut h = History::default();
    h.push("time #5", 1).unwrap();
    h.push("time #4", 0).unwrap();
    assert_eq!(h.len(), 1);
    assert_eq!(h.get(0, 1).as_deref(), Some("time #5"));
    assert_eq!(h.get(0, 0).as_deref(), Some("time #4"));
    e.set_line("lev #3");
    e.key(Ctrl('p'), &h, &fixture(), 1);
    e.renumber(1, 0);
    assert_eq!(e.line(), "time #4");
    e.key(Ctrl('n'), &h, &fixture(), 0);
    assert_eq!(e.line(), "lev #2");
    e.set_line("lev #");
    edit(&mut e, [Tab, Tab]);
    assert_eq!(e.line(), "lev #1");
    e.renumber(1, 0);
    assert_eq!(e.line(), "lev #0");
    assert!(e.feedback().contains("#0"));
    assert!(!e.feedback().contains("#3"));
    e.key(BackTab, &h, &fixture(), 0);
    assert_eq!(e.line(), "lev #2");
    e.key(Esc, &h, &fixture(), 0);
    assert_eq!(e.line(), "lev #");
    e.set_line("lev 850");
    e.renumber(0, 1);
    assert_eq!(e.line(), "lev 850");
}

#[test]
fn preserve_history_on_reopen_and_parallel_sessions() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("viloka/history.json");
    let mut a = History::load(&path).unwrap();
    let mut b = History::load(&path).unwrap();
    a.push("time #5", 1).unwrap();
    b.push("lev #2", 0).unwrap();
    a.push("world", 0).unwrap();
    let disk = History::load(&path).unwrap();
    assert_eq!(disk.len(), 3);
    assert_eq!(disk.get(1, 1).as_deref(), Some("lev #3"));
    assert_eq!(disk.get(2, 0).as_deref(), Some("time #4"));
    assert_eq!(
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mut h = History::default();
    for i in 0..510 {
        h.push(&format!("time #{i}"), 0).unwrap();
    }
    assert_eq!(h.len(), 500);
    assert_eq!(h.get(499, 1).as_deref(), Some("time #11"));
    assert_eq!(h.get(500, 1), None);
}

#[test]
fn numbered_extent_and_time_choices() {
    let mut h = History::default();
    h.push("lon #2 #10", 1).unwrap();
    h.push("lat -10 #9", 0).unwrap();
    assert_eq!(h.get(1, 0).as_deref(), Some("lon #1 #9"));
    assert_eq!(h.get(0, 1).as_deref(), Some("lat -10 #10"));
    let mut e = Editor::default();
    let mut m = fixture();
    m.lon = vec![355., 360., 365.];
    e.set_line("lon #2 #");
    for k in [Tab, BackTab] {
        e.key(k, &h, &m, 1);
    }
    assert_eq!(e.line(), "lon #2 #3");
    e.renumber(1, 0);
    e.key(Up, &h, &m, 0);
    assert_eq!(e.line(), "lon #1 #1");
    e.key(Esc, &h, &m, 0);
    assert_eq!(e.line(), "lon #1 #");
    e.set_line("lon 355 5");
    e.key(Tab, &h, &m, 0);
    assert_eq!(e.line(), "lon 355 5");
    assert!(e.feedback().is_empty());
    std::sync::Arc::make_mut(&mut m.times).resize(221, Stamp::default());
    e.set_line("time #2");
    for (k, value) in [(Tab, 2), (Tab, 2), (Tab, 20), (BackTab, 2), (BackTab, 221)] {
        e.key(k, &h, &m, 1);
        assert_eq!(e.line(), format!("time #{value}"));
    }
    e.set_line("time ##2");
    e.key(Tab, &h, &m, 1);
    assert_eq!(e.line(), "time ##2");
}

#[test]
fn second_resolution_completion_does_not_skip_the_minute() {
    let mut e = Editor::default();
    let mut m = fixture();
    let mut second = m.times[0];
    second.second = 10;
    m.times = vec![m.times[0], second].into();
    e.set_line("time 2025-01-01 00:00:1");
    e.key(Tab, &History::default(), &m, 1);
    assert_eq!(e.line(), "time 2025-01-01 00:00:10Z");
}

#[test]
fn relative_indices_complete_without_renumbering() {
    let mut e = Editor::default();
    e.set_line("time #3:#-");
    edit(&mut e, [Tab, Tab]);
    assert_eq!(e.line(), "time #3:#-1");
    e.renumber(1, 0);
    e.key(BackTab, &History::default(), &fixture(), 0);
    assert_eq!(e.line(), "time #2:#-8");
    e.key(Esc, &History::default(), &fixture(), 0);
    assert_eq!(e.line(), "time #2:#-");
    e.set_line("time ea:#-2");
    edit(&mut e, [Left, Left, Left, Left, Tab]);
    assert_eq!(e.line(), "time earliest:#-2");
}

#[test]
fn another_window_inserts_a_line_while_browsing_history() {
    let mut h = History::default();
    for i in 1..=500 {
        h.push(&format!("time #{i}"), 1).unwrap();
    }
    let m = fixture();
    let mut e = Editor::default();
    e.set_line("lat -10");
    e.key(Ctrl('p'), &h, &m, 1);
    assert_eq!(e.line(), "time #500");
    h.push("lev 850", 1).unwrap();
    e.key(Up, &h, &m, 1);
    assert_eq!(e.line(), "time #499");
    e.key(Backspace, &h, &m, 1);
    for expected in ["time #500", "lev 850", "lat -10"] {
        e.key(Ctrl('n'), &h, &m, 1);
        assert_eq!(e.line(), expected);
    }
}

#[test]
fn remote_history_fetches_only_past_the_oldest_cached_line() {
    let m = fixture();
    let mut h = History::remote();
    let mut tty = Editor::default();
    let mut fig = Editor::default();
    assert!(!tty.needs_older(&Up, &h));
    assert!(tty.needs_older(&Ctrl('p'), &h));
    tty.set_line("lev #3");
    assert!(tty.needs_older(&Up, &h));
    h.prepend("time #4".into(), 1);
    assert!(!tty.needs_older(&Up, &h));
    tty.key(Up, &h, &m, 1);
    assert_eq!(tty.line(), "time #4");
    assert!(tty.needs_older(&Up, &h));
    assert!(!fig.needs_older(&Ctrl('p'), &h));
    fig.key(Ctrl('p'), &h, &m, 1);

    h.prepend("time #1".into(), 0);
    tty.key(Up, &h, &m, 1);
    assert_eq!(tty.line(), "time #2");
    assert!(!fig.needs_older(&Up, &h));
    fig.key(Up, &h, &m, 0);
    assert_eq!(fig.line(), "time #1");
    h.push("lon 60 150", 1).unwrap();
    assert!(fig.needs_older(&Ctrl('p'), &h));
    h.finish_remote();
    assert!(!fig.needs_older(&Ctrl('p'), &h));
    for expected in ["time #4", "lon 60 150", "lev #3"] {
        tty.key(Down, &h, &m, 1);
        assert_eq!(tty.line(), expected);
    }
}

#[test]
fn completion_and_history_limit_suppress_remote_requests() {
    let m = fixture();
    let mut h = History::remote();
    let mut e = Editor::default();
    e.set_line("l");
    e.key(Tab, &h, &m, 1);
    for k in [Up, Ctrl('p'), Down, Ctrl('n')] {
        assert!(!e.needs_older(&k, &h));
        e.key(k, &h, &m, 1);
        assert!(e.feedback().contains("lon"));
    }
    e.key(Esc, &h, &m, 1);
    for i in (1..=500).rev() {
        assert!(e.needs_older(&Up, &h));
        h.prepend(format!("time #{i}"), 1);
        e.key(Up, &h, &m, 1);
    }
    assert_eq!(e.line(), "time #1");
    assert!(!e.needs_older(&Up, &h));
    h.prepend("world".into(), 1);
    assert_eq!(h.len(), 500);
    assert_eq!(h.get(499, 1).as_deref(), Some("time #1"));
}

#[test]
fn chained_completion_and_history_stay_inside_one_command() {
    let mut editor = Editor::default();
    edit(&mut editor, [Paste("lon 120 150; la".into()), Tab]);
    assert_eq!(editor.line(), "lon 120 150; lat ");
    editor.set_line("time #1|lev #10 ; save 'a;b #1.png'");
    editor.renumber(1, 0);
    assert_eq!(editor.line(), "time #0|lev #9 ; save 'a;b #1.png'");
    assert_eq!(editor.cursor(), editor.line().len());
    editor.set_line("vars te");
    editor.key_with_fields(
        Tab,
        &History::default(),
        &fixture(),
        1,
        &["temp;!echo|cat".into()],
    );
    assert_eq!(editor.line(), r"vars temp\;!echo\|cat");
    assert_eq!(command_parts(editor.line()).count(), 1);
}
