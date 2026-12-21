use super::*;

#[test]
fn shorthand_validation_is_offline() -> anyhow::Result<()> {
    crate::catalog::validate(&["-g".into(), "era5".into(), "q,u,v".into(), "all".into()])?;
    crate::catalog::validate(&["era5".into(), "other.nc".into()])?;
    for args in [
        vec!["-g".into(), "era5".into(), "q,u,v".into(), "all".into()],
        vec!["-g".into(), "era5".into()],
        vec!["-g".into(), "era5".into(), "q,u,v".into()],
        vec![
            "-g".into(),
            "era5".into(),
            "t".into(),
            "2022-12-31T00:00Z".into(),
        ],
        vec![
            "-g".into(),
            "era5".into(),
            "t".into(),
            "2022-12-31T00:00Z..2023-01-01T00:00Z".into(),
        ],
        vec![
            "-g".into(),
            "era5".into(),
            "t".into(),
            "2022-12-31/2023-01-01".into(),
        ],
        vec![
            "-g".into(),
            "era5".into(),
            "--vars".into(),
            "{t, q}".into(),
            "--range".into(),
            "2022-12-31T00:00Z".into(),
            "2022-12-31T23:00Z".into(),
        ],
    ] {
        validate(&args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
    }
    for args in [
        vec!["-g".into()],
        vec!["-g".into(), "other".into()],
        vec!["era5".into()],
        vec![
            "-g".into(),
            "era5".into(),
            "all".into(),
            "2000-01-01".into(),
        ],
        vec!["-g".into(), "era5".into(), "all".into(), "all".into()],
        vec!["-g".into(), "era5".into(), "rain".into()],
        vec!["-g".into(), "era5".into(), "--unknown".into()],
        vec!["-g".into(), "era5".into(), "2022-12-31T00:00Z..".into()],
    ] {
        assert!(validate(&args).is_err(), "{args:?}");
    }
    Ok(())
}

#[test]
fn invalid_field_and_invalid_date_have_distinct_diagnostics() {
    let field = validate(&["-g".into(), "era5".into(), "not_a_field".into()])
        .unwrap_err()
        .to_string();
    assert!(field.contains("ERA5 の変数を確認してください"), "{field}");

    let date = validate(&["-g".into(), "era5".into(), "2025-not-a-date".into()])
        .unwrap_err()
        .to_string();
    assert!(date.contains("日時は"), "{date}");
}

#[test]
#[ignore = "uses the public ARCO-ERA5 store; run explicitly for live QA"]
fn opens_one_live_arco_plane() -> anyhow::Result<()> {
    let args = vec![
        "-g".into(),
        "era5".into(),
        "t".into(),
        "2022-12-31T00:00Z".into(),
    ];
    let catalog = open(&args, &|| Ok(()))?;
    assert_eq!(catalog.fields.len(), 1);
    assert!(catalog.fields[0].paths.is_empty());
    assert_eq!(catalog.fields[0].meta.lon.len(), 1440);
    assert_eq!(catalog.fields[0].meta.lat.len(), 721);
    assert_eq!(catalog.fields[0].meta.levels.len(), 37);
    let mut source = catalog.fields.into_iter().next().unwrap();
    assert_eq!(source.meta.levels.first(), Some(&1000.));
    assert_eq!(source.meta.lat.first(), Some(&-90.));
    assert_eq!(source.meta.lon.first(), Some(&0.));
    let values = source.reader.read(0, 0)?;
    // 2022-12-31 00 UTC, 1000 hPa。独立に用意した WeatherBench2 標本の同一地点。
    for (lat, expected) in [
        (90., 253.95296),
        (36., 281.15808),
        (0., 299.7569),
        (-25., 295.9214),
        (-90., 263.65826),
    ] {
        let x = values[((lat + 90.) * 4.) as usize * 1440 + 660];
        assert!(
            (x - expected).abs() < 0.02,
            "{lat}° 165°E: {x} != {expected}"
        );
    }
    assert_eq!(values.len(), 721 * 1440);
    assert!(values.iter().filter(|x| x.is_finite()).count() > values.len() / 2);
    Ok(())
}

#[test]
fn coverage_separates_final_data_and_era5t() -> anyhow::Result<()> {
    let date = |s| Stamp::parse(s, Calendar::Gregorian);
    let start = date("1940-01-01")?;
    let final_time = date("2026-09-30T23:00Z")?;
    let latest = date("2026-12-13T23:00Z")?;
    let dates = |p: Period| p.dates(start, final_time, latest);
    assert_eq!(dates(Period::All)?, (start, latest));
    assert_eq!(dates(Period::Final)?, (start, final_time));
    assert_eq!(dates(Period::Recent)?, (date("2026-09-30")?, final_time));
    assert!(dates(Period::Dates(final_time, date("2026-12-14")?)).is_err());
    let half = date("2026-01-01T00:30Z")?;
    assert!(dates(Period::Dates(half, half)).is_err());
    Ok(())
}

#[test]
fn selection_before_read_and_adding_layers_keep_the_period() -> Result<()> {
    let args = ["-g", "era5", "all"].map(String::from);
    let (selected, choices) = selection(&args)?;
    assert!(selected.is_empty());
    assert_eq!(choices.len(), 11);
    for name in choices {
        let f = FieldName::parse(&name).unwrap();
        assert_eq!(FieldName::parse(f.array()), Some(f));
    }
    let one = extend(&args, &["temperature".to_owned()])?;
    let more = extend(&one, &["q".into(), "u".into(), "v".into()])?;
    let req = parse_request(&more)?;
    assert_eq!(req.period, Period::All);
    assert_eq!(selection(&more)?.0, ["t", "q", "u", "v"]);
    assert!(extend(&more, &["none".into()]).is_err());
    assert!(extend(&more, &["q".into()]).is_err());
    Ok(())
}

#[test]
fn selected_cloud_sources_share_the_period_axis() -> Result<()> {
    let times = Arc::new(vec![
        Stamp::parse("2025-01-01", Calendar::Gregorian)?,
        Stamp::parse("2025-01-01T01:00Z", Calendar::Gregorian)?,
    ]);
    let coordinates = zarr::Coordinates {
        lon: vec![0.],
        lat: vec![0.],
        levels: vec![1000.],
    };
    let session = Arc::new(Session {
        base: String::new(),
        fields: vec![],
        first_time: 0,
        times: times.len(),
        levels: 1,
        regular: false,
        queue: Mutex::default(),
        input: Default::default(),
        provisional: Default::default(),
        last_final: 0,
        layouts: Default::default(),
    });
    let attrs = || zarr::FieldAttrs {
        long_name: String::new(),
        standard_name: String::new(),
        units: String::new(),
    };
    let q = make_source(
        FieldName("q", "specific_humidity"),
        attrs(),
        times.clone(),
        &coordinates,
        session.clone(),
    )?;
    let u = make_source(
        FieldName("u", "u_component_of_wind"),
        attrs(),
        times.clone(),
        &coordinates,
        session,
    )?;
    assert!(Arc::ptr_eq(&q.meta.times, &u.meta.times));
    assert!(Arc::ptr_eq(&q.meta.times, &times));
    Ok(())
}

fn regional_session() -> Session {
    Session {
        base: String::new(),
        fields: vec![],
        first_time: 0,
        times: 24,
        levels: 37,
        regular: true,
        queue: Mutex::default(),
        input: Default::default(),
        provisional: Default::default(),
        last_final: 0,
        layouts: Default::default(),
    }
}

#[test]
fn extending_a_selection_reuses_planes_only_for_the_same_archive() {
    let current = Ahead::default();
    let previous = Ahead::default();
    let q = FieldName("q", "specific_humidity");
    let z = FieldName("z", "geopotential");
    let session = Arc::new(Session {
        fields: vec![q],
        ..regional_session()
    });
    previous.attach(&session);
    let next = || Session {
        fields: vec![q, z],
        ..regional_session()
    };
    let accepts = |s| {
        let next = Arc::new(s);
        current.attach(&next);
        current.extends(&previous)
    };
    assert!(accepts(next()));
    assert!(!accepts(Session {
        fields: vec![z, q],
        ..next()
    }));
    assert!(!accepts(Session {
        first_time: 1,
        ..next()
    }));
    let mut updated = next();
    updated.provisional.cache_epoch = Some(1);
    assert!(!accepts(updated));
}

#[test]
fn main_region_prefetch_uses_the_same_rows_as_display() {
    let session = regional_session();
    let view = crate::view::View {
        range_region: Some([120., 160., 20., 50.]),
        region: [120., 160., 20., 50.],
        ..Default::default()
    };
    assert_eq!(session.main_rows(&view), Some(438..563));
    assert_eq!(session.packed_main_rows(&view), Some(158..283));
    assert!(session.main_rows(&crate::view::View::default()).is_none());
    let mut averaged = view;
    averaged.picks[crate::view::Axis::Time as usize] = Some(crate::view::Pick::Mean(0, 1));
    assert!(session.main_rows(&averaged).is_none());
}

#[test]
fn suffix_reads_only_the_uncovered_prefix_of_the_last_layer() -> Result<()> {
    let no_more =
        |_, _| -> Result<Vec<u8>> { panic!("取得済みのデータを再要求した") };
    let packed = (7, 12);
    assert_eq!(
        last_layer(packed, 12, b"56789AB", no_more)?.as_ref(),
        b"789AB"
    );
    assert_eq!(
        last_layer(packed, 12, b"789AB", no_more)?.as_ref(),
        b"789AB"
    );
    let bytes = last_layer(packed, 12, b"9AB", |from, to| {
        assert_eq!((from, to), (7, 8));
        Ok(b"78".to_vec())
    })?;
    assert_eq!(bytes.as_ref(), b"789AB");
    assert!(last_layer(packed, 13, b"9AB", no_more).is_err());
    assert!(last_layer(packed, 12, b"9AB", |_, _| Ok(vec![1])).is_err());
    Ok(())
}

#[test]
fn source_names_identify_the_actual_store_without_url_credentials() {
    assert_eq!(public_url(BASE_URL), BASE_URL);
    assert_eq!(
        public_url("https://name:password@data.example/era5/?key=token"),
        "https://data.example/era5"
    );
    assert_eq!(public_url("http://localhost:9000"), "http://localhost:9000");
}
