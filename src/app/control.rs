//! 初期選択、キー操作、設定。計算を要求する前に変更後の全条件を検証する。
use super::*;
use crate::{
    catalog, commands,
    config::{Config, ThemeMode},
    editor::{Action, Editor, History},
    projection::Projection,
    render::labels,
    view::{Axis, Land, Mode, Operation as Op, Pick},
};
use anyhow::{Context, ensure};
use panel::Panel;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Menu {
    Root,
    Group(super::menu::Group),
    Batch,
    Vectors,
    Contours,
    Grid,
    GridDefaults,
    Units,
    Transform,
    Series,
    SeriesForm,
    Variables,
    /// 起動時に塗り変数を読んだ後、重ね描きの種類を選ぶ。
    InitialLayers,
    AddFile,
    Build,
    Sections,
    Fixed([Axis; 2]),
    Mean,
    Integral,
    MeanRange(Axis),
    IntegralRange(Axis),
    Resample,
    ResampleInterval(crate::resample::Method),
    Gradient,
    Convergence,
    Divergence,
    Curl,
    Browse(Axis),
    Range,
    MainVar,
    MainMode,
    ContourVar,
    WindVar,
    Common,
    Warnings,
    Region,
    Zoom,
    Style,
    Projection,
    ProjectionOptions,
    Land,
    LandColor,
    Colors,
    Scale,
    Settings,
    Language,
    Theme,
    Cache,
    Base,
    Details,
    Help,
    Readout,
    Playback,
    Period,
    Datasets,
    Candidates,
    Views,
    NameView,
    Save,
    SaveAs(crate::view::Format),
    SaveDefaults,
    SaveTheme,
    SaveThemeDefault,
    SaveDestination,
    Codec,
    Conflict,
    ConfirmRead(usize),
    Baseline,
    Filter,
    FilterMethods(super::filters::Target),
    FilterForm(super::filters::Spec),
}
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Operation {
    BackView,
    ForwardView,
    SeriesPoint,
    SeriesArea,
    InspectSeries,
    ZoomOut,
    SetUnit(String),
    Open(Menu),
    Apply(Menu),
    Back,
    Quit,
    Choose(Box<View>),
    More(sources::Want),
    Main(usize),
    Mode(Mode),
    Contour(Option<usize>),
    Wind(Option<[usize; 2]>),
    Accept(bool),
    Move(Axis, isize),
    Jump(Axis, usize),
    ReturnMap,
    Transpose,
    LogZ,
    ReverseTime,
    Analyze(&'static str),
    AnalyzeWind(Menu, [usize; 2]),
    SetResample(Option<crate::resample::Resample>),
    ByRegion,
    AllZ,
    AutoScale,
    ExactRange,
    SavePalette,
    SaveGrid,
    SaveBaseline,
    Play,
    Project(Projection),
    SetLand(Land),
    Paint(Mode),
    Component(usize),
    Palette(Option<String>),
    Language(bool),
    Theme(ThemeMode),
    SaveTheme(ThemeMode),
    DefaultSaveTheme(ThemeMode),
    DefaultDestination(bool),
    CacheLimit(u64),
    AutoRange(bool),
    Base(usize),
    Fit,
    World,
    Destination,
    DefaultCodec(crate::view::Format),
    Replace(bool),
    ConfirmRead,
    Clim(Op),
    Smooth,
    ResetStats,
    Buffer,
    Precompute,
    ListVars(String),
    Dataset(String, String),
    Restore(String),
    FilterOff(super::filters::Target),
}
#[derive(Default)]
pub(super) enum Effect {
    #[default]
    Idle,
    Chain(Box<Effect>, usize, VecDeque<String>),
    Shell(String),
    LandDefault,
    Draw,
    Refresh,
    Lookup(String),
    Switch(Vec<String>),
    Extend(sources::Want),
    Prepare,
    ConfirmRead(bool),
    Buffer(isize),
    CacheLimit(Option<u64>),
    Restore(String),
    Play,
    Quit,
    Cancel,
    Write(crate::export::Save),
    Navigate(bool),
}

#[derive(Clone)]
pub(super) struct Colors {
    palette: Option<String>,
    pub(super) levels: Option<[f64; 3]>,
    region: Option<Rect>,
    all_levels: bool,
}

pub(super) struct Control {
    pub info: Arc<Description>,
    pub original: Arc<Description>,
    pub draft: View,
    pub config: Config,
    pub shown: Option<Arc<Frame>>,
    pub probe: Option<Box<crate::stream::Tile>>,
    pub(super) colors: [Option<Colors>; 3],
    pub remote_save: bool,
    /// 保存を取り消したときに戻す切替前の保存先。
    pub previous_destination: Option<bool>,
    /// このセッションの保存図に適用する背景。既定値へは自動保存しない。
    pub save_theme: ThemeMode,
    pub cache: crate::cloud::CachePolicy,
    pub conflict: Option<(crate::export::Save, std::path::PathBuf)>,
    pub map: Option<View>,
    pub inspect: Option<[usize; 2]>,
    pub hover: Option<[usize; 2]>,
    pub picking: Option<super::actions::Picking>,
    pub anchor: Option<[usize; 2]>,
    pub view: View,
    pub playback: Playback,
    pub auto_fps: bool,
    pub editors: [Editor; 2],
    pub history: History,
    pub panels: Vec<Panel>,
    pub active: usize,
    pub accepted: Option<String>,
    pub notice: String,
    pub chosen: bool,
    pub first: bool,
}
pub(super) fn tr(en: bool, ja: &str, english: &str) -> String {
    if en { english } else { ja }.to_owned()
}
pub(super) fn diagnostic(en: bool, s: &str) -> String {
    if en {
        crate::i18n::translated(s)
    } else {
        s.to_owned()
    }
}
impl Control {
    pub fn new(info: Arc<Description>, config: Config, history: History) -> Self {
        let remote_save = info.remote && config.save_remote.unwrap_or(false);
        let mut c = Self {
            original: info.clone(),
            info,
            draft: View::default(),
            remote_save,
            previous_destination: None,
            save_theme: config.save_theme,
            cache: crate::cloud::CachePolicy::default(),
            conflict: None,
            config,
            colors: Default::default(),
            shown: None,
            probe: None,
            map: None,
            inspect: None,
            hover: None,
            picking: None,
            anchor: None,
            history,
            view: View::default(),
            playback: Playback::full(1),
            auto_fps: true,
            editors: Default::default(),
            panels: vec![],
            active: 0,
            accepted: None,
            notice: String::new(),
            chosen: false,
            first: true,
        };
        if c.info.fields.is_empty() {
            c.panels.push(c.initial_variables());
            return c;
        }
        let options = c.options();
        if !c.info.warnings.is_empty() {
            c.open(Menu::Warnings)
        } else if options.len() == 1
            || c.info.fields.len() == 2
                && options.first().is_some_and(|(_, v)| v.mode == Mode::Wind)
        {
            c.choose(options[0].1.clone());
        } else {
            c.open(Menu::Variables)
        }
        c
    }
    pub fn cloud(&self) -> bool {
        self.info
            .sources
            .get(self.view.var)
            .is_some_and(|s| s.starts_with("https://") || s.starts_with("http://"))
    }
    pub fn english(&self) -> bool {
        self.config.language == "en"
    }
    pub(super) fn resolve_land(&self, land: Land) -> Land {
        match land {
            Land::Auto | Land::Configured(_) => {
                crate::color::parse_color(&self.config.land).map_or(Land::Auto, Land::Configured)
            }
            Land::Off | Land::Color(_) => land,
        }
    }
    /// 色範囲の対象領域は、表示条件をまたいで暗黙に持ち越さない。
    /// 手動階級と設定 OFF は自動追従より優先する。
    pub(super) fn normalize_range_link(&self, before: &View, next: &mut View) {
        let context_changed = before.var != next.var
            || before.op != next.op
            || before.analysis != next.analysis
            || before.axes != next.axes
            || before.wind != next.wind
            || before.overlay != next.overlay;
        let moved = before.region != next.region;
        if self.config.autorange && (moved || context_changed) {
            next.range_region = (next.region != crate::view::WORLD).then_some(next.region);
            if moved || next.range_region.is_some() {
                next.range_at = Some(next.t);
            }
            next.restored_scale = None;
            // 領域選択だけで全期間を読み直さない。同じ領域では明示した集計方法を保つ。
            if moved {
                next.exact_range = false;
                next.all_levels = false;
            }
        } else if moved {
            next.range_region = before.range_region;
        }
    }
    pub fn m(&self) -> &crate::model::Meta {
        &self.info.fields[self.view.var]
    }
    pub fn reset_playback(&mut self, n: usize) {
        self.playback = Playback::full(n.max(1));
        self.auto_fps = self.config.fps.is_none();
        if let Some(fps) = self.config.fps {
            self.playback.fps = fps;
        }
    }
    pub fn choose(&mut self, mut view: View) {
        if self.chosen && view.wind.is_some() {
            view.vectors = self.view.vectors;
            view.vertical_factor = self.view.vertical_factor;
        }
        if self.chosen && (view.mode == Mode::Lines || view.overlay.is_some()) {
            view.contours = self.view.contours;
        }
        if self.chosen {
            view.grid = self.view.grid;
            view.land = self.view.land;
        } else {
            view.grid = self.config.grid;
        }
        view.baseline = self.config.baseline;
        view.smooth = self.config.smooth;
        let m = &self.info.fields[view.var];
        if self.chosen && catalog::compatible(self.m(), m) {
            view.t = self.view.t;
            view.z = self.view.z;
            view.region = self.view.region;
            view.projection = self.view.projection;
        }
        self.colors = Default::default();
        view.palette = self.config.palettes.get(&m.name).cloned();
        self.reset_playback(m.nt());
        self.view = view;
        self.draft = self.view.clone();
        self.map = None;
        self.inspect = None;
        self.anchor = None;
        self.chosen = true;
        self.panels.clear();
    }
    pub fn options(&self) -> Vec<(String, View)> {
        let mut opts = Vec::new();
        let fields = &self.original.fields;
        let wind_view = self.variable_wind_view();
        let label = |i: usize| crate::render::names::option(fields, &self.original.sources, i);
        for (u, east) in fields.iter().enumerate() {
            if !wind_view
                .wind_kinds()
                .is_some_and(|[a, _]| a == crate::color::classify(east))
            {
                continue;
            }
            for (w, north) in fields.iter().enumerate() {
                if !wind_view.wind_pair(east, north) {
                    continue;
                }
                let mut pair = format!("({}, {})", east.name, north.name);
                let tag = crate::render::names::series(fields, u);
                if !tag.is_empty() {
                    pair.push_str(&format!("  {tag}"));
                }
                let mut combo = vec![];
                for (i, m) in fields.iter().enumerate() {
                    if i == u
                        || i == w
                        || m.variant != east.variant
                        || !catalog::compatible(east, m)
                            && (catalog::same_grid(east, m)
                                || catalog::display_fields(fields, &[i, u, w], &[i, u, w]).is_err())
                        || matches!(
                            crate::color::classify(m),
                            crate::color::Kind::U | crate::color::Kind::V
                        )
                    {
                        continue;
                    }
                    let v = View {
                        var: i,
                        wind: Some([u, w]),
                        ..View::default()
                    };
                    combo.push((format!("{}   +   {pair}", label(i)), v))
                }
                combo.sort_by_key(|(_, v)| {
                    crate::color::classify(&fields[v.var]) != crate::color::Kind::Moisture
                });
                opts.extend(combo);
                opts.push((
                    pair,
                    View {
                        var: u,
                        wind: Some([u, w]),
                        mode: Mode::Wind,
                        ..View::default()
                    },
                ));
            }
        }
        for i in 0..fields.len() {
            opts.push((
                label(i),
                View {
                    var: i,
                    ..View::default()
                },
            ))
        }
        opts
    }
    pub fn editing_layer(&self) -> bool {
        self.panels.last().is_some_and(|p| {
            matches!(
                p.id,
                Menu::MainVar | Menu::MainMode | Menu::ContourVar | Menu::WindVar
            )
        })
    }
    fn choosing_initial_layer(&self) -> bool {
        self.panels.iter().any(|p| p.id == Menu::InitialLayers)
    }
    /// 同じ編集を一覧では仮適用し、引数付きコマンドではその場で描画する。
    fn update_draft(&mut self, op: Operation) -> Result<Effect> {
        use Operation::*;
        let editing = self.editing_layer();
        if !editing {
            ensure!(!self.view.series, "時系列では重ね描きできません");
            self.draft = self.view.clone();
        }
        match op {
            Main(i) => {
                self.draft.var = i;
                if self.draft.overlay == Some(i) {
                    self.draft.overlay = None
                }
                if self.draft.mode == crate::view::Mode::Wind {
                    self.draft.mode = crate::view::Mode::Fill
                }
            }
            Mode(kind) => {
                self.draft.mode = kind;
                if kind == crate::view::Mode::Wind {
                    let [u, _] = self.draft.wind.context("風の成分を選んでください")?;
                    self.draft.var = u;
                } else if kind == crate::view::Mode::Lines {
                    self.draft.overlay = None
                }
            }
            Contour(i) => {
                if let Some(id) = i {
                    ensure!(
                        self.draft.mode != crate::view::Mode::Lines,
                        "等値線を重ねるには主変数を塗り分けにしてください"
                    );
                    ensure!(
                        id != self.draft.var,
                        "塗り分けとは別の変数を等値線に選んでください"
                    );
                }
                self.draft.overlay = i;
            }
            Wind(pair) => {
                ensure!(
                    pair.is_none() || self.draft.wind_kinds().is_some(),
                    "風のベクトルは地図または鉛直断面で表示できます"
                );
                self.draft.wind = pair;
                if self.draft.mode == crate::view::Mode::Wind {
                    if let Some([u, _]) = pair {
                        self.draft.var = u
                    } else {
                        self.draft.mode = crate::view::Mode::Fill
                    }
                }
            }
            _ => unreachable!(),
        }
        if self.choosing_initial_layer() {
            // 起動直後の重ね描き選択は、対応変数を選び終えた時点で確定する。
            // Build をもう一段開くと「すぐ描く」の意味が不明瞭になる。
            self.panels.clear();
            return self.accept_layers(false, false);
        }
        if !editing {
            return self.accept_layers(false, false);
        }
        self.panels.pop();
        self.panels.pop();
        let mut build = self.menu(Menu::Build);
        build.select_footer();
        self.panels.push(build);
        Ok(Effect::Idle)
    }
    fn accept_layers(&mut self, confirmed: bool, from_vars: bool) -> Result<Effect> {
        let v = &self.draft;
        if self.chosen && *v == self.view {
            self.panels.clear();
            return Ok(Effect::Idle);
        }
        let ids = v.layers();
        let mut info = self.original.clone();
        if ids.len() > 1
            && ids
                .iter()
                .any(|&id| !catalog::compatible(&info.fields[v.var], &info.fields[id]))
        {
            let main = &info.fields[v.var];
            let interpolate = ids
                .iter()
                .any(|&i| !catalog::same_grid(main, &info.fields[i]));
            let aligned = catalog::display_fields(&info.fields, &ids, &ids);
            if interpolate && !confirmed {
                let en = self.english();
                let mut page = Panel::list(
                    Menu::Common,
                    &tr(en, "水平格子を合わせますか？", "Match horizontal grids?"),
                    vec![
                        (
                            tr(
                                en,
                                "主変数の格子に双線形補間",
                                "Interpolate to the main grid (bilinear)",
                            ),
                            Operation::Accept(true),
                        ),
                        (
                            tr(en, "補間せずに戻る", "Back without interpolating"),
                            Operation::Back,
                        ),
                    ],
                );
                let mut desc = crate::render::names::Label::default();
                for &i in &ids[1..] {
                    let field = &info.fields[i];
                    if !catalog::same_grid(main, field) {
                        if !desc.text.is_empty() {
                            desc.text.push_str(", ");
                        }
                        desc.variable(&field.name);
                    }
                }
                desc.text.push_str(" → ");
                desc.variable(&main.name);
                desc.text
                    .push_str(&format!("  {} × {}", main.nx(), main.ny()));
                if let Ok(fields) = &aligned {
                    let m = &fields[v.var];
                    desc.text
                        .push_str(&format!("   {} time × {} lev", m.nt(), m.nz()));
                }
                page.hint = desc.text;
                page.hint_italic = desc.italic;
                self.panels.push(page);
                return Ok(Effect::Idle);
            }
            let fields = aligned?;
            if !confirmed {
                let m = &fields[v.var];
                let en = self.english();
                let mut desc = crate::render::names::Label::default();
                for (n, &i) in ids.iter().enumerate() {
                    if n > 0 {
                        desc.text.push_str(" + ");
                    }
                    desc.variable(&fields[i].name);
                }
                desc.text
                    .push_str(&format!("   {} time × {} lev", m.nt(), m.nz()));
                if let (Some(a), Some(b)) = (m.times.first(), m.times.last()) {
                    desc.text.push_str(&format!("   {a} – {b}"))
                }
                if let (Some(z0), Some(z1)) = (m.levels.first(), m.levels.last()) {
                    desc.text
                        .push_str(&format!("   {z0}–{z1} {}", labels::unit(&m.z_unit)))
                }
                let mut flat = false;
                for &i in &ids {
                    if info.fields[i].levels.is_empty() && !m.levels.is_empty() {
                        desc.text.push_str(if flat { ", " } else { "   " });
                        desc.variable(&fields[i].name);
                        flat = true;
                    }
                }
                if flat {
                    desc.text
                        .push_str(&tr(en, " は単一面", " on a single level"));
                }
                let mut page = Panel::list(
                    Menu::Common,
                    &tr(en, "共通する時刻・層", "Shared times and levels"),
                    vec![
                        (
                            tr(en, "この範囲で描画", "Plot shared coordinates"),
                            Operation::Accept(true),
                        ),
                        (tr(en, "戻る", "Back"), Operation::Back),
                    ],
                );
                page.hint = desc.text;
                page.hint_italic = desc.italic;
                self.panels.push(page);
                return Ok(Effect::Idle);
            }
            Arc::make_mut(&mut info).fields = fields;
        }
        if let Some([u, w]) = v.wind {
            ensure!(
                self.view.wind_pair(&info.fields[u], &info.fields[w]),
                self.wind_pair_hint()
            );
        }
        let mut view = View {
            var: v.var,
            wind: v.wind,
            overlay: v.overlay,
            mode: v.mode,
            ..Default::default()
        };
        if !Arc::ptr_eq(&info, &self.original) {
            view.shared = ids;
        }
        if self.chosen && self.view.resample.is_some() {
            view.resample = self.view.resample;
            view.resample_input = self.view.resample_input;
            Arc::make_mut(&mut info).resample(&view)?;
        }
        let old = self.m();
        if self.chosen && self.view.time_limits.is_some() {
            // サブセットの通し番号は、レイヤーの共通部分を取ると変わり得る。
            let times = &info.fields[view.var].times;
            let limits = [old.times.first(), old.times.last()].map(|t| {
                t.and_then(|t| times.binary_search(t).ok())
                    .context("選択した図の表示期間を保てません。先に期間を変更してください")
            });
            let [start, end] = limits;
            view.time_limits = Some([start?, end?]);
            Arc::make_mut(&mut info).limit(&view)?;
        }
        let new = &info.fields[view.var];
        let same = self.chosen && catalog::compatible(old, new);
        // 鉛直軸を表示中なら、固定した座標が同じで表示範囲に2層以上あれば
        // 気圧面の構成が違う変数にも断面を引き継げる。
        let keep_section = self.chosen
            && !self.view.map()
            && !self.view.series
            && (same
                || from_vars
                    && self.view.vertical_section()
                    && catalog::compatible_except_levels(old, new)
                    && commands::axis_window(&self.view, new, Axis::Z).len() >= 2);
        let mut previous = self.view.clone();
        // 派生量の積分用の標本範囲を、別の変数の平均に読み替えない。
        if previous.analysis.derived()
            && (from_vars
                || v.var != previous.var
                || v.overlay != previous.overlay
                || v.wind != previous.wind)
        {
            crate::analysis::apply(
                &mut previous,
                &self.info.fields,
                "analysis off",
                self.config.index_base,
            )?;
        }
        if same && view.var == self.view.var && !self.view.series {
            let before = self.view.clone();
            view = View {
                wind: view.wind,
                overlay: view.overlay,
                mode: view.mode,
                shared: view.shared,
                time_limits: view.time_limits,
                ..previous
            };
            self.normalize_range_link(&before, &mut view);
            crate::units::validate(new, &view)?;
            if before.analysis != view.analysis {
                self.colors = Default::default();
            }
            self.info = info;
            self.view = view;
            self.panels.clear();
            self.inspect = None;
            self.anchor = None;
            return Ok(Effect::Draw);
        }
        if self.chosen {
            view.region = self.view.region;
            view.projection = self.view.projection;
            view.center = self.view.center;
            view.parallels = self.view.parallels;
            if let Some(i) = old
                .times
                .get(self.view.t)
                .and_then(|t| new.times.binary_search(t).ok())
            {
                view.t = i
            }
            if let Some(i) = old
                .levels
                .get(self.view.z)
                .and_then(|z| new.levels.iter().position(|x| x == z))
            {
                view.z = i
            }
        }
        // vars の候補は地図用の View。断面の編集中は元の地図も保持する。
        let saved_map = if from_vars && keep_section {
            self.map.take()
        } else {
            None
        };
        self.chosen = same;
        self.info = info;
        let before = self.view.clone();
        self.choose(view);
        self.map = saved_map;
        let mut next = self.view.clone();
        self.normalize_range_link(&before, &mut next);
        self.view = next;
        if keep_section {
            return self.set_axes(View {
                axes: before.axes,
                picks: previous.picks,
                zoom: before.zoom,
                log_z: before.log_z,
                reverse_time: before.reverse_time,
                ..self.view.clone()
            });
        }
        Ok(Effect::Draw)
    }
    pub fn menu_prompt(&self, p: &Panel) -> Prompt {
        let mut prompt = self.panel_prompt(p);
        if p.id == Menu::AddFile {
            prompt.filter_hint = tr(self.english(), "パス", "Path");
        }
        if p.id == Menu::Batch && !prompt.error {
            self.batch_preview(p, &mut prompt);
        }
        prompt.note = diagnostic(self.english(), &prompt.note);
        if p.id == Menu::Playback
            && !prompt.error
            && let Ok(range) = self.playback_range(&p.values())
        {
            let m = self.m();
            let n = range.end + 1 - range.start;
            let prefix = if self.english() {
                "Length +4 or +1d"
            } else {
                "長さ +4, +1d"
            };
            prompt.note = format!(
                "{} – {}   {n} × {} fps    {prefix}",
                m.times[range.start],
                m.times[range.end],
                labels::number(range.fps)
            );
        }
        prompt
    }

    fn playback_range(&self, values: &[String]) -> Result<Playback> {
        let n = commands::positions(&self.view, self.m(), Axis::Time);
        ensure!(n >= 2, "再生には少なくとも2時刻が必要です");
        let base = self.config.index_base;
        let end = if values[1].trim().is_empty() {
            format!("#{}", n - 1 + base)
        } else {
            values[1].clone()
        };
        let p = commands::playback_at(self.m(), &values[0], &end, &values[2], base, self.view.t)?;
        ensure!(p.end < n, "再生範囲が移動可能な区間を超えています");
        Ok(p)
    }
    pub fn prompt(&self, side: usize) -> Prompt {
        let en = self.english();
        if let Some(p) = self.panels.last()
            && (side == self.active || p.required)
        {
            return self.menu_prompt(p);
        }
        let e = &self.editors[side];
        let mut note = diagnostic(en, e.feedback());
        if note.is_empty() && (side == self.active || side == 0) {
            note = self.notice.clone()
        }
        if side == 0 && self.first && note.is_empty() {
            note = tr(
                en,
                "← → 時刻　↑ ↓ 高度　Space 再生　Enter 操作　Tab 補完　q 終了",
                "← → time  ↑ ↓ level  Space play  Enter menu  Tab complete  q quit",
            )
        }
        let status = self.status(&self.view, &self.info);
        Prompt {
            status,
            line: e.line().to_string(),
            cursor: e.cursor(),
            note,
            error: e.is_error(),
            ..Default::default()
        }
    }
    pub fn status(&self, v: &View, info: &Description) -> String {
        let Some(m) = info.fields.get(v.var) else {
            return String::new();
        };
        let mut status = if v.analysis.derived() {
            let mut label = crate::render::names::Label::default();
            label.result(v, &info.fields, v.var);
            label.text
        } else {
            v.layers()
                .into_iter()
                .map(|i| info.fields[i].name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let unit = crate::units::unit(m, v, v.var);
        if !unit.is_empty() && (v.layers().len() == 1 || v.mode == Mode::Wind) {
            status.push_str(&format!(" [{unit}]"))
        }
        let base = self.config.index_base;
        let mean = tr(self.english(), "平均", "mean");
        if !m.levels.is_empty() {
            let z = |i| labels::level(m, i);
            let level = match v.pick(Axis::Z) {
                _ if v.analysis.integrates(Axis::Z) => labels::fixed(m, v, Axis::Z),
                Pick::Mean(a, b) => format!("{mean} {} – {}", z(a), z(b)),
                Pick::Point(_) if v.varies(Axis::Z) && v.ref_axis != Some(Axis::Z) => {
                    format!("lev × {}", m.nz())
                }
                Pick::Point(i) => format!("{} #{}", z(i), i + base),
            };
            status.push_str(&format!("   {level}"));
        }
        if !m.times.is_empty() {
            let time = match v.pick(Axis::Time) {
                _ if v.analysis.integrates(Axis::Time) => labels::fixed(m, v, Axis::Time),
                Pick::Mean(a, b) => format!(
                    "{mean} {} – {}  #{}…#{} / {}",
                    m.times[a],
                    m.times[b],
                    a + base,
                    b + base,
                    m.nt()
                ),
                Pick::Point(_) if v.varies(Axis::Time) && v.ref_axis != Some(Axis::Time) => {
                    format!("time × {}", m.nt())
                }
                Pick::Point(i) => format!("{}  #{} / {}", m.times[i], i + base, m.nt()),
            };
            status.push_str(&format!("   {time}"));
        }
        status
    }
    pub fn key(&mut self, key: Key, side: usize) -> Result<Effect> {
        self.first = false;
        self.active = side;
        self.notice.clear();
        // 一覧に表示中のショートカットは、絞り込みやフォーム編集中を除いてその場でも使える。
        if !self.info.fields.is_empty()
            && let Some(panel) = self.panels.last()
            && let Some(name) = (match key {
                Key::Ctrl(c) => shortcuts::hotkey(c),
                Key::Char('+') if self.chosen => Some("layers"),
                Key::Char(' ') if self.chosen => Some("play"),
                _ => None,
            })
            && let Some(op) = self.menu_command(name)
            && panel.shows(&op)
        {
            return self.perform(op);
        }
        if key == Key::Ctrl('c') {
            if self
                .panels
                .last()
                .is_some_and(|p| matches!(p.id, Menu::ConfirmRead(_)))
            {
                return self.perform(Operation::Back);
            }
            if let Some(panel) = self.panels.first() {
                if panel.required {
                    return Ok(Effect::Cancel);
                }
                self.panels.clear();
                self.conflict = None;
                return Ok(Effect::Idle);
            }
            if !self.editors[side].line().is_empty() {
                self.editors[side].clear();
                return Ok(Effect::Idle);
            }
        }
        if let Some(panel) = self.panels.last_mut() {
            if let Some(op) = panel.key(key) {
                return self.perform(op);
            }
            return Ok(Effect::Idle);
        }
        let base = self.config.index_base;
        let choices = if matches!(key, Key::Tab | Key::BackTab) {
            let e = &self.editors[side];
            self.field_completions(crate::editor::current_command(&e.line()[..e.cursor()]))
        } else {
            vec![]
        };
        let e = &mut self.editors[side];
        match e.key_with_fields(
            key,
            &self.history,
            &self.info.fields[self.view.var],
            base,
            &choices,
        ) {
            Action::None => Ok(Effect::Idle),
            Action::Menu => {
                self.open(Menu::Root);
                Ok(Effect::Idle)
            }
            Action::Shortcut(k) => self.shortcut(k),
            Action::Submit(s) => {
                let effect = self.submit_line(&s)?;
                self.editors[side].clear();
                // シェルの引数を入力履歴や SSH の履歴同期に残さない。
                if crate::editor::current_command(&s)
                    .trim_start()
                    .starts_with('!')
                {
                    return Ok(effect);
                }
                if let Err(err) = self.history.push(&s, base) {
                    self.notice = err.to_string()
                }
                self.accepted = Some(s);
                Ok(effect)
            }
        }
    }
    pub fn fail(&mut self, error: String) {
        let message = diagnostic(self.english(), &error);
        if let Some(p) = self.panels.last_mut() {
            p.fail(message)
        } else if !self.editors[self.active].line().is_empty() {
            self.editors[self.active].set_error(message)
        } else {
            self.notice = message
        }
    }
    fn shortcut(&mut self, key: Key) -> Result<Effect> {
        use Key::*;
        self.perform(match key {
            Left => Operation::Move(Axis::Time, -1),
            Right => Operation::Move(Axis::Time, 1),
            Up => Operation::Move(Axis::Z, 1),
            Down => Operation::Move(Axis::Z, -1),
            Char('q') | Ctrl('d') => Operation::Quit,
            Char(' ') => Operation::Play,
            Char('+') if !self.view.series => Operation::Open(Menu::Build),
            Ctrl(c) => {
                if let Some(command) = shortcuts::hotkey(c) {
                    return self.submit_line(command);
                }
                return Ok(Effect::Idle);
            }
            Esc => {
                if commands::clear_reference(&mut self.view) {
                    return Ok(Effect::Draw);
                }
                return Ok(Effect::Idle);
            }
            _ => return Ok(Effect::Idle),
        })
    }
    fn palette_key(&self, op: Op) -> String {
        let name = &self.m().name;
        match op {
            Op::Raw => name.clone(),
            Op::Climate => format!("{name}.climatology"),
            Op::Anomaly => format!("{name}.anomaly"),
        }
    }
    fn switch_quantity(&mut self, v: &mut View, next: Op) {
        self.colors[v.op as usize] = Some(Colors {
            palette: v.palette.clone(),
            levels: v.levels,
            region: v.range_region,
            all_levels: v.all_levels,
        });
        v.op = next;
        if let Some(c) = &self.colors[next as usize] {
            v.palette = c.palette.clone();
            v.levels = c.levels;
            v.range_region = c.region;
            v.all_levels = c.all_levels;
            if v.range_region.is_some() {
                let region = v.region;
                let _ = commands::region(v, self.m(), region);
            }
        } else {
            v.palette = self.config.palettes.get(&self.palette_key(next)).cloned();
            v.levels = None;
        }
    }
    pub fn open(&mut self, id: Menu) {
        if id == Menu::Build {
            self.draft = if self.chosen {
                self.view.clone()
            } else {
                self.options()[0].1.clone()
            };
        }
        let mut p = self.menu(id);
        if id == Menu::Build {
            // レイヤーの決定操作は一覧の下部にあり、開いた直後に
            // Enter で確定できる。上矢印で最後のパラメータへ戻れる。
            p.select_footer();
        }
        self.panels.push(p)
    }
    pub fn perform(&mut self, op: Operation) -> Result<Effect> {
        use Operation::*;
        let mut v = self.view.clone();
        match op {
            Open(id) => {
                self.open(id);
                return Ok(if matches!(id, Menu::Cache | Menu::Settings) {
                    Effect::CacheLimit(None)
                } else {
                    Effect::Idle
                });
            }
            Back | ConfirmRead
                if self
                    .panels
                    .last()
                    .is_some_and(|p| matches!(p.id, Menu::ConfirmRead(_))) =>
            {
                self.panels.pop();
                return Ok(Effect::ConfirmRead(op == ConfirmRead));
            }
            ConfirmRead => return Ok(Effect::Idle),
            Back => {
                if self.panels.last().is_some_and(|p| p.required) {
                    return Ok(Effect::Quit);
                }
                self.panels.pop();
                return Ok(Effect::Idle);
            }
            BackView | ForwardView => {
                self.panels.clear();
                return Ok(Effect::Navigate(matches!(op, ForwardView)));
            }
            SeriesPoint | SeriesArea => return self.start_picking(matches!(op, SeriesArea)),
            InspectSeries => return self.series_here(),
            SetUnit(unit) => return self.set_unit(&unit, None),
            FilterOff(target) => return self.filter_off(target),
            ZoomOut => commands::apply(&mut v, self.m(), "world", self.config.index_base)?,
            Quit => return Ok(Effect::Quit),
            More(want) => return self.request_vars(want),
            Choose(v) => {
                self.draft = *v;
                return self.accept_layers(false, true);
            }
            SaveGrid => return self.save_grid_defaults(),
            Destination
            | SaveTheme(_)
            | DefaultSaveTheme(_)
            | DefaultDestination(_)
            | DefaultCodec(_)
            | Replace(_) => return self.save_action(op),
            Main(_) | Mode(_) | Contour(_) | Wind(_) => return self.update_draft(op),
            Accept(confirmed) => return self.accept_layers(confirmed, false),
            Move(a, d) => {
                commands::step(&mut v, self.m(), a, d)?;
                self.move_anchor(&v);
                if v == self.view {
                    return Ok(Effect::Idle);
                }
            }
            Jump(a, i) => {
                commands::at(&mut v, self.m(), a, i)?;
                self.move_anchor(&v);
            }
            ReturnMap => {
                let mut back = self.map.take().context("元の地図がありません")?;
                back.baseline = v.baseline;
                back.smooth = v.smooth;
                let filters_changed = back.filters != v.filters;
                back.filters = v.filters.clone();
                if back.var == v.var && back.analysis == v.analysis {
                    if !v.series {
                        back.levels = v.levels;
                        back.palette = v.palette;
                    } else if back.transform != v.transform || back.op != v.op {
                        back.levels = None;
                    }
                    back.transform = v.transform.clone();
                }
                if filters_changed {
                    back.levels = None;
                    for color in self.colors.iter_mut().flatten() {
                        color.levels = None;
                    }
                }
                back.op = v.op;
                return self.set_axes(back);
            }
            Transpose => {
                v.axes.swap(0, 1);
                return self.set_axes(v);
            }
            LogZ => v.log_z = !v.log_z,
            ReverseTime => v.reverse_time = !v.reverse_time,
            Analyze(command) => return self.analysis_command(command),
            AnalyzeWind(id, pair) => return self.analyze_wind(id, pair),
            SetResample(value) => return self.set_resample(value),
            ByRegion => {
                v.restored_scale = None;
                v.range_region = Some(v.region);
                v.range_at = Some(v.t);
                v.exact_range = false;
                v.all_levels = false;
                v.levels = None
            }
            AllZ => {
                v.restored_scale = None;
                v.all_levels = !v.all_levels;
                v.levels = None
            }
            AutoScale | ExactRange => {
                v.restored_scale = None;
                v.exact_range = op == ExactRange;
                v.range_at = Some(v.t);
                v.range_region =
                    (self.config.autorange && v.region != crate::view::WORLD).then_some(v.region);
                v.all_levels = false;
                v.levels = None
            }
            SavePalette | SaveBaseline => {
                let mut cfg = self.config.clone();
                if matches!(op, SavePalette) {
                    let k = self.palette_key(v.op);
                    if let Some(p) = &v.palette {
                        cfg.palettes.insert(k, p.clone());
                    } else {
                        cfg.palettes.remove(&k);
                    }
                } else {
                    cfg.baseline = v.baseline;
                    cfg.smooth = v.smooth;
                }
                cfg.save()?;
                self.config = cfg;
                self.panels.clear();
                self.notice = tr(self.english(), "既定に保存しました", "Saved as default");
                return Ok(Effect::Idle);
            }
            Play => {
                ensure!(
                    !v.varies(Axis::Time),
                    "時間軸を表示している図は再生できません"
                );
                self.panels.clear();
                return Ok(Effect::Play);
            }
            Apply(id) => return self.apply_form(id),
            Project(p) => {
                v.projection = p;
                v.center = None;
                v.parallels = None;
                self.projection_limits(&v)?
            }
            SetLand(mode) => v.land = self.resolve_land(mode),
            Palette(s) => v.palette = s,
            Component(i) => {
                v.var = i;
                v.transform = Default::default();
                v.wind = None;
                v.mode = crate::view::Mode::Fill;
                v.overlay = None;
                v.palette = self.config.palettes.get(&self.info.fields[i].name).cloned();
                v.levels = None;
                self.colors = Default::default();
            }
            Paint(mode) => {
                if v.mode == crate::view::Mode::Wind {
                    v.wind = None
                }
                if mode == crate::view::Mode::Lines {
                    v.overlay = None
                }
                v.mode = mode;
            }
            Base(i) => {
                let old = self.config.index_base;
                let mut cfg = self.config.clone();
                cfg.index_base = i;
                cfg.save()?;
                for e in &mut self.editors {
                    e.renumber(old, i)
                }
                self.config = cfg;
                self.panels.clear();
                return Ok(Effect::Idle);
            }
            Language(en) => {
                let mut cfg = self.config.clone();
                cfg.language = if en { "en" } else { "ja" }.into();
                cfg.save()?;
                self.config = cfg;
                let in_settings = self.panels.iter().any(|p| p.id == Menu::Settings);
                self.panels.clear();
                if in_settings {
                    self.open(Menu::Settings);
                }
                return Ok(Effect::Idle);
            }
            CacheLimit(mib) => {
                self.panels.clear();
                return Ok(Effect::CacheLimit(Some(mib)));
            }
            Theme(mode) => {
                let mut cfg = self.config.clone();
                cfg.theme = mode;
                cfg.save()?;
                self.config = cfg;
                self.panels.clear();
                return Ok(Effect::Idle);
            }
            AutoRange(enabled) => {
                let mut cfg = self.config.clone();
                cfg.autorange = enabled;
                cfg.save()?;
                self.config = cfg;
                if enabled {
                    let v = &mut self.view;
                    v.restored_scale = None;
                    v.range_region = (v.region != crate::view::WORLD).then_some(v.region);
                    v.range_at = Some(v.t);
                    v.exact_range = false;
                    v.all_levels = false;
                }
                self.panels.clear();
                return Ok(Effect::Draw);
            }
            Fit => {
                v.zoom = [None; 4];
                let m = self.m();
                commands::region(&mut v, m, commands::extent(m))?
            }
            World => commands::apply(&mut v, self.m(), "world", self.config.index_base)?,
            Clim(kind) => {
                let next = if v.op == kind { Op::Raw } else { kind };
                self.switch_quantity(&mut v, next);
            }
            Smooth => {
                v.smooth = !v.smooth;
                if v.op == Op::Raw {
                    self.switch_quantity(&mut v, Op::Climate);
                    v.smooth = true
                }
            }
            ListVars(name) => return Ok(Effect::Lookup(name)),
            Dataset(name, var) => return Ok(Effect::Switch(vec!["-d".into(), var, name])),
            Restore(name) => return self.restore_view(&name),
            Buffer => {
                self.panels.clear();
                return self.buffer_command("");
            }
            Precompute => {
                self.panels.clear();
                return Ok(Effect::Prepare);
            }
            ResetStats => {
                self.panels.clear();
                return Ok(Effect::Refresh);
            }
        }
        self.panels.clear();
        self.normalize_range_link(&self.view, &mut v);
        self.view = v;
        Ok(Effect::Draw)
    }
    fn apply_form(&mut self, id: Menu) -> Result<Effect> {
        let p = self.panels.last().context("入力欄がありません")?;
        self.apply_values(id, &p.values())
    }

    pub(super) fn apply_values(&mut self, id: Menu, values: &[String]) -> Result<Effect> {
        let base = self.config.index_base;
        let mut v = self.view.clone();
        match id {
            Menu::AddFile => return self.source_command("add", &values[0]),
            Menu::Fixed(axes) => return self.section(axes, values),
            Menu::MeanRange(axis) | Menu::IntegralRange(axis) => {
                return self.analysis_range(id, axis, values);
            }
            Menu::ResampleInterval(method) => {
                return self.set_resample(Some(crate::resample::Resample {
                    interval: values[0].trim().parse()?,
                    method,
                }));
            }
            Menu::Readout => return self.readout(values),
            Menu::SaveAs(_) | Menu::SaveDefaults | Menu::Batch => {
                return self.save_form(id, values);
            }
            Menu::Vectors => return self.set_vectors(values),
            Menu::Contours => return self.set_contours(values),
            Menu::Grid => return self.set_grid_style(values),
            Menu::GridDefaults => return self.set_grid_defaults(values),
            Menu::Units => return self.unit_values(values),
            Menu::Transform => return self.math(values),
            Menu::SeriesForm => return self.series_values(values),
            Menu::FilterForm(spec) => return self.filter_values(spec, values),
            Menu::Zoom => zoom::ranges(&mut v, self.m(), values, base)?,
            Menu::Region => {
                commands::apply(&mut v, self.m(), &format!("lon {}", values[0]), base)?;
                commands::apply(&mut v, self.m(), &format!("lat {}", values[1]), base)?;
            }
            Menu::Period => return self.limit_time(values),
            Menu::NameView => return self.save_view(&values[0]),
            Menu::ProjectionOptions => self.change_projection(&mut v, values)?,
            Menu::LandColor => {
                let value = values.first().context("陸地マスクの色を指定してください")?;
                ensure!(
                    value.eq_ignore_ascii_case("theme")
                        || crate::color::parse_color(value).is_some(),
                    "陸地マスクは theme または RGB 色名・#RRGGBB を指定してください"
                );
                let mut cfg = self.config.clone();
                cfg.land = value.to_owned();
                cfg.save()?;
                self.config = cfg;
                self.panels.clear();
                self.view.land = self.resolve_land(self.view.land);
                self.draft.land = self.resolve_land(self.draft.land);
                if let Some(mut map) = self.map.take() {
                    map.land = self.resolve_land(map.land);
                    self.map = Some(map);
                }
                // 読み込み中の直前の地図や履歴だけが既定色を使っている場合もある。
                return Ok(Effect::LandDefault);
            }
            Menu::Scale => {
                if values.iter().all(|s| s.is_empty()) {
                    v.levels = None
                } else {
                    let ticks = [values[0].parse()?, values[1].parse()?, values[2].parse()?];
                    crate::color::scale(self.m(), false, 0., 0., None, Some(ticks))?;
                    v.levels = Some(ticks)
                }
            }
            Menu::Playback => {
                let p = self.playback_range(values)?;
                self.auto_fps = matches!(
                    values[2].trim().to_ascii_lowercase().as_str(),
                    "" | "auto" | "自動"
                );
                commands::at(&mut v, self.m(), Axis::Time, p.start)?;
                self.playback = p;
            }
            Menu::Baseline => {
                let interval = [values[0].parse()?, values[1].parse()?];
                ensure!(interval[0] <= interval[1], "基準期間が逆です");
                v.baseline = interval;
            }
            _ => anyhow::bail!("この操作に必要な値を指定してください"),
        }
        self.normalize_range_link(&self.view, &mut v);
        self.view = v;
        self.panels.clear();
        Ok(Effect::Draw)
    }
}
