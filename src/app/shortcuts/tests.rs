use super::*;
use crate::{
    config::Config,
    editor::{History, Key},
    model::Meta,
    time::{Calendar, Stamp},
    view::{Description, Land},
};
use std::sync::Arc;

fn control() -> Control {
    let t = Stamp::new(2025, 1, 1, 0, 0, 0, Calendar::Gregorian).unwrap();
    let mut fields = vec![];
    for (name, units) in [("q", "kg kg-1"), ("u", "m/s"), ("v", "m/s")] {
        fields.push(Meta {
            name: name.into(),
            units: units.into(),
            lon: vec![100., 130.],
            lat: vec![0., 30.],
            levels: vec![1000., 925., 850.],
            z_unit: "hPa".into(),
            z_down: true,
            times: (0..120)
                .map(|i| t.add_seconds(i * 21600, Calendar::Gregorian).unwrap())
                .collect::<Vec<_>>()
                .into(),
            ..Meta::default()
        })
    }
    let info = Description {
        inventory: Default::default(),
        revision: 0,
        fields,
        sources: vec![],
        warnings: vec![],
        registered: vec![],
        remote: false,
        host: "server".into(),
        cwd: Default::default(),
    };
    Control::new(Arc::new(info), Config::default(), History::default())
}

#[test]
fn icon_setting_is_not_listed_and_rejects_unknown_values() {
    let mut c = control();
    assert!(!c.config.alt_icon);
    assert!(!menu_commands().iter().any(|name| name == "icon"));
    assert!(c.menu_command("icon alt").is_none());
    assert!(c.submit_line("icon unknown").is_err());
    assert!(!c.config.alt_icon);
}

#[test]
fn unit_hints_and_ascii_commands_keep_the_same_preset_keys() -> anyhow::Result<()> {
    let mut c = control();
    c.key(Key::Enter, 1)?;
    let p = c.unit_menu().prompt();
    assert_eq!(p.menu[2], "g kg⁻¹");
    c.key(Key::Paste("unit g".into()), 1)?;
    c.key(Key::Tab, 1)?;
    assert_eq!(c.editors[1].line(), "unit g kg⁻¹");
    assert_eq!(c.editors[1].line(), p.rows[2].key);
    c.key(Key::Enter, 1)?;
    assert_eq!(c.view.transform.unit.as_deref(), Some("g/kg"));
    for cmd in ["unit g kg-1", "unit g/kg"] {
        c.submit_line(cmd)?;
        assert_eq!(c.view.transform.unit.as_deref(), Some("g/kg"));
    }
    Arc::make_mut(&mut c.info).fields[0].units = "J m**-2".into();
    for cmd in ["unit W m⁻² 3600", "unit W/m2 3600"] {
        c.submit_line(cmd)?;
        assert_eq!(c.view.transform.unit.as_deref(), Some("W/m²"));
        assert_eq!(c.view.transform.seconds, Some(3600.));
    }
    Ok(())
}

#[test]
fn autorange_shows_current_state_beside_the_switch_command() {
    let mut c = control();
    for (lang, on, off) in [("ja", "オン", "オフ"), ("en", "On", "Off")] {
        c.config.language = lang.into();
        for (enabled, current, command) in
            [(true, on, "autorange off"), (false, off, "autorange on")]
        {
            c.config.autorange = enabled;
            let menu = c.menu(Menu::Settings).prompt();
            let row = menu.rows.iter().find(|r| r.key == command).unwrap();
            assert_eq!(row.detail, current);
        }
    }
}

#[test]
fn autorange_setting_accepts_both_direct_commands() -> anyhow::Result<()> {
    let mut c = control();
    assert!(c.config.autorange);
    c.submit_line("autorange off")?;
    assert!(!c.config.autorange);
    c.submit_line("autorange on")?;
    assert!(c.config.autorange);
    Ok(())
}

#[test]
fn autorange_follows_region_but_off_keeps_the_last_manual_range() -> anyhow::Result<()> {
    let mut c = control();
    c.choose(crate::view::View::default());
    c.view.region = [100., 130., 0., 30.];
    c.submit_line("autorange off")?;
    c.submit_line("autorange on")?;
    let first = c.view.range_region;
    assert_eq!(first, Some(c.view.region));
    c.submit_line("autorange off")?;
    let before = c.view.clone();
    let mut next = before.clone();
    next.region = [110., 120., 0., 30.];
    c.normalize_range_link(&before, &mut next);
    c.view = next;
    assert_eq!(c.view.range_region, first);
    c.submit_line("autorange on")?;
    assert_eq!(c.view.range_region, Some(c.view.region));
    c.submit_line("world")?;
    assert!(c.view.range_region.is_none());
    Ok(())
}

#[test]
fn menu_keys_match_real_actions() {
    let mut c = control();
    let p = c.panels.last().unwrap().prompt();
    assert_eq!(p.menu[0], "q   +   (u, v)");
    assert_eq!(p.rows[0].detail, "contourf + vector");
    c.key(Key::Enter, 1).unwrap();
    assert_eq!(c.view.wind, Some([1, 2]));
    for lang in ["ja", "en"] {
        c.config.language = lang.into();
        for id in [
            Menu::Root,
            Menu::Group(Group::View),
            Menu::Group(Group::Map),
            Menu::Group(Group::Plot),
            Menu::Group(Group::Analysis),
            Menu::Group(Group::Sections),
            Menu::Resample,
            Menu::Variables,
            Menu::Style,
            Menu::Settings,
            Menu::Theme,
            Menu::Cache,
            Menu::Range,
            Menu::Sections,
            Menu::Save,
            Menu::Units,
            Menu::Series,
            Menu::Projection,
            Menu::Colors,
        ] {
            let mut p = c.menu(id);
            let rows = p.prompt().rows;
            for (i, hint) in rows.iter().enumerate() {
                assert!(!hint.key.is_empty(), "{lang} {id:?} {i}");
                p.select(i);
                let op = p.selected().unwrap();
                if !hint.key.starts_with(':')
                    && !matches!(op, Quit | SetUnit(_) | Open(Menu::Fixed(_)))
                {
                    assert_eq!(
                        c.menu_command(hint.key.split("  ").next().unwrap()),
                        Some(op.clone()),
                        "{lang} {id:?} {i}"
                    );
                }
                p.key(Key::Paste(hint.key.clone()));
                assert_eq!(p.key(Key::Enter), Some(op), "{lang} {id:?} {i}");
                p.key(Key::Esc);
            }
        }
    }
    c.view.axes = [Axis::Lon, Axis::Time];
    assert!(!c.menu(Menu::Group(Group::View)).contains(&Play));
    assert!(c.menu_command("playback").is_none());
    assert!(c.menu_command("save h264").is_none());
    assert!(c.menu_command("save png").is_some());
    c.view.series = true;
    c.view.axes = [Axis::Time, Axis::Z];
    assert_eq!(c.menu(Menu::Readout).values().len(), 1);
    assert_eq!(c.menu_command("ts coords"), Some(Open(Menu::SeriesForm)));
    assert!(c.menu_command("ts point").is_none());
    let help = c.menu(Menu::Help).prompt();
    assert!(!help.rows.iter().any(|r| r.detail == "playback"));
    assert!(help.rows.iter().any(|r| r.detail == "batch lev #1 #3"));
}

#[test]
fn analysis_and_data_views_have_separate_entries() {
    let mut c = control();
    c.choose(crate::view::View::default());
    let analysis = c.menu(Menu::Group(Group::Analysis));
    let sections = c.menu(Menu::Group(Group::Sections));
    for op in [
        Open(Menu::Mean),
        Open(Menu::Integral),
        Open(Menu::Resample),
        Open(Menu::Gradient),
        Open(Menu::Convergence),
        Open(Menu::Curl),
        Open(Menu::Filter),
        Clim(Quantity::Climate),
        Clim(Quantity::Anomaly),
    ] {
        assert!(analysis.shows(&op) && !sections.contains(&op), "{op:?}");
    }
    assert!(c.menu(Menu::Convergence).shows(&Open(Menu::Divergence)));
    for menu in [Menu::Sections, Menu::Series, Menu::Readout] {
        assert!(sections.shows(&Open(menu)) && !analysis.contains(&Open(menu)));
    }
    let root = c.menu(Menu::Root);
    let prompt = root.prompt();
    let details = prompt.rows.iter().find(|r| r.key == "details").unwrap();
    let save = prompt
        .rows
        .iter()
        .find(|r| r.key.starts_with("save  "))
        .unwrap();
    assert_eq!(details.group, save.group);
    assert!(!sections.contains(&Open(Menu::Details)));
    assert!(!analysis.contains(&Open(Menu::Details)));
    for key in ["thickness", "weights"] {
        assert!(c.menu_command(key).is_none());
        assert!(!menu_commands().iter().any(|word| word == key));
        assert!(c.submit_line(key).is_err());
    }
}

#[test]
fn resample_menu_and_commands_share_interval_and_method() -> anyhow::Result<()> {
    let mut c = control();
    c.choose(crate::view::View::default());
    c.submit_line("analysis")?;
    for key in ["resample", "resample 1d sum"] {
        c.key(Key::Paste(key.into()), 1)?;
        c.key(Key::Enter, 1)?;
    }
    assert!(c.panels.is_empty());
    assert_eq!(c.m().nt(), 30);
    assert_eq!(c.view.resample.unwrap().method, Method::Sum);
    c.submit_line("resample mean")?;
    assert_eq!(c.panels.last().unwrap().values(), ["1d"]);
    c.key(Key::Paste("12h".into()), 1)?;
    c.key(Key::Enter, 1)?;
    assert_eq!(c.m().nt(), 60);
    assert_eq!(c.view.resample.unwrap().method, Method::Mean);

    let mut direct = control();
    direct.choose(crate::view::View::default());
    direct.submit_line("resample 12h mean")?;
    assert_eq!(c.view, direct.view);
    assert!(c.submit_line("resample 0h sum").is_err());
    assert!(c.submit_line("resample 1d max").is_err());
    assert_eq!(c.view, direct.view);
    c.submit_line("resample off")?;
    assert!(c.view.resample.is_none());
    assert_eq!(c.m().nt(), 120);
    Ok(())
}

#[test]
fn mean_and_integral_forms_use_the_entered_bounds() -> anyhow::Result<()> {
    for (cmd, form) in [
        ("mean", Menu::MeanRange(Axis::Z)),
        ("integral", Menu::IntegralRange(Axis::Z)),
    ] {
        let mut c = control();
        c.choose(crate::view::View::default());
        c.submit_line(cmd)?;
        c.key(Key::Paste(format!("{cmd} lev")), 1)?;
        c.key(Key::Enter, 1)?;
        assert_eq!(c.panels.last().unwrap().id, form);
        c.key(Key::Paste("925".into()), 1)?;
        c.key(Key::Tab, 1)?;
        c.key(Key::Paste("850".into()), 1)?;
        c.key(Key::Enter, 1)?;
        assert!(c.panels.is_empty());

        let mut direct = control();
        direct.choose(crate::view::View::default());
        direct.submit_line(&format!("{cmd} lev 925 850"))?;
        assert_eq!(c.view, direct.view);
        assert_ne!(c.view.analysis, crate::analysis::Analysis::None);
        c.submit_line("analysis off")?;
        assert_eq!(c.view.analysis, crate::analysis::Analysis::None);
    }
    Ok(())
}

#[test]
fn search_reaches_submenus_and_forms_keep_partial_input_at_wheel_limits() {
    let mut c = control();
    c.key(Key::Enter, 1).unwrap();
    c.config.language = "en".into();
    for (query, id) in [
        ("sections", Menu::Group(Group::Sections)),
        ("axes", Menu::Sections),
        ("time subset", Menu::Period),
        ("plot style", Menu::Style),
        ("time", Menu::Browse(Axis::Time)),
        ("lev", Menu::Browse(Axis::Z)),
        ("analysis", Menu::Group(Group::Analysis)),
    ] {
        let mut p = c.menu(Menu::Root);
        p.key(Key::Paste(query.into()));
        assert_eq!(p.key(Key::Enter), Some(Open(id)), "{query}");
    }
    let mut p = c.menu(Menu::Playback);
    p.key(Key::Char('#'));
    p.scroll(-2);
    p.key(Key::Char('7'));
    assert_eq!(p.values()[0], "#7");
    p.scroll(8);
    p.key(Key::Char('1'));
    p.scroll(1);
    p.key(Key::Char('2'));
    assert_eq!(p.values()[2], "12");
    assert_eq!(p.click(usize::MAX - 2), None);
    p.key(Key::Tab);
    assert_eq!(p.prompt().selected, 0);
}

#[test]
fn browse_any_timestamp_and_keep_wheel_bounded() {
    let mut c = control();
    c.config.index_base = 0;
    let mut p = c.menu(Menu::Browse(Axis::Time));
    p.key(Key::Up);
    assert_eq!(p.selected(), Some(Jump(Axis::Time, 119)));
    p.scroll(4);
    assert_eq!(p.selected(), Some(Jump(Axis::Time, 119)));
    p.key(Key::Down);
    p.scroll(-3);
    assert_eq!(p.selected(), Some(Jump(Axis::Time, 0)));
    p.key(Key::Paste("#75".into()));
    let prompt = p.prompt();
    assert_eq!(prompt.page, Some((59, 120)));
    assert_eq!(prompt.rows[prompt.selected].key, "#75");
    assert_eq!(p.key(Key::Enter), Some(Jump(Axis::Time, 75)));
    assert_eq!(p.click(prompt.selected + 1), Some(Jump(Axis::Time, 76)));
    p.key(Key::Esc);
    p.key(Key::Paste("2025/1/2 06:00Z".into()));
    assert_eq!(p.key(Key::Enter), Some(Jump(Axis::Time, 5)));
    let mut level = c.menu(Menu::Browse(Axis::Z));
    level.key(Key::Paste("960".into()));
    assert_eq!(level.key(Key::Enter), None);
    assert!(level.prompt().error);
    level.key(Key::Esc);
    level.key(Key::Paste("850".into()));
    assert_eq!(level.key(Key::Enter), Some(Jump(Axis::Z, 2)));
}

#[test]
fn command_or_shortcut_opens_the_same_menu_and_arguments_apply_immediately() -> anyhow::Result<()> {
    use super::super::Effect;
    let mut c = control();
    c.key(Key::Enter, 0)?;
    for (key, name, id) in [
        ('g', "proj", Menu::Projection),
        ('s', "save", Menu::Save),
        ('t', "time", Menu::Browse(Axis::Time)),
        ('e', "lev", Menu::Browse(Axis::Z)),
        ('o', "vars", Menu::Variables),
        ('r', "range", Menu::Range),
        ('x', "axes", Menu::Sections),
        ('y', "ts", Menu::Series),
        ('q', "cmap", Menu::Colors),
        ('u', "unit", Menu::Units),
    ] {
        c.key(Key::Ctrl(key), 1)?;
        assert_eq!(c.panels.pop().unwrap().id, id);
        for ch in name.chars() {
            c.key(Key::Char(ch), 0)?;
            assert!(c.panels.is_empty());
        }
        c.key(Key::Enter, 0)?;
        assert_eq!(c.panels.pop().unwrap().id, id);
    }
    assert!(c.submit_line("m proj").is_err());
    c.history.push("m proj", 1)?;
    assert_eq!(c.history.get(0, 1).as_deref(), Some("m proj"));
    c.key(Key::Enter, 1)?;
    c.key(Key::Ctrl('a'), 1)?;
    c.key(Key::Ctrl('c'), 1)?;
    assert_eq!(c.view.op, Quantity::Raw);
    assert!(c.panels.is_empty());
    c.key(Key::Enter, 1)?;
    c.key(Key::Ctrl('s'), 1)?;
    assert_eq!(c.panels.pop().unwrap().id, Menu::Save);
    c.key(Key::Esc, 1)?;
    for line in [
        "proj Mollweide",
        "style pcolormesh",
        "cmap viridis",
        "range 0 5 1",
    ] {
        assert!(matches!(c.submit_line(line)?, Effect::Draw));
        assert!(c.panels.is_empty());
    }
    assert_eq!(c.view.mode, Style::Mesh);
    assert_eq!(c.view.palette.as_deref(), Some("mpl.viridis"));
    assert_eq!(c.view.levels, Some([0., 5., 1.]));
    assert_eq!(
        c.menu(Menu::Projection).selected(),
        Some(Project(Projection::Mollweide))
    );
    let old = c.view.clone();
    for line in [
        "proj mars",
        "range 0 5",
        "cmap absent",
        "axes time time",
        "vars u u",
    ] {
        assert!(c.submit_line(line).is_err(), "{line}");
        assert_eq!(c.view, old);
        assert!(c.panels.is_empty());
    }
    c.submit_line("proj platecarree")?;
    assert_eq!(c.view.projection, Projection::PlateCarree);
    let Effect::Write(spec) = c.submit_line("save 結果 #1.png")? else {
        panic!()
    };
    assert!(spec.path.ends_with("結果 #1.png") && !spec.overwrite);
    assert_eq!(spec.dpi, 300);
    for name in ["theme wind.png", "default map.pdf", "destination map.png"] {
        let Effect::Write(spec) = c.submit_line(&format!("save {name}"))? else {
            panic!("expected filename {name}");
        };
        assert!(spec.path.ends_with(name));
    }
    c.submit_line("vars u v")?;
    assert_eq!(c.view.layers(), [1, 2]);
    c.submit_line("vars q u v")?;
    assert_eq!(c.view.layers(), [0, 1, 2]);
    c.submit_line("axes time lon 0 850")?;
    let selected = c.view.clone();
    c.submit_line("axes lon time 0 850")?;
    c.submit_line("transpose")?;
    assert_eq!(selected, c.view);
    c.submit_line("axes time lev 100..130 0")?;
    c.submit_line("zoom #2..#5 925..850")?;
    assert_eq!(c.view.axes, [Axis::Time, Axis::Z]);
    assert!(c.view.zoom[Axis::Z as usize].is_some());
    for line in ["proj platecarree", "playback #1 #3", "save x.mp4", "play"] {
        assert!(c.submit_line(line).is_err(), "{line}");
    }
    Ok(())
}

#[test]
fn save_theme_and_destination_commands_are_temporary() -> anyhow::Result<()> {
    use super::super::Effect;

    let mut c = control();
    c.key(Key::Enter, 0)?;
    assert_eq!(c.config.save_theme, ThemeMode::Light);
    c.submit_line("save theme dark")?;
    assert_eq!(c.save_theme, ThemeMode::Dark);
    assert_eq!(c.config.save_theme, ThemeMode::Light);
    assert_eq!(c.panels.last().map(|p| p.id), Some(Menu::Save));
    c.panels.clear();
    let Effect::Write(spec) = c.submit_line("save result.png")? else {
        panic!()
    };
    assert_eq!(spec.theme, ThemeMode::Dark);
    let Effect::Write(batch) = c.batch_command("time #1 #2")? else {
        panic!()
    };
    assert_eq!(batch.theme, ThemeMode::Dark);

    let info = Arc::make_mut(&mut c.info);
    info.remote = true;
    c.panels.clear();
    c.submit_line("save destination")?;
    assert!(c.remote_save);
    assert_eq!(c.config.save_remote, None);
    Ok(())
}

#[test]
fn grayscale_cmap_aliases_are_available_from_the_menu_command() -> anyhow::Result<()> {
    let mut c = control();
    c.key(Key::Enter, 1)?;
    for (short, full) in [("gray", "mpl.gray"), ("gray_r", "mpl.gray_r")] {
        c.submit_line(&format!("cmap {short}"))?;
        assert_eq!(c.view.palette.as_deref(), Some(full));
        assert!(
            c.menu(Menu::Colors)
                .prompt()
                .menu
                .iter()
                .any(|name| name == full)
        );
    }
    Ok(())
}

#[test]
fn reversed_colormaps_have_one_row_and_round_trip_through_settings() -> anyhow::Result<()> {
    let mut c = control();
    c.key(Key::Enter, 1)?;
    let args = arguments("cmap");
    for (normal, flipped) in [
        ("gray", "gray_r"),
        ("RdBu_r", "RdBu"),
        ("viridis", "viridis_r"),
        ("jet", "jet_r"),
        ("turbo", "turbo_r"),
    ] {
        let canonical = format!("mpl.{flipped}");
        assert!(args.contains(&canonical) && args.contains(&flipped.to_string()));
        c.submit_line(&format!("cmap {flipped}"))?;
        let p = c.menu(Menu::Colors).prompt();
        assert_eq!(p.menu.len(), 27);
        assert_eq!(p.menu[p.selected], canonical);
        assert!(!p.menu.contains(&format!("mpl.{normal}")));
        let mut menu = c.menu(Menu::Colors);
        menu.key(Key::Paste(format!("cmap {normal}")));
        assert_eq!(
            menu.selected(),
            Some(Palette(Some(format!("mpl.{normal}"))))
        );
        menu.key(Key::Char(' '));
        assert_eq!(menu.selected(), Some(Palette(Some(canonical.clone()))));
        c.config.palettes.insert("q".into(), canonical);
        c.config.validate()?;
        c.submit_line("cmap reverse")?;
        assert_eq!(c.view.palette, Some(format!("mpl.{normal}")));
    }
    c.submit_line("cmap auto")?;
    c.submit_line("cmap reverse")?;
    assert_eq!(c.view.palette.as_deref(), Some("kochi.vapor_r"));
    assert!(c.menu_command("cmap RdBu_r_r").is_none());
    c.view.series = true;
    assert!(c.menu_command("cmap viridis_r").is_none());
    assert!(c.menu_command("cmap reverse").is_none());
    Ok(())
}

#[test]
fn removed_hjkl_ctrl_keys_do_not_open_actions_and_replacements_work() -> anyhow::Result<()> {
    let mut c = control();
    c.key(Key::Enter, 1)?;
    for key in ['h', 'j', 'k', 'l'] {
        c.key(Key::Ctrl(key), 1)?;
        assert!(c.panels.is_empty(), "Ctrl+{key} opened a panel");
    }
    for (key, id) in [('e', Menu::Browse(Axis::Z)), ('q', Menu::Colors)] {
        c.key(Key::Ctrl(key), 1)?;
        assert_eq!(c.panels.pop().unwrap().id, id, "Ctrl+{key}");
    }
    Ok(())
}

#[test]
fn replacement_shortcuts_are_visible_in_japanese_and_english_panels() {
    let mut c = control();
    for language in ["ja", "en"] {
        c.config.language = language.into();
        let view = c.menu(Menu::Group(Group::View)).prompt();
        assert!(
            view.rows.iter().any(|row| row.key == "lev  Ctrl+E"),
            "{language}: level shortcut is not shown"
        );
        let plot = c.menu(Menu::Group(Group::Plot)).prompt();
        assert!(
            plot.rows.iter().any(|row| row.key == "cmap  Ctrl+Q"),
            "{language}: colormap shortcut is not shown"
        );
        let help = c.menu(Menu::Help).prompt();
        assert!(
            help.rows.iter().any(|row| row.detail.contains("Ctrl+E")),
            "{language}: level shortcut is not shown in help"
        );
        assert!(
            help.rows.iter().any(|row| row.detail.contains("Ctrl+Q")),
            "{language}: colormap shortcut is not shown in help"
        );
    }
}

#[test]
fn replacement_hotkeys_are_unique_and_avoid_terminal_controls() {
    let mut keys = std::collections::BTreeSet::new();
    for &(key, _) in HOTKEYS {
        assert!(keys.insert(key), "duplicate Ctrl+{key}");
        assert!(!matches!(key, 'h' | 'j' | 'k' | 'l'));
    }
    assert_eq!(hotkey('e'), Some("lev"));
    assert_eq!(hotkey('v'), None);
    assert_eq!(hotkey('q'), Some("cmap"));
}

#[test]
fn replacement_line_editor_keeps_backspace_and_kill_to_end() {
    let c = control();
    let mut p = c.menu(Menu::Playback);
    p.key(Key::Paste("abcdef".into()));
    p.key(Key::Left);
    p.key(Key::Ctrl('q'));
    assert_eq!(p.values()[0], "abcde");
    p.key(Key::Backspace);
    assert_eq!(p.values()[0], "abcd");
}

#[test]
fn filter_commands_and_menu_forms_are_reversible() -> anyhow::Result<()> {
    let mut c = control();
    c.key(Key::Enter, 1)?;

    assert_eq!(c.menu_command("filter"), Some(Open(Menu::Filter)));
    c.submit_line("filter")?;
    assert_eq!(c.panels.last().unwrap().id, Menu::Filter);
    c.panels.clear();
    assert_eq!(
        c.menu_command("filter time"),
        Some(Open(Menu::FilterMethods(
            super::super::filters::Target::Time
        )))
    );
    assert_eq!(
        c.menu_command("filter time lanczos lowpass"),
        Some(Open(Menu::FilterForm(super::super::filters::Spec {
            target: super::super::filters::Target::Time,
            method: crate::filter::Method::Lanczos,
            pass: crate::filter::Pass::Lowpass,
        })))
    );

    c.view.levels = Some([0., 5., 1.]);
    c.submit_line("filter time lanczos lowpass 10d")?;
    assert!(c.view.filters.active());
    assert_eq!(c.view.filters.label(), "T:Lan LP 10d");
    assert_eq!(c.view.levels, None);

    let old = c.view.clone();
    assert!(c.submit_line("filter time lanczos lowpass").is_ok());
    assert_eq!(c.panels.len(), 1);
    c.panels.clear();
    assert!(c.submit_line("filter time lanczos lowpass bad").is_err());
    assert_eq!(c.view, old);
    assert!(c.panels.is_empty());

    for id in [
        Menu::Filter,
        Menu::FilterMethods(super::super::filters::Target::Time),
    ] {
        let p = c.menu(id).prompt();
        assert!(!p.rows.is_empty(), "{id:?}");
        for row in p.rows {
            assert!(!row.key.is_empty(), "{id:?}");
        }
    }

    c.submit_line("filter off time")?;
    assert!(!c.view.filters.active());
    c.submit_line("filter space butterworth bandpass 500km 2000km")?;
    assert!(c.view.filters.space.lon.is_some());
    assert!(c.view.filters.space.lat.is_some());
    c.submit_line("filter off lon")?;
    assert!(c.view.filters.space.lon.is_none());
    assert!(c.view.filters.space.lat.is_some());
    c.submit_line("filter off")?;
    assert!(!c.view.filters.active());
    Ok(())
}

#[test]
fn plus_opens_layers_but_keeps_numeric_input_and_paste_literal() -> anyhow::Result<()> {
    let mut c = control();
    c.choose(crate::view::View::default());
    c.panels.clear();
    for side in 0..=1 {
        c.key(Key::Char('+'), side)?;
        assert_eq!(c.panels.last().map(|p| p.id), Some(Menu::Build));
        c.key(Key::Esc, side)?;
        c.key(Key::Paste("math ".into()), side)?;
        c.key(Key::Char('+'), side)?;
        assert_eq!(c.editors[side].line(), "math +");
        c.key(Key::Esc, side)?;
        c.key(Key::Paste("+".into()), side)?;
        assert_eq!(c.editors[side].line(), "+");
        c.key(Key::Esc, side)?;
    }
    c.open(Menu::Variables);
    assert!(
        c.panels
            .last()
            .unwrap()
            .prompt()
            .rows
            .iter()
            .any(|row| row.key == "layers  +")
    );
    c.key(Key::Char('+'), 1)?;
    assert_eq!(c.panels.last().unwrap().id, Menu::Build);
    Ok(())
}

#[test]
fn help_distinguishes_examples_and_keys_and_band_limits() -> anyhow::Result<()> {
    let mut c = control();
    c.choose(crate::view::View::default());
    let h = c.menu(Menu::Help).prompt();
    for (term, kind) in [
        ("theme light", "入力例"),
        ("Ctrl+E", "キー"),
        ("layers", "コマンド"),
        ("+", "キー"),
    ] {
        assert!(
            h.rows
                .iter()
                .any(|r| r.detail == term && r.group.contains(kind)),
            "{term}"
        );
    }
    for (arg, word) in [
        ("time", "周期"),
        ("space", "波長"),
        ("lon", "波長"),
        ("lat", "波長"),
    ] {
        c.submit_line(&format!("filter {arg} lanczos bandpass"))?;
        let p = c.panels.pop().unwrap().prompt();
        assert!(p.menu[0].contains(&format!("{word}の下限")));
        assert!(p.menu[1].contains(&format!("{word}の上限")));
    }
    Ok(())
}

#[test]
fn land_commands_are_map_only_and_keep_configured_colour() -> anyhow::Result<()> {
    use super::super::Effect;

    let mut c = control();
    c.key(Key::Enter, 1)?;
    assert!(
        c.view.map(),
        "land commands require map axes: {:?}",
        c.view.axes
    );
    assert_eq!(c.view.land, Land::Off);

    assert_eq!(c.menu_command("land"), Some(Open(Menu::Land)));
    assert_eq!(c.menu_command("land on"), Some(SetLand(Land::Auto)));
    assert!(matches!(c.submit_line("land on")?, Effect::Draw));
    assert_eq!(c.view.land, Land::Auto);

    let default =
        |c: &mut Control, value: &str| c.apply_values(Menu::LandColor, &[value.to_owned()]);
    assert!(matches!(default(&mut c, "#123456")?, Effect::LandDefault));
    assert_eq!(c.view.land, Land::Configured([0x12, 0x34, 0x56]));
    assert!(matches!(default(&mut c, "#010203")?, Effect::LandDefault));
    assert_eq!(c.view.land, Land::Configured([1, 2, 3]));

    assert!(matches!(c.submit_line("land #010203")?, Effect::Draw));
    default(&mut c, "white")?;
    assert_eq!(c.view.land, Land::Color([1, 2, 3]));

    assert!(matches!(c.submit_line("land off")?, Effect::Draw));
    default(&mut c, "black")?;
    assert_eq!(c.view.land, Land::Off);
    assert!(matches!(c.submit_line("land auto")?, Effect::Draw));
    assert_eq!(c.view.land, Land::Configured([0; 3]));
    assert!(matches!(default(&mut c, "theme")?, Effect::LandDefault));
    assert_eq!(c.view.land, Land::Auto);

    c.view.axes = [Axis::Lon, Axis::Time];
    assert!(c.menu_command("land on").is_none());
    Ok(())
}

#[test]
fn resample_preserves_selected_input_times_and_subsequent_subset() -> anyhow::Result<()> {
    let mut c = control();
    c.choose(crate::view::View::default());
    let raw = c.m().times.clone();
    c.limit_time(&["#2".into(), "#10".into()])?;
    c.submit_line("resample 1d mean")?;
    assert_eq!(c.m().nt(), 3);
    assert_eq!(c.view.resample_input, Some([raw[1], raw[9]]));
    c.limit_time(&["#2".into(), "#3".into()])?;
    c.submit_line("resample off")?;
    assert_eq!(c.m().times.as_slice(), &raw[4..10]);
    c.submit_line("resample 1d sum")?;
    c.limit_time(&[String::new(), String::new()])?;
    assert_eq!(c.m().nt(), 30);
    c.submit_line("resample off")?;
    assert_eq!(c.m().times, raw);
    Ok(())
}
