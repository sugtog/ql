//! 公開ストアへの要求だけを数える。キャッシュ参照は枠を消費しない。
//! 複数の先読み・表示・サブプロセス版 curl で同じ上限を共有する。
mod shared;
use anyhow::{Result, bail};
use std::path::Path;
use std::{
    collections::VecDeque,
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

const IN_FLIGHT: usize = 9;
const PER_SECOND: usize = 36;
const SECOND: Duration = Duration::from_secs(1);
static LIMIT: Mutex<Limit> = Mutex::new(Limit {
    active: 0,
    starts: VecDeque::new(),
    blocked: None,
    failures: 0,
});
static AVAILABLE: Condvar = Condvar::new();

#[derive(Default)]
struct Limit {
    active: usize,
    starts: VecDeque<Instant>,
    blocked: Option<Instant>,
    failures: u32,
}
impl Limit {
    fn wait(&mut self, now: Instant) -> Result<Option<Duration>> {
        if let Some(until) = self.blocked
            && now < until
        {
            bail!(
                "ERA5 の通信を一時停止しています。{} 秒後に再度お試しください",
                (until - now).as_secs_f64().ceil() as u64
            );
        }
        while self.starts.front().is_some_and(|&t| now - t >= SECOND) {
            self.starts.pop_front();
        }
        if self.starts.len() >= PER_SECOND {
            return Ok(Some(self.starts[0] + SECOND - now));
        }
        if self.active >= IN_FLIGHT {
            return Ok(Some(Duration::from_millis(40)));
        }
        self.starts.push_back(now);
        self.active += 1;
        Ok(None)
    }

    fn reject(&mut self, now: Instant, retry_seconds: Option<u64>) {
        // 同時に届く 429 を1回の混雑として数える。配信側の Retry-After を優先。
        if self.blocked.is_none_or(|until| now >= until) {
            self.failures = (self.failures + 1).min(6);
        }
        let seconds = retry_seconds.unwrap_or(0).max(1 << self.failures);
        let until = now + Duration::from_secs(seconds.min(u32::MAX.into()));
        self.blocked = Some(self.blocked.map_or(until, |prev| until.max(prev)));
    }
}

pub(super) struct Permit(Option<shared::Slot>);
impl Permit {
    pub fn acquire(root: Option<&Path>, check: impl Fn() -> Result<()>) -> Result<Self> {
        let mut limit = LIMIT.lock().unwrap();
        loop {
            check()?;
            let Some(wait) = limit.wait(Instant::now())? else {
                drop(limit);
                let mut permit = Self(None);
                if let Some(dir) = root {
                    permit.0 = shared::Slot::acquire(dir, &check)?;
                }
                check()?;
                return Ok(permit);
            };
            limit = AVAILABLE
                .wait_timeout(limit, wait.min(Duration::from_millis(40)))
                .unwrap()
                .0;
        }
    }
    pub fn rejected(&self, retry_seconds: Option<u64>) {
        let now = Instant::now();
        let duration = {
            let mut gate = LIMIT.lock().unwrap();
            gate.reject(now, retry_seconds);
            gate.blocked.unwrap() - now
        };
        if let Some(slot) = &self.0 {
            slot.block(duration);
        }
        AVAILABLE.notify_all();
    }
    pub fn succeeded(&self) {
        let mut limit = LIMIT.lock().unwrap();
        if limit.blocked.is_some_and(|until| until <= Instant::now()) {
            limit.failures = 0;
            limit.blocked = None;
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        LIMIT.lock().unwrap().active -= 1;
        AVAILABLE.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_parallelism_rolling_window_and_provider_pause() -> Result<()> {
        let now = Instant::now();
        let mut gate = Limit::default();
        for _ in 0..IN_FLIGHT {
            assert_eq!(gate.wait(now)?, None);
        }
        assert!(gate.wait(now)?.is_some());
        gate.active = 0;
        for _ in IN_FLIGHT..PER_SECOND {
            assert_eq!(gate.wait(now)?, None);
            gate.active -= 1;
        }
        assert_eq!(gate.wait(now + SECOND / 2)?, Some(SECOND / 2));
        assert_eq!(gate.wait(now + SECOND)?, None);
        gate.reject(now + SECOND, Some(10));
        gate.reject(now + SECOND, None);
        assert!(gate.wait(now + SECOND * 10).is_err());
        assert_eq!(gate.wait(now + SECOND * 11)?, None);
        gate.reject(now + SECOND * 11, None);
        assert!(gate.wait(now + SECOND * 14).is_err());
        assert_eq!(gate.wait(now + SECOND * 15)?, None);
        Ok(())
    }
}
