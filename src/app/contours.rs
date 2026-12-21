//! 等値線の太さ・色・ラベルを、図とコマンドから同じ条件で調整する。
use super::{Control, Effect, Menu, panel::Panel, tr};
use crate::view::{ContourStyle, Mode};
use anyhow::{Result, bail, ensure};

use super::vectors::{auto, color_name, parse_color};

fn labels(s: &str) -> Option<bool> {
    match s.to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" | "1" => Some(true),
        "off" | "false" | "no" | "0" => Some(false),
        _ => None,
    }
}

fn fields(style: ContourStyle) -> [String; 3] {
    [
        style.width.to_string(),
        color_name(style.color),
        if style.labels { "on" } else { "off" }.into(),
    ]
}

impl Control {
    pub fn contours_menu(&self) -> Panel {
        let [width, color, labels] = fields(self.view.contours);
        let en = self.english();
        let s = |ja: &str, english: &str| tr(en, ja, english);
        Panel::form(
            Menu::Contours,
            &s("等値線の調整", "Contour style"),
            &s(
                "contour 0.7 blue off　太さ・色・ラベル。ラベル行はクリックで切替",
                "contour 0.7 blue off  · width, color & labels; click labels to toggle",
            ),
            vec![
                (&s("線の太さ (px)", "Width (px)"), width),
                (&s("色 (英名・#RRGGBB)", "Color (name or #RRGGBB)"), color),
                (&s("ラベル (on/off)", "Labels (on/off)"), labels),
            ],
        )
    }

    fn require_contours(&self) -> Result<()> {
        ensure!(
            !self.view.series && (self.view.mode == Mode::Lines || self.view.overlay.is_some()),
            tr(
                self.english(),
                "等値線を表示している図でのみ調整できます",
                "Contour style is available only when contour lines are shown",
            )
        );
        Ok(())
    }

    pub fn set_contours(&mut self, values: &[String]) -> Result<Effect> {
        self.require_contours()?;
        let [width, color, label] = values else {
            bail!(tr(
                self.english(),
                "太さ・色・ラベルを指定してください",
                "Specify width, color and labels"
            ))
        };
        let default = ContourStyle::default();
        let width = if auto(width) {
            default.width
        } else {
            width
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && ContourStyle::WIDTH.contains(n))
                .ok_or_else(|| {
                    anyhow::anyhow!(tr(
                        self.english(),
                        "線の太さは 0.2〜6 px で指定してください",
                        "Use a contour width of 0.2–6 px"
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
                    "Use a color such as blue, white or #235BAD"
                ))
            })?
        };
        let labels = if auto(label) {
            default.labels
        } else {
            labels(label).ok_or_else(|| {
                anyhow::anyhow!(tr(
                    self.english(),
                    "ラベルは on または off で指定してください",
                    "Use on or off for labels"
                ))
            })?
        };
        self.view.contours = ContourStyle {
            width,
            color,
            labels,
        };
        self.panels.clear();
        Ok(Effect::Draw)
    }

    pub fn contour_command(&mut self, args: &str) -> Result<Effect> {
        self.require_contours()?;
        let mut values = fields(self.view.contours);
        let args: Vec<_> = args.split_whitespace().collect();
        match args.as_slice() {
            [] => {
                self.open(Menu::Contours);
                return Ok(Effect::Idle);
            }
            [s] if auto(s) => values = fields(ContourStyle::default()),
            ["width", value] => values[0] = value.to_string(),
            ["color", value] => values[1] = value.to_string(),
            ["labels", value] => values[2] = value.to_string(),
            [value] if parse_color(value).is_some() => values[1] = value.to_string(),
            [_, ..] if args.len() <= 3 => {
                for (slot, value) in values.iter_mut().zip(args) {
                    *slot = value.to_string()
                }
            }
            _ => bail!(tr(
                self.english(),
                "例　contour 0.7 blue off",
                "Try contour 0.7 blue off"
            )),
        }
        self.set_contours(&values)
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
        view::{Description, View},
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
            var: 0,
            overlay: Some(1),
            ..Default::default()
        });
        c
    }

    #[test]
    fn contour_form_and_commands_share_values() -> Result<()> {
        let mut c = control();
        c.submit_line("contour")?;
        assert_eq!(c.panels.last().unwrap().id, Menu::Contours);
        c.submit_line("contour 0.7 blue off")?;
        assert_eq!(
            c.view.contours,
            ContourStyle {
                width: 0.7,
                color: [29, 88, 173],
                labels: false,
            }
        );
        assert_eq!(c.contours_menu().values(), ["0.7", "blue", "off"]);
        for command in [
            "width 0.1",
            "width 7",
            "color #00?",
            "labels maybe",
            "0.7 blue maybe",
        ] {
            assert!(c.contour_command(command).is_err());
            assert_eq!(c.view.contours.width, 0.7);
            assert!(!c.view.contours.labels);
        }
        c.contour_command("labels on")?;
        assert!(c.view.contours.labels);
        c.contour_command("auto")?;
        assert_eq!(c.view.contours, ContourStyle::default());
        c.view.series = true;
        assert!(c.contour_command("width 0.7").is_err());
        Ok(())
    }

    #[test]
    fn contour_label_row_toggles_by_click() {
        let c = control();
        let mut p = c.contours_menu();
        assert_eq!(p.values()[2], "on");
        assert_eq!(p.click(2), None);
        assert_eq!(p.values()[2], "off");
        assert_eq!(p.click(2), None);
        assert_eq!(p.values()[2], "on");
    }

    #[test]
    fn switching_to_another_contour_plot_keeps_the_style() -> Result<()> {
        let mut c = control();
        c.contour_command("0.7 blue off")?;
        c.submit_line("style contour")?;
        c.submit_line("main t")?;
        assert_eq!(
            c.view.contours,
            ContourStyle {
                width: 0.7,
                color: [29, 88, 173],
                labels: false,
            }
        );
        Ok(())
    }
}
