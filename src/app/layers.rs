//! 通常の1変数や既知の風は即時に、指定が必要な場合だけレイヤーを選ぶ。
use super::*;
use crate::{catalog, color::classify, view::Mode as Style};
use panel::Panel;
use sources::{Role, Want};

impl Control {
    /// `vars` では時系列から地図へ切り替える風の組も候補にする。
    /// `wind` コマンド自体は時系列で無効のままなので、通常の候補とは分ける。
    pub(super) fn variable_wind_view(&self) -> View {
        let mut view = self.view.clone();
        if view.series {
            view.series = false;
            view.axes = [Axis::Lon, Axis::Lat];
            view.wind = None;
        }
        view
    }

    fn wind_options_for(&self, view: &View) -> Vec<(String, Operation)> {
        let fields = &self.original.fields;
        let Some([first, second]) = view.wind_kinds() else {
            return Vec::new();
        };
        let mut rows = vec![];
        for (u, east) in fields.iter().enumerate() {
            if classify(east) != first {
                continue;
            }
            for (w, north) in fields.iter().enumerate() {
                if classify(north) != second || east.levels.is_empty() != north.levels.is_empty() {
                    continue;
                }
                if view.wind_pair(east, north)
                    || !catalog::compatible(east, north)
                        && catalog::display_fields(fields, &[u, w], &[u, w])
                            .is_ok_and(|m| view.wind_pair(&m[u], &m[w]))
                {
                    rows.push((
                        format!("{}, {}   {}", east.name, north.name, east.variant)
                            .trim_end()
                            .to_owned(),
                        Operation::Wind(Some([u, w])),
                    ))
                }
            }
        }
        for pair in self.pending_winds_for(view) {
            let names = format!("{}, {}", self.actual(&pair[0]), self.actual(&pair[1]));
            rows.push((names, Want::op(Role::Wind, pair)));
        }
        rows
    }

    pub fn wind_options(&self) -> Vec<(String, Operation)> {
        if self.view.series {
            return Vec::new();
        }
        self.wind_options_for(&self.view)
    }

    pub(super) fn variable_wind_options(&self) -> Vec<(String, Operation)> {
        let view = self.variable_wind_view();
        self.wind_options_for(&view)
    }

    pub fn layer_menu(&self, id: Menu) -> Panel {
        use Operation::*;
        let en = self.english();
        let s = |a: &str, b: &str| tr(en, a, b);
        let v = &self.draft;
        let fields = &self.original.fields;
        let name = |i: usize| crate::render::names::option(fields, &self.original.sources, i);
        let list = |title: String, rows| Panel::list(id, &title, rows);
        let none = s("なし", "None");
        let wind_title = if v.vertical_section() {
            s("断面の風ベクトル", "Section wind vectors")
        } else {
            s("水平風", "Horizontal wind")
        };
        let wind = |[u, w]: [usize; 2]| format!("{}, {}", fields[u].name, fields[w].name);
        match id {
            Menu::Build => {
                let kind = match v.mode {
                    Style::Fill => "contourf",
                    Style::Lines => "contour",
                    Style::Mesh => "pcolormesh",
                    Style::Wind => "vector",
                };
                let mut rows = vec![(
                    format!("{}   {kind}", s("描き方", "Plot style")),
                    Open(Menu::MainMode),
                )];
                rows.push((
                    format!("{}   {}", s("主変数", "Main variable"), name(v.var)),
                    Open(Menu::MainVar),
                ));
                if v.mode != Style::Lines && self.has_overlay() {
                    rows.push((
                        format!(
                            "{}   {}",
                            s("等値線", "Contour"),
                            v.overlay.map(name).unwrap_or_else(|| none.clone())
                        ),
                        Open(Menu::ContourVar),
                    ))
                }
                if !self.wind_options().is_empty() {
                    rows.push((
                        format!("{}   {}", wind_title, v.wind.map(wind).unwrap_or(none)),
                        Open(Menu::WindVar),
                    ));
                }
                let mut page = list(s("重ね描き", "Layers"), rows);
                self.offer_file(&mut page);
                page
            }
            Menu::MainVar => {
                let mut page = list(
                    s("主変数", "Main variable"),
                    (0..fields.len()).map(|i| (name(i), Main(i))).collect(),
                );
                self.more_variables(&mut page, Role::Main);
                page.select_op(Main(v.var))
            }
            Menu::MainMode => {
                let mut rows = vec![
                    ("contourf".into(), Mode(Style::Fill)),
                    ("pcolormesh".into(), Mode(Style::Mesh)),
                    ("contour".into(), Mode(Style::Lines)),
                ];
                if v.wind.is_some() {
                    rows.push((s("ベクトルのみ", "Vectors only"), Mode(Style::Wind)))
                }
                list(s("描き方", "Plot style"), rows).select_op(Mode(v.mode))
            }
            Menu::ContourVar => {
                let mut rows = vec![(none, Contour(None))];
                for i in 0..fields.len() {
                    if i != v.var {
                        rows.push((name(i), Contour(Some(i))))
                    }
                }
                let mut page = list(s("等値線", "Contour"), rows);
                self.more_variables(&mut page, Role::Contour);
                page.select_op(Contour(v.overlay))
            }
            Menu::WindVar => {
                let mut rows = vec![(none, Wind(None))];
                rows.extend(self.wind_options());
                list(wind_title, rows).select_op(Wind(v.wind))
            }
            _ => unreachable!(),
        }
    }
}
