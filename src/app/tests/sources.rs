use super::*;
use crate::app::sources::{Role, Want};
use crate::catalog::Inventory;

#[test]
fn cloud_opens_the_inventory_and_defers_the_first_plane() -> Result<()> {
    let args = ["-g", "era5", "all"].map(String::from);
    let info = Arc::new(Engine::open(&args, true, None)?.info);
    assert!(info.fields.is_empty());
    let mut c = Control::new(info, Config::default(), History::default());
    assert!(!c.chosen);
    let p = c.prompt(0);
    assert!(p.menu.iter().any(|s| s == "q"));
    assert!(p.menu.iter().any(|s| s == "z"));
    assert_eq!(p.menu[0], "t");
    assert!(p.menu.iter().all(|s| !s.contains("(u, v)")));
    assert!(p.rows.iter().all(|r| r.detail == "contourf"));
    c.key(Down, 1)?;
    assert!(matches!(c.key(Enter,1)?, Effect::Extend(req) if req.names==["q"]));
    let mut s = Session::before_window_args(&args)?;
    s.event(Event::Resize {
        width: 1100,
        height: 700,
        fixed: 0,
        gained: 0,
        scale: 1.,
    })?;
    s.snapshot("variables")?;
    let c = &mut s.app.c;
    let Effect::Extend(req) = c.key(Enter, 1)? else {
        panic!("変数の読み込みが必要");
    };
    assert_eq!(req.names, ["t"]);
    let mut info = fields(&["t"], &[])?;
    info.inventory = s.app.c.info.inventory.clone();
    s.app.extended(Arc::new(info), req)?;
    assert!(s.app.c.chosen);
    assert_eq!(s.app.c.panels.last().unwrap().id, Menu::InitialLayers);
    assert_eq!(
        s.app.c.prompt(s.app.c.active).menu,
        ["すぐ描く", "等値線を重ねる", "ベクトルを重ねる"]
    );
    s.event(Event::Tick)?;
    s.snapshot("initial-layers")?;
    Ok(())
}

#[test]
fn initial_layer_choice_is_separate_and_can_extend_a_contour() -> Result<()> {
    let mut info = fields(&["t"], &[])?;
    info.inventory = Inventory::Dataset {
        name: "era5".into(),
        vars: ["t", "q", "u", "v"]
            .map(|name| (name.into(), name.into()))
            .to_vec(),
    };
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    c.open(Menu::InitialLayers);
    let prompt = c.prompt(c.active);
    assert_eq!(
        prompt.menu,
        ["すぐ描く", "等値線を重ねる", "ベクトルを重ねる"]
    );
    assert_eq!(prompt.footer, None);

    c.key(Down, 1)?;
    c.key(Enter, 1)?;
    assert_eq!(c.panels.last().unwrap().id, Menu::ContourVar);
    let p = c.prompt(c.active);
    assert!(p.menu.iter().any(|name| name == "q"));
    let row = p
        .rows
        .iter()
        .position(|hint| hint.key == "overlay q")
        .context("contour candidate q is missing")?;
    c.key(Paste(format!(":{}", row + 1)), 1)?;
    let effect = c.key(Enter, 1)?;
    assert!(matches!(effect, Effect::Extend(want) if want.names == ["q"]));

    let mut next = fields(&["t", "q"], &[])?;
    next.inventory = Inventory::Dataset {
        name: "era5".into(),
        vars: ["t", "q", "u", "v"]
            .map(|name| (name.into(), name.into()))
            .to_vec(),
    };
    c.original = Arc::new(next.clone());
    c.info = Arc::new(next);
    let effect = c.request_vars(Want {
        role: Role::Contour,
        names: vec!["q".into()],
    })?;
    assert!(matches!(effect, Effect::Draw));
    assert!(c.panels.is_empty());
    assert_eq!(c.view.layers(), [0, 1]);
    Ok(())
}

#[test]
fn vars_keeps_section_picks_zoom_time_and_region() -> Result<()> {
    let info = fields(&["t", "q", "z"], &[])?;
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    c.submit_line("vars t")?;
    let lat = c.m().lat[c.m().lat.len() / 2].to_string();
    let lev = c.m().levels[0].to_string();
    c.section([Axis::Lon, Axis::Time], &[lat, lev])?;
    let before = c.view.clone();
    c.submit_line("vars q")?;
    assert_eq!(c.view.axes, before.axes);
    assert_eq!(c.view.picks, before.picks);
    assert_eq!(c.view.zoom, before.zoom);
    assert_eq!(c.view.t, before.t);
    assert_eq!(c.view.z, before.z);
    assert_eq!(c.view.region, before.region);
    Ok(())
}

#[test]
fn vars_from_time_series_keeps_wind_pair_choices_and_switches_to_map() -> Result<()> {
    let mut info = fields(&["t", "u", "v"], &[])?;
    info.inventory = Inventory::Dataset {
        name: "era5".into(),
        vars: ["t", "u", "v"]
            .map(|name| (name.into(), name.into()))
            .to_vec(),
    };
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    c.submit_line("vars t")?;
    let lon = c.m().lon[0].to_string();
    let lat = c.m().lat[0].to_string();
    c.submit_line(&format!("ts {lon} {lat}"))?;
    assert!(c.view.series);
    assert!(c.field_completions("vars u ").contains(&"v".to_string()));
    assert!(c.submit_line("wind u v").is_err());

    c.submit_line("vars u v")?;
    assert!(c.view.map());
    assert!(!c.view.series);
    assert_eq!(c.view.layers(), [1, 2]);
    assert_eq!(c.view.mode, crate::view::Mode::Wind);
    Ok(())
}

#[test]
fn vars_from_time_series_matches_unread_wind_pair_and_keeps_wind_disabled() -> Result<()> {
    let mut info = fields(&["t"], &[])?;
    info.inventory = Inventory::Dataset {
        name: "era5".into(),
        vars: ["t", "u", "v"]
            .map(|name| (name.into(), name.into()))
            .to_vec(),
    };
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    let lon = c.m().lon[0].to_string();
    let lat = c.m().lat[0].to_string();
    c.submit_line(&format!("ts {lon} {lat}"))?;
    assert!(c.view.series);
    assert!(c.field_completions("vars u ").contains(&"v".to_string()));
    let effect = c.submit_line("vars u v")?;
    assert!(matches!(effect, Effect::Extend(want) if want.names == ["u", "v"]));
    assert!(c.submit_line("wind u v").is_err());
    Ok(())
}

#[test]
fn vars_in_section_preserves_saved_map_and_return_map_keeps_map_variable_style() -> Result<()> {
    let mut info = fields(&["t", "u", "v", "q"], &[])?;
    info.fields[3].units = "kg/kg".into();
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    c.submit_line("vars t u v")?;
    c.view.palette = Some("gray".into());
    c.view.levels = Some([1., 2., 3.]);
    c.view.transform = crate::units::Transform {
        unit: Some("K".into()),
        factor: 2.,
        offset: 3.,
        seconds: Some(3600.),
    };

    c.submit_line("region 110 175 10 60")?;
    let map = c.view.clone();
    let lat = c.m().lat[c.m().lat.len() / 2].to_string();
    c.submit_line(&format!("axes lon lev {lat} #2"))?;
    assert!(!c.view.map());
    c.submit_line("vars q")?;
    assert!(!c.view.map());
    assert_eq!(c.view.axes, [Axis::Lon, Axis::Z]);
    assert_eq!(c.map.as_ref().map(View::layers), Some(map.layers()));
    assert_eq!(c.map.as_ref().map(|v| v.t), Some(map.t));

    c.submit_line("axes map")?;
    assert!(c.view.map());
    assert_eq!(c.view.layers(), map.layers());
    assert_eq!(c.view.t, map.t);
    assert_eq!(c.view.region, map.region);
    assert_eq!(c.view.palette, map.palette);
    assert_eq!(c.view.levels, map.levels);
    assert_eq!(c.view.transform, map.transform);
    Ok(())
}

#[test]
fn vars_keeps_horizontal_vertical_section_when_only_level_count_differs() -> Result<()> {
    let mut info = fields(&["t", "q"], &[])?;
    info.fields[1].levels.truncate(2);
    info.fields[1].bounds_z.truncate(2);
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    c.submit_line("vars t")?;
    let lat = c.m().lat[c.m().lat.len() / 2].to_string();
    c.submit_line(&format!("axes lon lev {lat} #2"))?;
    assert_eq!(c.view.axes, [Axis::Lon, Axis::Z]);
    let fixed = c.view.picks;

    c.submit_line("vars q")?;

    assert_eq!(c.view.axes, [Axis::Lon, Axis::Z]);
    assert_eq!(c.view.picks, fixed);
    assert_eq!(c.m().levels.len(), 2);
    assert!(c.view.varies(Axis::Z));
    Ok(())
}

#[test]
fn layers_uses_a_separate_footer_for_keyboard_and_mouse() -> Result<()> {
    let info = fields(&["t"], &[])?;
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    c.open(Menu::Build);
    let p = c.prompt(c.active);
    assert!(p.menu.iter().all(|row| !row.starts_with("描画")));
    assert_eq!(p.footer.as_deref(), Some("この条件で描画"));
    assert_eq!(p.selected, p.menu.len());
    assert!(matches!(c.key(Enter, 1)?, Effect::Idle));
    c.open(Menu::Build);
    let panel = c.panels.last_mut().unwrap();
    assert!(matches!(
        panel.click(usize::MAX - 3),
        Some(Operation::Accept(false))
    ));
    Ok(())
}

#[test]
fn unmatched_layers_filter_cannot_confirm_the_footer() -> Result<()> {
    let info = fields(&["t"], &[])?;
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    c.open(Menu::Build);
    let n = c.panels.last().unwrap().prompt().menu.len();
    for _ in 0..n {
        c.key(Up, 1)?;
    }
    assert!(matches!(c.key(Enter, 1)?, Effect::Idle));
    assert_eq!(c.panels.last().unwrap().id, Menu::MainMode);

    c.key(Paste("pcolormesh".into()), 1)?;
    assert!(matches!(c.key(Enter, 1)?, Effect::Idle));
    assert_eq!(c.draft.mode, crate::view::Mode::Mesh);
    assert_eq!(c.panels.last().unwrap().id, Menu::Build);

    c.key(Paste("junk".into()), 1)?;
    assert!(c.prompt(c.active).menu.is_empty());
    assert!(c.prompt(c.active).footer.is_none());
    assert!(matches!(c.key(Enter, 1)?, Effect::Idle));
    assert_eq!(c.draft.mode, crate::view::Mode::Mesh);
    assert_eq!(c.panels.last().unwrap().id, Menu::Build);
    Ok(())
}

#[test]
fn single_field_offers_new_variables_and_overlay_roles() -> Result<()> {
    let mut info = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?.info;
    info.fields.truncate(1);
    info.fields[0].name = "t".into();
    info.inventory = Inventory::Dataset {
        name: "era5".into(),
        vars: ["t", "q", "z", "u", "v"]
            .map(|k| (k.into(), k.into()))
            .to_vec(),
    };
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    assert!(c.chosen);
    c.submit_line("vars")?;
    assert!(c.prompt(c.active).menu.iter().any(|s| s == "z"));
    c.key(Esc, 1)?;
    c.submit_line("layers")?;
    let p = c.prompt(c.active);
    assert!(p.menu.iter().any(|s| s.contains("水平風")));
    c.key(Esc, 1)?;
    for (line, want) in [
        ("vars z", vec!["z"]),
        ("overlay q", vec!["q"]),
        ("wind u v", vec!["u", "v"]),
    ] {
        assert!(matches!(c.submit_line(line)?, Effect::Extend(req) if req.names==want));
    }
    assert_eq!(c.m().name, "t");
    Ok(())
}

#[test]
fn keep_the_next_command_while_opening_even_if_it_contains_q() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.app.task = Some(extra::Task::Open);
    s.app.busy = true;
    let next = "overlay q"
        .chars()
        .map(Char)
        .chain([Enter])
        .map(|k| (k, 0))
        .collect::<std::collections::VecDeque<_>>();
    s.app.queued = next.clone();
    s.app.read_keys()?;
    assert!(!s.app.closed);
    assert_eq!(s.app.queued, next);
    Ok(())
}

fn fields(names: &[&str], keys: &[(&str, &str)]) -> Result<Description> {
    let mut info = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?.info;
    let template = &info.fields[0];
    info.fields = names
        .iter()
        .map(|&name| crate::model::Meta {
            name: name.into(),
            units: if name.starts_with(['u', 'v']) {
                "m/s"
            } else {
                "K"
            }
            .into(),
            standard_name: String::new(),
            long_name: String::new(),
            ..template.clone()
        })
        .collect();
    info.sources = vec!["test.nc".into(); names.len()];
    if !keys.is_empty() {
        info.inventory = Inventory::Dataset {
            name: "era5".into(),
            vars: keys.iter().map(|&(a, b)| (a.into(), b.into())).collect(),
        };
    }
    Ok(info)
}

#[test]
fn variable_commands_match_loaded_rows_and_preserve_only_requested_layers() -> Result<()> {
    let info = fields(&["t", "q", "z", "u", "v"], &[])?;
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    c.submit_line("vars t u v")?;
    c.submit_line("overlay q")?;
    c.submit_line("main z")?;
    assert_eq!(c.view.layers(), [2, 1, 3, 4]);
    for query in ["u v", "u,v", "vars u,v"] {
        let mut list = c.menu(Menu::Variables);
        list.key(Paste(query.into()));
        assert_eq!(list.key(Enter), c.menu_command("vars u v"), "{query}");
    }
    for (id, commands) in [
        (Menu::Variables, vec!["vars z", "vars u v", "vars q u v"]),
        (Menu::MainVar, vec!["main t"]),
        (Menu::ContourVar, vec!["overlay q", "overlay off"]),
        (Menu::WindVar, vec!["wind u v", "wind off"]),
    ] {
        let mut p = c.menu(id);
        for cmd in commands {
            let prompt = p.prompt();
            let i = prompt
                .rows
                .iter()
                .position(|r| r.key == cmd)
                .unwrap_or_else(|| panic!("{id:?} missing {cmd}"));
            p.select(i);
            let op = p.selected().unwrap();
            assert_eq!(c.menu_command(cmd), Some(op.clone()));
            p.key(Paste(cmd.into()));
            assert_eq!(p.key(Enter), Some(op));
            p.key(Esc);
        }
    }
    c.submit_line("main")?;
    assert_eq!(c.panels.last().unwrap().id, Menu::MainVar);
    c.key(Paste("main t".into()), 1)?;
    c.key(Enter, 1)?;
    assert_eq!(c.draft.layers(), [0, 1, 3, 4]);
    assert_eq!(c.view.var, 2);
    c.key(Enter, 1)?;
    assert_eq!(c.view.layers(), [0, 1, 3, 4]);
    c.submit_line("vars z")?;
    assert_eq!(c.view.layers(), [2]);
    Ok(())
}

#[test]
fn registered_names_and_wind_heights_are_available_before_reading() -> Result<()> {
    let keys = [
        ("temp", "t"),
        ("humid", "q"),
        ("east", "u"),
        ("north", "v"),
        ("u10", "u10"),
        ("v10", "v10"),
    ];
    let info = fields(&["t"], &keys)?;
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    for (cmd, expected) in [
        ("main q", vec!["humid"]),
        ("overlay q", vec!["humid"]),
        ("overlay humid", vec!["humid"]),
        ("wind u v", vec!["east", "north"]),
        ("wind u10 v10", vec!["u10", "v10"]),
    ] {
        assert!(matches!(c.submit_line(cmd)?, Effect::Extend(req) if req.names == expected));
    }
    c.submit_line("wind")?;
    let prompt = c.prompt(c.active);
    assert_eq!(
        prompt
            .rows
            .iter()
            .map(|r| r.key.as_str())
            .collect::<Vec<_>>(),
        ["wind off", "wind east north", "wind u10 v10"]
    );
    c.key(Esc, 1)?;
    c.key(Esc, 1)?;
    for cmd in [
        "wind u u",
        "wind u v10",
        "wind ,",
        "overlay ,",
        "overlay temp",
        "main t q",
    ] {
        assert!(c.submit_line(cmd).is_err(), "{cmd}");
    }
    c.submit_line("style contour")?;
    assert!(
        c.request_vars(crate::app::sources::Want {
            role: crate::app::sources::Role::Contour,
            names: vec!["humid".into()],
        })
        .is_err()
    );
    for cmd in ["overlay", "overlay q"] {
        assert!(c.submit_line(cmd).is_err(), "{cmd}");
        assert!(c.panels.is_empty());
    }
    Ok(())
}

#[test]
fn aliases_of_one_physical_variable_remain_distinct_candidates() -> Result<()> {
    let mut info = fields(&[], &[("model1", "t"), ("model1", "t"), ("model2", "t")])?;
    info.inventory = Inventory::Dataset {
        name: "mix".into(),
        vars: [("model1", "t"), ("model1", "t"), ("model2", "t")]
            .into_iter()
            .map(|(key, field)| (key.into(), field.into()))
            .collect(),
    };
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    let prompt = c.prompt(0);
    assert_eq!(prompt.menu, ["t  (model1)", "t  (model2)"]);
    assert_eq!(
        prompt
            .rows
            .iter()
            .map(|r| r.key.as_str())
            .collect::<Vec<_>>(),
        ["vars model1", "vars model2"]
    );
    assert!(matches!(
        c.submit_line("vars model2")?,
        Effect::Extend(want) if want.names == ["model2"]
    ));
    Ok(())
}

#[test]
fn adding_a_file_to_a_draft_keeps_previous_choices_until_plot() -> Result<()> {
    let mut s = Session::new()?;
    s.wait()?;
    s.app.c = Control::new(
        Arc::new(fields(&["t", "q"], &[])?),
        Config::default(),
        History::default(),
    );
    s.app.c.submit_line("vars t")?;
    s.command("overlay")?;
    s.keys([Char('q'), Enter, Paste("add".into()), Enter])?;
    assert_eq!(s.app.c.panels.last().unwrap().id, Menu::AddFile);
    s.app.extended(
        Arc::new(fields(&["t", "q", "u", "v"], &[])?),
        crate::app::sources::Want {
            role: crate::app::sources::Role::Path,
            names: vec!["uv.nc".into()],
        },
    )?;
    s.event(Event::Tick)?;
    s.snapshot("layer-draft")?;
    s.click_row(1)?;
    assert_eq!(s.app.c.panels.last().unwrap().id, Menu::MainVar);
    s.snapshot("layer-main")?;
    s.keys([Esc, Paste("style".into()), Enter])?;
    assert_eq!(s.app.c.panels.last().unwrap().id, Menu::MainMode);
    s.keys([Paste("style pcolormesh".into()), Enter])?;
    let c = &mut s.app.c;
    assert_eq!(c.view.layers(), [0]);
    assert_eq!(c.panels.last().unwrap().id, Menu::Build);
    assert_eq!(c.draft.layers(), [0, 1, 2, 3]);
    assert_eq!(c.draft.mode, crate::view::Mode::Mesh);
    c.key(Enter, 1)?;
    assert_eq!(c.view.layers(), [0, 1, 2, 3]);
    Ok(())
}

#[test]
fn ambiguous_and_non_token_names_use_their_row_instead_of_a_wrong_command() -> Result<()> {
    let info = fields(&["t", "t", "a b", "off"], &[])?;
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    let vars = c.prompt(c.active);
    assert_eq!(vars.rows[0].key, ":1");
    assert_eq!(vars.rows[1].key, ":2");
    assert_eq!(vars.rows[2].key, ":3");
    c.key(Paste(":2".into()), 1)?;
    c.key(Enter, 1)?;
    assert_eq!(c.view.var, 1);
    assert!(c.submit_line("vars t").is_err());
    c.submit_line("overlay")?;
    let p = c.prompt(c.active);
    assert_eq!(p.rows[0].key, "overlay off");
    assert_eq!(p.rows[3].key, ":4");
    c.key(Paste(":4".into()), 1)?;
    c.key(Enter, 1)?;
    c.key(Enter, 1)?;
    assert_eq!(c.view.overlay, Some(3));
    c.submit_line("overlay off")?;
    assert_eq!(c.view.overlay, None);
    Ok(())
}

#[test]
fn main_keeps_a_compatible_section_and_wind_candidates_need_real_wind_metadata() -> Result<()> {
    let mut info = fields(&["t", "q", "z", "u10", "v10"], &[])?;
    info.fields[4].units = "K".into();
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    c.submit_line("vars t")?;
    assert!(c.submit_line("wind").is_err());
    assert!(
        !c.menu(Menu::Build)
            .contains(&Operation::Open(Menu::WindVar))
    );
    assert!(c.submit_line("wind u10 v10").is_err());
    assert!(c.view.wind.is_none());
    c.submit_line("axes lon time")?;
    let before = c.view.clone();
    c.submit_line("overlay q")?;
    c.submit_line("main z")?;
    assert_eq!(c.view.axes, before.axes);
    assert_eq!(c.view.picks, before.picks);
    assert_eq!(c.view.layers(), [2, 1]);
    c.perform(Operation::ReturnMap)?;
    assert!(c.view.map());
    assert_eq!(c.view.layers(), [2, 1]);
    Ok(())
}

#[test]
fn analysis_loads_registered_wind_before_computing_curl() -> Result<()> {
    let names = &[("t", "t"), ("u", "u"), ("v", "v")];
    let mut c = Control::new(
        Arc::new(fields(&["t"], names)?),
        Config::default(),
        History::default(),
    );
    c.submit_line("curl")?;
    let Effect::Extend(want) = c.key(Enter, 1)? else {
        panic!("wind pair is pending")
    };
    assert_eq!(want.role, Role::Analysis(Menu::Curl));
    assert_eq!(want.names, ["u", "v"]);
    c.original = Arc::new(fields(&["t", "u", "v"], names)?);
    c.attach_available();
    c.request_vars(want)?;
    assert_eq!(c.view.var, 1);
    assert_eq!(c.view.analysis, crate::analysis::Analysis::Curl(2));
    c.submit_line("convergence u v")?;
    assert_eq!(c.view.analysis, crate::analysis::Analysis::Convergence(2));
    c.submit_line("vars u")?;
    assert_eq!(c.view.analysis, crate::analysis::Analysis::None);
    Ok(())
}

#[test]
fn time_integral_editor_keeps_both_interval_edges() -> Result<()> {
    let mut c = Control::new(
        Arc::new(Engine::open(&["tests/data/rain_30m.nc".into()], false, None)?.info),
        Config::default(),
        History::default(),
    );
    let id = Menu::IntegralRange(Axis::Time);
    let endpoints = c.menu(id).values();
    assert_eq!(endpoints, ["2024-06-01 00:00Z", "2024-06-01 01:00Z"]);
    c.apply_values(id, &endpoints)?;
    assert_eq!(c.menu(id).values(), endpoints);
    assert_eq!(c.menu(Menu::Browse(Axis::Time)).values(), endpoints);
    assert!(c.submit_line("period #1 #1").is_err());
    assert!(c.view.analysis.integrates(Axis::Time));
    Ok(())
}

#[test]
fn add_file_browses_the_data_host_and_preserves_typed_patterns() -> Result<()> {
    use crate::channel::Directory;
    let mut s = Session::new()?;
    s.wait()?;
    s.keys([Paste("add".into()), Enter])?;
    let list =
        |s: &mut Session, request: &str, path: &str, entries: &[(&str, bool)]| -> Result<()> {
            let id = s
                .server
                .rx
                .try_iter()
                .find_map(|req| match req {
                    Request::ListDir(id, dir) if dir == request => Some(id),
                    _ => None,
                })
                .expect("一覧を要求していません");
            s.server.tx.send(Reply::Directory(
                id,
                Ok(Directory {
                    host: "data-host".into(),
                    path: path.into(),
                    entries: entries.iter().map(|&(n, d)| (n.into(), d)).collect(),
                }),
            ))?;
            s.event(Event::Tick)
        };
    list(
        &mut s,
        ".",
        "/data",
        &[("daily", true), (".hidden", false), ("wind.nc", false)],
    )?;
    let p = s.app.c.prompt(1);
    assert_eq!(p.menu, ["../", "daily/", "wind.nc"]);
    assert!(p.rows[1].branch && p.rows[1].group.contains("data-host"));
    s.click_row(1)?;
    assert!(s.app.c.prompt(1).menu.is_empty());
    list(
        &mut s,
        "daily/",
        "/data/daily",
        &[("SST", true), ("水温 1.nc", false), ("水温 2.nc", false)],
    )?;
    s.snapshot("add-files")?;
    s.keys([Char('水'), Down, Tab])?;
    assert_eq!(s.app.c.prompt(1).line, "daily/水温 2.nc");
    s.keys([Enter])?;
    assert!(
        s.server
            .rx
            .try_iter()
            .any(|r| matches!(r,Request::Extend(_,paths) if paths==["/data/daily/水温 2.nc"]))
    );

    let mut panel = s.app.c.menu(Menu::AddFile);
    panel.set_directory(Directory {
        host: String::new(),
        path: "/data/test".into(),
        entries: vec![],
    });
    panel.click(0);
    assert_eq!(panel.directory().as_deref(), Some("/data/"));
    panel.key(Paste("*.nc".into()));
    assert_eq!(panel.key(Enter), Some(Operation::Apply(Menu::AddFile)));
    assert_eq!(panel.values(), ["/data/*.nc"]);
    Ok(())
}

#[test]
fn different_spacing_requires_explicit_confirmation_and_restores_native_axes() -> Result<()> {
    let mut info = fields(&["t", "q"], &[])?;
    info.fields[1].lon = info.fields[0].lon.iter().step_by(2).copied().collect();
    info.fields[1].bounds_lon.clear();
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    c.submit_line("vars t")?;
    let original = c.view.clone();
    c.submit_line("overlay q")?;
    assert_eq!(c.panels.last().unwrap().id, Menu::Common);
    assert_eq!(c.view, original);
    c.key(Esc, 1)?;
    assert_eq!(c.view, original);
    c.submit_line("overlay q")?;
    assert!(matches!(c.key(Enter, 1)?, Effect::Draw));
    assert_eq!(c.view.shared, [0, 1]);
    assert_eq!(c.info.fields[1].lon, c.info.fields[0].lon);
    let rebuilt = crate::preset::aligned(&c.original, &c.view)?;
    assert_eq!(rebuilt.fields[1].lon, c.info.fields[1].lon);
    c.submit_line("vars q")?;
    assert_eq!(c.m().nx(), 32);
    assert!(c.view.shared.is_empty());
    Ok(())
}

#[test]
fn grid_alignment_never_substitutes_a_missing_time() -> Result<()> {
    let mut s = Session::before_window_args(&[
        "tests/data/rain_30m.nc".into(),
        "tests/data/temp_6h.nc".into(),
    ])?;
    s.event(Event::Resize {
        width: 1100,
        height: 700,
        fixed: 0,
        gained: 0,
        scale: 1.,
    })?;
    s.event(Event::Dark(true))?;
    s.command("vars precipitation")?;
    let original = s.app.c.view.clone();
    s.command("overlay t")?;
    s.snapshot("match-grid")?;
    s.keys([Enter])?;
    assert_eq!(s.app.c.view, original);
    assert!(s.app.c.prompt(1).note.contains("共通する時刻"));
    s.keys([Esc])?;
    assert!(s.app.c.panels.is_empty());
    Ok(())
}
