//! 入力から各コマの提示完了までを確認する。時刻は開いた期間内の添字。
use super::*;
use crate::view::{Mode, Pick};

#[test]
fn land_default_repaints_the_loaded_and_pending_maps() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.command("land on")?;
    let inland = |s: &Session| {
        let pic = s.app.screen.picture.as_ref().unwrap();
        let [x, y] = pic.layout.geometry.project([20., 20.]).unwrap();
        let i = (y as usize * pic.size.width as usize + x as usize) * 4;
        u32::from_ne_bytes(pic.image[i..i + 4].try_into().unwrap()) & 0xffffff
    };
    assert_eq!(inland(&s), 0x333333);
    s.keys([Right])?;
    let id = s.app.id;
    // 次の時刻の読み込みを保留したまま、設定画面で既定色を変更する。
    s.app.c.open(Menu::LandColor);
    s.keys([Ctrl('u'), Paste("#123456".into()), Enter])?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while inland(&s) != 0x123456 {
        ensure!(Instant::now() < deadline, "陸地色が反映されません");
        s.event(Event::Tick)?;
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(s.app.busy && s.app.id == id);
    s.wait()?;
    assert_eq!(s.app.c.view.t, 1);
    assert_eq!(inland(&s), 0x123456);
    s.keys([Ctrl('b')])?;
    s.wait()?;
    assert_eq!(s.app.c.view.t, 0);
    assert_eq!(inland(&s), 0x123456);
    Ok(())
}

#[test]
fn save_choices_are_distinct_from_startup_defaults() -> Result<()> {
    use crate::config::ThemeMode;

    let mut s = Session::new()?;
    s.wait()?;
    let c = &s.app.c;
    assert!(
        c.menu(Menu::SaveDestination)
            .contains(&Operation::DefaultDestination(true))
    );
    assert!(!c.menu(Menu::Save).contains(&Operation::Destination));
    Arc::make_mut(&mut s.app.c.info).remote = true;
    s.command("save destination")?;
    assert!(s.app.c.remote_save);
    s.keys([Esc])?;
    assert!(!s.app.c.remote_save, "キャンセルした保存先を使わない");

    s.command("save destination")?;
    s.app.saved("host:/tmp/test.png".into());
    s.event(Event::Tick)?;
    assert!(s.app.c.remote_save, "保存が成功した側を保持する");
    s.command("save destination")?;
    assert!(!s.app.c.remote_save);
    s.keys([Esc])?;
    assert!(s.app.c.remote_save, "中止したときは直前の保存先に戻す");

    s.command("save theme dark")?;
    s.keys([Esc])?;
    assert_eq!(s.app.c.save_theme, ThemeMode::Dark);
    assert_eq!(s.app.c.config.save_theme, ThemeMode::Light);
    assert_eq!(s.app.c.config.save_remote, None);
    Ok(())
}

#[test]
fn ssh_prefetch_grows_only_after_starting_to_step() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.server.rx.try_iter().for_each(drop);
    let var = s.app.c.view.var;
    let info = Arc::make_mut(&mut s.app.c.info);
    info.remote = true;
    info.fields[var].lon.resize(720, 0.);
    info.fields[var].lat.resize(361, 0.);
    s.app.cache = Cache::default();
    s.app.prefetch(Axis::Time)?;
    // SSH 上のファイルだけは、連打開始時に間に合う初期3コマを準備する。
    assert_eq!(
        s.app.incoming.iter().map(|(_, v)| v.t).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    s.app.last_step = Some(Instant::now());
    s.app.prefetch(Axis::Time)?;
    assert_eq!(
        s.app.incoming.iter().map(|(_, v)| v.t).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5, 6, 7]
    );
    // クラウドの場合、SSH の往復を隠す追加3コマはサーバーのキャッシュに限る。
    s.server.rx.try_iter().for_each(drop);
    s.app.incoming.clear();
    s.app.last_step = None;
    Arc::make_mut(&mut s.app.c.info).sources[var] = crate::cloud::source().into();
    s.app.prefetch(Axis::Time)?;
    assert_eq!(
        s.app.incoming.iter().map(|(_, v)| v.t).collect::<Vec<_>>(),
        [1, 2, 3, 4]
    );
    let requests: Vec<_> = s.server.rx.try_iter().collect();
    assert!(matches!(
        &requests[..],
        [
            Request::Plot(..),
            Request::Cached(..),
            Request::Cached(..),
            Request::Cached(..)
        ]
    ));
    // 未取得の返答を受けた後、連続入力で同じ時刻を再照会しない。
    for r in requests {
        if let Request::Cached(id, v, _) = r {
            s.server.tx.send(Reply::NotCached(id, Box::new(v)))?;
        }
    }
    s.event(Event::Tick)?;
    s.app.last_step = Some(Instant::now());
    s.app.prefetch(Axis::Time)?;
    assert!(s.server.rx.try_iter().next().is_none());
    assert_eq!(s.app.incoming.len(), 1);
    // 既に選んだ時刻の明示的な準備は続けられる。
    s.app.begin_buffer(4)?;
    assert_eq!(
        s.server
            .rx
            .try_iter()
            .filter(|r| matches!(r, Request::Plot(..)))
            .count(),
        3
    );
    Ok(())
}

#[test]
fn cloud_starts_the_next_body_after_presenting_the_first_frame() -> Result<()> {
    let mut s = Session::new()?;
    let var = s.app.c.view.var;
    Arc::make_mut(&mut s.app.c.info).sources[var] = crate::cloud::source().into();
    s.reply(false)?;
    let until = Instant::now() + Duration::from_secs(3);
    while !s.app.await_present {
        ensure!(Instant::now() < until);
        s.app.event(Event::Tick)?;
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(s.app.incoming.is_empty());
    s.app.event(Event::Presented)?;
    assert_eq!(
        s.app.incoming.iter().map(|(_, v)| v.t).collect::<Vec<_>>(),
        [1]
    );
    Ok(())
}

#[test]
fn idle_cloud_analysis_does_not_fetch_the_next_time() -> Result<()> {
    use crate::analysis::Analysis;
    use crate::resample::{Interval, Method, Resample};

    let mut s = Session::new()?;
    s.wait()?;
    s.server.rx.try_iter().for_each(drop);
    let var = s.app.c.view.var;
    Arc::make_mut(&mut s.app.c.info).sources[var] = crate::cloud::source().into();

    s.app.c.view.analysis = Analysis::Gradient(Axis::Time);
    s.app.prefetch(Axis::Time)?;
    assert!(s.server.rx.is_empty());
    s.app.c.view.analysis = Analysis::None;
    s.app.last_step = Some(Instant::now());
    s.app.c.view.resample = Some(Resample {
        interval: Interval::Seconds(43_200),
        method: Method::Mean,
    });
    s.app.prefetch(Axis::Time)?;
    assert!(s.server.rx.is_empty());
    s.app.playing = Some(Instant::now());
    s.app.prefetch(Axis::Time)?;
    assert!(matches!(s.server.rx.try_recv()?, Request::Warm(..)));
    Ok(())
}

#[test]
fn first_cloud_plot_overlaps_only_with_cache_reads() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.server.rx.try_iter().for_each(drop);
    let shown = s.app.screen.picture.take();
    s.app.visible_at = None;
    s.app.cache = Cache::default();
    let var = s.app.c.view.var;
    let info = Arc::make_mut(&mut s.app.c.info);
    info.sources[var] = crate::cloud::source().into();
    info.fields[var].lon.resize(1440, 0.);
    info.fields[var].lat.resize(721, 0.);
    s.app.prefetch(Axis::Time)?;
    let Request::Cached(id, v, _) = s.server.rx.try_recv()? else {
        anyhow::bail!("初期描画中に許されるのは手元のキャッシュ参照だけ")
    };
    assert_eq!(v.t, 1);
    assert!(s.server.rx.is_empty());
    // 応答が画面提示と前後しても通常の先読みを重複させない。
    s.app.screen.picture = shown;
    s.app.visible_at = Some(Instant::now());
    s.app.prefetch(Axis::Time)?;
    assert!(s.server.rx.is_empty());
    s.server.tx.send(Reply::NotCached(id, Box::new(v)))?;
    s.app.receive()?;
    assert!(matches!(
        s.server.rx.try_recv()?,
        Request::Plot(_, _, _, true)
    ));
    assert!(s.server.rx.is_empty());
    Ok(())
}

#[test]
fn cloud_reversal_only_fetches_the_steps_before_the_turn() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.server.rx.try_iter().for_each(drop);
    let var = s.app.c.view.var;
    Arc::make_mut(&mut s.app.c.info).sources[var] = crate::cloud::source().into();
    s.app.prefetch(Axis::Time)?;
    s.terminal([Right])?;
    s.terminal([Right])?;
    s.terminal([Left, Left])?;
    let pending = s
        .server
        .rx
        .try_iter()
        .filter_map(|req| match req {
            Request::Warm(id, v) => Some((id, v)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(pending.iter().map(|(_, v)| v.t).collect::<Vec<_>>(), [1, 2]);
    for (id, v) in pending {
        let f = Arc::new(s.engine.frame(&v, &mut |_, _| Ok(()))?);
        s.server.tx.send(Reply::Frame(id, f, true))?;
    }
    s.wait()?;
    assert_eq!(s.app.c.view.t, 0);
    assert!(s.app.incoming.is_empty());
    Ok(())
}

#[test]
fn online_step_keeps_the_running_range_request() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.server.rx.try_iter().for_each(drop);
    let var = s.app.c.view.var;
    Arc::make_mut(&mut s.app.c.info).sources[var] = "https://storage.googleapis.com/test".into();
    let id = s.app.id;
    s.app.prefetch(Axis::Time)?;
    s.terminal([Right])?;
    assert_eq!(s.app.id, id);
    assert_eq!(s.app.waiting_for.as_ref(), Some(&s.app.c.view));
    assert_eq!(
        s.server
            .rx
            .try_iter()
            .filter(|r| matches!(r, Request::Warm(..)))
            .count(),
        1
    );
    let v = s.app.c.view.clone();
    s.server.tx.send(Reply::WarmFailed(id, Box::new(v)))?;
    s.wait()?;
    assert_eq!(s.app.c.shown.as_ref().unwrap().view.t, 1);
    assert!(s.app.id > id);
    Ok(())
}

#[test]
fn ssh_uses_each_incoming_plane_once_and_retries_failed_prefetch() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.server.rx.try_iter().for_each(drop);
    Arc::make_mut(&mut s.app.c.info).remote = true;
    s.app.prefetch(Axis::Time)?;
    s.terminal([Right, Right])?;
    let mut requests = Vec::new();
    for req in s.server.rx.try_iter() {
        match req {
            Request::Warm(id, v) => requests.push((id, v)),
            Request::Fetch(..) => panic!("転送中の時刻を再要求した"),
            _ => {}
        }
    }
    let [(id, first), (_, second)] = requests.as_slice() else {
        panic!("連打中の2時刻を用意できなかった");
    };
    assert_eq!((first.t, second.t), (1, 2));
    let frame = Arc::new(s.engine.frame(first, &mut |_, _| Ok(()))?);
    s.server.tx.send(Reply::Frame(*id, frame.clone(), true))?;
    let until = Instant::now() + Duration::from_secs(3);
    while s.app.waiting_for.as_ref() != Some(second) {
        ensure!(Instant::now() < until);
        s.event(Event::Tick)?;
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(s.app.c.shown.as_ref().unwrap().view.t, 1);
    s.server
        .tx
        .send(Reply::WarmFailed(*id, Box::new(second.clone())))?;
    s.wait()?;
    assert_eq!(s.app.c.view.t, 2);
    assert!(s.app.id > *id);
    s.server.tx.send(Reply::Frame(*id, frame, true))?;
    s.event(Event::Tick)?;
    assert_eq!(s.app.c.shown.as_ref().unwrap().view.t, 2);
    Arc::make_mut(&mut s.app.c.info).remote = false;
    Ok(())
}

#[test]
fn arrow_burst_is_ordered_and_a_held_key_stops_on_release() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.terminal([Right, Right, Right, Left, Left, Right, Right])?;
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut shown = vec![];
    while s.app.busy || !s.app.queued.is_empty() {
        ensure!(Instant::now() < deadline);
        let last = s.app.visible_at;
        s.reply(false)?;
        s.event(Event::Tick)?;
        if last != s.app.visible_at {
            shown.push(s.app.c.shown.as_ref().unwrap().view.t);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(shown, [1, 2, 3, 2, 1, 2, 3]);
    s.event(Event::Repeat(Right))?;
    // 直前の提出に時間がかかっても、OS のリピートを受けたらすぐ次を要求する。
    s.app.visible_at = Some(Instant::now());
    s.event(Event::Tick)?;
    s.wait()?;
    assert_eq!(s.app.c.view.t, 4);
    // 時間を進め、OS から次の通知が来なくても次の1枚を要求する。
    s.app.held.as_mut().unwrap().1 = Instant::now() - Duration::from_millis(100);
    s.event(Event::Tick)?;
    s.wait()?;
    assert_eq!(s.app.c.view.t, 5);
    // すでに次の予定時刻を過ぎていても、キーを離した後は進めない。
    s.app.held.as_mut().unwrap().1 = Instant::now() - Duration::from_millis(100);
    s.event(Event::Release(Right))?;
    s.event(Event::Tick)?;
    assert!(s.app.held.is_none() && !s.app.busy);
    assert_eq!(s.app.c.view.t, 5);
    s.keys([Ctrl('b'), Ctrl('b'), Ctrl('f')])?;
    s.wait()?;
    assert_eq!(s.app.c.view.t, 4);
    s.command("lev 850")?;
    let branched = s.app.c.view.clone();
    s.command("forward")?;
    assert_eq!(s.app.c.view, branched);
    s.terminal(
        "back\rback\r"
            .chars()
            .map(|c| if c == '\r' { Enter } else { Char(c) }),
    )?;
    s.wait()?;
    assert_eq!(s.app.c.view.t, 3);
    s.command("forward")?;
    assert_eq!(s.app.c.view.t, 4);
    s.terminal([Ctrl('b'), Paste("lon 60 150".into()), Enter])?;
    s.wait()?;
    let branch = s.app.c.view.clone();
    assert_eq!(branch.t, 3);
    assert_eq!(&branch.region[..2], &[60., 150.]);
    s.keys([Ctrl('f')])?;
    s.wait()?;
    assert_eq!(s.app.c.view, branch);
    Ok(())
}

#[test]
fn hover_inspect_series_zoom_and_back_on_a_section() -> Result<()> {
    use Axis::*;
    let mut s = Session::new()?;
    s.wait()?;
    s.command("unit C")?;
    s.command("math 2 -1")?;
    let mut v = s.app.c.view.clone();
    commands::section(
        &mut v,
        s.app.c.m(),
        [Lon, Time],
        &[("lat", "#15..#17"), ("lev", "850")],
        1,
    )?;
    let op = s.app.c.set_axes(v.clone());
    s.app.handle(op)?;
    s.wait()?;
    let [x, y, w, h] = s.layout().geometry.rect;
    s.event(Event::Drag(
        [x + 0.2 * w, y + 0.1 * h],
        [x + 0.8 * w, y + 0.9 * h],
    ))?;
    s.wait()?;
    let section = s.app.c.view.clone();
    assert!(s.app.hit, "換算前の断面を拡大に再利用");
    assert!(section.zoom[Time as usize].is_some());
    assert_ne!(section.region, v.region);
    s.app.c.open(Menu::Build);
    s.app.c.draft.mode = Mode::Mesh;
    s.keys([Enter])?;
    s.wait()?;
    let section = View {
        mode: Mode::Mesh,
        ..section
    };
    assert_eq!(s.app.c.view, section);
    let at = center(s.layout().geometry.rect);
    s.event(Event::Hover(at))?;
    let ij = s.app.c.hover.unwrap();
    s.snapshot("hover-section")?;
    s.event(Event::Click(at))?;
    s.keys([Enter])?;
    s.wait()?;
    let series = s.app.c.view.clone();
    assert!(s.app.hit, "選んだ地点の時系列を手元の断面から抽出");
    assert!(series.series);
    assert_eq!(series.pick(Lon), Pick::Point(ij[0]));
    assert_eq!(series.pick(Lat), Pick::Mean(14, 16));
    assert_eq!(series.pick(Z), Pick::Point(2));
    assert_eq!(series.transform, section.transform);
    s.snapshot("series")?;
    s.keys([Char(' ')])?;
    assert!(s.app.playing.is_none());
    assert!(s.app.c.menu_command("save h264").is_none());
    assert!(s.app.c.menu_command("playback").is_none());
    s.keys([Ctrl('b')])?;
    s.wait()?;
    assert_eq!(s.app.c.view, section);
    assert_eq!(s.app.c.anchor, Some(ij));
    assert!(s.app.c.menu_command("ts here").is_some());
    s.event(Event::Series(at))?;
    s.wait()?;
    assert_eq!(s.app.c.view, series);
    let [x, y, w, h] = s.layout().geometry.rect;
    s.event(Event::Drag(
        [x + w * 0.1, y + h * 0.5],
        [x + w * 0.8, y + h * 0.5],
    ))?;
    s.wait()?;
    assert_ne!(s.app.c.view.zoom, series.zoom);
    assert_eq!(s.app.c.view.picks, series.picks);
    s.command("back")?;
    assert_eq!(s.app.c.view, series);
    Ok(())
}

#[test]
fn keyboard_zoom_keeps_the_data_and_the_probe_inside_the_visible_axes() -> Result<()> {
    use Axis::*;
    let mut s = Session::new()?;
    s.wait()?;
    s.command("inspect")?;
    s.keys([Paste("0".into()), Tab, Paste("#15".into()), Enter, Esc])?;
    assert_eq!(s.app.c.anchor, Some([0, 14]));
    s.command("lon 90 150")?;
    assert_eq!(s.app.c.anchor, None);
    s.command("inspect")?;
    s.keys([Paste("90".into()), Enter, Left])?;
    let [x, _] = s.app.c.inspect.unwrap();
    assert_eq!(s.app.c.m().lon[x], 90.);
    s.keys([Esc])?;

    let op = s.app.c.section([Time, Z], &["#20".into(), "#15".into()])?;
    s.app.handle(Ok(op))?;
    s.wait()?;
    let original = s.app.c.view.clone();
    s.command("zoom")?;
    s.keys([Paste("#2..#4".into()), Tab, Paste("925..850".into()), Enter])?;
    s.wait()?;
    let c = &s.app.c;
    assert_eq!(c.m().nt(), 8);
    assert_eq!(c.view.time_limits, original.time_limits);
    assert_eq!(commands::axis_window(&c.view, c.m(), Time), 1..4);
    assert_eq!(commands::axis_window(&c.view, c.m(), Z), 1..3);
    s.command("inspect")?;
    s.keys([Enter, Left, Down])?;
    assert_eq!(s.app.c.inspect, Some([1, 1]));
    s.keys([Right, Right, Right, Up, Up])?;
    assert_eq!(s.app.c.inspect, Some([3, 2]));
    s.keys([Enter])?;
    s.wait()?;
    assert!(s.app.c.view.series);
    s.command("zoom")?;
    assert_eq!(s.app.c.panels.last().unwrap().values().len(), 1);
    s.keys([Paste("#3..#8".into()), Enter])?;
    s.wait()?;
    assert_eq!(
        commands::axis_window(&s.app.c.view, s.app.c.m(), Time),
        2..8
    );
    s.keys([Ctrl('b'), Ctrl('b')])?;
    s.wait()?;
    assert_eq!(s.app.c.anchor, Some([3, 2]));
    s.command("world")?;
    assert_eq!(s.app.c.view.zoom, [None; 4]);
    Ok(())
}

#[test]
fn section_coordinates_include_the_inspected_level() -> Result<()> {
    use Axis::*;
    let mut s = Session::new()?;
    s.wait()?;
    let op = s.app.c.section([Lon, Z], &["#15".into(), "#1".into()])?;
    s.app.handle(Ok(op))?;
    s.wait()?;
    s.command("inspect")?;
    s.keys([Paste("#20".into()), Tab, Paste("850".into()), Enter, Esc])?;
    s.command("ts coords")?;
    assert_eq!(
        s.app.c.panels.last().unwrap().values().last().unwrap(),
        "850"
    );
    s.keys([Enter])?;
    s.wait()?;
    let series = s.app.c.view.clone();
    assert!(series.series);
    assert_eq!(series.pick(Z), Pick::Point(2));
    s.command("back")?;
    s.command("ts #20 #15 850")?;
    assert_eq!(s.app.c.view, series);
    s.command("back")?;
    s.app.c.anchor = Some([19, 2]);
    s.command("lev 925")?;
    assert_eq!(s.app.c.anchor, Some([19, 1]));
    s.command("ts #20 #15")?;
    assert_eq!(s.app.c.view.pick(Z), Pick::Point(1));
    Ok(())
}

#[test]
fn area_series_and_layer_confirmation_preserve_the_selected_samples() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.command("period")?;
    s.keys([Paste("#2".into()), Tab, Paste("#6".into()), Enter])?;
    s.wait()?;
    s.command("time #2")?;
    s.command("unit C")?;
    let subset = s.app.c.view.clone();
    assert_eq!(subset.time_limits, Some([1, 5]));
    s.app.c.open(Menu::Build);
    s.keys([Enter])?;
    assert_eq!(s.app.c.view, subset);
    s.app.c.open(Menu::Build);
    s.app.c.draft.mode = Mode::Mesh;
    s.keys([Enter])?;
    s.wait()?;
    assert_eq!(
        s.app.c.view,
        View {
            mode: Mode::Mesh,
            ..subset.clone()
        }
    );
    assert_eq!(s.app.c.m().nt(), 5);
    s.command("ts area")?;
    let g = &s.layout().geometry;
    let (a, b) = (
        g.project([60., 20.]).unwrap(),
        g.project([150., -20.]).unwrap(),
    );
    s.event(Event::Drag(a, b))?;
    s.wait()?;
    assert!(s.app.c.view.series);
    for axis in [Axis::Lon, Axis::Lat] {
        assert!(matches!(s.app.c.view.pick(axis),Pick::Mean(i,j) if i != j));
    }
    assert_eq!(s.app.c.view.time_limits, subset.time_limits);
    assert_eq!(s.app.c.shown.as_ref().unwrap().nx(), 5);
    s.keys([Ctrl('b'), Ctrl('b')])?;
    s.wait()?;
    assert_eq!(s.app.c.view, subset);
    s.command("ts 60 150 -20 20")?;
    assert!(s.app.c.view.series);
    Ok(())
}

/// v3 の操作中画面を実描画し、一覧の選択状態とオーバーレイの消長を検査する。
/// `VILOKA_TEST_OUT=.qa/ui` を指定した実行では、検収用の6画面も保存する。
#[test]
fn v3_ui_screens_and_interaction_overlays() -> Result<()> {
    use crate::view::Axis::*;

    let mut s = Session::new()?;
    s.wait()?;

    // 軸名: 地図の2軸と保存画像を同じ実描画から確認する。
    let pic = s
        .app
        .screen
        .picture
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("初期画面がありません"))?;
    assert_eq!(pic.frame.dims[0].axis, Lon);
    assert_eq!(pic.frame.dims[1].axis, Lat);
    assert!(s.layout().geometry.rect[2] > 1. && s.layout().geometry.rect[3] > 1.);
    s.command("axes")?;
    let axes = s.app.c.menu_prompt(s.app.c.panels.last().unwrap());
    assert!(axes.menu.iter().any(|s| s.contains("lon × lat")));
    assert!(axes.menu.iter().any(|s| s.contains("lon × time")));
    assert!(
        s.app
            .c
            .panels
            .last()
            .unwrap()
            .contains(&Operation::Open(Menu::Fixed([Lon, Time])))
    );
    s.snapshot("v3-axis-names")?;
    s.keys([Esc])?;

    // SSH 保存先: 保存先のホスト名と作業ディレクトリをフッターへ出す。
    let info = std::sync::Arc::make_mut(&mut s.app.c.info);
    info.remote = true;
    info.host = "server".into();
    info.cwd = std::path::PathBuf::from("/srv/era5");
    if let Some(pic) = &mut s.app.screen.picture {
        pic.info = s.app.c.info.clone();
    }
    s.app.c.remote_save = true;
    s.app.c.open(Menu::Save);
    s.event(Event::Tick)?;
    let p = s.app.c.menu_prompt(s.app.c.panels.last().unwrap());
    assert!(p.note.contains("server:/srv/era5"), "保存先: {}", p.note);
    s.snapshot("v3-ssh-save-host")?;
    s.keys([Esc])?;

    // 時刻一覧: マウスで開き、矢印で選択を移動し、Enter で確定する。
    s.event(Event::Click(center(s.layout().time)))?;
    assert_eq!(s.app.c.panels.last().unwrap().id, Menu::Browse(Time));
    let before = s.app.c.menu_prompt(s.app.c.panels.last().unwrap()).selected;
    assert!(s.app.screen.timeline.is_some());
    s.snapshot("v3-time-slider")?;
    let pixels = s.last.as_ref().unwrap().bytes.clone();
    s.keys([Down])?;
    let after = s.app.c.menu_prompt(s.app.c.panels.last().unwrap()).selected;
    assert_eq!(
        after,
        (before + 1) % crate::commands::positions(&s.app.c.view, s.app.c.m(), Time)
    );
    assert_ne!(&pixels[..], &s.last.as_ref().unwrap().bytes[..]);
    s.snapshot("v3-time-slider-selected")?;
    s.keys([Enter])?;
    s.wait()?;
    assert_eq!(s.app.c.view.t, after);

    // 高度一覧も同じ経路で確認する。Enter を押すまでは図の高度を変えない。
    s.event(Event::Click(center(s.layout().level)))?;
    assert_eq!(s.app.c.panels.last().unwrap().id, Menu::Browse(Z));
    let before = s.app.c.menu_prompt(s.app.c.panels.last().unwrap()).selected;
    let view_before = s.app.c.view.z;
    assert!(s.app.screen.timeline.is_some());
    s.keys([Down])?;
    let after = s.app.c.menu_prompt(s.app.c.panels.last().unwrap()).selected;
    assert_ne!(before, after);
    assert_eq!(s.app.c.view.z, view_before);
    s.snapshot("v3-level-slider-selected")?;
    s.keys([Enter])?;
    s.wait()?;
    assert_eq!(s.app.c.view.z, after);

    // ドラッグ中は毎回読み出さず選択行を追従させる。時刻はリリース後も
    // 候補に留まり、Enter で確定する。高度は従来どおりリリースで反映する。
    for axis in [Time, Z] {
        s.app.c.open(Menu::Browse(axis));
        s.event(Event::Tick)?;
        let r = s.app.screen.timeline.unwrap();
        let n = crate::commands::positions(&s.app.c.view, s.app.c.m(), axis);
        let old = s.app.c.view.pick(axis);
        let from = center(r);
        let to = [r[0] + r[2] + 5., from[1] + 20.];
        s.event(Event::Selecting(Some((from, to))))?;
        let p = s.app.c.menu_prompt(s.app.c.panels.last().unwrap());
        assert_eq!(p.selected + p.page.unwrap().0, n - 1);
        assert_eq!(s.app.c.view.pick(axis), old);
        s.event(Event::Drag(from, to))?;
        s.wait()?;
        if axis == Time {
            assert_eq!(s.app.c.view.pick(axis), old);
            s.keys([Enter])?;
            s.wait()?;
        }
        assert_eq!(s.app.c.view.pick(axis).first(), n - 1);
        s.app.c.open(Menu::Browse(axis));
        s.event(Event::Tick)?;
        let r = s.app.screen.timeline.unwrap();
        s.event(Event::Click([r[0] + 0.1, center(r)[1]]))?;
        if axis == Time {
            assert_eq!(s.app.c.view.pick(axis).first(), n - 1);
            s.keys([Enter])?;
            s.wait()?;
        } else {
            s.wait()?;
        }
        assert_eq!(s.app.c.view.pick(axis).first(), 0);
    }

    // 時系列追従点: 実標本にだけ点を重ね、Leave で点と読み出しを消す。
    s.command("ts 60 150 -20 20")?;
    let baseline = s.last.as_ref().unwrap().bytes.clone();
    let point = center(s.layout().geometry.rect);
    s.event(Event::Hover(point))?;
    let ij = s
        .app
        .c
        .hover
        .ok_or_else(|| anyhow::anyhow!("hover 点がありません"))?;
    let pic = s.app.screen.picture.as_ref().unwrap();
    assert!(crate::render::series::sample_point(&pic.frame, &pic.layout.geometry, ij).is_some());
    assert_ne!(&baseline[..], &s.last.as_ref().unwrap().bytes[..]);
    s.snapshot("v3-series-dot")?;
    s.event(Event::Leave)?;
    assert!(s.app.c.hover.is_none());
    assert_eq!(&baseline[..], &s.last.as_ref().unwrap().bytes[..]);
    s.snapshot("v3-series-dot-outside")?;

    // details: 実データの詳細行を表示する。
    s.app.c.open(Menu::Details);
    s.event(Event::Tick)?;
    let details = s.app.c.menu_prompt(s.app.c.panels.last().unwrap());
    assert!(details.menu.iter().any(|row| row.contains("格子")));
    assert!(
        details
            .menu
            .iter()
            .any(|row| row.contains("air_temperature") && row.contains("標準名"))
    );
    s.snapshot("v3-details")?;
    s.keys([Esc])?;

    // vl> コマンドフォント: 入力欄を実描画し、入力行を保持する。
    s.keys([Paste("lev 850".into())])?;
    assert_eq!(s.app.c.editors[1].line(), "lev 850");
    assert!(s.app.screen.extra > 0);
    s.snapshot("v3-command-font")?;
    Ok(())
}

#[test]
fn details_switches_variables_without_changing_the_plot() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    let c = &mut s.app.c;
    let i = c.view.var;
    let source = c.info.sources[i].clone();
    let info = Arc::make_mut(&mut c.info);
    for (name, standard) in [("u", "eastward_wind"), ("v", "northward_wind")] {
        info.fields.push(crate::model::Meta {
            name: name.into(),
            units: "m s-1".into(),
            standard_name: standard.into(),
            long_name: String::new(),
            ..info.fields[i].clone()
        });
        info.sources.push(source.clone());
    }
    let n = info.fields.len();
    info.fields[n - 1].provisional_after = info.fields[i].times.first().copied();
    c.view.wind = Some([n - 2, n - 1]);
    let view = c.view.clone();
    c.open(Menu::Details);
    s.event(Event::Tick)?;
    let contents = |s: &Session| s.app.c.panels.last().unwrap().prompt().menu.join("\n");
    assert!(contents(&s).contains("air_temperature"));
    assert!(!contents(&s).contains("eastward_wind"));
    s.keys([Right])?;
    assert!(contents(&s).contains("eastward_wind"));
    assert!(!contents(&s).contains("northward_wind"));
    assert!(!contents(&s).contains("ERA5T"));
    s.terminal([Tab])?;
    assert!(contents(&s).contains("northward_wind"));
    assert!(contents(&s).contains("ERA5T"));
    assert!(contents(&s).contains("格子"));
    assert!(s.app.c.panels.last().unwrap().prompt().note.contains("[v]"));
    s.click_row(usize::MAX - 2)?;
    assert!(contents(&s).contains("northward_wind"));
    s.click_row(0)?;
    assert!(contents(&s).contains("air_temperature"));
    s.keys([Paste("air_tem".into())])?;
    assert_eq!(contents(&s), "標準名: air_temperature");
    s.keys([Esc, Left])?;
    assert!(contents(&s).contains("northward_wind"));
    s.snapshot("details-tabs")?;
    s.keys([Esc])?;
    s.app.c.config.language = "en".into();
    s.app.c.open(Menu::Details);
    s.terminal([BackTab])?;
    assert!(contents(&s).contains("Standard name: northward_wind"));
    assert!(contents(&s).contains("Source units: m s⁻¹"));
    s.keys([Esc])?;
    assert_eq!(s.app.c.view, view);
    Ok(())
}

#[test]
fn cell_edges_means_and_wheel_limits() -> Result<()> {
    let mut s = Session::open("tests/data/rain_30m.nc")?;
    s.wait()?;
    s.command("fit")?;
    for (x, expected) in s.app.c.view.region.iter().zip([90., 100., 0., 10.]) {
        assert!((x - expected).abs() < 1e-4);
    }
    let mut s = Session::new()?;
    s.wait()?;
    let c = &s.app.c;
    let mut v = c.view.clone();
    commands::section(
        &mut v,
        c.m(),
        [Axis::Lon, Axis::Lat],
        &[("time", "#1..#3"), ("lev", "#1..#2")],
        1,
    )?;
    let status = c.status(&v, &c.info);
    assert!(
        status.matches("平均").count() == 2 && status.contains("#1…#3"),
        "{status}"
    );
    let mut m = Session::new()?;
    m.wait()?;
    let op = m.app.c.set_axes(v);
    m.app.handle(op)?;
    m.wait()?;
    for (command, axis) in [("lev", Axis::Z), ("time", Axis::Time)] {
        m.command(command)?;
        let panel = m.app.c.panels.last().unwrap().prompt();
        let end = if axis == Axis::Z {
            "850".into()
        } else {
            m.app.c.m().times[3].to_string()
        };
        assert!(panel.menu[1].contains(&end), "{:?}", panel.menu);
        m.keys([Esc])?;
    }
    s.command("lev")?;
    let level = |s: &Session| s.app.c.panels.last().unwrap().selected();
    let check = |i| Some(Operation::Jump(Axis::Z, i));
    s.event(Event::Scroll([400., 200.], -1.))?;
    assert_eq!(level(&s), check(0));
    for _ in 0..7 {
        s.event(Event::Scroll([400., 200.], -2.))?;
    }
    assert_eq!(level(&s), check(2));
    s.keys([Down])?;
    assert_eq!(level(&s), check(0));
    for _ in 0..7 {
        s.event(Event::Scroll([400., 200.], 2.))?;
    }
    assert_eq!(level(&s), check(0));
    s.keys([Up])?;
    assert_eq!(level(&s), check(2));
    Ok(())
}

#[test]
fn typing_switches_between_commands_and_file_names() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    let ime = |s: &mut Session| -> Result<bool> { Ok(s.app.event(Event::Tick)?.ime) };
    s.keys("batch time #1 #2 png".chars().map(Char))?;
    assert!(!ime(&mut s)?);
    s.keys([Char(' ')])?;
    assert!(ime(&mut s)?);
    s.keys([Paste("日本語".into()), Esc])?;
    s.command("time")?;
    assert!(!ime(&mut s)?);
    s.keys([Esc, Ctrl('s'), Enter])?;
    assert!(ime(&mut s)?);
    s.keys([Tab])?;
    assert!(!ime(&mut s)?);
    Ok(())
}

#[test]
fn unfocusing_drops_only_window_arrows_and_a_failed_probe_releases_its_request() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.app.held = Some((Right, Instant::now()));
    s.app.queued.extend([(Right, 1), (Down, 0), (Esc, 1)]);
    s.event(Event::Focus(false))?;
    assert_eq!(s.app.held, None);
    assert_eq!(
        s.app.queued.iter().cloned().collect::<Vec<_>>(),
        [(Down, 0), (Esc, 1)]
    );
    s.app.queued.clear();
    s.app.probing = Some((s.app.id, [0, 0]));
    s.server.tx.send(Reply::Probe(s.app.id, None))?;
    s.event(Event::Tick)?;
    assert!(s.app.probing.is_none());
    Ok(())
}

#[test]
fn cloud_buffer_exposes_ready_steps_and_cancels_without_skipping() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.server.rx.try_iter().for_each(drop);
    assert!(s.app.c.submit_line("buffer").is_err());
    let var = s.app.c.view.var;
    let info = Arc::make_mut(&mut s.app.c.info);
    info.sources[var] = crate::cloud::source().into();
    info.fields[var].lon.resize(1440, 0.);
    info.fields[var].lat.resize(721, 0.);
    assert!(s.app.c.submit_line("buffer 0").is_err());
    assert!(s.app.c.submit_line("buffer 100000").is_err());
    s.command("buffer 2")?;
    let pending = s
        .server
        .rx
        .try_iter()
        .filter_map(|q| match q {
            Request::Plot(id, v, _, true) => Some((id, v)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        pending.iter().map(|(_, v)| v.t).collect::<Vec<_>>(),
        vec![1, 2]
    );
    for (id, v) in pending.into_iter().rev() {
        let f = Arc::new(s.engine.frame(&v, &mut |_, _| Ok(()))?);
        s.server.tx.send(Reply::Frame(id, f, true))?;
        s.event(Event::Tick)?;
    }
    assert!(s.app.c.notice.contains('2'), "{}", s.app.c.notice);
    assert_eq!(s.app.c.view.t, 0);
    s.command("buffer 6")?;
    s.keys([Esc])?;
    assert!(
        s.server
            .rx
            .try_iter()
            .any(|r| matches!(r, Request::Cancel(_)))
    );
    s.terminal([Right, Right])?;
    s.wait()?;
    assert_eq!(s.app.c.view.t, 2);
    s.command("buffer -2")?;
    assert_eq!(s.app.direction, -1);
    assert_eq!(s.app.c.view.t, 2);
    Ok(())
}

#[test]
fn cancel_does_not_wait_for_a_backlog_of_uncached_steps() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.server.rx.try_iter().for_each(drop);
    let var = s.app.c.view.var;
    Arc::make_mut(&mut s.app.c.info).sources[var] = crate::cloud::source().into();
    s.terminal([Right, Right, Right])?;
    assert!(s.app.busy);
    s.app.requested -= Duration::from_millis(50);
    s.event(Event::Tick)?;
    assert!(s.app.c.notice.contains("待ち 2"), "{}", s.app.c.notice);
    assert!(s.app.c.notice.contains("t  1000 hPa"), "{}", s.app.c.notice);
    s.server.tx.send(Reply::Progress(s.app.id, 0, 1))?;
    s.event(Event::Tick)?;
    assert!(!s.app.c.notice.contains(" / "), "{}", s.app.c.notice);
    s.terminal([Right])?;
    assert!(s.app.c.notice.contains("待ち 3"), "{}", s.app.c.notice);
    s.terminal([Esc])?;
    assert!(!s.app.busy && s.app.queued.is_empty());
    assert_eq!(s.app.c.view.t, 0);
    s.terminal([Right, Right, Right])?;
    s.terminal([Char('q')])?;
    assert!(s.app.closed);
    Ok(())
}

#[test]
fn complete_layers_before_reading_them_and_leave_file_paths_intact() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    let c = &mut s.app.c;
    let fields = crate::catalog::Inventory::Dataset {
        name: "era5".into(),
        vars: [("humidity", "q"), ("u", "u"), ("v", "v"), ("z", "z")]
            .map(|(k, n)| (k.to_owned(), n.to_owned()))
            .to_vec(),
    };
    Arc::make_mut(&mut c.original).inventory = fields;
    for (key, expected) in [
        ("ove", "overlay "),
        ("overlay hu", "overlay humidity"),
        ("wind u", "wind u v"),
        ("main z", "main z"),
        ("wind of", "wind off"),
        ("vars q u", "vars q u v"),
        ("mai", "main "),
    ] {
        c.editors[0].clear();
        for k in key.chars().map(Char).chain([Tab]) {
            c.key(k, 0)?;
        }
        assert_eq!(c.editors[0].line(), expected);
    }
    c.editors[0].clear();
    for k in "add 観測Ａ.nc".chars().map(Char) {
        c.key(k, 0)?;
    }
    assert_eq!(c.editors[0].line(), "add 観測Ａ.nc");
    Ok(())
}

#[test]
fn bulk_cloud_action_is_opt_in_before_any_read_and_back_restores_the_map() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.server.rx.try_iter().for_each(drop);
    let var = s.app.c.view.var;
    let map = s.app.c.view.clone();
    let set_archive = |app: &mut App| {
        let info = Arc::make_mut(&mut app.c.info);
        info.sources[var] = crate::cloud::source().into();
        let times = Arc::make_mut(&mut info.fields[var].times);
        times.resize(400, times[0]);
    };
    set_archive(&mut s.app);
    s.app.c.view.exact_range = true;
    s.app.handle(Ok(Effect::Draw))?;
    assert!(matches!(
        s.app.c.panels.last().unwrap().id,
        Menu::ConfirmRead(400)
    ));
    assert!(s.server.rx.try_iter().next().is_none());
    s.event(Event::Tick)?;
    s.snapshot("cloud-confirm")?;
    s.event(Event::Resize {
        width: 1050,
        height: 680,
        fixed: 0,
        gained: 0,
        scale: 1.,
    })?;
    assert!(!s.app.busy && s.app.deferred.is_some());
    assert!(s.server.rx.try_iter().next().is_none());
    let full = s.app.c.read_dialog(84_605_976);
    assert!(full.hint.contains("TiB"), "{}", full.hint);
    s.terminal([Esc])?;
    assert_eq!(s.app.c.view, map);
    assert!(s.app.deferred.is_none() && !s.app.busy);
    set_archive(&mut s.app);
    s.app.handle(Ok(Effect::Prepare))?;
    assert!(s.app.deferred.is_some());
    assert!(
        !s.server
            .rx
            .try_iter()
            .any(|r| matches!(r, Request::Precompute(..)))
    );
    s.terminal([Down, Enter])?;
    assert!(
        s.server
            .rx
            .try_iter()
            .any(|r| matches!(r, Request::Precompute(..)))
    );
    Ok(())
}

#[test]
fn revisiting_an_uncached_cloud_scan_requires_consent_and_can_be_cancelled() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.server.rx.try_iter().for_each(drop);
    let id = s.app.c.view.var;
    let info = Arc::make_mut(&mut s.app.c.info);
    info.sources[id] = crate::cloud::source().into();
    let times = Arc::make_mut(&mut info.fields[id].times);
    times.resize(245, times[0]);
    s.app.c.view.exact_range = true;
    s.app.history.confirm(&s.app.c, false);
    s.app.c.view.exact_range = false;
    s.app.history.confirm(&s.app.c, false);
    s.app.cache = Cache::default();
    s.terminal([Ctrl('b')])?;
    assert!(s.app.deferred.is_some());
    assert!(s.server.rx.try_iter().next().is_none());
    s.terminal([Down, Enter])?;
    assert!(s.app.busy && s.app.history.navigating());
    assert!(
        s.server
            .rx
            .try_iter()
            .any(|r| matches!(r, Request::Fetch(..)))
    );
    s.terminal([Esc])?;
    assert!(!s.app.busy && !s.app.history.navigating());
    assert!(!s.app.c.view.exact_range);
    Ok(())
}

#[test]
fn ssh_nearby_extension_uses_only_data_already_on_disk() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.server.rx.try_iter().for_each(drop);
    let var = s.app.c.view.var;
    let info = Arc::make_mut(&mut s.app.c.info);
    info.remote = true;
    info.fields[var].lon.resize(720, 0.);
    info.fields[var].lat.resize(361, 0.);
    info.sources[var] = crate::cloud::source().into();
    s.app.cache = Cache::default();
    s.app.prefetch(Axis::Time)?;
    assert_eq!(s.app.incoming.len(), 4);
    for req in s.server.rx.try_iter() {
        if let Request::Cached(id, v, _) = req {
            let f = s.engine.frame(&v, &mut |_, _| Ok(()))?;
            s.server.tx.send(Reply::Frame(id, Arc::new(f), true))?;
        }
    }
    s.event(Event::Tick)?;
    let times: Vec<_> = s
        .server
        .rx
        .try_iter()
        .map(|r| match r {
            Request::Cached(_, v, _) => v.t,
            _ => panic!("unexpected request {r:?}"),
        })
        .collect();
    assert_eq!(times, [5, 6, 7]);
    Ok(())
}

#[test]
fn cache_settings_show_the_reader_and_wait_for_its_confirmation() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.server.rx.try_iter().for_each(drop);
    let info = Arc::make_mut(&mut s.app.c.info);
    info.remote = true;
    info.host = "server".into();
    let before = s.app.c.view.clone();
    s.command("cache")?;
    assert!(matches!(s.server.rx.try_recv()?, Request::CacheLimit(None)));
    let p = s.app.c.panels.last().unwrap();
    assert_eq!(
        p.prompt().menu,
        ["512 MiB", "1 GiB", "2 GiB", "5 GiB", "10 GiB", "無効"]
    );
    assert_eq!(p.selected(), Some(Operation::CacheLimit(2048)));
    assert!(p.hint.contains("server"));
    s.keys([Down, Enter])?;
    assert!(matches!(
        s.server.rx.try_recv()?,
        Request::CacheLimit(Some(5120))
    ));
    assert_eq!(s.app.c.cache.saved_mib, 2048);
    s.server
        .tx
        .send(Reply::CacheChanged(crate::cloud::CachePolicy {
            saved_mib: 5120,
            active_mib: 768,
            read_only: false,
        }))?;
    s.event(Event::Tick)?;
    assert!(s.app.c.notice.contains("server"));
    assert!(s.app.c.notice.contains("5 GiB"));
    assert!(s.app.c.notice.contains("768 MiB"));
    s.command("cache")?;
    assert!(matches!(s.server.rx.try_recv()?, Request::CacheLimit(None)));
    assert_eq!(
        s.app.c.panels.last().unwrap().selected(),
        Some(Operation::CacheLimit(5120))
    );
    s.server
        .tx
        .send(Reply::CacheStatus(crate::cloud::CachePolicy::default()))?;
    s.event(Event::Tick)?;
    let selected = |s: &Session| s.app.c.panels.last().unwrap().selected();
    assert_eq!(selected(&s), Some(Operation::CacheLimit(2048)));
    s.keys([Down])?;
    s.server
        .tx
        .send(Reply::CacheStatus(crate::cloud::CachePolicy {
            saved_mib: 1024,
            active_mib: 1024,
            read_only: false,
        }))?;
    s.event(Event::Tick)?;
    // 遅れて設定が届いても、選びかけの候補は移動しない。
    assert_eq!(selected(&s), Some(Operation::CacheLimit(5120)));
    s.keys([Esc])?;
    s.command("cache off")?;
    assert!(matches!(
        s.server.rx.try_recv()?,
        Request::CacheLimit(Some(0))
    ));
    assert_eq!(s.app.c.view, before);
    Ok(())
}

#[test]
fn a_cloud_region_requests_only_the_visible_band_for_all_layers() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    let var = s.app.c.view.var;
    Arc::make_mut(&mut s.app.c.info).sources[var] = crate::cloud::source().into();
    let mut v = s.app.c.view.clone();
    v.region = [115., 165., 20., 50.];
    v.range_region = Some(v.region);
    for extra in [false, true] {
        if extra {
            v.overlay = Some(1);
            v.wind = Some([2, 3]);
        }
        for warm in [false, true] {
            assert!(matches!(
                s.app.plane_request(v.clone(), warm),
                Request::Plot(_, _, _, pre) if pre == warm
            ));
        }
    }
    v.range_region = None;
    assert!(matches!(s.app.plane_request(v, false), Request::Fetch(..)));
    Ok(())
}

#[test]
fn axis_shortcuts_respect_displayed_and_fixed_coordinates() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.command("time latest")?;
    assert_eq!(s.app.c.view.t, 7);
    s.command("time 12:00Z")?;
    assert_eq!(s.app.c.view.t, 6);
    s.command("time #3:")?;
    assert_eq!(s.app.c.view.time_limits, Some([2, 7]));
    s.command("time all")?;
    assert_eq!(s.app.c.m().nt(), 8);
    s.command("time ~#5")?;
    assert_eq!(s.app.c.m().nt(), 5);
    s.command("time :")?;
    s.command("plev top")?;
    assert_eq!(s.app.c.view.z, 2);
    let before = s.app.c.view.clone();
    for invalid in [
        "lon #-1",
        "lon easternmost",
        "lon westernmost",
        "lon 0",
        "lat northernmost",
        "lat 0",
        "lev all",
        "time top",
        "lev latest",
    ] {
        assert!(s.app.c.submit_line(invalid).is_err(), "{invalid}");
        assert_eq!(s.app.c.view, before);
    }
    s.command("lon westernmost:easternmost")?;
    s.command("lon all")?;
    s.command("axes lon time northernmost top")?;
    assert!(s.app.c.submit_line("lon westernmost").is_err());
    assert!(s.app.c.submit_line("lat all").is_err());
    s.command("lat southernmost")?;
    assert_eq!(s.app.c.view.pick(Axis::Lat), Pick::Point(0));
    s.command("time 2022-12-31 2022-12-31")?;
    assert_eq!(
        commands::axis_window(&s.app.c.view, s.app.c.m(), Axis::Time),
        0..4
    );
    assert_eq!(s.app.c.m().nt(), 8);
    s.command("time #3~#6")?;
    assert_eq!(
        commands::axis_window(&s.app.c.view, s.app.c.m(), Axis::Time),
        2..6
    );
    s.command("time all")?;
    assert_eq!(s.app.c.view.zoom[Axis::Time as usize], None);
    s.command("axes lat time westernmost bottom")?;
    assert_eq!(s.app.c.view.pick(Axis::Lon), Pick::Point(0));
    s.command("lon easternmost")?;
    assert_eq!(s.app.c.view.pick(Axis::Lon), Pick::Point(63));
    s.command("time earliest")?;
    assert_eq!(s.app.c.view.t, 0);
    Ok(())
}

#[test]
fn progress_bar_preserves_the_plot_and_tracks_completed_steps() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    let image = s.last.as_ref().unwrap().bytes.clone();
    s.keys([Right])?;
    let mut filled = 0;
    for done in [14, 49, 98] {
        s.server.tx.send(Reply::Progress(s.app.id, done, 100))?;
        s.event(Event::Tick)?;
        let pixels = &s.last.as_ref().unwrap().bytes;
        let top = 23 * 1100 * 4;
        assert_eq!(&pixels[top..], &image[top..]);
        let accent = crate::theme::pixel(crate::theme::theme(false).accent);
        let n = pixels[..top]
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| u32::from_ne_bytes(**p) & 0xffffff == accent)
            .count();
        assert!(n > filled);
        filled = n;
        assert!(s.app.c.notice.contains(&format!("{} / 100", done + 1)));
    }
    s.wait()?;
    assert!(s.app.progress.is_none());
    Ok(())
}

#[test]
fn drag_reuses_time_section_and_keeps_the_same_scale_as_a_fresh_read() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.command("axes lon time 10S:10N 850")?;
    let original = s.app.c.shown.clone().unwrap();
    let id = original.view.var;
    let reads = s.engine.stores[id].reads();
    let [x, y, w, h] = s.layout().geometry.rect;
    s.event(Event::Drag(
        [x + w * 0.24, y + h * 0.1],
        [x + w * 0.76, y + h * 0.85],
    ))?;
    s.wait()?;
    assert!(s.app.hit);
    let zoom = s.app.c.shown.clone().unwrap();
    assert!(Arc::ptr_eq(
        &zoom.layer(id).values,
        &original.layer(id).values
    ));
    assert!(zoom.view.range_region.is_some() && zoom.view.zoom[Axis::Time as usize].is_some());
    let mut fresh = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    for cmd in ["", "transpose", "range exact", "world"] {
        if !cmd.is_empty() {
            s.command(cmd)?;
        }
        assert!(s.app.hit, "{cmd}");
        assert_eq!(s.engine.stores[id].reads(), reads);
        let got = s.app.c.shown.as_ref().unwrap();
        let expected = fresh.frame(&got.view, &mut |_, _| Ok(()))?;
        assert_eq!(got.layer(id).samples, expected.layer(id).samples);
        assert_eq!(got.layer(id).values, expected.layer(id).values);
        let levels = |f: &Frame| {
            crate::render::scale(f, &fresh.info.fields, id)
                .unwrap()
                .levels
        };
        assert_eq!(levels(got), levels(&expected));
        assert_eq!(got.layer(id).min, expected.layer(id).min);
        assert_eq!(got.layer(id).max, expected.layer(id).max);
    }
    s.command("axes lon time 30.9375N 850")?;
    assert!(!s.app.hit);
    Ok(())
}

#[test]
fn invalid_local_conversion_restores_the_previous_picture() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    let original = s.app.c.shown.clone().unwrap();
    s.keys([Paste("math 1e40 0".into()), Enter])?;
    assert!(!s.app.busy && !s.app.closed);
    assert_eq!(s.app.c.view, original.view);
    assert!(s.app.c.editors[1].is_error() || !s.app.c.notice.is_empty());
    Ok(())
}
