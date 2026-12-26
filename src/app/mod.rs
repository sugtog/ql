//! 同じ表示条件を端末とウィンドウで操作する。
mod actions;
mod analysis;
mod batch;
mod buffer;
mod cadence;
mod chain;
mod contours;
mod control;
mod direct;
mod extra;
mod filters;
mod grid;
mod help;
mod layers;
mod menu;
mod navigate;
mod options;
mod panel;
mod progress;
mod resample;
mod save;
mod section;
pub(crate) mod shell;
pub(crate) mod shortcuts;
mod sources;
mod traffic;
mod vectors;
mod zoom;

use crate::{
    channel::{Client, Reply, Request},
    config::{self, Config},
    editor::{History, Key},
    overlay::{self, Style},
    render::{
        Layout, Renderer, Size,
        geometry::{Rect, inside},
    },
    tty::{self, Prompt},
    view::{Axis, Description, Frame, Playback, View},
    window::{self, Event, Pixels, Response},
};
use anyhow::{Context, Result, ensure};
use control::{Control, Effect, Menu, Operation, tr};
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

mod paint;
#[cfg(test)]
mod tests;
use crate::commands;
use crossbeam_channel::{Receiver, unbounded};
use paint::{Cache, Job, Painter, Screen};
use progress::Progress;
use std::io::Write;

mod start;
pub use start::run;
use std::sync::OnceLock;

static WAKE: OnceLock<(crossbeam_channel::Sender<()>, Receiver<()>)> = OnceLock::new();

/// 入力・読み取り・描画が完了した時点でメインループを起こす。
pub(crate) fn wake() {
    if let Some((tx, _)) = WAKE.get() {
        let _ = tx.try_send(());
    } else {
        window::wake();
    }
}

fn arrow(key: &Key) -> bool {
    matches!(key, Key::Left | Key::Right | Key::Up | Key::Down)
}

/// VILOKA_TRACE は診断用であり、全欠測面の Stats sentinel を利用者向けの
/// 数値範囲として出さない。通常の有限な範囲の表記は従来どおり保つ。
fn trace_range(layer: &crate::view::Layer) -> String {
    if layer.min.is_finite() && layer.max.is_finite() {
        format!("{:.6},{:.6}", layer.min, layer.max)
    } else {
        "missing".into()
    }
}

struct App {
    client: Client,
    login: bool,
    terminal: Option<tty::Terminal>,
    keys: Receiver<Key>,
    queued: VecDeque<(Key, usize)>,
    startup_key: Option<(usize, Instant)>,
    chain: Option<(usize, VecDeque<String>)>,
    shell_id: u64,
    shell_window: Option<bool>,
    shell_output: Option<String>,
    dir_id: u64,
    directory: Option<String>,
    recalling: Option<usize>,
    c: Control,
    screen: Screen,
    painter: Painter,
    cache: Cache,
    buffer: Option<buffer::Buffer>,
    deferred: Option<Effect>,
    retained: Option<(u64, Box<View>)>,
    incoming: Vec<(u64, View)>,
    cache_miss: Option<(u64, isize)>,
    waiting_for: Option<View>,
    probing: Option<(u64, [usize; 2])>,
    probe_miss: Option<[usize; 2]>,
    id: u64,
    paint_id: u64,
    busy: bool,
    closed: bool,
    playing: Option<Instant>,
    staged: Option<paint::Painting>,
    warm_z: Option<Instant>,
    stepping: bool,
    last_prompt: Option<Prompt>,
    visible_at: Option<Instant>,
    started: Instant,
    requested: Instant,
    sent_to_painter: Instant,
    painted: Instant,
    shown_at: Instant,
    ready: Option<Duration>,
    await_present: bool,
    hit: bool,
    trace: Option<std::fs::File>,
    disconnected: bool,
    scroll: f64,
    menu_scroll: f64,
    pointer_at: Option<[f64; 2]>,
    // 時刻スライダーを Esc で離したときに、ドラッグ開始時の候補へ戻す。
    time_slider_drag: Option<usize>,
    // 長押し中のキーと、次の1コマを要求する予定時刻。
    held: Option<(Key, Instant)>,
    last_step: Option<Instant>,
    rapid_steps: bool,
    cadence: cadence::Cadence,
    direction: isize,
    notice_until: Option<Instant>,
    preview: Option<Option<String>>,
    progress: Option<Progress>,
    queued_feedback: Option<usize>,
    writing: Option<save::Writing>,
    task: Option<extra::Task>,
    adding: Option<sources::Want>,
    verify: Option<String>,
    history: navigate::Trail,
}
impl Drop for App {
    fn drop(&mut self) {
        self.terminal.take();
        self.writing.take();
        if self.client.tx.send(Request::Exit).is_ok() && !self.disconnected && self.c.info.remote {
            // 端末を戻し、最後の履歴と統計を書き終えた側の終了を待つ。
            let deadline = Instant::now() + Duration::from_secs(2);
            while let Ok(reply) = self.client.rx.recv_deadline(deadline) {
                if matches!(reply, Reply::End(_)) {
                    break;
                }
            }
        }
    }
}
impl App {
    fn new(
        client: Client,
        login: bool,
        terminal: Option<tty::Terminal>,
        keys: Receiver<Key>,
        c: Control,
        start: Instant,
    ) -> Result<Self> {
        let painter = Painter::start();
        let trace = std::env::var_os("VILOKA_TRACE")
            .map(|s| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(s)
            })
            .transpose()?;
        Ok(Self {
            client,
            login,
            terminal,
            keys,
            queued: VecDeque::new(),
            startup_key: None,
            chain: None,
            shell_id: 0,
            shell_window: None,
            shell_output: None,
            dir_id: 0,
            directory: None,
            recalling: None,
            c,
            screen: Screen::new(),
            painter,
            cache: Cache::default(),
            buffer: None,
            deferred: None,
            retained: None,
            incoming: Vec::new(),
            cache_miss: None,
            waiting_for: None,
            probing: None,
            probe_miss: None,
            id: 0,
            paint_id: 0,
            busy: false,
            closed: false,
            playing: None,
            staged: None,
            warm_z: None,
            stepping: false,
            last_prompt: None,
            visible_at: None,
            started: start,
            requested: start,
            sent_to_painter: start,
            painted: start,
            shown_at: start,
            ready: None,
            await_present: false,
            hit: false,
            trace,
            disconnected: false,
            scroll: 0.,
            menu_scroll: 0.,
            pointer_at: None,
            time_slider_drag: None,
            held: None,
            last_step: None,
            rapid_steps: false,
            cadence: cadence::Cadence::default(),
            direction: 1,
            notice_until: None,
            preview: None,
            progress: None,
            queued_feedback: None,
            writing: None,
            task: None,
            adding: None,
            verify: None,
            history: Default::default(),
        })
    }
    fn headless(&mut self) -> Result<()> {
        let (_, wake_rx) = WAKE.get_or_init(|| crossbeam_channel::bounded(1));
        let scale = if std::env::var("VILOKA_HEADLESS_SCALE").as_deref() == Ok("2") {
            2u32
        } else {
            1
        };
        #[cfg(target_os = "macos")]
        let mut activity = None;
        let mut height = 700 * scale;
        let mut event = Event::Resize {
            width: 1100 * scale,
            height,
            fixed: 0,
            gained: 0,
            scale: scale as f64,
        };
        loop {
            let reply = self.event(event)?;
            if reply.close {
                break;
            }
            #[cfg(target_os = "macos")]
            window::activity::Activity::update(&mut activity, &reply);
            event = if height != 700 * scale + reply.extra_height {
                height = 700 * scale + reply.extra_height;
                Event::Resize {
                    width: 1100 * scale,
                    height,
                    fixed: 0,
                    gained: reply.extra_height,
                    scale: scale as f64,
                }
            } else if reply.pixels.is_some() {
                Event::Presented
            } else {
                let _ = wake_rx.recv_timeout(reply.next_tick.unwrap_or(Duration::from_millis(12)));
                Event::Tick
            };
        }
        Ok(())
    }

    fn prompt(&mut self) -> Result<()> {
        if (self.disconnected && self.login) || (!self.login && self.terminal.is_none()) {
            return Ok(());
        }
        let mut p = self.c.prompt(0);
        p.dark = self.screen.dark && !p.menu.is_empty();
        if self.busy
            && p.menu.is_empty()
            && let Some(prev) = self.screen.picture.as_ref()
        {
            p.status = self.c.status(&prev.frame.view, &prev.info);
        }
        p.accepted = self.c.accepted.take();
        p.shell_output = self.shell_output.take();
        if self.last_prompt.as_ref() == Some(&p) {
            return Ok(());
        }
        if self.login {
            if let Some(s) = &p.accepted {
                self.client
                    .tx
                    .send(Request::Remember(s.clone(), self.c.config.index_base))?
            }
            self.client.tx.send(Request::Prompt(p.clone()))?
        } else if let Some(term) = &mut self.terminal {
            term.draw(&p)?
        }
        p.accepted = None;
        p.shell_output = None;
        self.last_prompt = Some(p);
        Ok(())
    }

    fn paint_job(&self, frame: Arc<Frame>, ahead: bool) -> Job {
        // 通常速度の再生とキーリピートでは、次の提示までに1コアで展開できる。
        let paced = if self.playing.is_some() {
            self.c.playback.fps <= 60.
        } else {
            self.held.is_some()
                || (ahead
                    && self.visible_at.is_some_and(|last| {
                        self.requested.saturating_duration_since(last) >= Duration::from_millis(10)
                    }))
        };
        Job {
            id: self.paint_id,
            dark: self.screen.dark,
            info: self.c.info.clone(),
            frame,
            size: self.screen.plot_size(),
            paced,
        }
    }
    fn submit(&mut self, mut frame: Arc<Frame>) -> Result<()> {
        // 取得を始めてから変えた陸地色を、到着した格子にも適用する。
        if frame.view.land != self.c.view.land {
            Arc::make_mut(&mut frame).view.land = self.c.view.land;
        }
        if frame.view.ref_axis != self.c.view.ref_axis {
            Arc::make_mut(&mut frame).view.ref_axis = self.c.view.ref_axis;
        }
        self.paint_id += 1;
        self.sent_to_painter = Instant::now();
        self.painter
            .tx
            .send(self.paint_job(frame, false))
            .map_err(|_| anyhow::anyhow!("描画が停止しました"))?;
        Ok(())
    }
    fn redraw_display(&mut self, land_changed: bool) -> Result<()> {
        self.clear_preview();
        if let Some(pic) = self.staged.take() {
            self.submit(pic.frame)?;
        }
        let Some(pic) = &mut self.screen.picture else {
            return Ok(());
        };
        if land_changed {
            let land = self.c.resolve_land(pic.frame.view.land);
            if pic.frame.view.land == land {
                return Ok(());
            }
            Arc::make_mut(&mut pic.frame).view.land = land;
            self.c.shown = Some(pic.frame.clone());
        }
        // 表示中の図は次の要求とは変数、軸、寸法が異なることがある。
        self.painter
            .redraw
            .send(Job {
                id: self.paint_id,
                dark: self.screen.dark,
                paced: false,
                frame: pic.frame.clone(),
                info: pic.info.clone(),
                size: pic.size,
            })
            .map_err(|_| anyhow::anyhow!("描画が停止しました"))?;
        Ok(())
    }
    fn plane_request(&self, view: View, warm: bool) -> Request {
        let filtered_wind = view.filters.time.is_some()
            && view.wind.is_some()
            && view.filters.space == Default::default()
            && self.retained.is_some();
        // 領域を絞った公開データでは、手元の初回描画や等値線の追加にも
        // 表示条件を渡す。保存のための Fetch とは区別する。
        let regional = self.c.cloud() && crate::engine::regional_display(&view);
        if regional
            || (self.c.info.remote || (warm || filtered_wind) && self.c.cloud())
                && crate::stream::eligible(&view, &self.c.info.fields[view.var])
        {
            Request::Plot(self.id, view, self.screen.plot_size(), warm)
        } else if warm {
            Request::Warm(self.id, view)
        } else {
            Request::Fetch(self.id, view)
        }
    }
    fn request(&mut self, force: bool) -> Result<()> {
        self.load_frame(force, None)
    }
    fn load_frame(&mut self, force: bool, saved: Option<String>) -> Result<()> {
        if !self.c.chosen || self.screen.size.width == 0 && self.c.info.remote {
            return Ok(());
        }
        self.preview = None;
        // 手元の表示キャッシュだけで条件を戻す場合も、以後の先読みで
        // 読み込み側の保持内容が変わり得るので、古い証明は引き継がない。
        if self
            .retained
            .as_ref()
            .is_some_and(|(id, prev)| *id != self.id || !traffic::reuses_window(&self.c.view, prev))
        {
            self.retained = None;
        }
        self.stop_buffer(false)?;
        self.verify = saved;
        self.staged = None;
        self.warm_z = None;
        self.c.inspect = None;
        self.c.hover = None;
        if let Some(ij) = self.c.anchor
            && self.c.view.axes.into_iter().zip(ij).any(|(a, i)| {
                self.c.view.varies(a) && !commands::visible(&self.c.view, self.c.m(), a, i)
            })
        {
            self.c.anchor = None;
        }
        if self.queued_feedback.take().is_some() {
            self.c.notice.clear();
            self.progress = None;
        }
        // 確定済みの表示から取得済みのコマへ移るときは、空の中断通知を送らない。
        let cancel_previous = self.busy || self.probing.is_some();
        self.requested = Instant::now();
        self.sent_to_painter = self.requested;
        self.painted = self.requested;
        self.busy = true;
        self.paint_id += 1;
        self.await_present = false;
        self.hit = false;
        self.waiting_for = None;
        if !force
            && self.verify.is_none()
            && let Some(tile) = &mut self.c.probe
            && crate::engine::same_values(&tile.view, &self.c.view)
            && tile.view.transform == self.c.view.transform
        {
            tile.view.clone_from(&self.c.view);
        } else {
            self.c.probe = None;
        }
        self.probing = None;
        self.probe_miss = None;
        // 確定直後に元の色が一瞬戻らないよう、試し描きの画像をそのまま採用する。
        if let Some(pic) = self.screen.preview.take()
            && !force
            && self.verify.is_none()
            && pic.frame.view == self.c.view
            && pic.size == self.screen.plot_size()
            && pic.dark == self.screen.dark
            && Arc::ptr_eq(&pic.info, &self.c.info)
        {
            self.hit = true;
            self.show_picture(pic, Instant::now());
            return Ok(());
        }
        if force || self.verify.is_some() {
            self.cache = Cache::default();
        } else if self.in_transit(&self.c.view) {
            // 同じ面をもう一度送らせず、この世代の先読みの到着を待つ。
            self.waiting_for = Some(self.c.view.clone());
            if self.playing.is_some()
                || matches!(self.held, Some((Key::Left | Key::Right, _)))
                || matches!(self.queued.front(), Some((Key::Left | Key::Right, _)))
                || (self.rapid_steps || self.c.info.remote && !self.c.cloud())
                    && self.last_step.is_some()
                    && self
                        .c
                        .shown
                        .as_ref()
                        .is_some_and(|pic| pic.view.t != self.c.view.t)
            {
                self.prefetch(Axis::Time)?;
            }
            return Ok(());
        }
        let v = self.c.view.clone();
        let cached = self.cache.for_view(
            &v,
            &self.c.info,
            self.c.cloud(),
            (!self.disconnected).then_some(&self.client),
        );
        let cached = match cached {
            Ok(f) => f,
            Err(e) => {
                self.failed(format!("{e:#}"));
                return Ok(());
            }
        };
        if let Some(frame) = cached {
            self.hit = true;
            // 連続送りでは、直前に到着した面を使っても先行する転送は有効。
            if self.incoming.is_empty() && (cancel_previous || !self.c.cloud())
                || self.incoming.iter().any(|(_, queued)| {
                    let mut next = queued.clone();
                    next.t = v.t;
                    next.z = v.z;
                    !paint::same_classes(&next, &v)
                })
            {
                self.id += 1;
                self.incoming.clear();
                if !self.disconnected {
                    self.client.tx.send(Request::Cancel(self.id))?;
                }
            }
            self.submit(frame)?;
        } else if self.disconnected {
            self.failed("切断中です".into())
        } else {
            self.id += 1;
            self.incoming.clear();
            let continuous = self.c.info.remote
                && !self.c.cloud()
                && !force
                && self.verify.is_none()
                && !v.filters.active()
                && crate::stream::eligible(&v, self.c.m());
            self.client.tx.send(if self.verify.is_some() {
                Request::Reproduce(self.id, v, crate::preset::input_key(&self.c.original)?)
            } else if force {
                Request::Refresh(self.id, v)
            } else {
                self.plane_request(v, false)
            })?;
            if continuous {
                // 最初の往復と描画が終わる前に、近傍の時刻の転送を開始する。
                self.prefetch(Axis::Time)?;
            }
        }
        Ok(())
    }
    fn in_transit(&self, view: &View) -> bool {
        self.incoming
            .iter()
            .any(|(id, v)| *id == self.id && paint::same_classes(v, view))
    }
    fn received(&mut self, view: &View) -> bool {
        self.incoming
            .retain(|(id, v)| *id == self.id && !paint::same_classes(v, view));
        self.waiting_for
            .take_if(|v| paint::same_classes(v, view))
            .is_some()
    }
    fn cloud_steps(&self) -> usize {
        if self.playing.is_some() || self.held.is_some() {
            return 3;
        }
        if self.queued.is_empty() {
            return 1;
        }
        // 入力した方向だけを追い、折り返し地点の先を読まない。
        // 表示待ちの1枚も数え、3変数のときは3時刻で9本の取得枠を使う。
        let next = if self.direction > 0 {
            Key::Right
        } else {
            Key::Left
        };
        self.queued
            .iter()
            .take(3 - usize::from(self.waiting_for.is_some()))
            .take_while(|(k, _)| *k == next)
            .count()
    }
    // 期間の端では取得も描画も、実際に進める側の1コマを用意する。
    fn prefetch_direction(&self) -> isize {
        if self.c.cloud()
            && self.playing.is_none()
            && self.held.is_none()
            && self.queued.is_empty()
            && ((self.direction > 0 && self.c.view.t + 1 >= self.c.m().times.len())
                || (self.direction < 0 && self.c.view.t == 0))
        {
            -self.direction
        } else {
            self.direction
        }
    }
    fn prefetch(&mut self, a: Axis) -> Result<()> {
        self.prefetch_nearby(a, false)
    }
    fn prefetch_nearby(&mut self, a: Axis, extend_cached: bool) -> Result<()> {
        if self.disconnected || self.deferred.is_some() || self.c.view.varies(a) {
            return Ok(());
        }
        let web = self.c.cloud();
        let streamable = crate::stream::eligible(&self.c.view, self.c.m());
        let stream = self.c.info.remote && streamable;
        // 最初の図を描いている間も、手元のディスクにある隣の面は展開できる。
        let before_first = self.screen.picture.is_none();
        // クラウドでは停止時に両方向や複数時刻を読み込まない。
        // 平均・断面・フィルターは1枚でも多数の取得を伴いうる。
        let v = &self.c.view;
        if web
            && (before_first
                && (self.c.info.remote
                    || !streamable
                    || self.screen.size.width == 0
                    || self.cache_miss == Some((self.id, self.direction)))
                || a != Axis::Time
                || !v.map()
                || v.op != crate::view::Operation::Raw
                || v.filters.active()
                || v.picks
                    .iter()
                    .any(|p| matches!(p, Some(crate::view::Pick::Mean(..)))))
        {
            return Ok(());
        }
        let advancing = self.playing.is_some()
            || self.held.is_some()
            || matches!(self.queued.front(), Some((Key::Left | Key::Right, _)));
        // 派生量や再標本化は1コマでも複数面を読む。単発の移動後は先読みしない。
        if web && !advancing && (v.analysis.derived() || v.resample.is_some()) {
            return Ok(());
        }
        let moving = advancing
            || self
                .last_step
                .is_some_and(|s| s.elapsed() < Duration::from_millis(250));
        let depth = if web {
            self.cloud_steps()
        } else if stream && a == Axis::Time && !v.filters.active() {
            // 1面ずつ往復すると RTT の分だけ停止する。
            let cells = self.c.m().nx().saturating_mul(self.c.m().ny());
            // 最初の矢印を受けてから2コマ目を要求すると SSH の往復が入る。
            (4_194_304 / cells.max(1)).clamp(1, if moving { 12 } else { 3 })
        } else {
            1
        };
        // 通信の先読みを増やさず、SSH 往復に備えて取得済みの時刻だけ余分に送る。
        let local_steps = if web
            && stream
            && self.buffer.is_none()
            && depth > 0
            && self.cache_miss != Some((self.id, self.direction))
        {
            if moving {
                16
            } else if extend_cached {
                8
            } else {
                4
            }
        } else {
            0
        };
        if extend_cached && (moving || local_steps <= 4) {
            return Ok(());
        }
        let forward = self.prefetch_direction();
        for d in [forward, -forward] {
            if web && d != forward {
                break;
            }
            let mut v = self.c.view.clone();
            let count = if d == forward {
                depth.max(local_steps)
            } else {
                1
            };
            for step in 1..=count {
                let before = v.clone();
                if self.playing.is_some() && a == Axis::Time && d > 0 && v.t == self.c.playback.end
                {
                    commands::at(&mut v, self.c.m(), a, self.c.playback.start)?;
                } else if commands::step(&mut v, self.c.m(), a, d).is_err() {
                    break;
                }
                if v == self.c.view || v == before {
                    break;
                }
                if (extend_cached && step <= 4) || self.in_transit(&v) {
                    continue;
                }
                if let Some(frame) = self.cache.get(&v) {
                    if a == Axis::Time && d == forward && step == 1 {
                        self.warm(frame);
                    }
                    continue;
                }
                if self.c.info.remote || web {
                    self.incoming.push((self.id, v.clone()));
                }
                self.client
                    .tx
                    .send(if web && (before_first || extend_cached || step > depth) {
                        Request::Cached(self.id, v.clone(), self.screen.plot_size())
                    } else {
                        self.plane_request(v.clone(), true)
                    })?;
            }
        }
        Ok(())
    }
    fn warm(&self, frame: Arc<Frame>) {
        self.painter.warm(self.paint_job(frame, true));
    }
    fn pause(&mut self) {
        self.history.playback = false;
        self.playing = None;
        if self.stepping && self.busy {
            self.id += 1;
            self.paint_id += 1;
            let _ = self.client.tx.send(Request::Cancel(self.id));
            if let Some(pic) = &self.screen.picture {
                self.c.view = pic.frame.view.clone()
            }
            self.busy = false;
            self.staged = None;
        }
        self.stepping = false;
    }
    fn failed(&mut self, err: String) {
        self.chain = None;
        self.adding = None;
        self.task = None;
        self.held = None;
        self.verify = None;
        self.stepping = false;
        self.staged = None;
        if let Some(mut job) = self.writing.take() {
            self.c.panels = std::mem::take(&mut job.dialogs);
            self.c.notice.clear()
        }
        self.progress = None;
        self.queued_feedback = None;
        self.playing = None;
        self.busy = false;
        self.await_present = false;
        if let Some(pic) = &self.screen.picture {
            self.c.info = pic.info.clone();
            self.c.view = pic.frame.view.clone();
            if let Some(saved) = &self.history.current {
                saved.restore_view(&mut self.c);
            }
        }
        self.history.cancel();
        self.c.fail(err);
    }

    fn handle(&mut self, result: Result<Effect>) -> Result<()> {
        let effect = match result {
            Ok(effect) => effect,
            Err(err) => {
                self.chain = None;
                self.c.fail(format!("{err:#}"));
                return Ok(());
            }
        };
        // 別の操作に切り替えた後で、以前の図に対する保存や ! を実行しない。
        if !matches!(effect, Effect::Idle | Effect::LandDefault) {
            self.chain = None;
        }
        self.apply_effect(effect)
    }
    fn apply_effect(&mut self, effect: Effect) -> Result<()> {
        let effect = match effect {
            Effect::Chain(first, side, rest) => {
                self.chain = Some((side, rest));
                *first
            }
            other => other,
        };
        let Some(effect) = self.confirm_transfer(effect) else {
            self.chain = None;
            return Ok(());
        };
        match effect {
            Effect::ConfirmRead(_) | Effect::Chain(..) => unreachable!(),
            Effect::Shell(command) => {
                if self.shell_window.is_some() {
                    self.c.fail(tr(
                        self.c.english(),
                        "シェルコマンドを実行中です",
                        "A shell command is already running",
                    ));
                } else {
                    self.shell_id += 1;
                    let window = self.c.active == 1;
                    if window {
                        self.screen.console = Some(overlay::Console::new(&command));
                    }
                    self.client
                        .tx
                        .send(Request::Shell(self.shell_id, command, window))?;
                    self.shell_window = Some(window);
                }
            }
            Effect::Quit => self.closed = true,
            Effect::Idle => {}
            Effect::LandDefault => {
                self.history.resolve_land(&self.c);
                self.redraw_display(true)?;
            }
            Effect::CacheLimit(mib) => self.client.tx.send(Request::CacheLimit(mib))?,
            Effect::Navigate(forward) => match self.history.restore(&mut self.c, forward) {
                Err(err) => {
                    self.chain = None;
                    self.c.fail(format!("{err:#}"))
                }
                Ok(true) => self.apply_effect(Effect::Draw)?,
                Ok(false) => {
                    self.chain = None;
                    self.c.notice = if forward {
                        tr(
                            self.c.english(),
                            "これが最新の図です",
                            "Already at the newest view",
                        )
                    } else {
                        tr(
                            self.c.english(),
                            "これが最初の図です",
                            "Already at the first view",
                        )
                    }
                }
            },
            Effect::Write(spec) => {
                if let Err(e) = self.write(spec) {
                    self.chain = None;
                    self.c.fail(format!("{e:#}"))
                }
            }
            Effect::Draw | Effect::Refresh => {
                self.playing = None;
                self.request(matches!(effect, Effect::Refresh))?
            }
            Effect::Buffer(count) => {
                if let Err(e) = self.begin_buffer(count) {
                    self.chain = None;
                    self.c.fail(format!("{e:#}"));
                }
            }
            Effect::Prepare => self.start_task(
                extra::Task::Stats,
                Request::Precompute(self.id + 1, self.c.view.clone()),
            )?,
            Effect::Lookup(name) => {
                self.start_task(extra::Task::List, Request::Choices(self.id + 1, name))?
            }
            Effect::Extend(want) => self.extend_source(want)?,
            Effect::Switch(args) => {
                self.start_task(extra::Task::Open, Request::Open(self.id + 1, args))?
            }
            Effect::Restore(name) => {
                self.load_frame(false, Some(name))?;
            }
            Effect::Play => {
                if self.playing.take().is_none() {
                    let p = &self.c.playback;
                    if p.start >= p.end {
                        self.chain = None;
                        self.c.fail(tr(
                            self.c.english(),
                            "再生できる時刻がありません",
                            "No time range to play",
                        ));
                    } else {
                        self.playing = Some(Instant::now());
                        if !(p.start..=p.end).contains(&self.c.view.t) {
                            let mut v = self.c.view.clone();
                            commands::at(&mut v, self.c.m(), Axis::Time, p.start)?;
                            self.c.view = v;
                            self.request(false)?;
                        }
                    }
                }
            }
            Effect::Cancel => {
                self.chain = None;
                if self.task == Some(extra::Task::Open) {
                    self.client.tx.send(Request::Cancel(self.id + 1))?;
                } else if self.busy {
                    self.id += 1;
                    self.paint_id += 1;
                    self.client.tx.send(Request::Cancel(self.id))?;
                    self.failed("中止しました".into());
                } else {
                    self.closed = true
                }
            }
        }
        Ok(())
    }
    fn inspect(&mut self, key: &Key) -> bool {
        let Some(mut ij) = self.c.inspect else {
            return false;
        };
        let Some(pic) = &self.screen.picture else {
            return false;
        };
        let delta = match key {
            Key::Left => [-1, 0],
            Key::Right => [1, 0],
            Key::Up => [0, 1],
            Key::Down => [0, -1],
            _ => {
                self.c.inspect = None;
                self.c.notice.clear();
                self.screen.dirty = true;
                return matches!(key, Key::Esc);
            }
        };
        for (i, d) in delta.iter().enumerate() {
            let dim = &pic.frame.dims[i];
            let dir = if dim.axis == Axis::Time && self.c.view.reverse_time {
                -d
            } else {
                *d
            };
            let len = dim.values.len();
            let next = if dim.cyclic {
                (ij[i] as isize + dir).rem_euclid(len as isize) as usize
            } else {
                ij[i].saturating_add_signed(dir).min(len - 1)
            };
            if dir != 0 && commands::visible(&self.c.view, self.c.m(), dim.axis, next) {
                ij[i] = next;
            }
        }
        self.c.inspect = Some(ij);
        self.screen.dirty = true;
        true
    }

    fn read_keys(&mut self) -> Result<()> {
        // 遅い回線で押し続けた矢印が残っていても、明示的な中止や終了は待たせない。
        // 入力欄やメニュー中の文字はそのまま順番に渡す。
        if self.busy
            && self.c.panels.is_empty()
            && self.c.inspect.is_none()
            && self.c.editors.iter().all(|e| e.line().is_empty())
            && let Some(n) = self.queued.iter().position(|(k, _)| !arrow(k))
            && matches!(
                self.queued[n].0,
                Key::Char('q') | Key::Ctrl('c' | 'd') | Key::Esc
            )
        {
            self.queued.drain(..n);
        }
        while self.recalling.is_none() && !self.closed {
            // 単独の c と cmap / clim / center などの1文字目を区別する。
            // 続きがあれば元の入力欄に c を戻す。単独なら入力欄を開かずに復元する。
            if let Some((side, due)) = self.startup_key {
                let enter = self.queued.front() == Some(&(Key::Enter, side));
                if self.queued.is_empty() && Instant::now() < due {
                    break;
                }
                self.startup_key = None;
                if self.queued.is_empty() || enter {
                    if enter {
                        self.queued.pop_front();
                    }
                    self.c.active = side;
                    self.c.notice.clear();
                    let result = self.history.initial(&mut self.c);
                    self.handle(result)?;
                    continue;
                }
                self.queued.push_front((Key::Paste("c".into()), side));
            }
            if (self.writing.is_some()
                || self.task.is_some()
                || self.verify.is_some()
                || self.history.navigating() && self.busy)
                && self.c.panels.is_empty()
                && self.c.editors.iter().all(|e| e.line().is_empty())
                && let Some((n, op)) = shortcuts::appearance(&self.queued)
            {
                self.queued.drain(..n);
                let result = self.c.perform(op);
                self.handle(result)?;
                continue;
            }
            let Some((k, side)) = self.queued.pop_front() else {
                break;
            };
            if side == 1
                && let Some(console) = &mut self.screen.console
            {
                match k {
                    Key::Up => {
                        console.scroll(-1);
                        continue;
                    }
                    Key::Down => {
                        console.scroll(1);
                        continue;
                    }
                    Key::Home => {
                        console.scroll(isize::MIN);
                        continue;
                    }
                    Key::End => {
                        console.scroll(isize::MAX);
                        continue;
                    }
                    Key::Esc if self.shell_window.is_none() => {
                        self.screen.console = None;
                        continue;
                    }
                    _ => {}
                }
            }
            self.screen.console = None;
            if matches!(k, Key::Ctrl('c') | Key::Esc) {
                self.chain = None;
                if self.shell_window.take().is_some() {
                    self.client.tx.send(Request::StopShell(self.shell_id))?;
                    continue;
                }
            }
            if self.buffer.is_some() {
                self.chain = None;
                let stop = matches!(k, Key::Esc | Key::Ctrl('c'));
                self.stop_buffer(stop)?;
                if stop {
                    continue;
                }
            }
            if self.disconnected {
                self.closed = matches!(k, Key::Char('q') | Key::Ctrl('d' | 'c'));
                continue;
            }
            // 復元が確定する前に次の back や範囲変更が同じ履歴を消費しないようにする。
            if self.history.navigating()
                && self.busy
                && !matches!(k, Key::Ctrl('c' | 'd') | Key::Esc | Key::Char('q'))
            {
                self.queued.push_front((k, side));
                break;
            }
            if self.playing.is_some() {
                self.pause();
                if matches!(k, Key::Char(' ') | Key::Ctrl('c')) {
                    continue;
                }
            }
            if self.writing.is_some() || self.task.is_some() || self.verify.is_some() {
                // 受付を保留する入力を途中で分断し、引数中の q を終了キーと誤認しない。
                if !matches!(k, Key::Esc | Key::Ctrl('c' | 'd') | Key::Char('q')) {
                    self.queued.push_front((k, side));
                    break;
                }
                if matches!(k, Key::Ctrl('c') | Key::Esc) {
                    self.handle(Ok(Effect::Cancel))?
                } else if matches!(k, Key::Char('q') | Key::Ctrl('d')) {
                    self.closed = true
                }
                continue;
            }
            let plain = self.c.panels.is_empty() && self.c.editors[side].line().is_empty();
            // 座標コマンドは後続の指定で更新する。一方、矢印は1回ごとに表示完了を待つ。
            if plain && self.c.inspect.is_none() && (arrow(&k) || matches!(k, Key::Ctrl('b' | 'f')))
            {
                if self.busy || self.await_present {
                    // 1コマ目を受信中に同じ方向の2入力目が届いた。到着を待ってから
                    // 次の HTTP 往復を始めると、連続送りの初めに毎回停止してしまう。
                    self.queued.push_front((k, side));
                    if self.waiting_for.is_some()
                        && self.c.cloud()
                        && self.incoming.len() <= self.cloud_steps()
                    {
                        self.rapid_steps = true;
                        self.prefetch(Axis::Time)?;
                    }
                    break;
                }
                if arrow(&k) {
                    self.rapid_steps = matches!(k, Key::Left | Key::Right)
                        && self
                            .last_step
                            .is_some_and(|s| s.elapsed() < Duration::from_millis(250));
                    let now = Instant::now();
                    let direction = if matches!(k, Key::Left | Key::Down) {
                        -1
                    } else {
                        1
                    };
                    if side == 0
                        && self.login
                        && self.queued.is_empty()
                        && self.direction == direction
                        && self.rapid_steps
                    {
                        self.cadence.step(now, self.last_step);
                    } else {
                        self.cadence = cadence::Cadence::default();
                    }
                    self.direction = direction;
                    self.last_step = Some(now);
                }
            }
            if self.busy && (k == Key::Ctrl('c') || plain && self.c.cloud() && k == Key::Esc) {
                self.handle(Ok(Effect::Cancel))?;
                continue;
            }
            if plain && self.c.picking.is_some() {
                self.c.picking = None;
                self.c.notice.clear();
                if k == Key::Esc {
                    continue;
                }
                if k == Key::Enter {
                    self.c.open(Menu::SeriesForm);
                    continue;
                }
            }
            if plain
                && self.c.inspect.is_some()
                && k == Key::Enter
                && !self.c.view.series
                && self.c.m().nt() > 1
            {
                let result = self.c.series_here();
                self.handle(result)?;
                continue;
            }
            if self.login
                && self.c.panels.is_empty()
                && self.c.editors[side].needs_older(&k, &self.c.history)
            {
                let base = self.c.config.index_base;
                self.recalling = Some(base);
                self.queued.push_front((k, side));
                self.client
                    .tx
                    .send(Request::Recall(self.c.history.len(), base))?;
                break;
            }
            if plain && self.c.inspect.is_some() && self.inspect(&k) {
                continue;
            }
            if side == 0 || !plain || !arrow(&k) {
                self.held = None;
            }
            if plain && k == Key::Char('c') && self.history.current.is_some() {
                self.startup_key = Some((side, Instant::now() + Duration::from_millis(450)));
                continue;
            }
            let result = self.c.key(k, side);
            if !matches!(result, Ok(Effect::Draw)) {
                self.held = None;
            }
            self.handle(result)?;
            if self.c.accepted.is_some() {
                self.prompt()?
            }
        }
        Ok(())
    }
    fn receive(&mut self) -> Result<()> {
        while let Some(r) = self
            .writing
            .as_ref()
            .and_then(|w| w.events.try_recv().ok())
            .or_else(|| self.client.rx.try_recv().ok())
        {
            let r = match r {
                Reply::Source(id, source) if id == self.id => {
                    match self.cache.converted(source, &self.c.info) {
                        Ok(f) => Reply::Frame(id, f, false),
                        Err(e) => Reply::Error(id, format!("{e:#}")),
                    }
                }
                other => other,
            };
            match r {
                Reply::Probe(id, tile) if id == self.id => {
                    let point = self.probing.take().map(|(_, pos)| pos);
                    if let Some(t) = tile
                        && t.view == self.c.view
                    {
                        self.c.probe = Some(t);
                        self.probe_miss = None;
                    } else {
                        // 静止したまま通信エラーを繰り返さず、次の移動で再試行する。
                        self.probe_miss = point;
                        self.c.notice = tr(
                            self.c.english(),
                            "元の値を取得できません",
                            "Original values unavailable",
                        );
                    }
                    self.screen.dirty = true;
                }
                Reply::Key(k) if self.login => self.queued.push_back((k, 0)),
                Reply::Directory(id, list) if id == self.dir_id => {
                    if let Some(p) = self.c.panels.last_mut()
                        && p.id == Menu::AddFile
                        && p.directory() == self.directory
                    {
                        match list {
                            Ok(list) => p.set_directory(list),
                            Err(e) => p.fail(e),
                        }
                        self.screen.dirty = true;
                    }
                }
                Reply::Shell(id, output) if id == self.shell_id => {
                    if let Some(window) = self.shell_window.take() {
                        if window {
                            if let Some(console) = &mut self.screen.console {
                                console.finish(output);
                            }
                        } else {
                            self.shell_output =
                                Some(output.unwrap_or_else(|err| err)).filter(|s| !s.is_empty());
                        }
                    }
                }
                Reply::Choices(id, name, vars) if id == self.id => {
                    self.task = None;
                    self.busy = false;
                    self.c.notice.clear();
                    self.c.candidates(name, vars);
                }
                Reply::Prepared(id) if id == self.id => {
                    self.busy = false;
                    self.task = None;
                    self.progress = None;
                    self.c.notice = tr(
                        self.c.english(),
                        "全層の統計を準備しました",
                        "Level statistics ready",
                    );
                }
                Reply::Opened(id, info)
                    if id == self.id || self.task == Some(extra::Task::Open) =>
                {
                    if let Some(want) = self.adding.take() {
                        self.extended(info, want)?;
                    } else {
                        self.switch_source(info, None)?;
                    }
                }

                Reply::History(s) => {
                    if let Some(base) = self.recalling.take() {
                        if let Some(line) = s {
                            self.c.history.prepend(line, base)
                        } else {
                            self.c.history.finish_remote()
                        }
                    }
                }
                Reply::Need(id, t) if id == self.id => {
                    if let Err(e) = self.movie_frame(t) {
                        self.failed(format!("{e:#}"))
                    }
                }
                Reply::Exists(id, other) if id == self.id => {
                    self.chain = None;
                    if let Some(mut job) = self.writing.take() {
                        self.busy = false;
                        self.c.notice.clear();
                        self.c.conflict = Some((job.spec.clone(), other));
                        self.c.panels = std::mem::take(&mut job.dialogs);
                        self.c.open(Menu::Conflict);
                    }
                }
                Reply::Frame(id, f, false) if id == self.id && self.writing.is_some() => {
                    if let Some(task) = &self.writing {
                        self.cache.add(f.clone(), self.c.cloud());
                        let _ = task.feed.send(f);
                    }
                }
                Reply::Frame(id, mut f, pre) if id == self.id => {
                    // 配色の決定前に先読みを始めた面も、同じ階級のまま新しい色で描ける。
                    if pre && f.view.palette != self.c.view.palette {
                        Arc::make_mut(&mut f)
                            .view
                            .palette
                            .clone_from(&self.c.view.palette);
                    }
                    self.cache.add(f.clone(), self.c.cloud());
                    if !pre || self.received(&f.view) {
                        if pre && f.view != self.c.view {
                            // 待っていた先読みと同じ階級・座標。現在のグリッドや矢印の装飾を使う。
                            Arc::make_mut(&mut f).view.clone_from(&self.c.view);
                        }
                        if self.busy && self.progress.is_some() {
                            self.show_progress(Progress::Drawing);
                        }
                        self.submit(f)?;
                        if !pre && self.c.cloud() {
                            self.prefetch(Axis::Time)?;
                        }
                    } else if f.view.z == self.c.view.z
                        && f.view.t
                            == self
                                .c
                                .view
                                .t
                                .saturating_add_signed(self.prefetch_direction())
                    {
                        self.warm(f);
                    } else if pre
                        && self.c.info.remote
                        && self.c.cloud()
                        && f.view.z == self.c.view.z
                        && self
                            .c
                            .view
                            .t
                            .checked_add_signed(4 * self.prefetch_direction())
                            == Some(f.view.t)
                    {
                        // ディスクから4コマ目まで届いたときだけ、停止中も残り4コマを準備する。
                        self.prefetch_nearby(Axis::Time, true)?;
                    }
                    if pre && self.buffer.is_some() {
                        self.fill_buffer()?;
                    }
                }
                Reply::Retained(id, v) if id == self.id && self.writing.is_none() => {
                    self.retained = Some((id, v));
                }
                Reply::NotCached(id, v) if id == self.id => {
                    self.cache_miss = Some((id, self.direction));
                    if self.received(&v) {
                        self.request(false)?;
                    } else if self.buffer.is_some() {
                        self.fill_buffer()?;
                    } else if !self.c.info.remote && self.visible_at.is_some() {
                        // 初回表示直後に、ディスクに無いと分かった分だけ通常の先読みへ。
                        self.prefetch(Axis::Time)?;
                    }
                }
                Reply::WarmFailed(id, v) if id == self.id => {
                    if self.received(&v) {
                        self.request(false)?;
                    } else if self.buffer.is_some() {
                        self.stop_buffer(true)?;
                        self.c.notice = tr(
                            self.c.english(),
                            "先読みを中断しました。取得済みの時刻は表示できます",
                            "Buffering interrupted. Prepared steps are still available.",
                        );
                    }
                }
                Reply::Progress(id, done, count) if id == self.id => {
                    self.show_progress(Progress::Reading(done, count))
                }
                Reply::Transferring(id) if id == self.id && self.busy => {
                    self.show_progress(Progress::Transferring)
                }
                Reply::Error(id, msg) if id == self.id => self.failed(msg),
                Reply::Saved(id, msg) if id == self.id => self.saved(msg),
                Reply::CacheStatus(policy) => self.c.apply_cache(policy),
                Reply::CacheChanged(policy) => {
                    self.c.apply_cache(policy);
                    self.c.notice = self.c.cache_message();
                }
                Reply::Notice(msg) => self.c.notice = control::diagnostic(self.c.english(), &msg),
                Reply::End(msg) => {
                    if self.screen.picture.is_none() {
                        anyhow::bail!("{msg}")
                    }
                    // 表示済みの図を保つ。後から届く先読みや描画の結果は破棄する。
                    self.disconnected = true;
                    self.startup_key = None;
                    self.id += 1;
                    self.paint_id += 1;
                    self.recalling = None;
                    self.warm_z = None;
                    self.clear_preview();
                    self.failed(String::new());
                    self.c.panels.clear();
                    self.c.editors = Default::default();
                    self.c.inspect = None;
                    self.screen.preedit.clear();
                    self.screen.selection = None;
                    self.c.notice =
                        control::diagnostic(self.c.english(), &format!("切断中です  {msg}"));
                }
                _ => {}
            }
        }
        Ok(())
    }
    fn loading_notice(&mut self) {
        if self.busy
            && self.c.notice.is_empty()
            && let Some(progress) = self.progress
        {
            self.show_progress(progress);
        }
        if self.busy
            && self.c.cloud()
            && self.task.is_none()
            && self.writing.is_none()
            && self.staged.is_none()
            && self.c.chosen
            && self.requested.elapsed() >= Duration::from_millis(40)
            && (self.c.notice.is_empty() || self.queued_feedback.is_some())
            && self.queued_feedback != Some(self.queued.len())
        {
            let progress = self
                .progress
                .unwrap_or_else(|| Progress::Reading(0, self.c.view.plane_count(self.c.m())));
            self.show_progress(progress);
        }
    }

    fn poll(&mut self) -> Result<()> {
        self.queued.extend(self.keys.try_iter().map(|k| (k, 0)));
        self.receive()?;
        if self.queued.is_empty()
            && !self.busy
            && !self.await_present
            && let Some((k, due)) = &mut self.held
            && Instant::now() >= *due
        {
            // 提出完了から毎回 1/60 秒待つと描画時間の分だけ遅くなる。
            // 遅れが大きいときは次の間隔だけを詰め、コマは飛ばさない。
            let period = Duration::from_secs_f64(1. / 60.);
            *due = (*due + period).max(Instant::now() + period / 2);
            self.queued.push_back((k.clone(), 1));
        }
        self.read_keys()?;
        self.run_chain()?;
        while let Ok((id, result)) = self.painter.rx.try_recv() {
            let Some(id) = id else {
                // 表示だけを更新する。取得中の要求や進捗、履歴は確定させない。
                if let Ok(pic) = result
                    && pic.dark == self.screen.dark
                    && self.screen.picture.as_ref().is_some_and(|prev| {
                        Arc::ptr_eq(&prev.frame, &pic.frame) && prev.size == pic.size
                    })
                {
                    self.screen.picture = Some(pic);
                    self.screen.dirty = true;
                }
                continue;
            };
            if id != self.paint_id {
                continue;
            }
            match result {
                Ok(pic) => {
                    if pic.dark != self.screen.dark
                        || pic.frame.view.land != self.c.view.land
                        || (self.screen.picture.is_none() || self.verify.is_some())
                            && pic.size != self.screen.plot_size()
                    {
                        self.submit(pic.frame)?;
                        continue;
                    }
                    if let Some(name) = self.verify.take()
                        && let Err(e) = extra::verify(&name, &pic.info, &pic.frame)
                    {
                        self.failed(e.to_string());
                        continue;
                    }
                    if self.preview.is_some() {
                        self.screen.preview = Some(pic);
                        self.screen.dirty = true;
                        continue;
                    }
                    if self.writing.is_some()
                        || self.disconnected
                        || !self.busy
                            && self
                                .screen
                                .picture
                                .as_ref()
                                .is_some_and(|p| Arc::ptr_eq(&p.frame, &pic.frame))
                    {
                        self.screen.picture = Some(pic);
                        self.screen.dirty = true;
                        continue;
                    }
                    self.painted = Instant::now();
                    self.staged = Some(pic);
                    self.prefetch(Axis::Time)?
                }
                Err(e) => self.failed(format!("{e:#}")),
            }
        }
        let now = Instant::now();
        self.loading_notice();
        if self.due().is_none_or(|due| now >= due)
            && let Some(pic) = self.staged.take()
        {
            self.show_picture(pic, now);
        }
        if !self.busy && !self.await_present && self.playing.is_some() {
            // 前のコマを表示している間に次のコマを描き、表示時刻まで保持する。
            let p = &self.c.playback;
            self.direction = 1;
            let mut v = self.c.view.clone();
            let next = if v.t >= p.end || v.t < p.start {
                p.start
            } else {
                v.t + 1
            };
            commands::at(&mut v, self.c.m(), Axis::Time, next)?;
            self.c.view = v;
            self.stepping = true;
            self.request(false)?;
        }
        if !self.busy && self.playing.is_none() && self.warm_z.is_some_and(|time| now >= time) {
            self.warm_z = None;
            if self.c.view.map() && self.c.view.op == crate::view::Operation::Raw {
                self.prefetch(Axis::Z)?;
            }
        }
        Ok(())
    }
    fn show_picture(&mut self, pic: paint::Painting, now: Instant) {
        self.shown_at = now;
        self.history.confirm(&self.c, self.playing.is_some());
        self.cache.shown(&pic.frame);
        self.c.shown = Some(pic.frame.clone());
        self.screen.picture = Some(pic);
        self.screen.dirty = true;
        self.busy = false;
        self.await_present = true;
        self.queued_feedback = None;
        if self.progress.take().is_some() {
            self.c.notice.clear();
        }
        self.frame_notice();
        self.warm_z = Some(now + Duration::from_millis(400));
    }
    fn frame_notice(&mut self) {
        let Some(pic) = &self.screen.picture else {
            return;
        };
        let v = &pic.frame.view;
        let field = pic.frame.layer(v.var);
        if field
            .counts
            .as_ref()
            .is_some_and(|years| years.iter().all(|&n| n < 2))
        {
            self.c.notice = tr(
                self.c.english(),
                "有効な年が2年に満たないため欠測です",
                "Fewer than two valid years for this time",
            );
        }
        if v.levels.is_some()
            && let Ok(sc) = crate::render::scale(&pic.frame, &pic.info.fields, v.var)
            && sc.extend.contains(&true)
        {
            let [below, above] = crate::render::outside_counts(&pic.frame, &sc, v.var);
            if below + above > 0 {
                self.c.notice = if self.c.english() {
                    format!("Below range  {below}    Above range  {above}")
                } else {
                    format!("下限未満  {below}    上限超過  {above}")
                }
            }
        }
    }
    fn clear_preview(&mut self) {
        if self.preview.take().is_some() {
            // Esc 後に届く描画結果も棄却し、確定していた画素へ直ちに戻す。
            self.paint_id += 1;
            self.screen.preview = None;
            self.screen.dirty = true;
        }
    }
    fn palette(&mut self) -> Result<()> {
        let color = self
            .c
            .panels
            .last()
            .filter(|p| p.id == Menu::Colors)
            .and_then(|p| match p.selected() {
                Some(Operation::Palette(s)) if s != self.c.view.palette => Some(s),
                _ => None,
            });
        if self.preview == color || self.busy {
            return Ok(());
        }
        let Some(palette) = color else {
            self.clear_preview();
            return Ok(());
        };
        let Some(pic) = &self.screen.picture else {
            return Ok(());
        };
        if pic.dark != self.screen.dark || pic.frame.view != self.c.view {
            return Ok(());
        }
        // メモリ上限でキャッシュから外れた面も、表示中の配列・階級から配色できる。
        let mut frame = (*pic.frame).clone();
        frame.view.palette.clone_from(&palette);
        self.submit(Arc::new(frame))?;
        self.preview = Some(palette);
        Ok(())
    }
    fn due(&self) -> Option<Instant> {
        if self.stepping {
            self.playing
        } else {
            self.cadence.due
        }
    }
    fn presented(&mut self) -> Result<()> {
        if !self.await_present {
            return Ok(());
        }
        self.await_present = false;
        self.stepping = false;
        let now = Instant::now();
        let first = self.visible_at.is_none();
        let dt = self
            .visible_at
            .replace(now)
            .map_or(Duration::ZERO, |t| now - t);
        if let Some(start) = self.playing {
            let period = Duration::from_secs_f64(1. / self.c.playback.fps);
            self.playing = Some((start + period).max(now.checked_sub(period / 2).unwrap_or(now)));
        }
        if let (Some(file), Some(pic)) = (&mut self.trace, &self.screen.picture) {
            let v = &pic.frame.view;
            let m = &pic.info.fields[v.var];
            let layer = pic.frame.layer(v.var);
            writeln!(
                file,
                "{:.3}  {}  t={} {} z={} {} {}  lon={:.3},{:.3} lat={:.3},{:.3}  {:?} {:?} {:?}  range={}  cached={}  draw_ms={:.3} lag_ms={:.3} interval_ms={:.3} width={} height={} scale={} ready_ms={:.3} rx_bytes={} queued={} pending={} shape={},{},{},{} fields={} provisional={} fetch_ms={:.3} painter_ms={:.3} staged_ms={:.3} present_ms={:.3}",
                (now - self.started).as_secs_f64(),
                m.name,
                v.t,
                m.times
                    .get(v.t)
                    .map(ToString::to_string)
                    .unwrap_or_default(),
                v.z,
                m.levels.get(v.z).map(|x| x.to_string()).unwrap_or_default(),
                m.z_unit,
                v.region[0],
                v.region[1],
                v.region[2],
                v.region[3],
                v.mode,
                v.projection,
                v.op,
                trace_range(layer),
                self.hit,
                pic.duration.as_secs_f64() * 1000.,
                (now - self.requested).as_secs_f64() * 1000.,
                dt.as_secs_f64() * 1000.,
                self.screen.size.width,
                self.screen.size.height,
                self.screen.size.scale,
                self.ready.unwrap_or_default().as_secs_f64() * 1000.,
                crate::channel::bytes_received(),
                self.queued.len(),
                self.incoming.len(),
                m.nt(),
                m.nz(),
                m.ny(),
                m.nx(),
                v.layers()
                    .iter()
                    .map(|&i| pic.info.fields[i].name.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
                m.provisional_after
                    .is_some_and(|end| m.times.get(v.t).is_some_and(|&t| t > end)),
                (self.sent_to_painter - self.requested).as_secs_f64() * 1000.,
                (self.painted - self.sent_to_painter).as_secs_f64() * 1000.,
                (self.shown_at - self.painted).as_secs_f64() * 1000.,
                (now - self.shown_at).as_secs_f64() * 1000.,
            )?;
        }
        // クラウドから隣の本体を取得するのは最初の図を画面に出してから。
        if first && self.c.cloud() {
            self.prefetch(Axis::Time)?;
        }
        Ok(())
    }
    fn event(&mut self, event: Event) -> Result<Response> {
        if matches!(
            event,
            Event::Click(_)
                | Event::Context(_)
                | Event::Series(_)
                | Event::Drag(..)
                | Event::Scroll(..)
        ) {
            self.startup_key = None;
        }
        #[cfg(target_os = "macos")]
        if let Event::Prepare { size, scale, dark } = event {
            if self.busy
                && self.c.chosen
                && !self.c.info.remote
                && self.task.is_none()
                && !self.client.rx.is_empty()
            {
                // 受信済みの格子だけを予定寸法で描く。先読み・表示は実寸の確定を待つ。
                let before = (self.screen.size, self.screen.dark);
                self.screen.size = Size::screen(size.width, size.height, scale);
                self.screen.dark = self.c.config.theme.is_dark(dark);
                self.receive()?;
                (self.screen.size, self.screen.dark) = before;
            }
            return Ok(Response::default());
        }
        match &event {
            Event::Hover(pos)
            | Event::Click(pos)
            | Event::Context(pos)
            | Event::Drag(_, pos)
            | Event::Series(pos)
            | Event::Scroll(pos, _)
            | Event::Selecting(Some((_, pos))) => self.pointer_at = Some(*pos),
            Event::Leave | Event::Focus(false) => self.pointer_at = None,
            _ => {}
        }
        match event {
            Event::PageScroll(direction) => {
                if let Some(console) = &mut self.screen.console {
                    console.page(direction);
                }
            }
            Event::Scroll(pos, delta) if self.screen.over_console(pos) => {
                if let Some(console) = &mut self.screen.console {
                    console.wheel(delta);
                }
            }
            Event::Click(pos) | Event::Hover(pos) | Event::Series(pos) | Event::Context(pos)
                if self.screen.over_console(pos) => {}
            Event::Repeat(k)
                if self.c.panels.is_empty()
                    && self.screen.console.is_none()
                    && self.c.inspect.is_none()
                    && self.c.editors[1].line().is_empty()
                    && arrow(&k)
                    && self.writing.is_none()
                    && self.task.is_none()
                    && self.verify.is_none()
                    && !self.disconnected =>
            {
                if self.held.is_none() {
                    self.held = Some((k, Instant::now()));
                    wake();
                }
            }
            Event::Release(k) => {
                if self.held.as_ref().is_some_and(|(key, _)| *key == k) {
                    self.held = None;
                }
            }
            Event::Key(k) | Event::Repeat(k) => {
                self.held = None;
                self.time_slider_drag = None;
                self.c.hover = None;
                self.screen.preedit.clear();
                self.screen.focused = true;
                self.queued.push_back((k, 1));
                self.read_keys()?
            }
            Event::Preedit(s) if !self.disconnected => self.screen.preedit = s,
            Event::Dark(dark) => self.screen.system_dark = dark,
            Event::Resize {
                width,
                height,
                gained,
                fixed,
                scale,
            } => {
                self.ready.get_or_insert_with(|| self.started.elapsed());
                let before = self.screen.plot_size();
                self.screen.extra = gained;
                self.screen.selection = None;
                self.screen.size = Size {
                    height,
                    bottom: fixed,
                    ..Size::screen(width, height.saturating_sub(gained), scale)
                };
                let after = self.screen.plot_size();
                let v = &self.c.view;
                if before.width == 0
                    && v.map()
                    && v.projection == crate::projection::Projection::PlateCarree
                    && matches!(v.mode, crate::view::Mode::Fill | crate::view::Mode::Mesh)
                {
                    let dark = self.c.config.theme.is_dark(self.screen.system_dark);
                    let _ = self.painter.initial.try_send((v.clone(), after, dark));
                }
                if before != after && (self.c.info.remote || self.c.cloud()) {
                    self.cache.resized();
                    self.incoming.clear();
                }
                self.screen.dirty = true;
                if self.verify.is_some() || before.width == 0 && self.busy {
                    // 先行描画の成果はここで実寸と照合する。未着なら次の通知を待つ。
                    if before.width == 0 && !self.painter.rx.is_empty() {
                        self.poll()?;
                    }
                } else if self.writing.is_some()
                    || self.task.is_some()
                    || self.deferred.is_some()
                    || self.disconnected
                {
                    // 表示用の風向・塗りは窓寸法に依存する。取得できない間は
                    // 最後の画像を拡大縮小し、別の格子番号には割り当てない。
                    if let Some(p) = &self.screen.picture
                        && p.frame.display.is_none()
                    {
                        self.submit(p.frame.clone())?
                    }
                } else if before != after {
                    self.request(false)?
                }
            }
            Event::Close => self.closed = true,
            Event::Presented => self.presented()?,
            Event::Tick => self.poll()?,
            Event::Focus(focused) => {
                self.screen.focused = focused;
                if !focused {
                    self.cancel_time_slider_drag();
                    let had_hover = self.c.hover.take().is_some();
                    self.held = None;
                    self.queued.retain(|(key, side)| *side != 1 || !arrow(key));
                    self.screen.preedit.clear();
                    self.screen.selection = None;
                    if had_hover && self.c.view.series {
                        self.screen.dirty = true;
                    }
                }
            }
            Event::Hover(point) => {
                if let Some(panel) = self.c.panels.last_mut()
                    && panel.id == Menu::Colors
                    && let Some(&(i, _)) = self.screen.hits.iter().find(|(_, r)| inside(*r, point))
                {
                    panel.select(i);
                }
                let previous = self.c.hover;
                if self.c.panels.is_empty()
                    && self.c.inspect.is_none()
                    && self.c.editors[1].line().is_empty()
                    && self.screen.selection.is_none()
                    && !self.busy
                    && self.playing.is_none()
                    && !self.disconnected
                    && let Some(p) = &self.screen.picture
                {
                    self.c.hover = crate::series::cell(
                        &p.frame,
                        &p.layout.geometry,
                        self.screen.in_plot(point),
                    );
                }
                if self.c.view.series && previous != self.c.hover {
                    self.screen.dirty = true;
                }
            }
            Event::Leave => {
                if self.c.hover.take().is_some() && self.c.view.series {
                    self.screen.dirty = true;
                }
            }
            Event::Selecting(points) => {
                if let Some((from, to)) = points {
                    if let Some(r) = self.screen.timeline
                        && overlay::on_track(r, from, self.screen.size.scale)
                        && let Some(axis) = self.c.panels.last().and_then(|panel| match panel.id {
                            Menu::Browse(axis) => Some(axis),
                            _ => None,
                        })
                    {
                        if axis == Axis::Time
                            && self.time_slider_drag.is_none()
                            && let Some(Operation::Jump(_, selected)) =
                                self.c.panels.last().and_then(|panel| panel.selected())
                        {
                            self.time_slider_drag = Some(selected);
                        }
                        if let Some(panel) = self.c.panels.last_mut() {
                            // つまみと行はドラッグ中も追従する。実データは
                            // 時刻なら Enter まで、他の軸なら従来どおり離した時まで変えない。
                            panel.scrub(r, to[0]);
                        }
                    }
                } else {
                    // ウィンドウ側はドラッグ中の Esc を Selecting(None) にする。
                    // 候補だけを開始位置へ戻し、メニューと確定済みの図は保つ。
                    self.cancel_time_slider_drag();
                }
                let had_hover = self.c.hover.take().is_some();
                self.screen.selection = if self.disconnected || !self.c.panels.is_empty() {
                    None
                } else {
                    points.and_then(|(a, b)| self.screen.selected_region(a, b))
                };
                if had_hover && self.c.view.series {
                    self.screen.dirty = true;
                }
            }
            _ if self.writing.is_some()
                || self.task.is_some()
                || self.verify.is_some()
                || self.disconnected => {}
            e => {
                self.screen.console = None;
                let result = self.mouse(e);
                self.handle(result)?
            }
        }
        if self.closed {
            return Ok(Response {
                close: true,
                ..Default::default()
            });
        }
        // 表示側でパスを解決しない。SSH を使う場合も add と同じ場所の一覧を取得する。
        let path = self.c.panels.last().and_then(|p| p.directory());
        if path != self.directory && !self.disconnected {
            self.dir_id += 1;
            if let Some(path) = &path {
                self.client
                    .tx
                    .send(Request::ListDir(self.dir_id, path.clone()))?;
            }
            self.directory = path;
        }
        let dark = self.c.config.theme.is_dark(self.screen.system_dark);
        if self.screen.dark != dark {
            self.screen.dark = dark;
            self.screen.dirty = true;
            self.redraw_display(false)?;
        }
        let in_save = self.c.panels.iter().any(|p| {
            matches!(
                p.id,
                Menu::Save | Menu::SaveAs(_) | Menu::Batch | Menu::SaveTheme | Menu::Conflict
            )
        });
        if !in_save
            && self.writing.is_none()
            && let Some(side) = self.c.previous_destination.take()
        {
            self.c.remote_save = side;
        }
        if !self.c.panels.is_empty() || self.c.inspect.is_some() {
            self.playing = None
        }
        if self.probe_miss != self.c.inspect.or(self.c.hover) {
            self.probe_miss = None;
        }
        if !self.busy
            && !self.disconnected
            && self.probing.is_none()
            && self.probe_miss.is_none()
            && let Some(ij) = self.c.inspect.or(self.c.hover)
            && let Some(pic) = &self.screen.picture
            && pic.frame.display.is_some()
            && pic.frame.view == self.c.view
            && self
                .c
                .probe
                .as_ref()
                .is_none_or(|tile| tile.view != self.c.view || tile.value(ij, 0).is_none())
        {
            if self
                .retained
                .as_ref()
                .is_some_and(|(_, prev)| **prev != self.c.view)
            {
                self.retained = None;
            }
            self.probing = Some((self.id, ij));
            self.client
                .tx
                .send(Request::Probe(self.id, self.c.view.clone(), ij))?;
        }
        if self.c.inspect.is_some()
            && !self.busy
            && let (Some(pic), Some(ij)) = (&self.screen.picture, self.c.inspect)
            && pic.frame.view.var == self.c.view.var
            && ij[0] < pic.frame.nx()
            && ij[1] < pic.frame.ny()
        {
            self.c.anchor = Some(ij);
            self.history.remember_point(ij);
            let status = self.c.read_value(&pic.frame, ij);
            self.c.notice = self.screen.set_status(status);
        }
        if !self.disconnected {
            self.palette()?
        }
        if !self.disconnected
            && !self.busy
            && self.c.picking.is_none()
            && self.buffer.is_none()
            && self.c.inspect.is_none()
            && !self.c.notice.is_empty()
        {
            let t = self
                .notice_until
                .get_or_insert_with(|| Instant::now() + Duration::from_secs(5));
            if Instant::now() > *t {
                self.c.notice.clear();
                self.notice_until = None
            }
        } else {
            self.notice_until = None
        }
        self.prompt()?;
        let mut out = self.screen.update(&self.c)?;
        out.pointer = self.pointer();
        let mut timeout = if self.busy || self.playing.is_some() {
            Duration::from_millis(12)
        } else {
            Duration::from_millis(100)
        };
        if self.staged.is_some()
            && let Some(due) = self.due()
        {
            timeout = due.saturating_duration_since(Instant::now());
        }
        if !self.busy && !self.await_present {
            if let Some((_, due)) = &self.held {
                timeout = timeout.min(due.saturating_duration_since(Instant::now()));
            }
            if (!self.queued.is_empty() && self.recalling.is_none())
                || self.playing.is_some()
                || (self.chain.is_some() && self.buffer.is_none())
            {
                timeout = Duration::ZERO;
            }
        }
        if let Some((_, due)) = self.startup_key {
            timeout = timeout.min(due.saturating_duration_since(Instant::now()));
        }
        out.next_tick = Some(timeout);
        // 端末のキーリピートには key up が来ない。連続送りのすき間で
        // App Nap の解除・再設定を毎コマ繰り返さず、入力が止まれば戻す。
        out.playback = self.playing.is_some()
            || self.held.is_some()
            || self
                .last_step
                .is_some_and(|t| t.elapsed() < Duration::from_millis(220));
        out.active = self.busy || out.playback;
        Ok(out)
    }
    fn plot_control(layout: &Layout, pos: [f64; 2]) -> Option<Menu> {
        let hit = |r: Rect| r[2] > 0. && inside(r, pos);
        if hit(layout.time) {
            Some(Menu::Browse(Axis::Time))
        } else if hit(layout.level) {
            Some(Menu::Browse(Axis::Z))
        } else if hit(layout.bar) {
            Some(Menu::Colors)
        } else {
            None
        }
    }
    fn pointer(&self) -> window::Pointer {
        use window::Pointer;
        let Some(pos) = self.pointer_at else {
            return Pointer::Plain;
        };
        if self.screen.over_console(pos) {
            return Pointer::Plain;
        }
        if self.writing.is_some()
            || self.task.is_some()
            || self.verify.is_some()
            || self.disconnected
        {
            return Pointer::Plain;
        }
        if let Some(panel) = self.c.panels.last() {
            let scale = self.screen.size.scale;
            if let Some(r) = self.screen.timeline
                && overlay::on_track(r, pos, scale)
                && let Some(Operation::Jump(axis, selected)) = panel.selected()
            {
                let count = commands::positions(&self.c.view, self.c.m(), axis);
                return Pointer::Slider(overlay::thumb_offset(r, selected, count, pos[0], scale));
            }
            if self
                .screen
                .hits
                .iter()
                .any(|&(id, r)| id != usize::MAX - 2 && inside(r, pos))
            {
                return Pointer::Button;
            }
        } else if let Some(pic) = &self.screen.picture {
            let p = self.screen.in_plot(pos);
            if self.c.picking.is_none() && Self::plot_control(&pic.layout, p).is_some() {
                return Pointer::Button;
            }
            if inside(pic.layout.geometry.rect, p) {
                return Pointer::Plot;
            }
        }
        Pointer::Plain
    }
    fn cancel_time_slider_drag(&mut self) {
        if let Some(selected) = self.time_slider_drag.take()
            && let Some(panel) = self.c.panels.last_mut()
            && panel.id == Menu::Browse(Axis::Time)
        {
            // ウィンドウ側はドラッグ中の Esc やフォーカス喪失を
            // Selecting(None) に変換できない場合があるため、ここでも候補を戻す。
            panel.select(selected);
        }
    }
    fn mouse(&mut self, event: Event) -> Result<Effect> {
        self.stop_buffer(false)?;
        self.screen.selection = None;
        self.pause();
        self.held = None;
        self.time_slider_drag = None;
        self.c.hover = None;
        if !matches!(event, Event::Scroll(..)) {
            self.menu_scroll = 0.;
        }
        self.c.active = 1;
        self.c.first = false;
        if self.c.inspect.take().is_some() {
            self.c.notice.clear();
            self.screen.dirty = true;
        }
        if !self.c.panels.is_empty() {
            if let Some(r) = self.screen.timeline
                && let Some(axis) = self.c.panels.last().and_then(|p| match p.id {
                    Menu::Browse(axis) => Some(axis),
                    _ => None,
                })
                && let Event::Click(pos) | Event::Drag(_, pos) = event
                && match event {
                    Event::Click(_) => overlay::on_track(r, pos, self.screen.size.scale),
                    Event::Drag(start, _) => overlay::on_track(r, start, self.screen.size.scale),
                    _ => false,
                }
            {
                let n = commands::positions(&self.c.view, self.c.m(), axis);
                if let Some(position) = overlay::track_index(r, pos[0], n) {
                    if axis == Axis::Time {
                        // 時刻はマウス操作を候補に留め、リリース後も図を変えない。
                        // 確定は一覧の Enter（Panel::key）だけが行う。
                        self.c.panels.last_mut().unwrap().scrub(r, pos[0]);
                        return Ok(Effect::Idle);
                    }
                    return self.c.perform(Operation::Jump(axis, position));
                }
            }
            let p = self.c.panels.last_mut().unwrap();
            let op = match event {
                Event::Click(pos) => match self.screen.hits.iter().find(|(_, r)| inside(*r, pos)) {
                    Some(&(i, [x, _, w, _]))
                        if p.id == Menu::Colors
                            && i <= crate::color::palettes().len()
                            && pos[0]
                                >= x + w - overlay::REVERSE_WIDTH * self.screen.size.scale =>
                    {
                        p.select(i);
                        if p.reverse_color() { None } else { p.click(i) }
                    }
                    Some((i, _)) => p.click(*i),
                    None if !p.required => Some(Operation::Back),
                    _ => None,
                },
                Event::Context(_) => Some(Operation::Back),
                Event::Scroll(_, d) => {
                    if d.signum() != self.menu_scroll.signum() {
                        self.menu_scroll = 0.;
                    }
                    self.menu_scroll += d.clamp(-3., 3.);
                    let rows = (self.menu_scroll / 1.8).trunc() as isize;
                    if rows != 0 {
                        self.menu_scroll -= rows as f64 * 1.8;
                        p.scroll(-rows);
                    }
                    None
                }
                _ => None,
            };
            if let Some(op) = op {
                return self.c.perform(op);
            }
            return Ok(Effect::Idle);
        }
        if matches!(event, Event::Context(_)) {
            if self.c.picking.take().is_some() {
                self.c.notice.clear();
                return Ok(Effect::Idle);
            }
            return self.c.perform(Operation::Open(Menu::Root));
        }
        let Some(pic) = &self.screen.picture else {
            return Ok(Effect::Idle);
        };
        let layout = &pic.layout;
        let cell = |p| crate::series::cell(&pic.frame, &layout.geometry, self.screen.in_plot(p));
        if self.busy
            && (self.c.view.axes != pic.frame.view.axes
                || self.c.view.series != pic.frame.view.series)
        {
            return Ok(Effect::Idle);
        }
        match event {
            Event::Series(point) if !self.c.view.series => {
                if let Some(i) = cell(point) {
                    self.history.remember_point(i);
                    return self.c.series_cells(i, i);
                }
                Ok(Effect::Idle)
            }
            Event::Click(point) if self.c.picking == Some(actions::Picking::Point) => {
                if let Some(i) = cell(point) {
                    self.history.remember_point(i);
                    return self.c.series_cells(i, i);
                }
                Ok(Effect::Idle)
            }
            Event::Drag(a, b) if self.c.picking.is_some() => {
                if let (Some(i), Some(j)) = (cell(a), cell(b)) {
                    return self.c.series_cells(i, j);
                }
                Ok(Effect::Idle)
            }
            _ if self.c.picking.is_some() => Ok(Effect::Idle),
            Event::Click(point) => {
                let pos = self.screen.in_plot(point);
                let Some(page) = Self::plot_control(layout, pos) else {
                    if !self.busy
                        && let Some(ij) = cell(point)
                    {
                        self.c.inspect = Some(ij);
                        self.screen.dirty = true
                    }
                    return Ok(Effect::Idle);
                };
                self.c.perform(Operation::Open(page))
            }
            Event::Drag(a, b) => {
                let Some(region) = self.screen.selected_region(a, b) else {
                    return Ok(Effect::Idle);
                };
                let mut v = self.c.view.clone();
                zoom::apply(&mut v, self.c.m(), region)?;
                self.c.normalize_range_link(&self.c.view, &mut v);
                self.c.view = v;
                Ok(Effect::Draw)
            }
            Event::Scroll(pos, d) => {
                self.scroll += d;
                if self.scroll.abs() < 1. {
                    return Ok(Effect::Idle);
                }
                let step = self.scroll.signum() as isize;
                self.scroll = 0.;
                let a = if inside(layout.level, self.screen.in_plot(pos)) {
                    Axis::Z
                } else {
                    Axis::Time
                };
                self.c.perform(Operation::Move(a, step))
            }
            _ => Ok(Effect::Idle),
        }
    }
}
