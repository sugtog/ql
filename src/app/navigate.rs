//! 履歴には表示が確定した条件だけを積み、格子値や描画面は保持しない。
use super::*;

#[derive(Clone)]
pub(super) struct Navigation {
    view: View,
    // 期間を1時刻変えるたびに、全期間分の時刻表を履歴に残さない。
    info: std::sync::Weak<Description>,
    playback: Playback,
    auto_fps: bool,
    colors: [Option<control::Colors>; 3],
    map: Option<View>,
    anchor: Option<[usize; 2]>,
}
impl Navigation {
    fn from_control(c: &Control) -> Self {
        Self {
            view: c.view.clone(),
            info: Arc::downgrade(&c.info),
            playback: c.playback.clone(),
            auto_fps: c.auto_fps,
            colors: c.colors.clone(),
            map: c.map.clone(),
            anchor: c.anchor,
        }
    }
    fn apply(&self, c: &mut Control) -> Result<()> {
        c.info = if let Some(info) = self.info.upgrade() {
            info
        } else if self.view.shared.is_empty()
            && self.view.time_limits.is_none()
            && self.view.resample.is_none()
        {
            c.original.clone()
        } else {
            Arc::new(crate::preset::aligned(&c.original, &self.view)?)
        };
        self.restore_view(c);
        Ok(())
    }
    pub fn restore_view(&self, c: &mut Control) {
        c.view = self.view.clone();
        c.attach_available();
        c.playback = self.playback.clone();
        c.auto_fps = self.auto_fps;
        c.colors = self.colors.clone();
        c.map = self.map.clone();
        c.picking = None;
        c.anchor = self.anchor;
        c.inspect = None;
    }
}

#[derive(Default)]
pub(super) struct Trail {
    // 256件の履歴から外れても、最初に確定した図には戻れるようにする。
    initial: Option<Navigation>,
    past: VecDeque<Navigation>,
    future: Vec<Navigation>,
    pub current: Option<Navigation>,
    pending: Option<bool>,
    pub playback: bool,
}
impl Trail {
    pub fn resolve_land(&mut self, c: &Control) {
        for nav in self
            .past
            .iter_mut()
            .chain(&mut self.initial)
            .chain(&mut self.current)
            .chain(&mut self.future)
        {
            nav.view.land = c.resolve_land(nav.view.land);
            if let Some(map) = &mut nav.map {
                map.land = c.resolve_land(map.land);
            }
        }
    }
    pub fn remember_point(&mut self, ij: [usize; 2]) {
        if let Some(nav) = &mut self.current {
            nav.anchor = Some(ij);
        }
    }
    fn target(&self, forward: bool) -> Option<&Navigation> {
        if forward {
            self.future.last()
        } else {
            self.past.back()
        }
    }
    pub fn navigating(&self) -> bool {
        self.pending.is_some()
    }
    pub fn initial(&self, c: &mut Control) -> Result<Effect> {
        let Some(first) = &self.initial else {
            return Ok(Effect::Idle);
        };
        first.apply(c)?;
        Ok(Effect::Draw)
    }
    pub fn restore(&mut self, c: &mut Control, forward: bool) -> Result<bool> {
        if let Some(target) = self.target(forward) {
            target.apply(c)?;
            self.pending = Some(forward);
            Ok(true)
        } else {
            Ok(false)
        }
    }
    pub fn cancel(&mut self) {
        self.pending = None;
        self.playback = false;
    }
    pub fn confirm(&mut self, c: &Control, playing: bool) {
        let next = Navigation::from_control(c);
        let Some(prev) = self.current.replace(next) else {
            self.initial.clone_from(&self.current);
            return;
        };
        // 復元の描画中に別の図へ切り替わったら、その図から新しい履歴に分岐する。
        let restored = self.pending.take().filter(|&forward| {
            self.target(forward)
                .is_some_and(|target| target.view == c.view)
        });
        match restored {
            Some(false) => {
                self.past.pop_back();
                self.future.push(prev);
            }
            Some(true) => {
                self.future.pop();
                self.past.push_back(prev);
            }
            None if prev.view != c.view => {
                if !playing || !self.playback {
                    if self.past.len() >= 256 {
                        self.past.pop_front();
                    }
                    self.past.push_back(prev);
                }
                self.future.clear();
            }
            None => {}
        }
        // 連続再生を戻すときは開始前の図へ一度で戻す。
        self.playback = playing;
    }
}

#[cfg(test)]
#[test]
fn rebuild_past_time_axis_without_retaining_it() -> Result<()> {
    let info = crate::engine::Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?.info;
    let mut c = Control::new(Arc::new(info), Config::default(), History::default());
    let mut trail = Trail::default();
    c.limit_time(&["#2".into(), "#6".into()])?;
    let saved = Arc::downgrade(&c.info);
    let when = c.m().times[0];
    trail.confirm(&c, false);
    c.limit_time(&["#1".into(), "#2".into()])?;
    trail.confirm(&c, false);
    assert!(saved.upgrade().is_none());
    assert!(trail.restore(&mut c, false)?);
    assert_eq!(c.m().nt(), 5);
    assert_eq!(c.m().times[0], when);
    Ok(())
}
