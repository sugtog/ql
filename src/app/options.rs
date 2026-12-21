//! 既定の図では見せない投影条件と期間の編集。
use super::*;
use crate::{
    catalog,
    projection::Projection,
    render::{
        geometry::map_for,
        labels::{degree, number},
    },
    resample::{Resample, lower_bound, sample_time},
};
use panel::Panel;

impl Control {
    pub fn projection_form(&self) -> Panel {
        let v = &self.view;
        let p = v.projection;
        let [lon, lat] = v.center.unwrap_or_else(|| p.default_center(v.region));
        let mut inputs = vec![("lon", number(if lon > 360. { lon - 360. } else { lon }))];
        if p.uses_center_latitude() {
            inputs.push(("lat", number(lat)));
        }
        if p == Projection::LambertConformal {
            let [a, b] = v
                .parallels
                .unwrap_or_else(|| Projection::default_parallels(lat));
            inputs.extend([("lat₁", number(a)), ("lat₂", number(b))]);
        }
        let hint = if p == Projection::LambertConformal {
            tr(
                self.english(),
                "中心経緯度と標準緯線（°）　空欄で自動",
                "Center and standard parallels (°). Clear for auto.",
            )
        } else {
            tr(
                self.english(),
                "投影の中心（°）　空欄で自動",
                "Projection center (°). Clear for auto.",
            )
        };
        Panel::form(Menu::ProjectionOptions, p.name(), &hint, inputs)
    }
    pub fn change_projection(&mut self, v: &mut View, fields: &[String]) -> Result<()> {
        let p = v.projection;
        let mut center = p.default_center(v.region);
        let mut auto = true;
        for (i, x) in fields
            .iter()
            .take(if p.uses_center_latitude() { 2 } else { 1 })
            .enumerate()
        {
            if !x.is_empty() {
                center[i] = commands::degrees(if i == 0 { Axis::Lon } else { Axis::Lat }, x)?;
                auto = false;
            }
        }
        v.center = (!auto).then_some(center);
        v.parallels = None;
        if p == Projection::LambertConformal && !fields[2..].iter().all(|x| x.is_empty()) {
            let mut pair = Projection::default_parallels(center[1]);
            for (i, x) in fields[2..].iter().enumerate() {
                if !x.is_empty() {
                    pair[i] = commands::degrees(Axis::Lat, x)?;
                }
            }
            v.parallels = Some(pair);
        }
        self.projection_limits(v)
    }
    pub fn projection_limits(&mut self, v: &View) -> Result<()> {
        let map = map_for(v, [0., 0., 1000., 1000.])?;
        let [_, _, s, n] = map.region;
        if s > v.region[2] || n < v.region[3] {
            self.notice = format!(
                "{}    {} – {}",
                v.projection,
                degree(s, false),
                degree(n, false)
            );
        }
        Ok(())
    }

    pub fn full_info(&self) -> Result<Arc<Description>> {
        let mut info = self.original.clone();
        if !self.view.shared.is_empty() {
            let fields =
                catalog::display_fields(&info.fields, &self.view.shared, &self.view.shared)?;
            Arc::make_mut(&mut info).fields = fields;
        }
        if self.view.resample.is_some() {
            Arc::make_mut(&mut info).resample(&self.view)?;
        }
        Ok(info)
    }

    pub(super) fn set_resample(&mut self, spec: Option<Resample>) -> Result<Effect> {
        let mut v = self.view.clone();
        if v.resample == spec {
            self.panels.clear();
            return Ok(Effect::Idle);
        }
        let old = self.m();
        ensure!(v.t < old.times.len(), "時刻軸がありません");
        let now = sample_time(old, v.t);
        let mut raw = v.clone();
        raw.time_limits = None;
        raw.resample = None;
        raw.resample_input = None;
        let mut info = crate::preset::aligned(&self.original, &raw)?;
        let m = &info.fields[v.var];

        // 先に絞った期間からはみ出した標本を、端の区間に混ぜない。
        let mut input = v.resample_input;
        if v.time_limits.is_some() {
            if v.resample.is_none() {
                input = Some([old.times[0], old.times[old.nt() - 1]]);
            } else {
                let (start, end) = (old.bounds_time[0][0], old.bounds_time[old.nt() - 1][1]);
                let a = lower_bound(m, start as i64);
                let stop = lower_bound(m, end as i64);
                ensure!(a < stop, "対象期間に時刻がありません");
                let b = stop - 1;
                input = Some(input.map_or([m.times[a], m.times[b]], |[lo, hi]| {
                    [lo.max(m.times[a]), hi.min(m.times[b])]
                }));
            }
        }
        v.resample = spec;
        v.resample_input = input.filter(|_| spec.is_some());
        v.time_limits = None;
        if spec.is_none()
            && let Some([a, b]) = input
        {
            let i = m.times.partition_point(|&t| t < a);
            let j = m.times.partition_point(|&t| t <= b);
            ensure!(i < j, "対象期間に時刻がありません");
            v.time_limits = Some([i, j - 1]);
            info.limit(&v)?;
        } else {
            info.resample(&v)?;
        }
        let m = &info.fields[v.var];
        v.t = if spec.is_none() {
            lower_bound(m, now).min(m.nt() - 1)
        } else {
            lower_bound(m, now + 1).saturating_sub(1)
        };
        v.picks[Axis::Time as usize] = None;
        if v.analysis.axis() == Some(Axis::Time) {
            v.analysis = Default::default();
            v.transform = Default::default();
        }
        v.zoom[Axis::Time as usize] = None;
        v.ref_axis = None;
        v.restored_scale = None;
        v.range_at = Some(v.t);
        v.exact_range = false;
        v.all_levels = false;
        crate::units::validate(m, &v)?;
        self.reset_playback(commands::positions(&v, m, Axis::Time));
        self.info = Arc::new(info);
        self.map = None;
        self.anchor = None;
        self.inspect = None;
        self.view = v;
        self.panels.clear();
        Ok(Effect::Draw)
    }
    pub fn period_menu(&self) -> Panel {
        let en = self.english();
        let t = &self.m().times;
        Panel::form(
            Menu::Period,
            &tr(en, "開く期間", "Time subset"),
            &tr(
                en,
                "日時または番号。両方空欄で全期間",
                "Timestamp or index. Clear both to restore all times.",
            ),
            vec![
                (&tr(en, "開始", "Start"), t[0].to_string()),
                (&tr(en, "終了", "End"), t[t.len() - 1].to_string()),
            ],
        )
    }
    pub fn limit_time(&mut self, values: &[String]) -> Result<Effect> {
        let mut v = self.view.clone();
        let mut info = if v.resample_input.is_some() && values.iter().all(String::is_empty) {
            v.resample_input = None;
            v.time_limits = None;
            Arc::new(crate::preset::aligned(&self.original, &v)?)
        } else {
            self.full_info()?
        };
        let m = &info.fields[v.var];
        // 番号と端を表す語は現在の期間を基準にする。空欄なら元の収録期間の端。
        let base = self.config.index_base;
        let offset = v.time_limits.map_or(0, |limits| limits[0]);
        let field = |s: &str| -> Result<String> {
            if s.starts_with('#') || commands::named_index(self.m(), Axis::Time, s).is_some() {
                let i = commands::locate(self.m(), Axis::Time, s, base)?;
                Ok(format!("#{}", offset + i + base))
            } else {
                Ok(s.to_owned())
            }
        };
        let at = commands::time_range(
            m,
            &field(&values[0])?,
            &field(&values[1])?,
            base,
            offset + v.t,
        )?;
        v.time_limits = (at != [0, m.nt() - 1]).then_some(at);
        v.t = 0;
        v.zoom[Axis::Time as usize] = None;
        commands::clear_reference(&mut v);
        if v.analysis.integrates(Axis::Time) {
            let original = self.view.time_limits.map_or(0, |limits| limits[0]);
            let pick = self.view.pick(Axis::Time);
            let (a, b) = (original + pick.first(), original + pick.last());
            ensure!(
                at[0] <= a && b <= at[1],
                "{}",
                tr(
                    self.english(),
                    "時間積分に必要な時刻を含めるか、先に計算を解除してください",
                    "Include the times required for the integral or clear the calculation first."
                )
            );
            v.t = a - at[0];
            v.picks[Axis::Time as usize] = Some(crate::view::Pick::Mean(v.t, b - at[0]));
        } else if let crate::view::Pick::Mean(a, b) = v.pick(Axis::Time) {
            ensure!(
                b - a <= at[1] - at[0],
                "再生範囲が移動可能な区間を超えています"
            );
            v.picks[Axis::Time as usize] = Some(crate::view::Pick::Mean(0, b - a));
        }
        if v.time_limits.is_some() {
            Arc::make_mut(&mut info).limit(&v)?;
        }
        self.info = info;
        self.map = None;
        self.anchor = None;
        self.reset_playback(commands::positions(&v, self.m(), Axis::Time));
        self.view = v;
        self.panels.clear();
        Ok(Effect::Draw)
    }
}
