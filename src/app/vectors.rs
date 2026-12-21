//! 風の間引きと描画倍率は表示条件。元の格子値と風速の統計は変えない。
use super::{Control, Effect, Menu, panel::Panel, tr};
use crate::render::wind::{COLORS, Vectors};
use anyhow::{Result, bail, ensure};

pub(super) fn auto(s: &str) -> bool {
    s.is_empty() || s.eq_ignore_ascii_case("auto") || s == "自動"
}

pub(super) fn parse_color(s: &str) -> Option<[u8; 3]> {
    if let Some((_, rgb)) = COLORS.iter().find(|(name, _)| name.eq_ignore_ascii_case(s)) {
        return Some(*rgb);
    }
    let hex = s.strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    match hex.len() {
        3 => Some([8, 4, 0].map(|i| ((value >> i) & 15) as u8 * 17)),
        6 => Some([16, 8, 0].map(|i| (value >> i) as u8)),
        _ => None,
    }
}

pub(super) fn color_name(rgb: [u8; 3]) -> String {
    COLORS.iter().find(|(_, named)| *named == rgb).map_or_else(
        || format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]),
        |(name, _)| (*name).to_string(),
    )
}

fn fields(style: Vectors) -> [String; 3] {
    let color = match style.color {
        None => "auto".into(),
        Some(rgb) => color_name(rgb),
    };
    [style.spacing.to_string(), style.length.to_string(), color]
}

impl Control {
    pub fn vectors_menu(&self) -> Panel {
        let [spacing, length, color] = fields(self.view.vectors);
        let en = self.english();
        let s = |ja: &str, english: &str| tr(en, ja, english);
        let labels = [
            s("間隔 (px)", "Spacing (px)"),
            s("長さ (倍)", "Length (×)"),
            s("色 (英名・#RRGGBB)", "Color (name or #RRGGBB)"),
            s("鉛直成分の倍率", "Vertical (× auto)"),
        ];
        let mut rows = vec![
            (labels[0].as_str(), spacing),
            (labels[1].as_str(), length),
            (labels[2].as_str(), color),
        ];
        let hint = if self.view.vertical_section() {
            rows.push((labels[3].as_str(), self.view.vertical_factor.to_string()));
            s(
                "鉛直成分だけを調整できます。1 で自動の長さに戻ります",
                "Set vertical to 1 to restore its automatic scale",
            )
        } else {
            s(
                "間隔を狭めると矢印が増えます。空欄で既定値に戻ります",
                "Smaller spacing draws more arrows. Clear to reset",
            )
        };
        Panel::form(
            Menu::Vectors,
            &s("ベクトルの調整", "Vector style"),
            &hint,
            rows,
        )
    }

    fn require_wind(&self) -> Result<()> {
        ensure!(
            self.view.wind.is_some() && (self.view.map() || self.view.vertical_section()),
            tr(
                self.english(),
                "先に風の組を選んでください",
                "Select a wind pair first"
            )
        );
        Ok(())
    }

    pub fn set_vectors(&mut self, values: &[String]) -> Result<Effect> {
        self.require_wind()?;
        let en = self.english();
        let default = Vectors::default();
        let number = |s: &str, fallback| {
            if auto(s) {
                Some(fallback)
            } else {
                s.parse::<f64>().ok()
            }
        };
        let spacing = number(&values[0], default.spacing)
            .filter(|n| Vectors::SPACING.contains(n))
            .ok_or_else(|| {
                anyhow::anyhow!(tr(
                    en,
                    "間隔は 8〜256 px で指定してください",
                    "Use a spacing of 8–256 px"
                ))
            })?;
        let length = number(&values[1], default.length)
            .filter(|n| Vectors::LENGTH.contains(n))
            .ok_or_else(|| {
                anyhow::anyhow!(tr(
                    en,
                    "長さは 0.1〜8 倍で指定してください",
                    "Use a length factor of 0.1–8"
                ))
            })?;
        let color = if auto(&values[2]) {
            None
        } else {
            Some(parse_color(&values[2]).ok_or_else(|| {
                anyhow::anyhow!(tr(
                    en,
                    "色は blue、white、#235BAD のように指定してください",
                    "Use a color such as blue, white or #235BAD"
                ))
            })?)
        };
        if let Some(multiplier) = values.get(3) {
            ensure!(
                self.view.vertical_section(),
                tr(
                    en,
                    "鉛直成分の倍率は鉛直断面で指定してください",
                    "The vertical scale applies only to vertical sections"
                )
            );
            self.view.vertical_factor = number(multiplier, 1.)
                .filter(|n| Vectors::VERTICAL.contains(n))
                .ok_or_else(|| {
                    anyhow::anyhow!(tr(
                        en,
                        "鉛直成分の倍率は 0.01〜100 で指定してください",
                        "Use a vertical factor of 0.01–100"
                    ))
                })?;
        }
        self.view.vectors = Vectors {
            spacing,
            length,
            color,
        };
        self.panels.clear();
        Ok(Effect::Draw)
    }

    pub fn vector_command(&mut self, args: &str) -> Result<Effect> {
        self.require_wind()?;
        let mut values = fields(self.view.vectors).to_vec();
        let args: Vec<_> = args.split_whitespace().collect();
        match args.as_slice() {
            [] => {
                self.open(Menu::Vectors);
                return Ok(Effect::Idle);
            }
            [s] if auto(s) => {
                values = fields(Vectors::default()).to_vec();
                if self.view.vertical_section() {
                    values.push("1".into());
                }
            }
            ["vertical", n] => values.push(n.to_string()),
            ["spacing", n] => values[0] = n.to_string(),
            ["length", n] => values[1] = n.to_string(),
            ["color", c] => values[2] = c.to_string(),
            [c] if parse_color(c).is_some() => values[2] = c.to_string(),
            [_, ..] if args.len() <= 3 => {
                for (slot, value) in values.iter_mut().zip(args) {
                    *slot = value.to_string()
                }
            }
            _ => bail!(tr(
                self.english(),
                "例  vector 25 1.5 blue",
                "Try vector 25 1.5 blue"
            )),
        }
        self.set_vectors(&values)
    }
}

#[test]
fn vector_form_and_command_share_values_and_reject_incomplete_changes() -> Result<()> {
    let mut info =
        crate::engine::Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?.info;
    info.fields = ["u", "v"]
        .map(|name| crate::model::Meta {
            name: name.into(),
            units: "m s-1".into(),
            ..Default::default()
        })
        .into();
    info.sources.push(info.sources[0].clone());
    let mut c = Control::new(info.into(), Default::default(), Default::default());
    c.submit_line("vector")?;
    assert_eq!(c.panels.last().unwrap().id, Menu::Vectors);
    c.submit_line("vector 32 1.5 #Fc4")?;
    assert!(c.panels.is_empty());
    let style = c.view.vectors;
    assert_eq!(style.color, Some([255, 204, 68]));
    assert_eq!(c.vectors_menu().values(), ["32", "1.5", "#FFCC44"]);
    for command in [
        "20 0 red",
        "length nan",
        "spacing 1",
        "20 2 #00?",
        "color unknown",
    ] {
        assert!(c.vector_command(command).is_err());
        assert_eq!(c.view.vectors, style);
    }
    c.vector_command("color white")?;
    assert_eq!(
        c.view.vectors,
        Vectors {
            color: Some([255; 3]),
            ..style
        }
    );
    c.vector_command("auto")?;
    assert_eq!(c.view.vectors, Vectors::default());
    c.set_vectors(&["".into(), "2".into(), "blue".into()])?;
    assert_eq!(c.vectors_menu().values(), ["25", "2", "blue"]);
    Ok(())
}
