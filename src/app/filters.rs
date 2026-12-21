//! 時間・水平スケールフィルターのメニューとコマンド入力。
use super::panel::Panel;
use super::{Control, Effect, Menu, Operation, tr};
use crate::filter::{DistanceUnit, Method, Pass, TimeUnit};
use anyhow::{Result, ensure};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Time,
    Space,
    Lon,
    Lat,
    All,
}

impl Target {
    pub(super) fn command(self) -> &'static str {
        match self {
            Self::Time => "time",
            Self::Space => "space",
            Self::Lon => "lon",
            Self::Lat => "lat",
            Self::All => "off",
        }
    }

    fn label(self, en: bool) -> String {
        match self {
            Self::Time => tr(en, "時間", "Time"),
            Self::Space => tr(en, "水平（経度と緯度）", "Longitude + latitude"),
            Self::Lon => tr(en, "経度方向", "Longitude"),
            Self::Lat => tr(en, "緯度方向", "Latitude"),
            Self::All => tr(en, "すべて", "All"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Spec {
    pub(super) target: Target,
    pub(super) method: crate::filter::Method,
    pub(super) pass: crate::filter::Pass,
}

fn method_name(method: Method) -> &'static str {
    match method {
        Method::Lanczos => "lanczos",
        Method::Butterworth => "butterworth",
    }
}

fn pass_name(pass: Pass) -> &'static str {
    match pass {
        Pass::Lowpass => "lowpass",
        Pass::Highpass => "highpass",
        Pass::Bandpass => "bandpass",
    }
}

fn method_label(en: bool, method: Method) -> String {
    match method {
        Method::Lanczos => tr(en, "Lanczos", "Lanczos"),
        Method::Butterworth => tr(en, "Butterworth", "Butterworth"),
    }
}

fn pass_label(en: bool, pass: Pass) -> String {
    match pass {
        Pass::Lowpass => tr(en, "ローパス", "low-pass"),
        Pass::Highpass => tr(en, "ハイパス", "high-pass"),
        Pass::Bandpass => tr(en, "バンドパス", "band-pass"),
    }
}

fn target_from_word(word: &str) -> Option<Target> {
    match crate::filter::domain(&word.to_ascii_lowercase()) {
        "time" => Some(Target::Time),
        "space" => Some(Target::Space),
        "lon" => Some(Target::Lon),
        "lat" => Some(Target::Lat),
        _ => None,
    }
}

fn space_axis(word: &str) -> Option<Target> {
    if word.eq_ignore_ascii_case("x") {
        Some(Target::Lon)
    } else {
        target_from_word(word).filter(|t| matches!(t, Target::Lon | Target::Lat))
    }
}

fn method_from_word(word: &str) -> Option<Method> {
    match word.to_ascii_lowercase().as_str() {
        "lanczos" | "lan" => Some(Method::Lanczos),
        "butterworth" | "butter" | "but" => Some(Method::Butterworth),
        _ => None,
    }
}

fn pass_from_word(word: &str) -> Option<Pass> {
    match word.to_ascii_lowercase().as_str() {
        "lowpass" | "low" | "lp" => Some(Pass::Lowpass),
        "highpass" | "high" | "hp" => Some(Pass::Highpass),
        "bandpass" | "band" | "bp" => Some(Pass::Bandpass),
        _ => None,
    }
}

/// Return the menu operation for an incomplete filter command.
pub(super) fn menu_operation(rest: &str) -> Option<Operation> {
    let words: Vec<_> = rest.split_whitespace().collect();
    match words.as_slice() {
        [] => Some(Operation::Open(Menu::Filter)),
        ["off"] => Some(Operation::FilterOff(Target::All)),
        ["off", target] => target_from_word(target).map(Operation::FilterOff),
        [domain, "off"] => target_from_word(domain).map(Operation::FilterOff),
        [domain] => target_from_word(domain)
            .filter(|target| *target != Target::All)
            .map(|target| Operation::Open(Menu::FilterMethods(target))),
        [domain, axis] if target_from_word(domain) == Some(Target::Space) => {
            space_axis(axis).map(|target| Operation::Open(Menu::FilterMethods(target)))
        }
        [domain, method, pass] => {
            let target = target_from_word(domain)?;
            let method = method_from_word(method)?;
            let pass = pass_from_word(pass)?;
            Some(Operation::Open(Menu::FilterForm(Spec {
                target,
                method,
                pass,
            })))
        }
        [domain, axis, method, pass] if target_from_word(domain) == Some(Target::Space) => {
            let target = space_axis(axis)?;
            let method = method_from_word(method)?;
            let pass = pass_from_word(pass)?;
            Some(Operation::Open(Menu::FilterForm(Spec {
                target,
                method,
                pass,
            })))
        }
        _ => None,
    }
}

fn number(value: f64) -> String {
    if (value - value.round()).abs() < 1.0e-10 {
        format!("{}", value.round() as i64)
    } else {
        format!("{value:.4}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

fn time_value(value: f64, unit: TimeUnit) -> String {
    let (value, suffix) = match unit {
        TimeUnit::Hour => (value / 3600., "h"),
        TimeUnit::Day => (value / 86_400., "d"),
    };
    format!("{}{suffix}", number(value))
}

fn distance_value(value: f64, unit: DistanceUnit) -> String {
    format!(
        "{}{}",
        number(value),
        if unit == DistanceUnit::Kilometer {
            "km"
        } else {
            "deg"
        }
    )
}

impl Control {
    fn old_values(&self, spec: Spec) -> Option<Vec<String>> {
        match spec.target {
            Target::Time => self.view.filters.time.as_ref().and_then(|f| {
                (f.method == spec.method && f.pass == spec.pass).then(|| {
                    let mut values = vec![time_value(f.cutoff, f.unit)];
                    if let Some(second) = f.second {
                        values.push(time_value(second, f.unit));
                    }
                    values
                })
            }),
            Target::Lon | Target::Lat | Target::Space => {
                let filter = match spec.target {
                    Target::Lon => self.view.filters.space.lon.as_ref(),
                    Target::Lat => self.view.filters.space.lat.as_ref(),
                    Target::Space => self.view.filters.space.lon.as_ref().or(self
                        .view
                        .filters
                        .space
                        .lat
                        .as_ref()),
                    _ => None,
                }?;
                (filter.method == spec.method && filter.pass == spec.pass).then(|| {
                    let mut values = vec![distance_value(filter.cutoff, filter.unit)];
                    if let Some(second) = filter.second {
                        values.push(distance_value(second, filter.unit));
                    }
                    values
                })
            }
            Target::All => None,
        }
    }

    fn filter_defaults(spec: Spec) -> Vec<String> {
        match (spec.target, spec.pass) {
            (Target::Time, Pass::Bandpass) => vec!["10d".into(), "60d".into()],
            (Target::Time, _) => vec!["10d".into()],
            (_, Pass::Bandpass) => vec!["500km".into(), "2000km".into()],
            (_, _) => vec!["500km".into()],
        }
    }

    pub(super) fn filter_menu(&self) -> Panel {
        use Operation::*;
        let en = self.english();
        let status = |target: Target| {
            let active = match target {
                Target::Time => self.view.filters.time.is_some(),
                Target::Space => {
                    self.view.filters.space.lon.is_some() || self.view.filters.space.lat.is_some()
                }
                Target::Lon => self.view.filters.space.lon.is_some(),
                Target::Lat => self.view.filters.space.lat.is_some(),
                Target::All => self.view.filters.active(),
            };
            if active {
                tr(en, "（有効）", " (active)")
            } else {
                String::new()
            }
        };
        let rows = [Target::Time, Target::Space, Target::Lon, Target::Lat]
            .into_iter()
            .map(|target| {
                (
                    format!("{}{}", target.label(en), status(target)),
                    Open(Menu::FilterMethods(target)),
                )
            })
            .chain(std::iter::once((
                tr(en, "すべて解除", "Turn off all filters"),
                FilterOff(Target::All),
            )))
            .collect();
        let mut p = Panel::list(Menu::Filter, &tr(en, "フィルター", "Filters"), rows);
        p.hint = tr(
            en,
            "時間または経度・緯度を選び、方式と通過帯域を指定",
            "Choose time or longitude/latitude, then a method and pass",
        );
        p
    }

    pub(super) fn filter_methods(&self, target: Target) -> Panel {
        use Operation::*;
        let en = self.english();
        let mut rows = Vec::with_capacity(7);
        for method in [Method::Lanczos, Method::Butterworth] {
            for pass in [Pass::Lowpass, Pass::Highpass, Pass::Bandpass] {
                let spec = Spec {
                    target,
                    method,
                    pass,
                };
                rows.push((
                    format!("{} {}", method_label(en, method), pass_label(en, pass)),
                    Open(Menu::FilterForm(spec)),
                ));
            }
        }
        rows.push((
            format!(
                "{} {}",
                tr(en, "解除", "Turn off"),
                target.label(en).to_ascii_lowercase()
            ),
            FilterOff(target),
        ));
        let mut p = Panel::list(
            Menu::FilterMethods(target),
            &format!("{} · {}", tr(en, "フィルター", "Filter"), target.label(en)),
            rows,
        );
        p.hint = if target == Target::Time {
            tr(
                en,
                "通過させる周期を時間（h）または日（d）で指定",
                "Choose periods in hours (h) or days (d)",
            )
        } else {
            tr(
                en,
                "通過させる波長を距離（km）または角度（deg）で指定",
                "Choose wavelengths in km or degrees (deg)",
            )
        };
        p
    }

    pub(super) fn filter_form(&self, spec: Spec) -> Panel {
        let en = self.english();
        let values = self
            .old_values(spec)
            .unwrap_or_else(|| Self::filter_defaults(spec));
        let time = spec.target == Target::Time;
        let title = format!(
            "{} · {} {}",
            spec.target.label(en),
            method_label(en, spec.method),
            pass_label(en, spec.pass)
        );
        let label = |a, b| tr(en, a, b);
        let (lower, upper, cutoff) = if time {
            (
                label("周期の下限", "Minimum period"),
                label("周期の上限", "Maximum period"),
                label("遮断周期", "Cutoff period"),
            )
        } else {
            (
                label("波長の下限", "Min. wavelength"),
                label("波長の上限", "Max. wavelength"),
                label("遮断波長", "Cutoff wavelength"),
            )
        };
        let hint = match (time, spec.pass) {
            (true, Pass::Bandpass) => label(
                "この範囲の周期を通す。単位は h または d",
                "Pass periods in this range. Use h or d.",
            ),
            (false, Pass::Bandpass) => label(
                "この範囲の波長を通す。単位は km または deg",
                "Pass wavelengths in this range. Use km or deg.",
            ),
            (true, Pass::Lowpass) => label(
                "指定値より長い周期を通す。単位は h または d",
                "Pass longer periods. Use h or d.",
            ),
            (true, Pass::Highpass) => label(
                "指定値より短い周期を通す。単位は h または d",
                "Pass shorter periods. Use h or d.",
            ),
            (false, Pass::Lowpass) => label(
                "指定値より長い波長を通す。単位は km または deg",
                "Pass longer wavelengths. Use km or deg.",
            ),
            (false, Pass::Highpass) => label(
                "指定値より短い波長を通す。単位は km または deg",
                "Pass shorter wavelengths. Use km or deg.",
            ),
        };
        let fields = if spec.pass == Pass::Bandpass {
            vec![
                (lower.as_str(), values[0].clone()),
                (upper.as_str(), values[1].clone()),
            ]
        } else {
            vec![(cutoff.as_str(), values[0].clone())]
        };
        Panel::form(Menu::FilterForm(spec), &title, &hint, fields)
    }

    pub(super) fn filter_command(&mut self, rest: &str) -> Result<Effect> {
        if let Some(op) = menu_operation(rest)
            && !matches!(op, Operation::FilterOff(_))
        {
            return self.perform(op);
        }
        let args: Vec<_> = rest.split_whitespace().collect();
        ensure!(
            !args.is_empty(),
            "filter needs time, space, lon, lat, or off"
        );
        self.apply_filter_args(&args)
    }

    pub(super) fn filter_values(&mut self, spec: Spec, values: &[String]) -> Result<Effect> {
        let expected = usize::from(spec.pass == Pass::Bandpass) + 1;
        ensure!(
            values.len() == expected,
            "{}",
            tr(
                self.english(),
                "フィルターのカットオフ値を指定してください",
                "Enter the filter cutoff value(s)",
            )
        );
        let mut args = vec![
            spec.target.command(),
            method_name(spec.method),
            pass_name(spec.pass),
        ];
        args.extend(values.iter().map(String::as_str));
        self.apply_filter_args(&args)
    }

    pub(super) fn filter_off(&mut self, target: Target) -> Result<Effect> {
        let args = match target {
            Target::All => vec!["off"],
            Target::Time => vec!["off", "time"],
            Target::Space => vec!["off", "space"],
            Target::Lon => vec!["off", "lon"],
            Target::Lat => vec!["off", "lat"],
        };
        self.apply_filter_args(&args)
    }

    fn apply_filter_args(&mut self, args: &[&str]) -> Result<Effect> {
        // Parse on a clone so an invalid command cannot leave a partial view.
        let mut filters = self.view.filters.clone();
        filters.apply_command(args)?;
        let changed = filters != self.view.filters;
        if changed {
            let mut view = self.view.clone();
            view.filters = filters;
            // Manual colour levels describe the unfiltered values.
            view.levels = None;
            for color in self.colors.iter_mut().flatten() {
                color.levels = None;
            }
            self.view = view;
            self.panels.clear();
            Ok(Effect::Draw)
        } else {
            self.panels.clear();
            Ok(Effect::Idle)
        }
    }
}

#[test]
fn familiar_filter_names() {
    assert_eq!(pass_label(false, Pass::Lowpass), "ローパス");
    assert_eq!(pass_label(false, Pass::Highpass), "ハイパス");
    assert_eq!(pass_label(false, Pass::Bandpass), "バンドパス");
}
