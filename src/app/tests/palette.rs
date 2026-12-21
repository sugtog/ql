use super::*;

/// パネルに隠れない地図の左側と凡例を原格子からの描画結果と画素単位で比べる。
fn check_color(s: &mut Session, source: &Frame, name: Option<&str>) -> Result<()> {
    let mut expected = source.clone();
    expected.view.palette = name.map(str::to_owned);
    let mut renderer = Renderer::new()?;
    renderer.set_dark(s.app.screen.dark);
    let (image, layout) = renderer.raster(
        &expected,
        &s.app.c.info.fields,
        s.app.screen.plot_size(),
        false,
    )?;
    let [x, y, w, h] = layout.bar;
    let legend = (1100 * (y + h * 0.5) as usize + x as usize) * 4;
    let legend = legend..legend + w as usize * 4;
    let expected = image.take_data()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        s.event(Event::Tick)?;
        let got = &s.last.as_ref().unwrap().bytes;
        if got[legend.clone()] == expected[legend.clone()]
            && (150..460).all(|y| {
                let start = (1100 * y + 100) * 4;
                got[start..start + 480] == expected[start..start + 480]
            })
        {
            return Ok(());
        }
        ensure!(Instant::now() < deadline, "プレビュー不一致 {name:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn palette_preview_recolors_ssh_raster_and_commits_without_fetch() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    let source = s.app.c.shown.clone().unwrap();
    let size = s.app.screen.plot_size();
    let scale = crate::render::scale(&source, &s.app.c.info.fields, source.view.var)?;
    let mut compact = (*source).clone();
    compact.display = Some(crate::stream::Display {
        size,
        raster: Some(crate::render::wire(&source, &scale, size)?.unwrap()),
        wind: vec![],
    });
    compact.layers[0].values = Default::default();
    let compact = Arc::new(compact);
    s.app.cache = Cache::default();
    s.app.cache.add(compact.clone(), false);
    s.app.screen.picture.as_mut().unwrap().frame = compact.clone();
    s.app.c.shown = Some(compact.clone());
    s.server.rx.try_iter().for_each(drop);
    let before = s.app.visible_at;
    s.keys([Ctrl('q'), Down, Down])?;
    check_color(&mut s, &source, Some("kochi.vapor"))?;
    assert_eq!(s.app.visible_at, before);
    assert_eq!(s.app.c.view, source.view);
    assert!(Arc::ptr_eq(s.app.c.shown.as_ref().unwrap(), &compact));
    s.keys([Down, Esc])?;
    check_color(&mut s, &source, None)?;
    assert!(s.app.c.panels.is_empty());
    assert_eq!(s.app.c.view, source.view);

    s.terminal([Ctrl('q'), Paste("viridis".into())])?;
    check_color(&mut s, &source, Some("mpl.viridis"))?;
    s.terminal([Enter])?;
    s.wait()?;
    assert_eq!(s.app.c.view.palette.as_deref(), Some("mpl.viridis"));
    assert!(s.app.c.shown.as_ref().unwrap().display.is_some());
    assert!(
        !s.server
            .rx
            .try_iter()
            .any(|r| matches!(r, Request::Fetch(..) | Request::Plot(_, _, _, false)))
    );
    s.keys([Ctrl('b')])?;
    s.wait()?;
    assert_eq!(s.app.c.view, source.view);
    Ok(())
}

#[test]
fn palette_hover_keeps_rows_under_pointer_and_scroll_updates_map() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    let source = s.app.c.shown.clone().unwrap();
    s.keys([Ctrl('q')])?;
    let row = |s: &Session| s.app.screen.hits.iter().find(|(i, _)| *i == 9).unwrap().1;
    let r = row(&s);
    s.event(Event::Hover(center(r)))?;
    check_color(&mut s, &source, Some("cmocean.speed"))?;
    assert_eq!(r, row(&s));
    s.event(Event::Scroll(center(r), -2.))?;
    check_color(&mut s, &source, Some("cmocean.rain"))?;
    let (_, [_, y, _, h]) = *s.app.screen.hits.last().unwrap();
    assert!(y + h + 6. < s.layout().bar[1], "パネルが凡例を隠しています");
    s.snapshot("palette-live")?;
    s.event(Event::Dark(true))?;
    s.wait_theme(true)?;
    check_color(&mut s, &source, Some("cmocean.rain"))?;
    s.snapshot("palette-live-dark")?;
    s.keys([Esc])?;
    s.terminal([Ctrl('q'), Paste("gray".into())])?;
    check_color(&mut s, &source, Some("mpl.gray"))?;
    s.snapshot("palette-gray-dark")?;
    s.keys([Esc])?;
    check_color(&mut s, &source, None)?;
    s.event(Event::Resize {
        width: 540,
        height: 540,
        fixed: 0,
        gained: 0,
        scale: 1.,
    })?;
    s.wait()?;
    s.keys([Ctrl('q')])?;
    let (_, [_, y, _, h]) = *s.app.screen.hits.last().unwrap();
    assert!(
        y + h + 29. < s.layout().bar[1],
        "正方形でも凡例に影を落とさない"
    );
    s.click_row(2)?;
    s.wait()?;
    assert_eq!(s.app.c.view.palette.as_deref(), Some("kochi.vapor"));
    Ok(())
}

#[test]
fn reverse_color_preview_keeps_selection_and_restores_on_escape() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    let source = s.app.c.shown.clone().unwrap();
    s.keys([Ctrl('q'), Paste("viridis".into()), Char(' ')])?;
    check_color(&mut s, &source, Some("mpl.viridis_r"))?;
    s.snapshot("palette-viridis-r")?;
    assert_eq!(s.app.c.view, source.view);
    s.keys([Esc, Esc])?;
    check_color(&mut s, &source, None)?;
    s.keys([Ctrl('q'), Paste("gray_r".into())])?;
    check_color(&mut s, &source, Some("mpl.gray_r"))?;
    s.keys([Enter])?;
    s.wait()?;
    assert_eq!(s.app.c.view.palette.as_deref(), Some("mpl.gray_r"));
    s.keys([Ctrl('q')])?;
    s.snapshot("palette-gray-r")?;
    let p = s.app.c.panels.last().unwrap().prompt();
    let (_, [x, y, w, h]) = *s
        .app
        .screen
        .hits
        .iter()
        .find(|(i, _)| *i == p.selected)
        .unwrap();
    s.event(Event::Click([x + w - 20., y + h / 2.]))?;
    check_color(&mut s, &source, Some("mpl.gray"))?;
    s.keys([Enter])?;
    s.wait()?;
    assert_eq!(s.app.c.view.palette.as_deref(), Some("mpl.gray"));
    Ok(())
}

#[test]
fn palette_commit_keeps_inflight_data_and_discards_stale_colors() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    let source = s.app.c.shown.clone().unwrap();
    let mut next = source.view.clone();
    commands::at(&mut next, s.app.c.m(), Axis::Time, 1)?;
    let old = Arc::new(s.engine.frame(&next, &mut |_, _| Ok(()))?);
    let id = s.app.id;
    s.app.incoming.push((id, next.clone()));
    s.keys([Ctrl('q'), Down, Down])?;
    check_color(&mut s, &source, Some("kochi.vapor"))?;
    s.keys([Enter, Right])?;
    assert!(s.app.busy && s.app.waiting_for.is_some());
    assert_eq!(s.app.id, id);
    s.server.tx.send(Reply::Frame(id, old.clone(), true))?;
    s.wait()?;
    check_color(&mut s, &old, Some("kochi.vapor"))?;
    assert!(!s.app.in_transit(&next));
    assert_eq!(s.app.c.view.palette.as_deref(), Some("kochi.vapor"));
    s.keys([Ctrl('q'), Paste("viridis".into())])?;
    check_color(&mut s, &old, Some("mpl.viridis"))?;
    s.keys([Esc])?;
    check_color(&mut s, &old, Some("kochi.vapor"))?;
    Ok(())
}
