//! 断面を選んでから、図に使わない軸だけを1点または区間平均で指定する。
use super::*;
use crate::{
    model::Meta,
    render::labels::{self, number},
    view::{Mode, Pick},
};
use panel::Panel;

fn available(m: &Meta, a: Axis) -> bool {
    match a {
        Axis::Time => !m.times.is_empty(),
        Axis::Z => !m.levels.is_empty(),
        _ => true,
    }
}

pub(super) fn fixed(m: &Meta, axes: [Axis; 2]) -> Vec<Axis> {
    Axis::ALL
        .into_iter()
        .filter(|a| !axes.contains(a) && available(m, *a))
        .collect()
}

fn point(m: &Meta, a: Axis, i: usize) -> String {
    match a {
        Axis::Time => m.times[i].to_string(),
        Axis::Z => m.levels[i].to_string(),
        Axis::Lon => commands::decimal_angle(m.lon[i]).to_string(),
        Axis::Lat => commands::decimal_angle(m.lat[i]).to_string(),
    }
}
fn middle(m: &Meta, a: Axis, region: Rect) -> usize {
    let [w, e, s, n] = region;
    let dist = |x: f64| {
        if a == Axis::Lon {
            ((x - (w + e) * 0.5 + 180.).rem_euclid(360.) - 180.).abs()
        } else {
            (x - (s + n) * 0.5).abs()
        }
    };
    let coords = if a == Axis::Lon { &m.lon } else { &m.lat };
    coords
        .iter()
        .enumerate()
        .min_by(|(_, x), (_, y)| dist(**x).total_cmp(&dist(**y)))
        .map_or(0, |(i, _)| i)
}

impl Control {
    pub fn sections(&self) -> Panel {
        use Axis::*;
        use Operation::*;
        let m = self.m();
        let v = &self.view;
        let en = self.english();
        let s = |a: &str, b: &str| tr(en, a, b);
        let mut rows = vec![];
        if !v.map() && self.map.is_some() {
            rows.push((s("元の地図に戻る", "Return to map"), ReturnMap))
        }
        for (axes, label) in [
            ([Lon, Lat], s("地図　lon × lat", "Map   lon × lat")),
            (
                [Lon, Time],
                s("経度時間　lon × time", "Hovmöller   lon × time"),
            ),
            (
                [Time, Lat],
                s("時間緯度　time × lat", "Latitude–time   time × lat"),
            ),
            (
                [Lon, Z],
                s("経度高度　lon × lev", "Longitude–level   lon × lev"),
            ),
            (
                [Lat, Z],
                s("緯度高度　lat × lev", "Latitude–level   lat × lev"),
            ),
            (
                [Time, Z],
                s("時間高度　time × lev", "Time–level   time × lev"),
            ),
        ] {
            if axes.iter().all(|a| available(m, *a)) {
                rows.push((label, Open(Menu::Fixed(axes))))
            }
        }
        if !v.series {
            rows.push((s("横軸と縦軸を交換", "Swap axes"), Transpose));
        }
        if v.axes.contains(&Time) {
            rows.push((s("時間の向きを反転", "Reverse time axis"), ReverseTime))
        }
        if v.varies(Z) {
            rows.push((
                if v.log_z {
                    s("鉛直軸を線形に", "Linear level axis")
                } else {
                    s("鉛直軸を対数に", "Log level axis")
                },
                LogZ,
            ))
        }
        Panel::list(Menu::Sections, &s("断面図", "Sections"), rows)
    }
    /// 照会の後で参照線を動かした場合は、最後に指定した軸だけを更新する。
    pub fn move_anchor(&mut self, v: &View) {
        if let (Some(ij), Some(axis)) = (&mut self.anchor, v.ref_axis)
            && let Some(index) = v.axes.iter().position(|&a| a == axis)
        {
            ij[index] = v.pick(axis).first();
        }
    }
    pub fn field_default(&self, a: Axis) -> String {
        let v = &self.view;
        let m = self.m();
        let p = if v.varies(a)
            && let Some(index) = v.axes.iter().position(|&ax| ax == a)
            && let Some(ij) = self.anchor
            && commands::visible(v, m, a, ij[index])
        {
            Pick::Point(ij[index])
        } else if v.axes.contains(&a) && matches!(a, Axis::Lon | Axis::Lat) {
            Pick::Point(middle(m, a, v.region))
        } else if v.varies(a)
            && let window = commands::axis_window(v, m, a)
            && !window.is_empty()
        {
            Pick::Point(v.pick(a).first().clamp(window.start, window.end - 1))
        } else {
            v.pick(a)
        };
        match p {
            Pick::Point(i) => point(m, a, i),
            Pick::Mean(i, j) if i == j => point(m, a, i),
            Pick::Mean(i, j) => format!(
                "#{}..#{}",
                i + self.config.index_base,
                j + self.config.index_base
            ),
        }
    }
    pub fn fixed_menu(&self, axes: [Axis; 2]) -> Panel {
        let id = Menu::Fixed(axes);
        let title = format!("{}  ×  {}", axes[0].name(), axes[1].name());
        let fields: Vec<_> = fixed(self.m(), axes)
            .into_iter()
            .map(|a| (a.name(), self.field_default(a)))
            .collect();
        if fields.is_empty() {
            return Panel::list(
                id,
                &title,
                vec![(tr(self.english(), "描画", "Plot"), Operation::Apply(id))],
            );
        }
        let mut help = tr(
            self.english(),
            "1点または平均範囲　例  10S:10N、10S~10N、#1..#4",
            "Point or mean range, e.g. 10S:10N, 10S~10N, #1..#4",
        );
        if self.view.wind.is_some() && axes != self.view.axes {
            help = tr(
                self.english(),
                "断面の位置・平均範囲を指定。風の成分は重ね描きで選べます",
                "Set a coordinate or mean range. Select wind components in Layers.",
            );
        }
        Panel::form(id, &title, &help, fields)
    }
    pub fn section(&mut self, axes: [Axis; 2], values: &[String]) -> Result<Effect> {
        let mut v = self.view.clone();
        let m = self.m();
        let args: Vec<_> = fixed(m, axes)
            .into_iter()
            .zip(values)
            .map(|(a, x)| (a.name(), x.as_str()))
            .collect();
        commands::section(&mut v, m, axes, &args, self.config.index_base)?;
        self.set_axes(v)
    }
    pub fn set_axes(&mut self, mut v: View) -> Result<Effect> {
        let before = self.view.clone();
        // 時系列化や断面変更で積分軸が表示軸になったり、固定点を変えた場合は
        // 以前の積分範囲や単位を新しい図に持ち越さない。
        if let Some(axis) = v.analysis.axis()
            && (v.varies(axis)
                || !matches!(v.pick(axis), Pick::Mean(..))
                || (v.analysis.integrates(axis)
                    && v.analysis == before.analysis
                    && before.pick(axis) != v.pick(axis)))
        {
            if v.analysis.derived() {
                v.transform = Default::default();
                v.palette = None;
            }
            v.analysis = Default::default();
            v.levels = None;
            v.restored_scale = None;
            self.colors = Default::default();
        }
        for axis in Axis::ALL {
            if !v.varies(axis) {
                v.zoom[axis as usize] = None;
            }
        }
        if !v.map() && self.view.map() && self.map.is_none() {
            self.map = Some(self.view.clone())
        }
        // 別の面に変えたとき u,v を u,w のように読み替えない。
        // 元の地図に戻るときは上で退避した組をそのまま使う。
        if let Some([a, b]) = v.wind
            && !v.wind_pair(&self.info.fields[a], &self.info.fields[b])
        {
            v.wind = None;
            if v.mode == Mode::Wind {
                v.mode = Mode::Fill;
            }
        }
        v.ref_axis = None;
        self.inspect = None;
        self.anchor = None;
        let n = commands::positions(&v, self.m(), Axis::Time).max(1);
        if n != commands::positions(&self.view, self.m(), Axis::Time).max(1) {
            self.reset_playback(n)
        }
        self.normalize_range_link(&before, &mut v);
        self.view = v;
        self.panels.clear();
        Ok(Effect::Draw)
    }
    pub fn readout(&mut self, values: &[String]) -> Result<Effect> {
        let mut ij = [0; 2];
        for (i, &axis) in self.view.axes.iter().enumerate() {
            if !self.view.varies(axis) {
                continue;
            }
            ij[i] = if axis == Axis::Time {
                commands::time_at(self.m(), &values[i], self.config.index_base, self.view.t)?
            } else {
                commands::locate(self.m(), axis, &values[i], self.config.index_base)?
            };
            anyhow::ensure!(
                commands::visible(&self.view, self.m(), axis, ij[i]),
                "指定した点は表示範囲外です。world で全範囲に戻せます"
            );
        }
        self.panels.clear();
        self.inspect = Some(ij);
        Ok(Effect::Idle)
    }
    pub fn read_value(&self, f: &Frame, ij: [usize; 2]) -> overlay::Status {
        let fields = &self.info.fields;
        let m = self.m();
        let coord = |i: usize| match f.view.axes[i] {
            Axis::Lon => labels::degree(m.lon[ij[i]], true),
            Axis::Lat => labels::degree(m.lat[ij[i]], false),
            a => point(m, a, ij[i]),
        };
        let coord = if f.view.series {
            coord(0)
        } else {
            format!("{}  {}", coord(0), coord(1))
        };
        let k = ij[1] * f.nx() + ij[0];
        let mut readings = Vec::with_capacity(f.layers.len());
        for (idx, layer) in f.layers.iter().enumerate() {
            let mut name = crate::render::names::Label::default();
            let x = if f.display.is_none() {
                layer.values[k]
            } else if let Some(value) = self
                .probe
                .as_ref()
                .filter(|tile| tile.view == f.view)
                .and_then(|tile| tile.value(ij, idx))
            {
                value
            } else {
                readings.push(overlay::Reading {
                    name,
                    value: "…".into(),
                    unit: String::new(),
                    detail: String::new(),
                });
                break;
            };
            name.result(&f.view, fields, layer.var);
            let (value, unit) = if x.is_finite() {
                (
                    number(f64::from(x)),
                    crate::units::unit(&fields[layer.var], &f.view, layer.var),
                )
            } else {
                ("—".into(), String::new())
            };
            let mut detail = String::new();
            if let Some(n) = &layer.counts {
                detail.push_str(&format!(
                    "   {} {}",
                    n[k],
                    tr(self.english(), "年", "years")
                ));
            }
            if let Some(n) = &layer.samples {
                detail.push_str(&format!("   n = {}", n[k]));
            }
            readings.push(overlay::Reading {
                name,
                value,
                unit,
                detail,
            });
        }
        overlay::Status::Values {
            coord,
            time_series: f.view.series,
            fields: readings,
        }
    }
}
