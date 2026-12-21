use super::*;

fn rendered() -> Result<(Job, Painting)> {
    let mut engine = crate::engine::Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let job = Job {
        id: 1,
        paced: false,
        dark: false,
        frame: Arc::new(engine.frame(&View::default(), &mut |_, _| Ok(()))?),
        info: Arc::new(engine.info.clone()),
        // どの帯にも割り切れない寸法にして、最後の帯の末尾も照合する。
        size: Size::screen(601, 401, 1.),
    };
    let (image, layout) = Renderer::new()?.raster(&job.frame, &job.info.fields, job.size, false)?;
    let pic = Painting {
        dark: job.dark,
        frame: job.frame.clone(),
        info: job.info.clone(),
        layout,
        image: Arc::new(image.take_data()?),
        size: job.size,
        duration: Duration::ZERO,
    };
    Ok((job, pic))
}

#[test]
fn only_reuse_unchanged_pictures_and_keep_pixels_exact() -> Result<()> {
    let (mut job, pic) = rendered()?;
    let mut replay = replay::Replay::default();
    replay.prepare(pic.clone(), true);
    let mut fresh = false;
    let (ready, _) = replay.get(&job, &mut fresh)?.unwrap();
    assert!(fresh && Arc::ptr_eq(&ready, &pic.image));
    // 非圧縮の前後コマ共有を外し、圧縮キャッシュ自体の両方の復号経路を試す。
    let mut replay = replay::Replay::default();
    replay.add(&pic);
    let (restored, _) = replay.get(&job, &mut fresh)?.unwrap();
    assert!(!fresh && restored[..] == pic.image[..]);
    job.paced = true;
    let (restored, _) = replay.get(&job, &mut fresh)?.unwrap();
    assert!(!fresh && restored[..] == pic.image[..]);

    job.dark = true;
    assert!(replay.get(&job, &mut fresh)?.is_none());
    job.dark = false;
    job.size.width += 1;
    assert!(replay.get(&job, &mut fresh)?.is_none());
    job.size = pic.size;
    Arc::make_mut(&mut job.frame).view.mode = crate::view::Mode::Mesh;
    assert!(replay.get(&job, &mut fresh)?.is_none());
    job.frame = pic.frame.clone();
    Arc::make_mut(&mut job.frame).layers[0].values = Arc::new(vec![]);
    assert!(replay.get(&job, &mut fresh)?.is_none());
    Ok(())
}

#[test]
fn plain_frames_share_pixels_and_hover_preserves_the_plot() -> Result<()> {
    let (job, pic) = rendered()?;
    let mut c = Control::new(job.info, Config::default(), History::default());
    c.choose(job.frame.view.clone());
    let mut screen = Screen::new();
    screen.size = job.size;
    screen.picture = Some(pic.clone());

    let plain = screen.update(&c)?.pixels.unwrap();
    assert!(Arc::ptr_eq(&plain.bytes, &pic.image));
    assert!(screen.update(&c)?.pixels.is_none());
    c.hover = Some([0, 0]);
    let hovered = screen.update(&c)?;
    assert_eq!(hovered.extra_height, 0);
    assert!(hovered.pixels.unwrap().bytes[..] != plain.bytes[..]);
    assert!(screen.update(&c)?.pixels.is_none());
    c.hover = None;
    let restored = screen.update(&c)?.pixels.unwrap();
    assert!(Arc::ptr_eq(&restored.bytes, &plain.bytes));
    Ok(())
}

#[test]
fn command_bar_never_scales_the_map_even_before_a_resize_reply() -> Result<()> {
    let (job, pic) = rendered()?;
    let mut c = Control::new(job.info, Config::default(), History::default());
    c.choose(job.frame.view.clone());
    // 拡張できない窓、部分的に伸びた窓、2行分の余白を確保した窓。
    for gained in [0, 18, 64] {
        let mut screen = Screen::new();
        screen.size = Size {
            height: job.size.height + gained,
            ..job.size
        };
        screen.extra = gained;
        screen.picture = Some(pic.clone());
        let plain = screen.update(&c)?.pixels.unwrap();
        c.editors[1].set_line("help");
        for extra in [40, 64] {
            if extra == 64 {
                c.editors[1].set_error("hint");
            }
            let response = screen.update(&c)?;
            assert_eq!(response.extra_height, extra);
            let edited = response.pixels.unwrap();
            let top = ((plain.height - extra) * plain.width * 4) as usize;
            assert!(plain.bytes[..top] == edited.bytes[..top]);
            assert!(plain.bytes[top..] != edited.bytes[top..]);
            assert_eq!(screen.in_plot([201., 103.]), [201., 103.]);
        }
        c.editors[1].clear();
        let after = screen.update(&c)?.pixels.unwrap();
        assert!(plain.bytes[..] == after.bytes[..]);
    }
    Ok(())
}

#[test]
fn only_share_data_across_presentation_changes() {
    let mut section = View {
        axes: [Axis::Time, Axis::Z],
        ..Default::default()
    };
    let mut other = section.clone();
    other.z = 1;
    assert!(same_data(&section, &other));
    other.series = true;
    assert!(!same_data(&section, &other));
    section.series = true;
    assert!(!same_data(&section, &other));
    other.z = section.z;
    other.transform.factor = 1000.;
    assert!(!same_data(&section, &other));
}

#[test]
fn reversing_a_step_reuses_the_last_image_without_recompressing() -> Result<()> {
    for remote in [false, true] {
        let (mut job, mut pic) = rendered()?;
        Arc::make_mut(&mut job.info).remote = remote;
        pic.info = job.info.clone();
        let mut replay = replay::Replay::default();
        let mut fresh = false;
        replay.prepare(pic.clone(), true);
        replay.get(&job, &mut fresh)?.unwrap();
        assert!(fresh);
        for step in [1, 2] {
            let mut next = pic.clone();
            Arc::make_mut(&mut next.frame).view.t += step;
            replay.prepare(next, false);
        }
        let (image, _) = replay.get(&job, &mut fresh)?.unwrap();
        assert!(Arc::ptr_eq(&image, &pic.image));
        assert!(!fresh);
    }
    Ok(())
}

#[test]
fn menu_aliases_are_symbols_but_commands_and_metadata_stay_plain() -> Result<()> {
    let mut info =
        crate::engine::Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?.info;
    info.remote = true;
    info.inventory = crate::catalog::Inventory::Dataset {
        name: "aliases".into(),
        vars: vec![
            ("q".into(), "specific_humidity".into()),
            ("precip".into(), "precipitation".into()),
        ],
    };
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    c.open(Menu::Variables);
    let mut screen = Screen::new();
    let (_, p) = screen.popup(&c).unwrap();
    let index = p
        .menu
        .iter()
        .position(|s| s == "specific_humidity  (q)")
        .unwrap();
    let row = &p.menu[index];
    let italic = crate::render::names::spans(row, &p.symbols);
    assert_eq!(italic.len(), 1);
    assert_eq!(&row[italic[0].clone()], "q");
    assert_eq!(p.rows[index].key, "vars q");
    assert!(!p.symbols.iter().any(|s| s == "precip"));
    // GUI の書体情報は SSH の端末に送り返さない。
    let remote: Prompt = bincode::deserialize(&bincode::serialize(&p)?)?;
    assert!(remote.symbols.is_empty());
    assert_eq!(remote.rows[index].key, "vars q");
    c.open(Menu::Details);
    let (_, p) = screen.popup(&c).unwrap();
    assert!(p.rows[0].variable);
    assert!(p.rows[1..].iter().all(|r| !r.variable));
    Ok(())
}

#[test]
fn shell_output_keeps_the_plot_in_place_when_fullscreen_or_partly_expanded() -> Result<()> {
    let (job, pic) = rendered()?;
    let mut c = Control::new(job.info, Config::default(), History::default());
    c.choose(job.frame.view.clone());
    for (gained, fixed, height) in [(0, 64, 77), (28, 36, 77), (140, 0, 140)] {
        let mut screen = Screen::new();
        screen.size = Size {
            height: job.size.height + gained,
            bottom: fixed,
            ..job.size
        };
        screen.extra = gained;
        screen.picture = Some(pic.clone());
        let plain = screen.update(&c)?.pixels.unwrap();
        let mut console = overlay::Console::new("ls");
        console.finish(Ok("あ".repeat(320)));
        screen.console = Some(console);
        let result = screen.update(&c)?;
        assert_eq!(result.extra_height, height);
        let visible = ((plain.height - height) * plain.width * 4) as usize;
        assert_eq!(screen.in_plot([10., 22.]), [10., 22.]);
        assert!(plain.bytes[..visible] == result.pixels.unwrap().bytes[..visible]);
        screen.console.as_mut().unwrap().scroll(1);
        let scrolled = screen.update(&c)?.pixels.unwrap();
        assert!(plain.bytes[..visible] == scrolled.bytes[..visible]);
        screen.console = None;
        assert!(plain.bytes[..] == screen.update(&c)?.pixels.unwrap().bytes[..]);
    }
    Ok(())
}

#[test]
fn a_full_save_replaces_display_only_data_and_keeps_the_grid_local() -> Result<()> {
    let (job, _) = rendered()?;
    let mut cache = Cache::default();
    let mut screen = (*job.frame).clone();
    screen.display = Some(crate::stream::Display::for_map(&screen, job.size)?);
    cache.add(Arc::new(screen), false);
    let mut v = job.frame.view.clone();
    v.grid.enabled = true;
    v.grid.color = [56, 78, 90];
    assert!(cache.get(&v).unwrap().display.is_some());
    v.levels = Some([250., 300., 2.]);
    assert!(!cache.contains(&v));
    cache.add(job.frame.clone(), false);
    assert!(cache.get(&v).unwrap().display.is_none());
    assert!(cache.get(&job.frame.view).unwrap().display.is_none());
    assert_eq!(cache.pool.len(), 1);
    Ok(())
}
