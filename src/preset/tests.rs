use super::*;
use crate::view::{ContourStyle, Operation, Pick};

#[test]
fn reopen_era5_subset_at_the_same_time_and_pressure() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let open = || crate::engine::Engine::open(&["tests/data/temp_6h.nc".into()], false, None);
    let mut engine = open()?;
    let original = engine.info.clone();
    let view = View {
        time_limits: Some([3, 6]),
        t: 1,
        z: 2,
        ..Default::default()
    };
    let frame = engine.frame(&view, &mut |_, _| Ok(()))?;
    save(temp.path(), "ERA5", &original, &engine.info, &frame)?;
    let mut reopened = open()?;
    let (view, info) = load(temp.path(), "ERA5", &reopened.info)?;
    let m = &info.fields[view.var];
    assert_eq!(m.times[view.t].to_string(), "2023-01-01 00:00Z");
    assert_eq!(m.levels[view.z], 850.);
    let next = reopened.frame(&view, &mut |_, _| Ok(()))?;
    verify(temp.path(), "ERA5", &reopened.info, &next)?;
    assert_eq!(next.layers[0].values, frame.layers[0].values);
    Ok(())
}

#[test]
fn v6_restores_analysis_and_its_color_scope_before_resampling() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut engine = crate::engine::Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let original = engine.info.clone();
    let view = View {
        analysis: crate::analysis::Analysis::Gradient(Axis::Lon),
        range_region: Some([90., 135., -10., 10.]),
        ..Default::default()
    };
    let frame = engine.frame(&view, &mut |_, _| Ok(()))?;
    let (series, metadata) = inputs(&original, &view)?;
    let mut old = View5Or6::capture(view.clone(), view.analysis);
    let layer = &frame.layers[0];
    old.restored_scale = Some(std::sync::Arc::new(RestoredScale {
        // v6 の実行ファイルでこの図を保存し、再読込して得たキー。
        scope: 8_278_193_695_132_297_945,
        layers: vec![LayerScale {
            colors: [layer.color_min.unwrap(), layer.color_max.unwrap()],
            trimmed: layer.trimmed,
            observed: Some([layer.min, layer.max]),
        }],
        aggregate: false,
        wind: None,
    }));
    let record = Preset {
        revision: original.revision,
        series,
        metadata,
        view: old,
        position: position(&view, &engine.info.fields[view.var])?,
        legends: legends(&engine.info, &frame)?,
    };
    let data = bincode::serialize(&record)?;
    let bytes = [V6.as_slice(), &hash(&data).to_le_bytes(), &data].concat();
    let path = temp.path().join("gradient.qlv");
    fs::write(&path, &bytes)?;
    let (mut restored, info) = load(temp.path(), "gradient", &original)?;
    assert_eq!(restored.resample, None);
    assert_eq!(restored.resample_input, None);
    assert_eq!(restored.analysis, view.analysis);
    assert!(restored_scope(&restored)?.is_some());
    let next = engine.frame(&restored, &mut |_, _| Ok(()))?;
    verify(temp.path(), "gradient", &info, &next)?;
    restored.analysis = crate::analysis::Analysis::None;
    assert!(restored_scope(&restored)?.is_none());
    assert_eq!(fs::read(path)?, bytes);
    Ok(())
}

#[test]
fn resampled_period_and_color_scope_round_trip() -> Result<()> {
    use crate::resample::{Method, Resample};
    let temp = tempfile::tempdir()?;
    let mut engine = crate::engine::Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let original = engine.info.clone();
    let view = View {
        resample: Some(Resample {
            interval: "12h".parse()?,
            method: Method::Mean,
        }),
        // 6時間値の3〜8番目を12時間ごとに集計し、後半2区間だけを表示。
        resample_input: Some([original.fields[0].times[2], original.fields[0].times[7]]),
        time_limits: Some([1, 2]),
        t: 1,
        range_region: Some([90., 135., -10., 10.]),
        ..Default::default()
    };
    let frame = engine.frame(&view, &mut |_, _| Ok(()))?;
    save(temp.path(), "half-day", &original, &engine.info, &frame)?;
    let (mut restored, info) = load(temp.path(), "half-day", &original)?;
    assert_eq!(restored.resample, view.resample);
    assert_eq!(restored.resample_input, view.resample_input);
    assert_eq!(info.fields[0].nt(), 2);
    assert_eq!(
        info.fields[0].times[restored.t],
        original.fields[0].times[6]
    );
    assert!(restored_scope(&restored)?.is_some());
    let next = engine.frame(&restored, &mut |_, _| Ok(()))?;
    verify(temp.path(), "half-day", &info, &next)?;
    assert_eq!(next.layers[0].values, frame.layers[0].values);
    restored.resample_input = None;
    assert!(restored_scope(&restored)?.is_none());
    restored.resample_input = view.resample_input;
    restored.resample.as_mut().unwrap().method = Method::Sum;
    assert!(restored_scope(&restored)?.is_none());
    Ok(())
}

fn sample() -> (Description, Description, Frame) {
    let t = Meta {
        name: "t".into(),
        units: "K".into(),
        lon: vec![60., 90., 120.],
        lat: vec![-10., 0., 10.],
        times: (1..=5)
            .map(|d| Stamp::parse(&format!("2025-01-{d}"), Default::default()).unwrap())
            .collect::<Vec<_>>()
            .into(),
        levels: vec![1000., 925., 850., 700.],
        z_unit: "hPa".into(),
        ..Default::default()
    };
    let mut q = t.clone();
    q.name = "q".into();
    std::sync::Arc::make_mut(&mut q.times).remove(0);
    q.levels = vec![925., 850.];
    let original = Description {
        inventory: Default::default(),
        revision: 42,
        fields: vec![t, q],
        sources: vec!["t.nc".into(), "q.nc".into()],
        warnings: vec![],
        registered: vec![],
        remote: true,
        host: "server".into(),
        cwd: "/work".into(),
    };
    // 2変数を重ねた後で、表示期間を絞って平年偏差の断面に切り替える。
    let mut info = original.clone();
    for field in &mut info.fields {
        field.times = original.fields[0].times[2..=3].to_vec().into();
        field.levels = vec![925., 850.];
    }
    let frame = Frame {
        view: View {
            shared: vec![0, 1],
            time_limits: Some([1, 2]),
            t: 1,
            z: 1,
            axes: [Axis::Lon, Axis::Time],
            picks: [None, Some(Pick::Mean(0, 1)), None, Some(Pick::Point(1))],
            op: Operation::Anomaly,
            smooth: true,
            ..Default::default()
        },
        layers: vec![Layer {
            min: -4.8,
            max: 2.1,
            reference_years: vec![1991, 1992],
            ..Default::default()
        }],
        ..Default::default()
    };
    (original, info, frame)
}

#[test]
fn contour_style_defaults_and_v3_views_migrate() -> Result<()> {
    assert_eq!(ContourStyle::default().width, 0.85);
    assert_eq!(ContourStyle::default().color, [0; 3]);
    assert!(ContourStyle::default().labels);
    assert!(ContourStyle::WIDTH.contains(&0.85));
    assert!(!ContourStyle::WIDTH.contains(&0.1));

    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let (original, info, mut frame) = sample();
    frame.view.vectors.spacing = 55.;
    let (series, metadata) = inputs(&original, &frame.view)?;
    let record = Preset {
        revision: original.revision,
        series,
        metadata,
        view: OldView::capture(frame.view.clone(), (), (), (false, false)),
        position: position(&frame.view, &info.fields[frame.view.var])?,
        legends: legends(&info, &frame)?,
    };
    let data = bincode::serialize(&record)?;
    let mut bytes = Vec::with_capacity(HEADER + data.len());
    bytes.extend_from_slice(V3);
    bytes.extend_from_slice(&hash(&data).to_le_bytes());
    bytes.extend_from_slice(&data);
    fs::write(dir.join("legacy.qlv"), bytes)?;

    let (mut restored, _) = load(dir, "legacy", &original)?;
    let bounds = restored.restored_scale.take().unwrap();
    assert!(bounds.aggregate);
    assert_eq!(bounds.layers[0].colors, [-4.8, 2.1]);
    assert_eq!(bounds.layers[0].observed, Some([-4.8, 2.1]));
    assert!(!bounds.layers[0].trimmed);
    assert_eq!(restored, frame.view);
    assert_eq!(restored.contours, ContourStyle::default());

    frame.view.contours.width = 0.1;
    assert_eq!(
        save(dir, "invalid", &original, &info, &frame)
            .unwrap_err()
            .to_string(),
        INVALID
    );
    frame.view.contours.width = ContourStyle::default().width;
    frame.view.grid.width = 0.1;
    assert_eq!(
        save(dir, "invalid-grid", &original, &info, &frame)
            .unwrap_err()
            .to_string(),
        INVALID
    );
    Ok(())
}

#[test]
fn v4_views_migrate_to_the_default_grid_style() -> Result<()> {
    let temp = tempfile::tempdir()?;
    // 主変数は24時刻、重ね描きの共通部分は4時刻。旧版では後者を全量集計した。
    let (mut original, _, mut frame) = sample();
    original.fields[0].times = (1..=24)
        .map(|d| Stamp::parse(&format!("2025-01-{d}"), Default::default()).unwrap())
        .collect::<Vec<_>>()
        .into();
    frame.view.time_limits = None;
    frame.view.axes = [Axis::Lon, Axis::Lat];
    frame.view.picks = Default::default();
    let info = aligned(&original, &frame.view)?;
    assert_eq!(info.fields[0].nt(), 4);
    let (series, metadata) = inputs(&original, &frame.view)?;
    let record = Preset {
        revision: original.revision,
        series,
        metadata,
        view: View4 {
            base: OldView::capture(frame.view.clone(), (), (), (false, false)),
            contours: frame.view.contours,
        },
        position: position(&frame.view, &info.fields[frame.view.var])?,
        legends: legends(&info, &frame)?,
    };
    let data = bincode::serialize(&record)?;
    let mut bytes = Vec::with_capacity(HEADER + data.len());
    bytes.extend_from_slice(V4);
    bytes.extend_from_slice(&hash(&data).to_le_bytes());
    bytes.extend_from_slice(&data);
    fs::write(temp.path().join("legacy-v4.qlv"), bytes)?;

    let (restored, _) = load(temp.path(), "legacy-v4", &original)?;
    assert_eq!(restored.contours, frame.view.contours);
    assert_eq!(restored.grid, crate::view::GridStyle::default());
    let mut current = frame.clone();
    current.view = restored;
    current.layers[0].sampled = true;
    current.layers[0].max = 1.;
    apply_scale(&mut current)?;
    assert!(!current.layers[0].sampled);
    assert_eq!(current.layers[0].max, frame.layers[0].max);
    verify(temp.path(), "legacy-v4", &info, &current)?;
    Ok(())
}

#[test]
fn v5_preserves_saved_color_scope_after_removing_weight_switches() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (original, info, mut frame) = sample();
    frame.view.grid.enabled = true;
    frame.view.land = crate::view::Land::Color([4, 25, 79]);
    frame.view.vertical_factor = 2.;
    frame.view.range_at = Some(1);
    let layer = &mut frame.layers[0];
    layer.sampled = true;
    layer.color_min = Some(-17.9);
    layer.color_max = Some(17.6);
    layer.values = vec![-4.8, 0., 2.1].into();
    let (series, metadata) = inputs(&original, &frame.view)?;
    let mut old = View5Or6::capture(frame.view.clone(), (true, true));
    // この標本を両スイッチ有効で v5 に保存したときの実測値。現在のキーから生成しない。
    old.restored_scale = Some(std::sync::Arc::new(RestoredScale {
        scope: 3_161_968_068_622_800_826,
        layers: vec![LayerScale {
            colors: [-17.9, 17.6],
            trimmed: false,
            observed: Some([-4.8, 2.1]),
        }],
        aggregate: false,
        wind: None,
    }));
    let record = Preset {
        revision: original.revision,
        series,
        metadata,
        view: old,
        position: position(&frame.view, &info.fields[0])?,
        legends: legends(&info, &frame)?,
    };
    let data = bincode::serialize(&record)?;
    let bytes = [V5.as_slice(), &hash(&data).to_le_bytes(), &data].concat();
    let path = temp.path().join("v5.qlv");
    fs::write(&path, &bytes)?;
    let (restored, info) = load(temp.path(), "v5", &original)?;
    assert_eq!(restored.analysis, crate::analysis::Analysis::None);
    assert!(restored_scope(&restored)?.is_some());
    frame.view = restored;
    apply_scale(&mut frame)?;
    verify(temp.path(), "v5", &info, &frame)?;
    assert_eq!(fs::read(path)?, bytes);
    Ok(())
}

#[test]
fn section_restores_real_coordinates_and_automatic_intervals() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let (original, info, mut frame) = sample();
    save(dir, "1月の偏差", &original, &info, &frame)?;
    let saved = read(dir, "1月の偏差", &info)?;
    assert_eq!(saved.position.time, Some(original.fields[0].times[3]));
    assert_eq!(saved.position.level, Some(850.));
    assert_eq!(saved.position.picks[1], Some([-10., 0.]));
    let scale = &saved.legends[0].scale;
    assert!(scale.ticks.contains(&0.) && !scale.levels.contains(&0.));
    let (view, restored) = load(dir, "1月の偏差", &original)?;
    assert_eq!(view, frame.view);
    assert_eq!(restored.fields, info.fields);
    verify(dir, "1月の偏差", &restored, &frame)?;
    frame.layers[0].max = 20.;
    assert!(verify(dir, "1月の偏差", &restored, &frame).is_err());
    Ok(())
}

#[test]
fn rain_map_and_missing_contours_without_time_or_z() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let (mut info, _, mut frame) = sample();
    for m in &mut info.fields {
        std::sync::Arc::make_mut(&mut m.times).clear();
        m.levels.clear();
        m.z_unit.clear();
    }
    info.fields[0].name = "precipitation".into();
    info.fields[0].units = "mm/h".into();
    frame.view = View {
        overlay: Some(1),
        ..Default::default()
    };
    frame.layers = vec![
        Layer {
            min: 0.,
            max: 141.,
            ..Default::default()
        },
        Layer {
            var: 1,
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            ..Default::default()
        },
    ];
    save(dir, "rain", &info, &info, &frame)?;
    let saved = read(dir, "rain", &info)?;
    assert_eq!(saved.position.time, None);
    assert_eq!(saved.position.level, None);
    assert_eq!(
        saved.legends[0].scale.levels,
        [0., 0.2, 1., 5., 10., 20., 30., 50., 80., 141.]
    );
    assert!(saved.legends[1].scale.levels.is_empty());
    let (view, restored) = load(dir, "rain", &info)?;
    assert_eq!(view, frame.view);
    verify(dir, "rain", &restored, &frame)
}

#[test]
fn refuse_changed_inputs_and_wrong_period() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let (mut original, info, frame) = sample();
    assert!(save(dir, "x", &original, &original, &frame).is_err());
    save(dir, "x", &original, &info, &frame)?;
    original.revision += 1;
    assert_eq!(load(dir, "x", &original).unwrap_err().to_string(), UPDATED);
    original.revision -= 1;
    original.fields[1].variant = "member 2".into();
    assert_eq!(load(dir, "x", &original).unwrap_err().to_string(), SERIES);
    original.fields[1].variant.clear();
    std::sync::Arc::make_mut(&mut original.fields[1].times).remove(0);
    assert_eq!(load(dir, "x", &original).unwrap_err().to_string(), COORDS);
    Ok(())
}

#[test]
fn list_named_views_and_protect_existing_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = &temp.path().join("views");
    let (original, info, mut frame) = sample();
    assert!(names(dir)?.is_empty());
    assert!(save(dir, "../x", &original, &info, &frame).is_err());
    save(dir, "b", &original, &info, &frame)?;
    frame.view.smooth = false;
    assert_eq!(
        save(dir, "b", &original, &info, &frame)
            .unwrap_err()
            .to_string(),
        EXISTS
    );
    assert!(load(dir, "b", &original)?.0.smooth);
    save(dir, "a", &original, &info, &frame)?;
    std::os::unix::fs::symlink(dir.join("a.qlv"), dir.join("other.qlv"))?;
    assert!(load(dir, "other", &original).is_err());
    assert_eq!(names(dir)?, ["a", "b"]);
    let mut bytes = fs::read(dir.join("a.qlv"))?;
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(dir.join("a.qlv"), bytes)?;
    assert!(load(dir, "a", &original).is_err());
    Ok(())
}

#[test]
fn v4_restores_series_zoom_filters_and_display_settings() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let mut engine = crate::engine::Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let original = engine.info.clone();
    let m = &original.fields[0];
    let mut view = crate::series::make(
        &View::default(),
        m,
        Pick::Mean(0, 3),
        Pick::Point(15),
        Pick::Point(1),
    )?;
    let times = Axis::Time.coords(m);
    view.zoom[Axis::Time as usize] = Some([times[1], times[4]]);
    view.transform.unit = Some("°C".into());
    view.transform.factor = -2.;
    view.transform.offset = 1.5;
    view.vectors.spacing = 55.;
    view.vectors.length = 1.2;
    view.filters
        .apply_command(&["time", "lanczos", "lowpass", "24h"])?;
    view.vectors.color = Some([20, 70, 120]);
    view.contours = ContourStyle {
        width: 1.7,
        color: [12, 34, 56],
        labels: false,
    };
    let frame = engine.frame(&view, &mut |_, _| Ok(()))?;
    save(dir, "series", &original, &engine.info, &frame)?;
    assert!(fs::read(dir.join("series.qlv"))?.starts_with(MAGIC));
    let (restored, info) = load(dir, "series", &original)?;
    assert_eq!(
        View {
            restored_scale: None,
            ..restored.clone()
        },
        view
    );
    let next = engine.frame(&restored, &mut |_, _| Ok(()))?;
    verify(dir, "series", &info, &next)?;
    assert_eq!(frame.layers[0].values, next.layers[0].values);
    Ok(())
}

#[test]
fn v1_preserves_units_contours_and_stats_without_rewriting() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let (mut original, _, mut frame) = sample();
    original.fields[0].units = "°C".into();
    original.fields[1].units = "kg kg**-1".into();
    // 同じ sample() の気温偏差、手動階級の比湿、気温に比湿を重ねた図を 0.1.0 で保存。
    let humidity = include_bytes!("v1/humidity.qlv");
    fs::write(dir.join("q.qlv"), humidity)?;
    fs::write(dir.join("t.qlv"), include_bytes!("v1/temperature.qlv"))?;
    fs::write(dir.join("tq.qlv"), include_bytes!("v1/overlay.qlv"))?;
    let (q, info) = load(dir, "q", &original)?;
    assert_eq!(q.transform.unit.as_deref(), Some("native"));
    assert_eq!(q.levels, Some([0., 0.005, 0.001]));
    assert_eq!(
        read(dir, "q", &info)?.legends[0].scale.extend,
        [false, true]
    );
    let mut q_frame = Frame {
        view: q,
        layers: vec![Layer {
            var: 1,
            min: 0.,
            max: 0.02,
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::units::apply(&info.fields, &mut q_frame)?;
    verify(dir, "q", &info, &q_frame)?;
    q_frame.layers[0].max = 0.021;
    assert_eq!(
        verify(dir, "q", &info, &q_frame).unwrap_err().to_string(),
        SCALE
    );
    let (t, info) = load(dir, "t", &original)?;
    assert_eq!(crate::units::unit(&info.fields[0], &t, 0), "K");
    frame.view = t;
    verify(dir, "t", &info, &frame)?;
    let (tq, info) = load(dir, "tq", &original)?;
    assert_eq!(crate::units::unit(&info.fields[1], &tq, 1), "kg kg⁻¹");
    assert_eq!(fs::read(dir.join("q.qlv"))?, humidity);
    // 検査値が正しくても、保存時の配色を再現できなければ開かない。
    let mut other = *humidity;
    let i = other.windows(6).position(|s| s == b"kochi.").unwrap();
    other[i] = b'x';
    let checksum = hash(&other[HEADER..]);
    other[4..HEADER].copy_from_slice(&checksum.to_le_bytes());
    fs::write(dir.join("other.qlv"), other)?;
    assert_eq!(
        load(dir, "other", &original).unwrap_err().to_string(),
        SCALE
    );
    Ok(())
}

#[test]
fn manual_zero_band_is_not_a_legacy_auto_scale() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (original, info, mut frame) = sample();
    frame.layers[0].min = -17.9;
    frame.layers[0].max = 17.6;
    frame.view.levels = Some([-20., 20., 5.]);
    save(temp.path(), "manual", &original, &info, &frame)?;
    let (loaded, _) = load(temp.path(), "manual", &original)?;
    assert_eq!(loaded.levels, frame.view.levels);
    assert!(loaded.restored_scale.is_none());
    frame.view = loaded;
    verify(temp.path(), "manual", &info, &frame)
}

#[test]
fn saved_seven_band_anomaly_keeps_its_original_levels() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (original, info, mut frame) = sample();
    frame.layers[0].min = -17.9;
    frame.layers[0].max = 17.6;
    let levels = |f: &Frame| render::scale(f, &info.fields, 0).map(|s| s.levels);
    assert_eq!(levels(&frame)?.len(), 12);
    // 以前の自動階級を使った図を保存し、現在の設定で開き直す。
    let mut saved = Preset {
        revision: original.revision,
        series: vec![],
        metadata: 0,
        view: frame.view.clone(),
        position: position(&frame.view, &info.fields[0])?,
        legends: legends(&info, &frame)?,
    };
    saved.remember_scale(true, None)?;
    frame.view = saved.view;
    let old = [-20., -15., -10., -5., 5., 10., 15., 20.];
    assert_eq!(levels(&frame)?, old);
    save(temp.path(), "legacy", &original, &info, &frame)?;
    (frame.view, _) = load(temp.path(), "legacy", &original)?;
    apply_scale(&mut frame)?;
    verify(temp.path(), "legacy", &info, &frame)?;
    assert_eq!(levels(&frame)?, old);
    frame.view.restored_scale = None;
    assert_eq!(levels(&frame)?.len(), 12);
    Ok(())
}

#[test]
fn restore_color_reference_without_losing_the_observed_extremes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (original, info, mut frame) = sample();
    frame.view.grid.enabled = true;
    frame.view.land = crate::view::Land::Color([4, 25, 79]);
    let layer = &mut frame.layers[0];
    layer.sampled = true;
    layer.trimmed = true;
    layer.min = -250.;
    layer.max = 21.;
    layer.color_min = Some(-2.1);
    layer.color_max = Some(2.2);
    layer.values = vec![-250., 0., 21.].into();
    save(temp.path(), "outside", &original, &info, &frame)?;
    let (view, _) = load(temp.path(), "outside", &original)?;
    let view: View = bincode::deserialize(&bincode::serialize(&view)?)?;
    assert_eq!(view.grid, frame.view.grid);
    assert_eq!(view.land, frame.view.land);
    let mut reopened = frame.clone();
    reopened.view = view;
    let layer = &mut reopened.layers[0];
    layer.trimmed = false;
    layer.min = -500.;
    layer.max = 123.;
    layer.color_min = Some(-7.);
    layer.color_max = Some(8.);
    apply_scale(&mut reopened)?;
    assert!(reopened.layers[0].trimmed);
    assert_eq!(reopened.layers[0].min, -500.);
    assert_eq!(reopened.layers[0].color_max, Some(2.2));
    verify(temp.path(), "outside", &info, &reopened)?;
    // 再開した時刻の実測値と、色の基準面での実測値は別々に保持する。
    assert_eq!(
        reference_range(&reopened.view, &reopened.layers[0]),
        Some([-250., 21.])
    );
    save(temp.path(), "again", &original, &info, &reopened)?;
    let (again, _) = load(temp.path(), "again", &original)?;
    assert_eq!(
        reference_range(&again, &reopened.layers[0]),
        Some([-250., 21.])
    );
    // 短い系列では全期間の極値を使って両端の extend を再現する。
    frame.layers[0].sampled = false;
    save(temp.path(), "short", &original, &info, &frame)?;
    let (short, _) = load(temp.path(), "short", &original)?;
    let mut all = reopened.clone();
    all.view = short;
    apply_scale(&mut all)?;
    assert!(!all.layers[0].sampled);
    assert_eq!([all.layers[0].min, all.layers[0].max], [-250., 21.]);
    verify(temp.path(), "short", &info, &all)?;
    let mut changed = reopened.clone();
    changed.view.transform.factor = 2.;
    changed.layers[0].color_max = Some(8.);
    apply_scale(&mut changed)?;
    assert_eq!(changed.layers[0].color_max, Some(8.));
    reopened.view.range_region = Some([115., 165., 0., 60.]);
    reopened.layers[0].color_max = Some(8.);
    apply_scale(&mut reopened)?;
    assert_eq!(reopened.layers[0].color_max, Some(8.));
    Ok(())
}
