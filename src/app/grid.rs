//! 地図、断面、時系列のグリッドと目盛ラベルを共通の操作で調整する。
use super::{Control, Effect, Menu, panel::Panel, tr};
use crate::view::GridStyle;
use anyhow::{Result, bail, ensure};

use super::vectors::{auto, color_name, parse_color};

fn toggle(s: &str) -> Option<bool> {
    match s.to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" | "1" => Some(true),
        "off" | "false" | "no" | "0" => Some(false),
        _ => None,
    }
}

fn fields(style: GridStyle) -> [String; 4] {
    [
        if style.enabled { "on" } else { "off" }.into(),
        if style.labels { "on" } else { "off" }.into(),
        style.width.to_string(),
        color_name(style.color),
    ]
}

impl Control {
    pub fn grid_menu(&self) -> Panel {
        let [enabled, labels, width, color] = fields(self.view.grid);
        let en = self.english();
        let s = |ja: &str, english: &str| tr(en, ja, english);
        Panel::form(
            Menu::Grid,
            &s("グリッド・目盛ラベル", "Grid and tick labels"),
            &s(
                "例  grid on 1 blue off（線・太さ・色・ラベル）空欄で自動",
                "e.g. grid on 1 blue off (lines, width, color, labels) · blank = auto",
            ),
            vec![
                (&s("グリッド線 (on/off)", "Grid lines (on/off)"), enabled),
                (&s("目盛ラベル (on/off)", "Tick labels (on/off)"), labels),
                (&s("線の太さ (px)", "Width (px)"), width),
                (&s("色 (英名・#RRGGBB)", "Color (name or #RRGGBB)"), color),
            ],
        )
    }

    pub fn grid_defaults_menu(&self) -> Panel {
        let [enabled, labels, width, color] = fields(self.config.grid);
        let en = self.english();
        let s = |ja: &str, english: &str| tr(en, ja, english);
        Panel::form(
            Menu::GridDefaults,
            &s(
                "グリッド・目盛ラベルの既定値",
                "Grid and tick label defaults",
            ),
            &s(
                "新しく開く図に適用。grid save で現在の設定を保存",
                "Applied to new views. Use grid save to save the current style",
            ),
            vec![
                (&s("グリッド線 (on/off)", "Grid lines (on/off)"), enabled),
                (&s("目盛ラベル (on/off)", "Tick labels (on/off)"), labels),
                (&s("線の太さ (px)", "Width (px)"), width),
                (&s("色 (英名・#RRGGBB)", "Color (name or #RRGGBB)"), color),
            ],
        )
    }

    fn parse_grid(&self, values: &[String]) -> Result<GridStyle> {
        let [enabled, labels, width, color] = values else {
            bail!(tr(
                self.english(),
                "グリッド・目盛ラベル・太さ・色を指定してください",
                "Specify grid lines, labels, width and color",
            ))
        };
        let default = GridStyle::default();
        let enabled = if auto(enabled) {
            default.enabled
        } else {
            toggle(enabled).ok_or_else(|| {
                anyhow::anyhow!(tr(
                    self.english(),
                    "グリッド線は on または off で指定してください",
                    "Use on or off for grid lines",
                ))
            })?
        };
        let labels = if auto(labels) {
            default.labels
        } else {
            toggle(labels).ok_or_else(|| {
                anyhow::anyhow!(tr(
                    self.english(),
                    "目盛ラベルは on または off で指定してください",
                    "Use on or off for tick labels",
                ))
            })?
        };
        let width = if auto(width) {
            default.width
        } else {
            width
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && GridStyle::WIDTH.contains(n))
                .ok_or_else(|| {
                    anyhow::anyhow!(tr(
                        self.english(),
                        "グリッド線の太さは 0.2〜6 px で指定してください",
                        "Use a grid width of 0.2–6 px",
                    ))
                })?
        };
        let color = if auto(color) {
            default.color
        } else {
            parse_color(color).ok_or_else(|| {
                anyhow::anyhow!(tr(
                    self.english(),
                    "色は blue、white、#235BAD のように指定してください",
                    "Use a color such as blue, white or #235BAD",
                ))
            })?
        };
        Ok(GridStyle {
            enabled,
            labels,
            width,
            color,
        })
    }

    pub(super) fn set_grid_style(&mut self, values: &[String]) -> Result<Effect> {
        let style = self.parse_grid(values)?;
        self.view.grid = style;
        self.panels.clear();
        Ok(Effect::Draw)
    }

    pub(super) fn set_grid_defaults(&mut self, values: &[String]) -> Result<Effect> {
        let style = self.parse_grid(values)?;
        let mut cfg = self.config.clone();
        cfg.grid = style;
        cfg.save()?;
        self.config = cfg;
        self.panels.clear();
        self.notice = tr(
            self.english(),
            "グリッド・目盛ラベルの既定値を保存しました",
            "Saved grid and tick label defaults",
        );
        Ok(Effect::Idle)
    }

    pub(super) fn save_grid_defaults(&mut self) -> Result<Effect> {
        let mut cfg = self.config.clone();
        cfg.grid = self.view.grid;
        cfg.save()?;
        self.config = cfg;
        self.panels.clear();
        self.notice = tr(
            self.english(),
            "現在のグリッド・目盛ラベルを既定値に保存しました",
            "Saved current grid and tick label style as default",
        );
        Ok(Effect::Idle)
    }

    pub fn grid_command(&mut self, args: &str) -> Result<Effect> {
        let args: Vec<_> = args.split_whitespace().collect();
        if args
            .first()
            .is_some_and(|s| s.eq_ignore_ascii_case("default"))
        {
            ensure!(args.len() == 1, "grid default");
            self.open(Menu::GridDefaults);
            return Ok(Effect::Idle);
        }
        if args.first().is_some_and(|s| s.eq_ignore_ascii_case("save")) {
            ensure!(args.len() == 1, "grid save");
            return self.save_grid_defaults();
        }
        let mut values = fields(self.view.grid);
        match args.as_slice() {
            [] => {
                self.open(Menu::Grid);
                return Ok(Effect::Idle);
            }
            [s] if auto(s) => values = fields(GridStyle::default()),
            [s] if toggle(s).is_some() => values[0] = (*s).to_owned(),
            ["labels", value] => values[1] = (*value).to_owned(),
            ["width", value] => values[2] = (*value).to_owned(),
            ["color", value] => values[3] = (*value).to_owned(),
            ["lines", value] => values[0] = (*value).to_owned(),
            [value] if parse_color(value).is_some() => values[3] = (*value).to_owned(),
            [enabled, width, color]
                if toggle(enabled).is_some()
                    && width.parse::<f64>().is_ok()
                    && parse_color(color).is_some() =>
            {
                values[0] = (*enabled).to_owned();
                values[2] = (*width).to_owned();
                values[3] = (*color).to_owned();
            }
            [enabled, width, color, labels]
                if toggle(enabled).is_some()
                    && width.parse::<f64>().is_ok()
                    && parse_color(color).is_some()
                    && toggle(labels).is_some() =>
            {
                values = [
                    (*enabled).to_owned(),
                    (*labels).to_owned(),
                    (*width).to_owned(),
                    (*color).to_owned(),
                ];
            }
            [width, color, labels]
                if width.parse::<f64>().is_ok()
                    && parse_color(color).is_some()
                    && toggle(labels).is_some() =>
            {
                values[1] = (*labels).to_owned();
                values[2] = (*width).to_owned();
                values[3] = (*color).to_owned();
            }
            [_, ..] if args.len() <= 4 => {
                for (slot, value) in values.iter_mut().zip(args) {
                    *slot = (*value).to_owned();
                }
            }
            _ => bail!(tr(
                self.english(),
                "例　grid on 1 blue off",
                "Try grid on 1 blue off",
            )),
        }
        self.set_grid_style(&values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::Config,
        editor::History,
        engine::Engine,
        model::Meta,
        view::{Axis, Description, View},
    };
    use std::sync::Arc;

    fn control() -> Control {
        let mut info = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)
            .unwrap()
            .info;
        info.fields = ["q", "t"]
            .map(|name| Meta {
                name: name.into(),
                units: "K".into(),
                ..Default::default()
            })
            .into();
        let mut c = Control::new(
            Arc::new(Description { ..info }),
            Config::default(),
            History::default(),
        );
        c.choose(View {
            axes: [Axis::Lon, Axis::Lat],
            ..Default::default()
        });
        c
    }

    #[test]
    fn current_grid_belongs_to_plot_and_defaults_to_settings() {
        use crate::app::{
            Operation::{Open, SaveGrid},
            menu::Group,
        };
        let mut c = control();
        let settings = c.menu(Menu::Settings);
        assert!(!settings.contains(&Open(Menu::Grid)));
        assert!(settings.contains(&Open(Menu::GridDefaults)));
        assert!(settings.contains(&SaveGrid));
        assert!(!c.menu(Menu::Group(Group::Map)).contains(&Open(Menu::Grid)));
        for (axes, series) in [
            ([Axis::Lon, Axis::Lat], false),
            ([Axis::Lon, Axis::Time], false),
            ([Axis::Time, Axis::Z], false),
            ([Axis::Time, Axis::Z], true),
        ] {
            c.view.axes = axes;
            c.view.series = series;
            let plot = c.menu(Menu::Group(Group::Plot));
            assert!(plot.contains(&Open(Menu::Grid)));
            assert_eq!(c.menu_command("grid"), Some(Open(Menu::Grid)));
        }
    }

    #[test]
    fn grid_help_identifies_the_command_and_its_argument_order() -> Result<()> {
        let mut c = control();
        for (lang, order) in [
            ("ja", "線・太さ・色・ラベル"),
            ("en", "lines, width, color, labels"),
        ] {
            c.config.language = lang.into();
            let prompt = c.grid_menu().prompt();
            assert!(prompt.note.contains(order));
            assert!(prompt.note.contains("grid on 1 blue off"));
            c.submit_line("grid on 1 blue off")?;
            assert_eq!(c.grid_menu().values(), ["on", "off", "1", "blue"]);
            let settings = c.menu(Menu::Settings).prompt();
            assert!(settings.rows.iter().any(|row| row.key == "grid save"));
            assert!(settings.note.contains(':'));
        }
        Ok(())
    }

    #[test]
    fn grid_form_and_commands_share_values() -> Result<()> {
        let mut c = control();
        assert!(!c.view.grid.enabled);
        c.submit_line("grid")?;
        assert_eq!(c.panels.last().unwrap().id, Menu::Grid);
        c.submit_line("grid on 0.7 blue off")?;
        assert_eq!(
            c.view.grid,
            GridStyle {
                enabled: true,
                labels: false,
                width: 0.7,
                color: [29, 88, 173],
            }
        );
        assert_eq!(c.grid_menu().values(), ["on", "off", "0.7", "blue"]);
        for command in [
            "width 0.1",
            "width 7",
            "color #00?",
            "labels maybe",
            "on 0.7 blue maybe",
        ] {
            assert!(c.grid_command(command).is_err());
            assert_eq!(c.view.grid.width, 0.7);
            assert!(!c.view.grid.labels);
        }
        c.grid_command("labels on")?;
        assert!(c.view.grid.labels);
        c.grid_command("auto")?;
        assert_eq!(c.view.grid, GridStyle::default());
        Ok(())
    }

    #[test]
    fn grid_form_toggle_changes_lines_and_labels() {
        let c = control();
        let mut p = c.grid_menu();
        assert_eq!(p.values()[0], "off");
        assert_eq!(p.values()[1], "on");
        assert_eq!(p.click(0), None);
        assert_eq!(p.values()[0], "on");
        assert_eq!(p.click(1), None);
        assert_eq!(p.values()[1], "off");
    }

    #[test]
    fn grid_command_works_on_all_sections_and_series() -> Result<()> {
        let mut c = control();
        for a in Axis::ALL {
            for b in Axis::ALL.into_iter().filter(|&b| a != b) {
                c.view.axes = [a, b];
                c.submit_line("grid on 1 blue off")?;
                assert!(c.view.grid.enabled && !c.view.grid.labels);
                c.submit_line("grid auto")?;
                assert_eq!(c.view.grid, GridStyle::default());
            }
        }
        c.view.axes = [Axis::Time, Axis::Z];
        c.view.series = true;
        c.submit_line("grid on 1 blue off")?;
        assert!(c.view.grid.enabled && !c.view.grid.labels);
        assert_eq!(c.config.grid, GridStyle::default());
        Ok(())
    }

    #[test]
    fn configured_grid_defaults_apply_to_new_views() {
        let mut c = control();
        c.config.grid = GridStyle {
            enabled: true,
            labels: false,
            width: 1.6,
            color: [12, 34, 56],
        };
        c.chosen = false;
        c.choose(View::default());
        assert_eq!(c.view.grid, c.config.grid);
    }
}
