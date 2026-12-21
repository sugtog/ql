//! 解析メニューと直接入力で、同じ軸・同じ範囲を計算する。
use super::{
    Axis, Control, Effect, Menu, Operation, View,
    panel::Panel,
    sources::{Role, Want},
    tr,
};
use crate::{
    analysis::{self, Analysis},
    catalog, color, commands,
    time::Stamp,
    view::Pick,
};
use anyhow::{Result, ensure};

impl Control {
    fn analysis_axis(&self, menu: Menu, axis: Axis) -> bool {
        let m = self.m();
        let len = |a| match a {
            Axis::Lon => m.nx(),
            Axis::Lat => m.ny(),
            Axis::Z => m.nz(),
            Axis::Time => m.nt(),
        };
        if len(axis) < 2 {
            return false;
        }
        if axis == Axis::Z
            && menu != Menu::Mean
            && !matches!(
                m.z_unit.to_ascii_lowercase().as_str(),
                "hpa"
                    | "pa"
                    | "m"
                    | "meter"
                    | "meters"
                    | "metre"
                    | "metres"
                    | "km"
                    | "kilometer"
                    | "kilometers"
                    | "kilometre"
                    | "kilometres"
            )
        {
            return false;
        }
        menu == Menu::Gradient
            || !self.view.varies(axis)
            || (!self.view.series
                && Axis::ALL
                    .into_iter()
                    .any(|a| !self.view.varies(a) && len(a) > 1))
    }

    pub(super) fn has_analysis_axis(&self, menu: Menu) -> bool {
        Axis::ALL.into_iter().any(|a| self.analysis_axis(menu, a))
    }

    pub(super) fn analysis_axes(&self, id: Menu) -> Panel {
        use Axis::*;
        use Operation::{Analyze, Open};
        let en = self.english();
        let s = |a: &str, b: &str| tr(en, a, b);
        let title = match id {
            Menu::Mean => s("平均", "Mean"),
            Menu::Integral => s("積分", "Integral"),
            Menu::Gradient => s("勾配", "Gradient"),
            _ => unreachable!(),
        };
        let mut rows = Vec::new();
        for axis in [Z, Time, Lon, Lat] {
            if !self.analysis_axis(id, axis) {
                continue;
            }
            let label = match axis {
                Z => format!("{}  [{}]", s("鉛直方向", "Vertical"), self.m().z_unit),
                Time => s("時間", "Time"),
                Lon => s("東西方向", "Zonal"),
                Lat => s("南北方向", "Meridional"),
            };
            let op = match id {
                Menu::Mean => Open(Menu::MeanRange(axis)),
                Menu::Integral => Open(Menu::IntegralRange(axis)),
                _ => Analyze(match axis {
                    Lon => "gradient lon",
                    Lat => "gradient lat",
                    Z => "gradient lev",
                    Time => "gradient time",
                }),
            };
            rows.push((label, op));
        }
        if id == Menu::Gradient && self.m().nx() > 1 && self.m().ny() > 1 {
            rows.push((
                s("水平勾配の大きさ", "Horizontal gradient magnitude"),
                Analyze("gradient mag"),
            ));
        }
        let mut p = Panel::list(id, &title, rows);
        if id != Menu::Mean {
            p.hint = format!("{}   {}", s("対象の変数", "Variable"), self.m().name);
        }
        p
    }

    pub(super) fn analysis_form(&self, id: Menu, axis: Axis) -> Panel {
        let en = self.english();
        let s = |a: &str, b: &str| tr(en, a, b);
        let integral = matches!(id, Menu::IntegralRange(_));
        let label = if integral {
            s("積分", "Integral")
        } else {
            s("平均", "Mean")
        };
        let m = self.m();
        let title = format!("{label}  ·  {}  ·  {}", m.name, axis.name());
        let longitude = |x: f64| {
            if x.abs() > 360. {
                x.rem_euclid(360.)
            } else {
                x
            }
        };
        let point = |i: usize| match axis {
            Axis::Time => m.times[i].to_string(),
            Axis::Z => m.levels[i].to_string(),
            Axis::Lon => longitude(m.lon[i]).to_string(),
            Axis::Lat => m.lat[i].to_string(),
        };
        let v = &self.view;
        let [a, b] = match v.pick(axis) {
            Pick::Mean(a, b) if !v.varies(axis) => [a, b],
            _ => match axis {
                Axis::Time => {
                    // 長期間の全データを誤って読み込まないよう、現在の前後2時刻から始める。
                    let first = v.t.min(m.nt() - 2);
                    [first, first + 1]
                }
                Axis::Z => [0, m.nz() - 1],
                Axis::Lon => [0, m.nx() - 1],
                Axis::Lat => [0, m.ny() - 1],
            },
        };
        // 積分では格子間の指定値を保つ。時間セルの終点は最後の標本時刻とは限らない。
        let stamp = |sec: f64| {
            Stamp::default()
                .add_seconds(sec as i64, m.calendar)
                .map(|t| t.to_string())
        };
        let values = match v.analysis {
            Analysis::Integral { axis: x, bounds } if integral && x == axis => {
                if axis == Axis::Time {
                    bounds.map(|t| stamp(t).unwrap_or_default())
                } else if axis == Axis::Lon && (bounds[1] - bounds[0]).abs() == 360. {
                    ["0".into(), "360".into()]
                } else if axis == Axis::Lon {
                    bounds.map(|x| longitude(x).to_string())
                } else {
                    bounds.map(|x| x.to_string())
                }
            }
            _ if integral && axis == Axis::Lon && m.cyclic && a == 0 && b + 1 == m.nx() => {
                ["0".into(), "360".into()]
            }
            _ if integral
                && axis == Axis::Time
                && let Ok(cells) = analysis::integral::time_cells(m)
                && !cells.is_empty() =>
            {
                [
                    stamp(cells[a][0]).unwrap_or_default(),
                    stamp(cells[b][1]).unwrap_or_default(),
                ]
            }
            _ => [point(a), point(b)],
        };
        let hint = match axis {
            Axis::Time => s(
                "日時または番号（#）で指定",
                "Enter dates and times or indices (#)",
            ),
            Axis::Z => format!("{}  [{}]", s("鉛直範囲", "Level range"), m.z_unit),
            Axis::Lon => s(
                "西端から東端へ　例  120E ～ 160E",
                "West to east, e.g. 120E to 160E",
            ),
            Axis::Lat => s(
                "緯度で指定　例  10S ～ 10N",
                "Enter latitudes, e.g. 10S to 10N",
            ),
        };
        let [start, end] = values;
        Panel::form(
            id,
            &title,
            &hint,
            vec![(&s("始点", "Start"), start), (&s("終点", "End"), end)],
        )
    }

    pub(super) fn analysis_range(
        &mut self,
        id: Menu,
        axis: Axis,
        values: &[String],
    ) -> Result<Effect> {
        let verb = if matches!(id, Menu::MeanRange(_)) {
            "mean"
        } else {
            "integral"
        };
        let [a, b] = values else {
            anyhow::bail!("{verb} {} #1..#2", axis.name())
        };
        let (a, b) = (a.trim(), b.trim());
        ensure!(
            !a.is_empty() || !b.is_empty(),
            "{}",
            tr(self.english(), "範囲を指定してください", "Enter a range")
        );
        let range = if (a.is_empty() || b.is_empty())
            && commands::endpoints(axis, if a.is_empty() { b } else { a })?.is_some()
        {
            format!("{a}{b}")
        } else {
            format!("{a}~{b}")
        };
        self.analysis_command(&format!("{verb} {} {range}", axis.name()))
    }

    pub(super) fn analysis_winds(&self, id: Menu) -> Panel {
        use Operation::{AnalyzeWind, Open};
        let en = self.english();
        let s = |a: &str, b: &str| tr(en, a, b);
        let title = match id {
            Menu::Convergence => s("収束", "Convergence"),
            Menu::Divergence => s("発散", "Divergence"),
            Menu::Curl => s("回転", "Curl"),
            _ => unreachable!(),
        };
        let mut p = Panel::list(id, &title, vec![]);
        let fields = &self.info.fields;
        let mut found = false;
        for (u, east) in fields
            .iter()
            .enumerate()
            .filter(|(_, m)| color::classify(m) == color::Kind::U)
        {
            for (v, north) in fields.iter().enumerate() {
                if catalog::wind_pair(east, north)
                    && (self.view.var == u || catalog::compatible(self.m(), east))
                {
                    let pair = format!("{}, {}   {}", east.name, north.name, east.variant);
                    p.add(
                        &s("水平風", "Horizontal wind"),
                        pair.trim_end().to_owned(),
                        "",
                        AnalyzeWind(id, [u, v]),
                    );
                    found = true;
                }
            }
        }
        for pair in self.pending_winds_for(&View::default()) {
            let label = format!("{}, {}", self.actual(&pair[0]), self.actual(&pair[1]));
            p.add(
                &s("追加で読み込める水平風", "Available to load"),
                label,
                "",
                Want::op(Role::Analysis(id), pair),
            );
            found = true;
        }
        if !found {
            p.hint = s(
                "同じ格子の東西風と南北風を読み込んでください",
                "Load zonal and meridional winds on the same grid.",
            );
            p.add(
                "",
                s("変数と重ね描き", "Variables & layers"),
                "",
                Open(Menu::Variables),
            );
            self.offer_file(&mut p);
        }
        if id == Menu::Convergence {
            p.add("", s("発散", "Divergence"), "", Open(Menu::Divergence));
        }
        p.layer_hints(self)
    }

    pub(super) fn analyze_wind(&mut self, id: Menu, [u, north]: [usize; 2]) -> Result<Effect> {
        let mut v = self.view.clone();
        analysis::apply_pair(&mut v, &self.info.fields, wind_verb(id), u, north)?;
        self.commit_analysis(v)
    }

    pub(super) fn analysis_command(&mut self, line: &str) -> Result<Effect> {
        let mut v = self.view.clone();
        analysis::apply(&mut v, &self.info.fields, line, self.config.index_base)?;
        self.commit_analysis(v)
    }

    fn commit_analysis(&mut self, v: View) -> Result<Effect> {
        self.colors = Default::default();
        self.set_axes(v)
    }
}

pub(super) fn wind_verb(id: Menu) -> &'static str {
    match id {
        Menu::Convergence => "convergence",
        Menu::Divergence => "divergence",
        Menu::Curl => "curl",
        _ => unreachable!(),
    }
}
