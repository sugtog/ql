use super::*;
use crate::{
    config::ThemeMode,
    projection::Projection,
    render::labels::number,
    view::{Axis, Land, Operation as Op},
};
use control::{Control, tr};
use panel::Panel;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Group {
    View,
    Map,
    Plot,
    Analysis,
    Sections,
}

impl Control {
    pub(super) fn save_theme_label(&self, mode: ThemeMode) -> String {
        match mode {
            ThemeMode::Light => tr(self.english(), "白", "White"),
            ThemeMode::Dark => tr(self.english(), "ダーク", "Dark"),
            ThemeMode::System => tr(self.english(), "システム", "System"),
        }
    }

    fn destination_label(&self, remote: bool) -> String {
        if remote {
            tr(self.english(), "接続先", "Remote")
        } else {
            tr(self.english(), "手元", "Local")
        }
    }

    fn cache_label(&self, mib: u64) -> String {
        match mib {
            0 => tr(self.english(), "無効", "Off"),
            _ if mib.is_multiple_of(1024) => format!("{} GiB", mib / 1024),
            _ => format!("{mib} MiB"),
        }
    }

    fn cache_status(&self) -> String {
        let mut label = self.cache_label(self.cache.active_mib);
        if self.cache.read_only {
            label = tr(self.english(), "読み取り専用", "Read only");
        }
        if self.info.remote {
            format!("{}  {label}", self.info.host)
        } else {
            label
        }
    }

    pub(super) fn apply_cache(&mut self, policy: crate::cloud::CachePolicy) {
        self.cache = policy;
        for i in 0..self.panels.len() {
            let id = self.panels[i].id;
            if matches!(id, Menu::Cache | Menu::Settings) {
                let updated = self.menu(id);
                self.panels[i].refresh_cache(updated);
            }
        }
    }

    pub(super) fn cache_message(&self) -> String {
        let en = self.english();
        let name = tr(en, "クラウドキャッシュ", "Cloud cache");
        let status = self.cache_status();
        if self.cache.active_mib == self.cache.saved_mib && !self.cache.read_only {
            format!("{name}   {status}")
        } else {
            let saved = self.cache_label(self.cache.saved_mib);
            if en {
                format!("{name}   Saved {saved} · Environment   {status}")
            } else {
                format!("{name}   {saved} を保存 · 環境変数を優先   {status}")
            }
        }
    }

    pub fn menu(&self, id: Menu) -> Panel {
        use Operation::*;
        let en = self.english();
        let s = |a: &str, b: &str| tr(en, a, b);
        let theme_label = |mode| match mode {
            ThemeMode::System => s("システムに合わせる", "System"),
            ThemeMode::Light => s("ライト", "Light"),
            ThemeMode::Dark => s("ダーク", "Dark"),
        };
        let m = self.m();
        let v = &self.view;
        let base = self.config.index_base;
        let list = |label: String, rows: Vec<(String, Operation)>| Panel::list(id, &label, rows);
        let form = |label: String, example: String, fields: Vec<(&str, String)>| {
            Panel::form(id, &label, &example, fields)
        };
        let option = |a: &str, b: &str, target: Menu| (s(a, b), Open(target));
        match id {
            Menu::Root => self.actions(),
            Menu::ConfirmRead(n) => self.read_dialog(n),
            Menu::Group(group) => self.group(group),
            Menu::Vectors => self.vectors_menu(),
            Menu::Contours => self.contours_menu(),
            Menu::Grid => self.grid_menu(),
            Menu::GridDefaults => self.grid_defaults_menu(),
            Menu::Units => self.unit_menu(),
            Menu::Transform => self.transform_menu(),
            Menu::Series => self.series_menu(),
            Menu::SeriesForm => self.series_form(),
            Menu::Filter => self.filter_menu(),
            Menu::FilterMethods(target) => self.filter_methods(target),
            Menu::FilterForm(spec) => self.filter_form(spec),
            Menu::Zoom => form(
                s("表示範囲", "Visible range"),
                s(
                    "両端は .. で区切る　例  #2..#5　空欄は変更なし",
                    "Use .. between bounds, e.g. #2..#5. Blank keeps the current range.",
                ),
                v.axes
                    .into_iter()
                    .filter(|&a| v.varies(a))
                    .map(|a| (a.name(), String::new()))
                    .collect(),
            ),
            Menu::Sections => self.sections(),
            Menu::Fixed(axes) => self.fixed_menu(axes),
            Menu::Mean | Menu::Integral | Menu::Gradient => self.analysis_axes(id),
            Menu::MeanRange(axis) | Menu::IntegralRange(axis) => self.analysis_form(id, axis),
            Menu::Resample => self.resample_menu(),
            Menu::ResampleInterval(method) => self.resample_form(method),
            Menu::Convergence | Menu::Divergence | Menu::Curl => self.analysis_winds(id),
            Menu::Browse(a) => Panel::browse(
                self,
                a,
                &if a == Axis::Time {
                    s("時刻", "Time")
                } else {
                    s("高度・気圧面", "Level")
                },
            ),
            Menu::Range => {
                let mut items = vec![
                    (s("自動", "Automatic"), AutoScale),
                    (s("全時刻を集計", "Scan all times"), ExactRange),
                    option("下限・上限・間隔", "Min, max & step", Menu::Scale),
                ];
                if v.axes.contains(&Axis::Lon) || v.axes.contains(&Axis::Lat) {
                    items.push((s("この領域で色を調整", "Rescale to region"), ByRegion))
                }
                if m.nz() > 1 && !v.axes.contains(&Axis::Z) {
                    items.push((
                        if v.all_levels {
                            s("層ごとに色を調整", "Separate range per level")
                        } else {
                            s("全層で色を固定", "Lock across levels")
                        },
                        AllZ,
                    ))
                }
                list(s("色の範囲", "Color scale"), items)
            }
            Menu::Warnings => {
                let mut rows = vec![
                    (
                        s("内容を確認して続ける", "Continue with available data"),
                        Open(Menu::Variables),
                    ),
                    (s("終了", "Quit"), Quit),
                ];
                rows.extend(
                    self.info
                        .warnings
                        .iter()
                        .map(|w| (control::diagnostic(en, w), Open(Menu::Variables))),
                );
                list(s("入力の確認", "Review input"), rows).required()
            }
            Menu::InitialLayers => self.initial_layers_menu(),
            Menu::Variables => {
                let mut page = list(s("変数と重ね描き", "Variables & layers"), vec![]);
                if self.chosen && !self.view.series {
                    page.add(
                        "",
                        s("重ね描き", "Layers"),
                        &s("主変数・等値線・ベクトル", "Main, contours & vectors"),
                        Open(Menu::Build),
                    );
                }
                let loaded = s("読み込み済み", "Loaded");
                for (label, v) in self.options() {
                    let kind = if v.mode == crate::view::Mode::Wind {
                        "vector"
                    } else if v.wind.is_some() {
                        "contourf + vector"
                    } else {
                        "contourf"
                    };
                    page.add(&loaded, label, kind, Choose(Box::new(v)))
                }
                self.more_variables(&mut page, sources::Role::Plot);
                self.offer_file(&mut page);
                if self
                    .original
                    .fields
                    .iter()
                    .any(|m| m.variant.contains("positive=up"))
                {
                    page.hint = s(
                        "鉛直座標の増加方向を選択　up 上向き　down 下向き",
                        "Select the direction of increasing level values (up or down)",
                    );
                }
                let page = page.layer_hints(self);
                if !self.chosen { page.required() } else { page }
            }
            Menu::AddFile => Panel::files(en),
            Menu::Build | Menu::MainVar | Menu::MainMode | Menu::ContourVar | Menu::WindVar => {
                self.layer_menu(id).layer_hints(self)
            }
            Menu::Common => unreachable!(),
            Menu::Style => {
                let mut rows = vec![
                    (
                        s("塗りつぶし等値線", "Filled contours"),
                        Paint(crate::view::Mode::Fill),
                    ),
                    (
                        s("格子ごとの色", "Grid cells"),
                        Paint(crate::view::Mode::Mesh),
                    ),
                    (
                        s("等値線", "Contour lines"),
                        Paint(crate::view::Mode::Lines),
                    ),
                ];
                if let Some(pair) = v.wind {
                    for i in pair {
                        let name = &self.info.fields[i].name;
                        let label = if en {
                            format!("{name} only")
                        } else {
                            format!("{name} のみ")
                        };
                        rows.push((label, Component(i)));
                    }
                }
                list(s("描画方法", "Plot style"), rows).select_op(Paint(v.mode))
            }
            Menu::Projection => list(
                s("地図投影", "Projection"),
                Projection::ALL
                    .into_iter()
                    .map(|p| (p.name().into(), Project(p)))
                    .collect(),
            )
            .select_op(Project(v.projection)),
            Menu::Candidates => unreachable!(),
            Menu::Datasets => list(
                s("登録データ", "Datasets"),
                self.info
                    .registered
                    .iter()
                    .map(|name| (name.clone(), ListVars(name.clone())))
                    .collect(),
            ),
            Menu::Views => self.views_menu(),
            Menu::NameView => form(
                s("図の設定を保存", "Save view"),
                s(
                    "同じ入力で再利用できます",
                    "Open the same inputs to reuse this view",
                ),
                vec![(&s("名前", "Name"), String::new())],
            ),
            Menu::Period => self.period_menu(),
            Menu::ProjectionOptions => self.projection_form(),
            Menu::Land => {
                let rows = vec![
                    (s("表示しない", "Off"), SetLand(Land::Off)),
                    (
                        s("テーマ・既定色", "Theme / configured color"),
                        SetLand(Land::Auto),
                    ),
                ];
                let mut p = list(s("陸地マスク", "Land mask"), rows);
                p.select(match v.land {
                    Land::Off => 0,
                    Land::Auto | Land::Configured(_) | Land::Color(_) => 1,
                });
                p
            }
            Menu::LandColor => form(
                s("陸地マスクの既定色", "Default land-mask colour"),
                s(
                    "theme または #RRGGBB・色名",
                    "theme, #RRGGBB or a colour name",
                ),
                vec![(if en { "Color" } else { "色" }, self.config.land.clone())],
            ),
            Menu::Colors => Panel::colors(v.palette.as_deref(), en),
            Menu::Scale => form(
                s("下限・上限・間隔", "Min, max & step"),
                s("すべて空欄で自動設定", "Clear all for automatic levels"),
                [s("下限", "Min"), s("上限", "Max"), s("間隔", "Step")]
                    .iter()
                    .enumerate()
                    .map(|(i, n)| {
                        (
                            n.as_str(),
                            v.levels.map(|r| number(r[i])).unwrap_or_default(),
                        )
                    })
                    .collect(),
            ),
            Menu::Region => form(
                s("領域", "Region"),
                s(
                    "各軸の両端を指定　例  60 150",
                    "Enter both limits, e.g. 60 150",
                ),
                vec![
                    (
                        "lon",
                        format!("{} {}", number(v.region[0]), number(v.region[1])),
                    ),
                    (
                        "lat",
                        format!("{} {}", number(v.region[2]), number(v.region[3])),
                    ),
                ],
            ),
            Menu::Playback => form(
                s("再生区間と速度", "Playback range & speed"),
                s(
                    "空欄で全期間・自動速度。長さは +4 または +1d",
                    "Blank = full / auto. Length e.g. +4 or +1d",
                ),
                vec![
                    (
                        &s("開始", "Start"),
                        format!("#{}", self.playback.start + base),
                    ),
                    (
                        &s("終了・長さ", "End / length"),
                        format!("#{}", self.playback.end + base),
                    ),
                    (
                        &s("速度（fps または秒）", "Speed (fps or s)"),
                        if self.auto_fps {
                            String::new()
                        } else {
                            number(self.playback.fps)
                        },
                    ),
                ],
            ),
            Menu::Settings => {
                let mut p = list(s("設定", "Settings"), vec![]);
                p.hint = s(
                    "「:番号」で一覧から選択",
                    "Type : and the row number to select",
                );
                let display = s("表示", "Interface");
                p.add(
                    &display,
                    s("表示言語", "Language"),
                    &s("日本語", "English"),
                    Open(Menu::Language),
                );
                p.add(
                    &display,
                    s("番号の始まり（0 / 1）", "Index base"),
                    &base.to_string(),
                    Open(Menu::Base),
                );
                p.add(
                    &display,
                    s("画面のテーマ", "Screen theme"),
                    &theme_label(self.config.theme),
                    Open(Menu::Theme),
                );
                p.add(
                    &display,
                    s(
                        "表示範囲に合わせて配色を調整",
                        "Rescale colors to visible region",
                    ),
                    &if self.config.autorange {
                        s("オン", "On")
                    } else {
                        s("オフ", "Off")
                    },
                    AutoRange(!self.config.autorange),
                );
                p.add(
                    &display,
                    s("陸地マスクの既定色", "Default land-mask colour"),
                    &self.config.land,
                    Open(Menu::LandColor),
                );
                p.add(
                    &s("データ", "Data"),
                    s("クラウドキャッシュ", "Cloud cache"),
                    &self.cache_status(),
                    Open(Menu::Cache),
                );
                let defaults = s("既定値", "Defaults");
                p.add(
                    &defaults,
                    s("基準期間", "Reference period"),
                    &format!("{}–{}", v.baseline[0], v.baseline[1]),
                    Open(Menu::Baseline),
                );
                p.add(
                    &defaults,
                    s(
                        "グリッド・目盛ラベルの既定値",
                        "Grid and tick label defaults",
                    ),
                    "",
                    Open(Menu::GridDefaults),
                );
                p.add(
                    &defaults,
                    s(
                        "グリッドと目盛ラベルの設定を保存",
                        "Save grid and tick label defaults",
                    ),
                    "",
                    SaveGrid,
                );
                p.add(
                    &defaults,
                    s("現在の配色を既定にする", "Use current palette"),
                    "",
                    SavePalette,
                );
                p.add(
                    &defaults,
                    s("基準期間と平滑化を保存", "Save climatology defaults"),
                    "",
                    SaveBaseline,
                );
                p.add(
                    &defaults,
                    s("保存の既定値", "Export defaults"),
                    "",
                    Open(Menu::SaveDefaults),
                );
                p.add(
                    &defaults,
                    s("保存図の背景", "Export background"),
                    &self.save_theme_label(self.config.save_theme),
                    Open(Menu::SaveThemeDefault),
                );
                p.add(
                    &defaults,
                    s("SSH の保存先", "Default SSH destination"),
                    &self.destination_label(self.config.save_remote.unwrap_or(false)),
                    Open(Menu::SaveDestination),
                );
                p.add(
                    &defaults,
                    s("動画の形式", "Movie format"),
                    "",
                    Open(Menu::Codec),
                );
                let stats = s("統計", "Statistics");
                p.add(
                    &stats,
                    s("色の範囲を再計算", "Rebuild statistics"),
                    "",
                    ResetStats,
                );
                p.add(
                    &stats,
                    s("全層の色の範囲を計算", "Precompute all levels"),
                    "",
                    Precompute,
                );
                p
            }
            Menu::Language => {
                let mut p = list(
                    s("言語    Language", "Language"),
                    vec![
                        ("日本語".into(), Language(false)),
                        ("English".into(), Language(true)),
                    ],
                );
                p.select(usize::from(en));
                p
            }
            Menu::Cache => {
                let choices = crate::cloud::CachePolicy::LIMITS
                    .map(|mib| (self.cache_label(mib), CacheLimit(mib)));
                let mut p = list(s("クラウドキャッシュ", "Cloud cache"), choices.into())
                    .select_op(CacheLimit(self.cache.saved_mib));
                let label = if self.cache.active_mib != self.cache.saved_mib || self.cache.read_only
                {
                    s("環境変数を優先", "Environment override")
                } else {
                    s("使用上限", "Current limit")
                };
                p.hint = format!("{label}   {}", self.cache_status());
                p
            }
            Menu::Theme => {
                let choices = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark];
                let mut p = list(
                    s("テーマ", "Theme"),
                    choices.map(|mode| (theme_label(mode), Theme(mode))).into(),
                );
                if let Some(i) = choices.iter().position(|&m| m == self.config.theme) {
                    p.select(i);
                }
                p
            }
            Menu::SaveTheme | Menu::SaveThemeDefault => {
                let choices = [ThemeMode::Light, ThemeMode::Dark];
                let mut p = list(
                    s("保存図の背景", "Export background"),
                    choices
                        .map(|mode| {
                            let op = if id == Menu::SaveTheme {
                                SaveTheme(mode)
                            } else {
                                DefaultSaveTheme(mode)
                            };
                            (self.save_theme_label(mode), op)
                        })
                        .into(),
                );
                let active = choices
                    .iter()
                    .position(|&mode| {
                        mode == if id == Menu::SaveTheme {
                            self.save_theme
                        } else {
                            self.config.save_theme
                        }
                    })
                    .unwrap_or(0);
                p.select(active);
                p
            }
            Menu::SaveDestination => {
                let choices = vec![
                    (self.destination_label(false), DefaultDestination(false)),
                    (self.destination_label(true), DefaultDestination(true)),
                ];
                let active = usize::from(self.config.save_remote == Some(true));
                let mut p = list(s("SSH の既定の保存先", "Default SSH destination"), choices);
                p.select(active);
                p
            }
            Menu::Base => {
                let mut p = list(
                    s("インデックスの開始番号", "Index base"),
                    vec![("1   GrADS".into(), Base(1)), ("0".into(), Base(0))],
                );
                p.select(usize::from(base == 0));
                p
            }
            Menu::Baseline => form(
                s("基準期間", "Reference period"),
                s("開始年と終了年を含む", "Includes both years"),
                vec![
                    (&s("開始年", "Start year"), v.baseline[0].to_string()),
                    (&s("終了年", "End year"), v.baseline[1].to_string()),
                ],
            ),
            Menu::Details => self.details(),
            Menu::Help => self.help(),
            Menu::Save
            | Menu::Batch
            | Menu::SaveAs(_)
            | Menu::SaveDefaults
            | Menu::Codec
            | Menu::Conflict => self.save_menu(id),
            Menu::Readout => form(
                s("値を調べる", "Inspect values"),
                if !v.series && m.nt() > 1 {
                    s(
                        "照会後、矢印で移動　Enter で時系列",
                        "After inspection, move with arrows · Enter for time series",
                    )
                } else {
                    s(
                        "矢印で移動　Esc で閉じる",
                        "Move with arrows · Esc to close",
                    )
                },
                v.axes
                    .into_iter()
                    .filter(|&a| v.varies(a))
                    .map(|a| (a.name(), self.field_default(a)))
                    .collect(),
            ),
        }
    }
}

impl Control {
    /// データセット起動時、主変数を読んだ直後に重ね描きの役割だけを選ぶ。
    /// 変数一覧へ戻さず、ここで選んだ種類の候補へ進めることで、未読の
    /// ERA5 候補を「主変数」と「追加レイヤー」で取り違えないようにする。
    fn initial_layers_menu(&self) -> Panel {
        use Operation::*;
        let en = self.english();
        let s = |a: &str, b: &str| tr(en, a, b);
        let mut rows = vec![(s("すぐ描く", "Plot now"), Accept(false))];
        if self.has_overlay() {
            rows.push((
                s("等値線を重ねる", "Overlay contours"),
                Open(Menu::ContourVar),
            ));
        }
        if !self.wind_options().is_empty() {
            rows.push((
                s("ベクトルを重ねる", "Overlay vectors"),
                Open(Menu::WindVar),
            ));
        }
        Panel::list(Menu::InitialLayers, &s("重ね描き", "Layers"), rows)
    }
}

impl Control {
    fn actions(&self) -> Panel {
        use Operation::*;
        let s = |a: &str, b: &str| tr(self.english(), a, b);
        let mut p = Panel::list(Menu::Root, &s("操作", "Actions"), vec![]);
        let plot = s("表示", "View");
        let more = s("保存・データ・設定", "Export, data & settings");
        p.add(
            &plot,
            s("変数と重ね描き", "Variables & layers"),
            "",
            Open(Menu::Variables),
        );
        let mut groups = vec![];
        for group in [
            Group::View,
            Group::Map,
            Group::Plot,
            Group::Analysis,
            Group::Sections,
        ] {
            if group == Group::Map && !self.view.map() {
                continue;
            }
            let sub = self.group(group);
            p.add(&plot, sub.title.clone(), "", Open(sub.id));
            groups.push(sub);
        }
        p.add(
            &more,
            s("図と動画を保存", "Export plot or movie"),
            "",
            Open(Menu::Save),
        );
        p.add(
            &more,
            s("図の設定を保存・読み込む", "Saved views"),
            "",
            Open(Menu::Views),
        );
        p.add(
            &more,
            s("データの詳細", "Data details"),
            "",
            Open(Menu::Details),
        );
        if !self.info.registered.is_empty() {
            p.add(
                &more,
                s("登録データセットを開く", "Open a dataset"),
                "",
                Open(Menu::Datasets),
            );
        }
        p.add(
            &more,
            s("アプリの設定", "Settings"),
            "",
            Open(Menu::Settings),
        );
        p.add(
            &more,
            s("使い方とキー操作", "Help & shortcuts"),
            "",
            Open(Menu::Help),
        );
        p.add(&more, s("終了", "Quit"), "", Quit);
        if !self.view.series {
            // 変数の一覧はデータによって長いため、検索には重ね描きの入口だけを追加。
            p.searchable(Panel::list(
                Menu::Variables,
                &s("変数と重ね描き", "Variables & layers"),
                vec![(s("重ね描き", "Layers"), Open(Menu::Build))],
            ));
        }
        for sub in groups {
            p.searchable(sub);
        }
        p
    }

    fn group(&self, group: Group) -> Panel {
        use Operation::*;
        let s = |a: &str, b: &str| tr(self.english(), a, b);
        let v = &self.view;
        let m = self.m();
        let time = !m.times.is_empty();
        let level = !m.levels.is_empty();
        let play = !v.varies(Axis::Time) && commands::positions(v, m, Axis::Time) > 1;
        let title = match group {
            Group::View => match (time, level, play) {
                (_, true, true) => s("時刻・期間・高度・再生", "Time, level & playback"),
                (_, false, true) => s("時刻・期間・再生", "Time & playback"),
                (true, true, _) => s("時刻・期間・高度", "Time & level"),
                (true, false, _) => s("時刻・期間・表示履歴", "Time & history"),
                (false, true, _) => s("高度と表示履歴", "Level & history"),
                _ => s("表示履歴", "View history"),
            },
            Group::Map => s("地図・領域・陸地マスク", "Map, region & land mask"),
            Group::Plot if v.series => s("単位・計算・グリッド", "Units, math & grid"),
            Group::Plot => s("描画方法・色・単位", "Style, color & units"),
            Group::Analysis => s("解析", "Analysis"),
            Group::Sections if m.nt() > 1 || v.series => {
                s("断面図・時系列グラフ", "Sections & time series")
            }
            Group::Sections => s("断面図", "Sections"),
        };
        let mut p = Panel::list(Menu::Group(group), &title, vec![]);
        let mut add = |group: &str, a: &str, b: &str, op| p.add(group, s(a, b), "", op);
        match group {
            Group::View => {
                let nav = s("座標", "Coordinates");
                let movie = s("アニメーション", "Animation");
                let history = s("表示履歴", "View history");
                if time {
                    add(&nav, "時刻", "Time", Open(Menu::Browse(Axis::Time)));
                }
                if level {
                    add(&nav, "高度・気圧面", "Level", Open(Menu::Browse(Axis::Z)));
                }
                if time {
                    add(&nav, "読み込む期間", "Time subset", Open(Menu::Period));
                }
                if !v.map() {
                    add(
                        &nav,
                        "表示範囲を指定",
                        "Set visible range",
                        Open(Menu::Zoom),
                    );
                    add(&nav, "表示範囲をリセット", "Reset zoom", ZoomOut);
                }
                if play {
                    add(&movie, "再生・停止", "Play / pause", Play);
                    add(
                        &movie,
                        "再生区間と速度",
                        "Playback range & speed",
                        Open(Menu::Playback),
                    );
                    if self.can_buffer() {
                        add(&movie, "時刻送り用に先読み", "Buffer frames", Buffer);
                    }
                }
                add(&history, "前の表示に戻る", "Previous view", BackView);
                add(&history, "次の表示に進む", "Next view", ForwardView);
            }
            Group::Map => {
                let area = s("範囲", "Extent");
                let map = s("投影法", "Projection");
                add(&area, "経度・緯度の範囲", "Region", Open(Menu::Region));
                add(&area, "データ全体を表示", "Fit data", Fit);
                add(&area, "全球を表示", "World", World);
                add(&map, "地図投影", "Projection", Open(Menu::Projection));
                add(&map, "陸地マスク", "Land mask", Open(Menu::Land));
                add(
                    &map,
                    "投影の中心・標準緯線",
                    "Projection parameters",
                    Open(Menu::ProjectionOptions),
                );
            }
            Group::Plot => {
                let layers = s("描画", "Plot");
                let values = s("表示する値", "Values");
                if !v.series {
                    add(&layers, "描画方法", "Plot style", Open(Menu::Style));
                }
                if v.wind.is_some() && !v.series {
                    add(
                        &layers,
                        "矢印の間隔・長さ・色",
                        "Vector style",
                        Open(Menu::Vectors),
                    );
                }
                if !v.series && (v.mode == crate::view::Mode::Lines || v.overlay.is_some()) {
                    add(
                        &layers,
                        "等値線の太さ・色・ラベル",
                        "Contour style",
                        Open(Menu::Contours),
                    );
                }
                if !v.series && v.mode != crate::view::Mode::Wind {
                    if v.mode != crate::view::Mode::Lines {
                        add(&layers, "カラーマップ", "Colormap", Open(Menu::Colors));
                    }
                    add(&layers, "色の範囲と間隔", "Color scale", Open(Menu::Range));
                }
                add(
                    &layers,
                    "グリッド・目盛ラベル",
                    "Grid and tick labels",
                    Open(Menu::Grid),
                );
                add(&values, "単位変換", "Units", Open(Menu::Units));
                add(
                    &values,
                    "定数倍・加算",
                    "Scale & offset",
                    Open(Menu::Transform),
                );
            }
            Group::Sections => {
                let data = s("データ", "Data");
                add(
                    &data,
                    "地点の値を調べる",
                    "Inspect values",
                    Open(Menu::Readout),
                );
                if v.series {
                    add(
                        &data,
                        "地点・範囲の変更",
                        "Series location",
                        Open(Menu::Series),
                    );
                } else if m.nt() > 1 {
                    add(&data, "時系列", "Time series", Open(Menu::Series));
                }
                add(&data, "断面図", "Sections", Open(Menu::Sections));
            }
            Group::Analysis => {
                let calc = s("計算", "Calculations");
                let climate = s("気候値と偏差", "Climatology & anomaly");
                if self.has_analysis_axis(Menu::Mean) {
                    add(&calc, "平均", "Mean", Open(Menu::Mean));
                }
                if self.has_analysis_axis(Menu::Integral) {
                    add(&calc, "積分", "Integral", Open(Menu::Integral));
                }
                if self.can_resample() {
                    add(
                        &calc,
                        "リサンプリング",
                        "Resample time",
                        Open(Menu::Resample),
                    );
                }
                if self.has_analysis_axis(Menu::Gradient) {
                    add(&calc, "勾配", "Gradient", Open(Menu::Gradient));
                }
                add(&calc, "収束", "Convergence", Open(Menu::Convergence));
                add(&calc, "回転", "Curl", Open(Menu::Curl));
                if v.analysis != crate::analysis::Analysis::None {
                    add(
                        &calc,
                        "計算を解除",
                        "Clear calculation",
                        Analyze("analysis off"),
                    );
                }
                add(
                    &s("フィルター", "Filters"),
                    "時間・空間フィルター",
                    "Time / space filters",
                    Open(Menu::Filter),
                );
                if time {
                    add(&climate, "気候値", "Climatology", Clim(Op::Climate));
                    add(&climate, "偏差", "Anomaly", Clim(Op::Anomaly));
                    add(
                        &climate,
                        "日別気候値の平滑化",
                        "Smooth daily climatology",
                        Smooth,
                    );
                    add(
                        &climate,
                        "基準期間",
                        "Reference period",
                        Open(Menu::Baseline),
                    );
                }
            }
        }
        p
    }
}
