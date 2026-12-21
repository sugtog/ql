//! 利用者が呼び出した時だけ、登録データ、再現条件、計算と入力の詳細を開く。
use super::*;
use crate::{
    preset,
    render::labels::{self, number},
    view::{Operation as Quantity, Pick},
};
use panel::Panel;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Task {
    List,
    Open,
    Stats,
}

fn dir() -> Result<std::path::PathBuf> {
    Ok(config::config_dir()
        .context("HOME または XDG_CONFIG_HOME を指定してください")?
        .join("views"))
}
pub(super) fn verify(name: &str, info: &Description, frame: &Frame) -> Result<()> {
    preset::verify(&dir()?, name, info, frame)
}
impl App {
    pub fn start_task(&mut self, task: Task, req: Request) -> Result<()> {
        self.pause();
        self.id += 1;
        self.paint_id += 1;
        self.staged = None;
        self.warm_z = None;
        self.busy = true;
        self.task = Some(task);
        self.c.notice = tr(
            self.c.english(),
            "処理中: Ctrl+C で中止",
            "Working · Ctrl+C to cancel",
        );
        self.client.tx.send(req)?;
        Ok(())
    }
    pub fn switch_source(
        &mut self,
        info: Arc<Description>,
        selected: Option<sources::Want>,
    ) -> Result<()> {
        // データセット名だけで起動した場合は、主変数を読んだ直後に
        // 「すぐ描く／等値線／ベクトル」を選ぶ。明示的な vars 指定や
        // 既に表示中の図の切替は従来どおり即時確定する。
        let initial_dataset = self.c.original.fields.is_empty()
            && matches!(
                &self.c.original.inventory,
                crate::catalog::Inventory::Dataset { .. }
            )
            && selected
                .as_ref()
                .is_some_and(|want| want.role == sources::Role::Plot && want.names.len() == 1);
        let mut c = Control::new(
            info,
            self.c.config.clone(),
            std::mem::take(&mut self.c.history),
        );
        // 起動時の一覧で選んだ組を、実際の変数名、格子、時刻、層で再照合する。
        // 警告がある場合や一意に特定できない場合は通常の選択画面を残す。
        if !c.chosen
            && c.info.warnings.is_empty()
            && let Some(want) = selected.as_ref()
            && let Ok(Operation::Choose(view)) = c.selection(want.clone())
        {
            c.choose(*view);
        }
        if initial_dataset && c.chosen {
            c.open(Menu::InitialLayers);
        }
        c.editors = std::mem::take(&mut self.c.editors);
        c.active = self.c.active;
        c.cache = self.c.cache;
        c.remote_save = c.info.remote && self.c.remote_save;
        c.save_theme = self.c.save_theme;
        self.c = c;
        self.screen.picture = None;
        self.history = Default::default();
        self.screen.dirty = true;
        self.cache = Default::default();
        self.task = None;
        self.busy = false;
        self.progress = None;
        self.request(false)
    }
}
impl Control {
    pub fn candidates(&mut self, name: String, vars: Vec<String>) {
        let items = vars
            .into_iter()
            .map(|v| (v.clone(), Operation::Dataset(name.clone(), v)))
            .collect();
        self.panels
            .push(Panel::list(Menu::Candidates, &name, items));
    }
    pub fn views_menu(&self) -> Panel {
        let en = self.english();
        let mut rows = vec![(
            tr(en, "現在の図に名前を付ける", "Save current view"),
            Operation::Open(Menu::NameView),
        )];
        let result = dir().and_then(|d| preset::names(&d));
        if let Ok(names) = &result {
            rows.extend(
                names
                    .iter()
                    .map(|n| (n.clone(), Operation::Restore(n.clone()))),
            );
        }
        let mut p = Panel::list(Menu::Views, &tr(en, "図の設定", "Saved views"), rows);
        if let Err(e) = result {
            p.fail(e.to_string())
        }
        p
    }
    pub fn save_view(&mut self, name: &str) -> Result<Effect> {
        let frame = self
            .shown
            .as_ref()
            .filter(|f| f.view == self.view)
            .context("描画が終わるまでお待ちください")?;
        preset::save(&dir()?, name, &self.original, &self.info, frame)?;
        self.panels.clear();
        self.notice = format!(
            "{}    {name}",
            tr(self.english(), "図の設定を保存しました", "Saved view")
        );
        Ok(Effect::Idle)
    }
    pub fn restore_view(&mut self, name: &str) -> Result<Effect> {
        let (v, info) = preset::load(&dir()?, name, &self.original)?;
        self.info = Arc::new(info);
        self.colors = Default::default();
        self.view = v;
        self.anchor = None;
        self.map = None;
        self.reset_playback(commands::positions(&self.view, self.m(), Axis::Time));
        self.panels.clear();
        Ok(Effect::Restore(name.into()))
    }
    pub fn details(&self) -> Panel {
        let en = self.english();
        let s = |a: &str, b: &str| tr(en, a, b);
        let m = self.m();
        let v = &self.view;
        let mut panel = Panel::list(Menu::Details, &s("詳細", "Details"), vec![]);
        let fields = v.layers();
        if fields.len() > 1 {
            panel.hint = s(
                "← →  または Tab で変数を切り替え",
                "← → or Tab to switch variables",
            );
        }
        let mut rows = vec![];
        let f = self.shown.as_ref().filter(|f| f.view == *v);
        let add = |rows: &mut Vec<String>, ja: &str, english: &str, value: &str| {
            if !value.trim().is_empty() {
                rows.push(format!("{}: {}", s(ja, english), value.trim()))
            }
        };
        let group = |p: &mut Panel, title: String, rows: &mut Vec<String>| {
            for row in rows.drain(..) {
                p.add(&title, row, "", Operation::Back);
            }
        };
        for i in fields {
            let field = &self.info.fields[i];
            add(&mut rows, "変数", "Variable", &field.name);
            add(&mut rows, "系列", "Series", &field.variant);
            add(&mut rows, "標準名", "Standard name", &field.standard_name);
            add(&mut rows, "説明名", "Long name", &field.long_name);
            add(
                &mut rows,
                "元の単位",
                "Source units",
                &labels::unit(&field.units),
            );
            add(&mut rows, "集計方法", "Cell methods", &field.cell_methods);
            if let Some(source) = self.info.sources.get(i) {
                add(&mut rows, "入力元", "Source", source);
            }
            if let Some(end) = field.provisional_after
                && let Some(&last) = field.times.last()
                && last > end
            {
                let first = field.times.partition_point(|t| *t <= end);
                add(
                    &mut rows,
                    "速報値 ERA5T",
                    "Provisional ERA5T",
                    &format!("{} – {last}", field.times[first]),
                );
            }
            group(&mut panel, s("入力", "Input"), &mut rows);
            let unit = crate::units::unit(field, v, i);
            if i == v.var {
                let formula = crate::units::formula(v);
                add(&mut rows, "変換", "Transform", &formula);
                add(&mut rows, "フィルター", "Filter", &v.filters.label());
            }
            if let Some(layer) = f.and_then(|frame| frame.layers.iter().find(|l| l.var == i)) {
                let observed = crate::preset::reference_range(v, layer);
                if let (true, Ok(sc)) = (
                    observed.map_or(layer.min, |[lo, _]| lo).is_finite(),
                    crate::render::scale(f.unwrap(), &self.info.fields, i),
                ) {
                    if i == v.var
                        && !v.series
                        && matches!(v.mode, crate::view::Mode::Fill | crate::view::Mode::Mesh)
                    {
                        add(&mut rows, "カラーマップ", "Colormap", &sc.palette);
                        if let (Some(&a), Some(&b)) = (sc.levels.first(), sc.levels.last()) {
                            let range = format!("{} – {}  {unit}", number(a), number(b));
                            add(&mut rows, "色の範囲", "Color limits", &range);
                        }
                    }
                    if let Some([lo, hi]) = observed {
                        let label = if layer.sampled {
                            s("色の基準にした面の値域", "Data range on reference frame")
                        } else {
                            s("データ範囲", "Data range")
                        };
                        rows.push(format!("{label}: {} – {}  {unit}", number(lo), number(hi)));
                    }
                    if crate::color::classify(field) == crate::color::Kind::Other
                        && v.op != Quantity::Anomaly
                        && v.palette.is_none()
                    {
                        rows.push(s(
                            "分類未確定。カラーマップで変更できます",
                            "Unknown quantity. Change via Colormap.",
                        ));
                    }
                }
                if !layer.reference_years.is_empty() {
                    rows.push(format!(
                        "{}: {}–{}   {} {}",
                        s("気候値の標本", "Climatology sample"),
                        v.baseline[0],
                        v.baseline[1],
                        layer.reference_years.len(),
                        s("年", "years")
                    ));
                    if v.smooth {
                        rows.push(format!(
                            "{}: Lanczos   121 terms   60 d",
                            s("平滑化", "Smoothing")
                        ))
                    }
                }
            }
            group(&mut panel, s("表示", "Display"), &mut rows);
            panel.end_variable(crate::render::names::option(
                &self.info.fields,
                &self.info.sources,
                i,
            ));
        }
        rows.push(format!(
            "{}: lon {} × lat {} × lev {} × time {}",
            s("格子", "Grid"),
            m.nx(),
            m.ny(),
            m.levels.len(),
            m.times.len()
        ));
        if let (Some(a), Some(b)) = (m.times.first(), m.times.last()) {
            rows.push(format!("{}: {a} – {b}", s("期間", "Period")));
            add(&mut rows, "暦", "Calendar", &format!("{:?}", m.calendar));
        }
        for a in Axis::ALL {
            if matches!(v.pick(a), Pick::Mean(..)) {
                if matches!(v.analysis, crate::analysis::Analysis::Integral { axis, .. } if a == axis)
                {
                    rows.push(format!(
                        "{} {}: {}",
                        s("積分", "Integral"),
                        a.name(),
                        labels::fixed(m, v, a)
                    ));
                    continue;
                }
                let weights = match a {
                    Axis::Time
                        if !m.durations.is_empty()
                            && m.time_method()
                                .is_some_and(|name| name.eq_ignore_ascii_case("mean")) =>
                    {
                        s("代表時間で重み付け", "Duration weights")
                    }
                    Axis::Z if m.z_unit.eq_ignore_ascii_case("hPa") => {
                        s("気圧層厚で重み付け", "Pressure thickness weights")
                    }
                    Axis::Lon | Axis::Lat => s("面積で重み付け", "Area weights"),
                    _ => s("等重み", "Equal weights"),
                };
                rows.push(format!(
                    "{} {}: {} ({weights})",
                    s("平均", "Mean"),
                    a.name(),
                    labels::fixed(m, v, a)
                ))
            }
        }
        if v.map() {
            rows.push(format!(
                "{}: {}   lon {}…{}°   lat {}…{}°",
                s("地図投影", "Projection"),
                v.projection,
                number(v.region[0]),
                number(v.region[1]),
                number(v.region[2]),
                number(v.region[3])
            ));
        }
        group(&mut panel, s("座標", "Coordinates"), &mut rows);
        panel
    }
}
