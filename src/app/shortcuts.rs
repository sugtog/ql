//! パネル、行入力、Tab 補完、Ctrl 操作で同じコマンドを共有する。
use super::{
    Axis, Control, Menu,
    Operation::{self, *},
    Prompt,
    menu::Group,
    panel::Panel,
    tr,
};
use crate::{
    config::ThemeMode,
    projection::Projection,
    resample::Method,
    view::{Format, Land, Mode as Style, Operation as Quantity},
};

const HOTKEYS: &[(char, &str)] = &[
    ('s', "save"),
    ('t', "time"),
    ('e', "lev"),
    ('g', "proj"),
    ('o', "vars"),
    ('x', "axes"),
    ('y', "ts"),
    ('q', "cmap"),
    ('r', "range"),
    ('u', "unit"),
    ('w', "world"),
    ('b', "back"),
    ('f', "forward"),
    ('c', "clim"),
    ('a', "anomaly"),
];

pub(crate) fn hotkey(c: char) -> Option<&'static str> {
    HOTKEYS
        .iter()
        .find(|(key, _)| *key == c)
        .map(|&(_, word)| word)
}

// 第1語が同じなら、単独で選択画面、引数付きでその選択を直接適用する。
const ROUTES: &[(&str, Operation)] = &[
    ("menu", Open(Menu::Root)),
    ("help", Open(Menu::Help)),
    ("view", Open(Menu::Group(Group::View))),
    ("map", Open(Menu::Group(Group::Map))),
    ("plot", Open(Menu::Group(Group::Plot))),
    ("analysis", Open(Menu::Group(Group::Analysis))),
    ("sections", Open(Menu::Group(Group::Sections))),
    ("mean", Open(Menu::Mean)),
    ("integral", Open(Menu::Integral)),
    ("resample", Open(Menu::Resample)),
    ("resample mean", Open(Menu::ResampleInterval(Method::Mean))),
    ("resample sum", Open(Menu::ResampleInterval(Method::Sum))),
    ("resample off", SetResample(None)),
    ("gradient", Open(Menu::Gradient)),
    ("gradient lon", Analyze("gradient lon")),
    ("gradient lat", Analyze("gradient lat")),
    ("gradient mag", Analyze("gradient mag")),
    ("gradient lev", Analyze("gradient lev")),
    ("gradient time", Analyze("gradient time")),
    ("convergence", Open(Menu::Convergence)),
    ("divergence", Open(Menu::Divergence)),
    ("curl", Open(Menu::Curl)),
    ("analysis off", Analyze("analysis off")),
    ("filter", Open(Menu::Filter)),
    ("vars", Open(Menu::Variables)),
    ("add", Open(Menu::AddFile)),
    ("layers", Open(Menu::Build)),
    ("datasets", Open(Menu::Datasets)),
    ("time", Open(Menu::Browse(Axis::Time))),
    ("lev", Open(Menu::Browse(Axis::Z))),
    ("period", Open(Menu::Period)),
    ("region", Open(Menu::Region)),
    ("zoom", Open(Menu::Zoom)),
    ("fit", Fit),
    ("proj", Open(Menu::Projection)),
    ("land", Open(Menu::Land)),
    ("center", Open(Menu::ProjectionOptions)),
    ("style", Open(Menu::Style)),
    ("style contourf", Paint(Style::Fill)),
    ("style pcolormesh", Paint(Style::Mesh)),
    ("style contour", Paint(Style::Lines)),
    ("vector", Open(Menu::Vectors)),
    ("contour", Open(Menu::Contours)),
    ("grid", Open(Menu::Grid)),
    ("grid default", Open(Menu::GridDefaults)),
    ("grid save", SaveGrid),
    ("cmap", Open(Menu::Colors)),
    ("range", Open(Menu::Range)),
    ("scale", Open(Menu::Scale)),
    ("range auto", AutoScale),
    ("range exact", ExactRange),
    ("range region", ByRegion),
    ("range levels", AllZ),
    ("unit", Open(Menu::Units)),
    ("math", Open(Menu::Transform)),
    ("axes", Open(Menu::Sections)),
    ("axes map", ReturnMap),
    ("transpose", Transpose),
    ("log", LogZ),
    ("reverse", ReverseTime),
    ("inspect", Open(Menu::Readout)),
    ("ts", Open(Menu::Series)),
    ("ts point", SeriesPoint),
    ("ts area", SeriesArea),
    ("ts here", InspectSeries),
    ("ts coords", Open(Menu::SeriesForm)),
    ("clim", Clim(Quantity::Climate)),
    ("anomaly", Clim(Quantity::Anomaly)),
    ("smooth", Smooth),
    ("baseline", Open(Menu::Baseline)),
    ("playback", Open(Menu::Playback)),
    ("buffer", Buffer),
    ("play", Play),
    ("back", BackView),
    ("forward", ForwardView),
    ("views", Open(Menu::Views)),
    ("prefs", Open(Menu::Settings)),
    ("language", Open(Menu::Language)),
    ("language ja", Language(false)),
    ("language en", Language(true)),
    ("cache", Open(Menu::Cache)),
    ("cache 512m", CacheLimit(512)),
    ("cache 1g", CacheLimit(1024)),
    ("cache 2g", CacheLimit(2048)),
    ("cache 5g", CacheLimit(5120)),
    ("cache 10g", CacheLimit(10240)),
    ("cache off", CacheLimit(0)),
    ("theme", Open(Menu::Theme)),
    ("theme system", Theme(ThemeMode::System)),
    ("theme light", Theme(ThemeMode::Light)),
    ("theme dark", Theme(ThemeMode::Dark)),
    ("autorange on", AutoRange(true)),
    ("autorange off", AutoRange(false)),
    ("index", Open(Menu::Base)),
    ("index 0", Base(0)),
    ("index 1", Base(1)),
    ("defaults", Open(Menu::SaveDefaults)),
    ("codec", Open(Menu::Codec)),
    ("codec h264", DefaultCodec(Format::H264)),
    ("codec h265", DefaultCodec(Format::H265)),
    ("codec gif", DefaultCodec(Format::Gif)),
    ("palette", SavePalette),
    ("save-clim", SaveBaseline),
    ("details", Open(Menu::Details)),
    ("stats", ResetStats),
    ("prepare", Precompute),
    ("save", Open(Menu::Save)),
    ("batch", Open(Menu::Batch)),
    ("save png", Open(Menu::SaveAs(Format::Png))),
    ("save pdf", Open(Menu::SaveAs(Format::Pdf))),
    ("save h264", Open(Menu::SaveAs(Format::H264))),
    ("save h265", Open(Menu::SaveAs(Format::H265))),
    ("save gif", Open(Menu::SaveAs(Format::Gif))),
    ("save theme", Open(Menu::SaveTheme)),
    ("save theme light", SaveTheme(ThemeMode::Light)),
    ("save theme dark", SaveTheme(ThemeMode::Dark)),
    ("save destination", Destination),
    ("save default theme", Open(Menu::SaveThemeDefault)),
    (
        "save default theme light",
        DefaultSaveTheme(ThemeMode::Light),
    ),
    ("save default theme dark", DefaultSaveTheme(ThemeMode::Dark)),
    ("save default destination", Open(Menu::SaveDestination)),
    ("save default destination local", DefaultDestination(false)),
    ("save default destination remote", DefaultDestination(true)),
];

/// メタデータや保存の完了待ちでも、確定した外観・言語の指示だけはすぐに扱う。
pub(super) fn appearance(
    keys: &std::collections::VecDeque<(super::Key, usize)>,
) -> Option<(usize, Operation)> {
    use super::Key;
    let side = keys.front()?.1;
    let mut text = String::new();
    for (i, (k, source)) in keys.iter().enumerate() {
        if *source != side {
            return None;
        }
        match k {
            Key::Char(c) => text.push(*c),
            Key::Paste(s) => text.push_str(s),
            Key::Enter => {
                return ROUTES
                    .iter()
                    .find(|(name, op)| *name == text.trim() && matches!(op, Theme(_) | Language(_)))
                    .map(|(_, op)| (i + 1, op.clone()));
            }
            _ => return None,
        }
    }
    None
}

pub(crate) fn menu_commands() -> Vec<String> {
    ["lon", "lat", "world", "main", "wind", "overlay", "plev"]
        .into_iter()
        .chain(ROUTES.iter().map(|(k, _)| *k).filter(|k| !k.contains(' ')))
        .map(str::to_owned)
        .collect()
}

pub(crate) fn arguments(cmd: &str) -> Vec<String> {
    match cmd {
        "proj" => Projection::ALL
            .into_iter()
            .map(|p| p.name().to_ascii_lowercase())
            .collect(),
        "cmap" => ["auto", "reverse"]
            .into_iter()
            .chain(crate::color::palette_pairs().flatten())
            .chain(crate::color::palette_pairs().flatten().filter_map(|name| {
                let short = name.split_once('.')?.1;
                crate::color::palette_name(short).map(|_| short)
            }))
            .map(str::to_owned)
            .collect(),
        "mean" | "integral" => Axis::ALL.into_iter().map(|a| a.name().to_owned()).collect(),
        "axes" => std::iter::once("map")
            .chain(Axis::ALL.into_iter().map(Axis::name))
            .map(str::to_owned)
            .collect(),
        "period" => vec!["all".into()],
        "center" => vec!["auto".into()],
        "filter" => vec![
            "time".into(),
            "space".into(),
            "lon".into(),
            "lat".into(),
            "off".into(),
        ],
        "contour" => ["auto", "width", "color", "labels", "on", "off"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        "grid" => [
            "auto", "default", "save", "width", "color", "labels", "lines", "on", "off",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        "land" => ["on", "off", "auto"]
            .into_iter()
            .chain(crate::render::wind::COLORS.iter().map(|(name, _)| *name))
            .map(str::to_owned)
            .collect(),
        _ => ROUTES
            .iter()
            .filter_map(|(k, _)| {
                let (name, arg) = k.split_once(' ')?;
                (name == cmd).then(|| arg.to_string())
            })
            .collect(),
    }
}

pub(super) fn hint(id: Menu, op: &Operation, index: usize) -> String {
    if matches!(id, Menu::Details | Menu::Help) {
        return String::new();
    }
    let key = match op {
        More(want) => return want.command().unwrap_or_else(|| format!(":{index}")),
        Accept(_) | ConfirmRead => "Enter",
        Open(Menu::MainVar) => "main",
        Open(Menu::MainMode) => "style",
        Mode(kind) if *kind != Style::Wind => return hint(id, &Paint(*kind), index),
        Open(Menu::ContourVar) => "overlay",
        Open(Menu::WindVar) => "wind",
        SetUnit(unit) => return format!("unit {}", crate::units::display(unit).replace('°', "")),
        Project(p) => return format!("proj {}", p.name().to_ascii_lowercase()),
        SetLand(Land::Off) => return "land off".into(),
        SetLand(Land::Auto | Land::Configured(_)) => return "land auto".into(),
        SetLand(Land::Color(color)) => {
            let value = format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2]);
            return format!("land {value}");
        }
        Palette(p) => return format!("cmap {}", p.as_deref().unwrap_or("auto")),
        Open(Menu::Fixed([x, y])) => return format!("axes {} {}", x.name(), y.name()),
        Open(Menu::MeanRange(axis)) => return format!("mean {}", axis.name()),
        Open(Menu::IntegralRange(axis)) => return format!("integral {}", axis.name()),
        SetResample(Some(spec)) => return format!("resample {} {}", spec.interval, spec.method),
        Analyze(cmd) => return (*cmd).to_owned(),
        Open(Menu::FilterMethods(target)) => {
            return format!("filter {}", target.command());
        }
        Open(Menu::FilterForm(spec)) => {
            return format!(
                "filter {} {} {}",
                spec.target.command(),
                match spec.method {
                    crate::filter::Method::Lanczos => "lanczos",
                    crate::filter::Method::Butterworth => "butterworth",
                },
                match spec.pass {
                    crate::filter::Pass::Lowpass => "lowpass",
                    crate::filter::Pass::Highpass => "highpass",
                    crate::filter::Pass::Bandpass => "bandpass",
                }
            );
        }
        FilterOff(target) => {
            return if *target == super::filters::Target::All {
                "filter off".into()
            } else {
                format!("filter off {}", target.command())
            };
        }
        Play => return "play  Space".into(),
        Open(Menu::Build) => return "layers  +".into(),
        ZoomOut | World => "world",
        Back => "Esc",
        Quit => "q",
        _ => {
            let Some(&(key, _)) = ROUTES.iter().find(|(_, action)| action == op) else {
                return format!(":{index}");
            };
            key
        }
    };
    if let Some((c, _)) = HOTKEYS.iter().find(|(_, name)| *name == key) {
        format!("{key}  Ctrl+{}", c.to_ascii_uppercase())
    } else {
        key.to_string()
    }
}

impl Control {
    /// メニュー上で選べない操作はコマンドからも実行しない。
    pub fn menu_command(&self, line: &str) -> Option<Operation> {
        let line = line.trim();
        let (name, arg) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let arg = arg.trim();
        if name == "contour" && arg.is_empty() && self.info.fields.is_empty() {
            return None;
        }
        if matches!(name, "main" | "overlay" | "wind")
            || matches!(name, "vars" | "convergence" | "divergence" | "curl") && !arg.is_empty()
        {
            return self.variable_op(name, arg).ok();
        }
        let op = match name {
            "filter" => super::filters::menu_operation(arg)?,
            "resample" if arg.contains(char::is_whitespace) && self.can_resample() => {
                return Some(SetResample(Some(super::resample::parse(arg).ok()?)));
            }
            "mean" | "integral" if !arg.is_empty() => {
                let axis = Axis::ALL
                    .into_iter()
                    .find(|a| a.name().eq_ignore_ascii_case(arg))?;
                Open(if name == "mean" {
                    Menu::MeanRange(axis)
                } else {
                    Menu::IntegralRange(axis)
                })
            }
            "proj" if !arg.is_empty() => Project(arg.replace(['-', '_'], "").parse().ok()?),
            "land" if !arg.is_empty() => {
                if arg.eq_ignore_ascii_case("on") || arg.eq_ignore_ascii_case("auto") {
                    SetLand(crate::view::Land::Auto)
                } else if arg.eq_ignore_ascii_case("off") {
                    SetLand(crate::view::Land::Off)
                } else {
                    SetLand(crate::view::Land::Color(crate::color::parse_color(arg)?))
                }
            }
            "cmap" if !arg.is_empty() && !self.info.fields.is_empty() => {
                Palette(if arg.eq_ignore_ascii_case("auto") {
                    None
                } else {
                    Some(if arg.eq_ignore_ascii_case("reverse") {
                        let name =
                            self.view.palette.as_deref().unwrap_or_else(|| {
                                crate::color::default_palette(self.m(), &self.view)
                            });
                        crate::color::reverse_name(name)
                    } else {
                        crate::color::palette_name(arg)?.to_string()
                    })
                })
            }
            "world" if arg.is_empty() => {
                if self.view.map() {
                    World
                } else {
                    ZoomOut
                }
            }
            "coords" if arg.is_empty() => Open(Menu::SeriesForm),
            _ => ROUTES
                .iter()
                .find(|(k, _)| {
                    let (key, value) = k.split_once(' ').unwrap_or((k, ""));
                    key == name && value.eq_ignore_ascii_case(arg)
                })?
                .1
                .clone(),
        };
        if matches!(op, AutoRange(_)) {
            return Some(op);
        }
        if op == Open(Menu::Root) {
            return Some(op);
        }
        if matches!(op, SetLand(_)) {
            return self.view.map().then_some(op);
        }
        let root = self.menu(Menu::Root);
        if root.contains(&op) {
            return Some(op);
        }
        let parent = match op {
            Open(Menu::AddFile) => Menu::Variables,
            Open(Menu::SaveAs(_) | Menu::Batch | Menu::SaveTheme) | Destination => Menu::Save,
            SaveTheme(_) => Menu::SaveTheme,
            DefaultSaveTheme(_) => Menu::SaveThemeDefault,
            DefaultDestination(_) => Menu::SaveDestination,
            SeriesPoint | SeriesArea | InspectSeries | Open(Menu::SeriesForm) => Menu::Series,
            Project(_) => Menu::Projection,
            SetLand(_) => Menu::Group(Group::Map),
            Open(Menu::Land) => Menu::Group(Group::Map),
            Open(Menu::LandColor) => Menu::Settings,
            Palette(_) => Menu::Colors,
            Paint(_) => Menu::Style,
            Open(Menu::Contours | Menu::Grid) => Menu::Group(Group::Plot),
            Open(Menu::GridDefaults) | SaveGrid => Menu::Settings,
            Open(Menu::Scale) | AutoScale | ExactRange | ByRegion | AllZ => Menu::Range,
            Transpose | ReturnMap | LogZ | ReverseTime => Menu::Sections,
            Open(Menu::MeanRange(_)) => Menu::Mean,
            Open(Menu::IntegralRange(_)) => Menu::Integral,
            Open(Menu::ResampleInterval(_)) | SetResample(_) => Menu::Resample,
            Open(Menu::Divergence) => Menu::Convergence,
            Analyze(_) => Menu::Gradient,
            Language(_) => Menu::Language,
            Theme(_) => Menu::Theme,
            AutoRange(_) => Menu::Settings,
            CacheLimit(_) => Menu::Cache,
            Base(_) => Menu::Base,
            DefaultCodec(_) => Menu::Codec,
            Open(Menu::FilterMethods(_)) | FilterOff(super::filters::Target::All) => Menu::Filter,
            FilterOff(target) => Menu::FilterMethods(target),
            Open(Menu::FilterForm(spec)) => Menu::FilterMethods(spec.target),
            _ => Menu::Settings,
        };
        let route_to_save = matches!(
            parent,
            Menu::SaveTheme | Menu::SaveThemeDefault | Menu::SaveDestination
        ) && root.contains(&Open(Menu::Save))
            || root.contains(&Open(parent));
        let available = route_to_save
            || matches!(parent, Menu::FilterMethods(_))
                && root.contains(&Open(Menu::Filter))
                && self.menu(Menu::Filter).contains(&Open(parent))
            || (parent != Menu::Settings && self.menu(Menu::Settings).contains(&Open(parent)));
        (available && self.menu(parent).contains(&op)).then_some(op)
    }
    pub fn panel_prompt(&self, p: &Panel) -> Prompt {
        let mut prompt = p.prompt();
        prompt.trail = self
            .panels
            .iter()
            .take(self.panels.len().saturating_sub(1))
            .map(|page| page.title.clone())
            .collect();
        if matches!(p.id, Menu::ConfirmRead(_))
            && prompt.selected == 0
            && let Some(row) = prompt.rows.get_mut(1)
        {
            row.key = "↓ Enter".into();
        }
        prompt.filter_hint = if matches!(p.id, Menu::Browse(_)) {
            tr(self.english(), "移動", "Go to")
        } else if !p.is_form() && !matches!(p.id, Menu::ConfirmRead(_)) {
            tr(self.english(), "絞り込み", "Filter")
        } else {
            String::new()
        };
        if p.has_footer() {
            prompt.footer = Some(tr(
                self.english(),
                "この条件で描画",
                "Plot with these settings",
            ));
        }
        prompt
    }
}

#[cfg(test)]
mod tests;
