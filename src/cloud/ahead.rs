//! ネットワークの往復を時刻ごとに直列に待たない。
//! 表示側が要求した近傍だけを並行して取得する。順序は通常の Reader が保つ。
use super::{FieldName, Session};
use crate::{
    model::Plane,
    view::{Operation, Pick, View},
};
use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, bounded};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak, atomic::Ordering},
};

type Key = (FieldName, usize, usize, std::ops::Range<usize>);

#[derive(Clone, Default)]
pub(crate) struct Ahead(Arc<Mutex<Weak<Session>>>);

impl Ahead {
    pub(crate) fn adopt(&self, other: &Self) {
        let session = other.0.lock().unwrap().clone();
        *self.0.lock().unwrap() = session;
    }

    /// Extend で既読の格子値を引き継げるのは、同じ配信元・収録版・期間のときだけ。
    pub(crate) fn extends(&self, previous: &Self) -> bool {
        let Some(old) = previous.0.lock().unwrap().upgrade() else {
            return false;
        };
        self.0.lock().unwrap().upgrade().is_some_and(|next| {
            old.base == next.base
                && old.provisional.cache_epoch == next.provisional.cache_epoch
                && old.first_time == next.first_time
                && old.times == next.times
                && old.levels == next.levels
                && old.last_final == next.last_final
                && next.fields.starts_with(&old.fields)
        })
    }

    pub(super) fn attach(&self, session: &Arc<Session>) {
        *self.0.lock().unwrap() = Arc::downgrade(session);
    }

    pub(crate) fn wind_rows(&self, v: &View) -> Option<std::ops::Range<usize>> {
        self.0.lock().unwrap().upgrade()?.wind_rows(v)
    }
    /// Engine の読み取りは要求ごとに直列。独立した HTTP ワーカーには影響させない。
    pub(crate) fn cached<T>(&self, read: impl FnOnce() -> Result<T>) -> Result<T> {
        let session = self
            .0
            .lock()
            .unwrap()
            .upgrade()
            .context("ERA5 セッションがありません")?;
        session.queue.lock().unwrap().local_only = true;
        let result = read();
        session.queue.lock().unwrap().local_only = false;
        result
    }
    // 通信中の読み込みが終わるのを待たず、位置表または本体がない時刻はその場で返す。
    // ディスクにあれば解釈した表をそのまま次の読み込みに再利用する。
    pub(crate) fn has_payload(&self, id: u64, v: &View) -> bool {
        if v.analysis.derived() || v.resample.is_some() {
            return false;
        }
        let Some(session) = self.0.lock().unwrap().upgrade() else {
            return false;
        };
        let Some(time) = session.time_index(id, v) else {
            return false;
        };
        if v.z >= session.levels {
            return false;
        }
        let level = session.levels - 1 - v.z;
        let transfer = session.transfer(id, time).local();
        for var in v.layers() {
            let Some(&field) = session.fields.get(var) else {
                return false;
            };
            let Ok(layout) = session.layout(transfer, field, time) else {
                return false;
            };
            let url = super::object_url(&session.base, field, time);
            let has = |rows| {
                layout
                    .packed_range(super::level_bytes(level, rows))
                    .is_ok_and(|span| transfer.has_range(&url, span))
            };
            if !has(super::ROWS)
                && !session.packed_main_rows(v).is_some_and(&has)
                && !session.packed_wind_rows(v, var).is_some_and(has)
            {
                return false;
            }
        }
        true
    }

    pub(crate) fn schedule(&self, id: u64, v: &View, first: bool, plot: bool) {
        let Some(session) = self.0.lock().unwrap().upgrade() else {
            return;
        };
        if !v.map()
            || v.analysis.derived()
            || v.resample.is_some()
            || v.op != Operation::Raw
            || v.filters.active()
            || v.picks.iter().any(|p| matches!(p, Some(Pick::Mean(..))))
            || v.z >= session.levels
        {
            return;
        }
        let Some(time) = session.time_index(id, v) else {
            return;
        };
        // ARCOは気圧昇順。表示は地表から上へ進む。
        let level = session.levels - 1 - v.z;
        let mut queue = session.queue.lock().unwrap();
        if session.generation() != id {
            return;
        }
        queue.retain_generation(id);
        if first {
            queue.direct = Some((time, level));
        }
        for var in v.layers() {
            let Some(&field) = session.fields.get(var) else {
                continue;
            };
            if first {
                // 最初の面を取得している間に、隣の時刻の位置表だけを読む。
                // 本体を取る方向は入力で変わるため、ここでは発行しない。
                let [start, end] = v.time_limits.unwrap_or([0, session.times - 1]);
                if start < end && session.base == super::BASE_URL && !super::http::offline() {
                    let time = if time < session.first_time + end {
                        time + 1
                    } else {
                        time - 1
                    };
                    let job = session.clone();
                    let (tx, rx) = bounded(1);
                    if std::thread::Builder::new()
                        .name("viloka-header".into())
                        .spawn(move || {
                            crate::runtime::interactive(false);
                            let _ = tx.send(job.layout(job.transfer(id, time), field, time));
                        })
                        .is_ok()
                    {
                        queue.headers.insert((field, time), rx);
                    }
                }
                continue;
            }
            let rows = if plot {
                session
                    .packed_main_rows(v)
                    .or_else(|| session.packed_wind_rows(v, var))
                    .unwrap_or(super::ROWS)
            } else {
                super::ROWS
            };
            let key = (field, time, level, rows.clone());
            if queue.pending.contains_key(&key) || queue.pending.len() >= 12 {
                continue;
            }
            let (tx, rx) = bounded(1);
            let job = session.clone();
            let Ok(_) = std::thread::Builder::new()
                .name("viloka-prepare".into())
                .spawn(move || {
                    crate::runtime::interactive(false);
                    if job.generation() == id {
                        let _ = tx.send(job.load(id, field, time, level, rows));
                    }
                })
            else {
                continue;
            };
            queue.pending.insert(key, rx);
        }
    }
}

impl Session {
    // 配信データでは緯度が北から南へ並ぶ。
    pub(super) fn packed_main_rows(&self, v: &View) -> Option<std::ops::Range<usize>> {
        let rows = self.main_rows(v)?;
        Some(super::ROWS.end - rows.end..super::ROWS.end - rows.start)
    }

    fn packed_wind_rows(&self, v: &View, var: usize) -> Option<std::ops::Range<usize>> {
        let rows = self.wind_rows(v)?;
        v.wind?
            .contains(&var)
            .then_some(super::ROWS.end - rows.end..super::ROWS.end - rows.start)
    }

    fn time_index(&self, id: u64, v: &View) -> Option<usize> {
        let t = v.t.checked_add(v.time_limits.map_or(0, |r| r[0]))?;
        (t < self.times && self.generation() == id).then(|| self.first_time + t)
    }

    /// Engine の表示用主変数と同じ条件で、ARCO の正規化済み行を返す。
    /// 先読み側は配信元の北から南の順に反転して使う。
    pub(super) fn main_rows(&self, v: &View) -> Option<std::ops::Range<usize>> {
        let [_, _, s, n] = v.region;
        if !self.regular || !crate::engine::regional_display(v) || s < -90. || n > 90. {
            return None;
        }
        let row = |y: f64| (y + 90.) * 4.;
        let rows = (row(s).ceil() as usize).saturating_sub(2)
            ..(row(n).floor() as usize + 3).min(super::ROWS.end);
        (rows.end - rows.start < super::ROWS.end).then_some(rows)
    }
}

type PreparedLayout = Receiver<Result<Arc<super::blosc::Layout>>>;

#[derive(Default)]
pub(super) struct Queue {
    pub local_only: bool,
    pub direct: Option<(usize, usize)>,
    pub headers: HashMap<(FieldName, usize), PreparedLayout>,
    id: u64,
    pending: HashMap<Key, Receiver<Result<Plane>>>,
}

impl Queue {
    pub(super) fn retain_generation(&mut self, id: u64) {
        if self.id != id {
            self.direct = None;
            self.headers.clear();
            self.pending.clear();
            self.id = id;
        }
    }
    pub(super) fn take(&mut self, id: u64, key: Key) -> Option<Receiver<Result<Plane>>> {
        self.retain_generation(id);
        self.pending.remove(&key)
    }
}

impl Session {
    /// 正規化済みの格子上での範囲。地図の境界付近も切り落とさない。
    fn wind_rows(&self, v: &View) -> Option<std::ops::Range<usize>> {
        let [_, _, s, n] = v.region;
        if !self.regular
            || v.wind.is_none()
            || v.projection != crate::projection::Projection::PlateCarree
            || v.filters.active()
            || !(0. ..=140.).contains(&(n - s))
            || s < -90.
            || n > 90.
        {
            return None;
        }
        let row = |y: f64| (y + 90.) * 4.;
        Some(
            (row(s).floor() as usize).saturating_sub(1)
                ..(row(n).ceil() as usize + 2).min(super::ROWS.end),
        )
    }
    pub(super) fn generation(&self) -> u64 {
        self.input
            .generation
            .as_ref()
            .map_or(0, |n| n.load(Ordering::Acquire))
    }
}
