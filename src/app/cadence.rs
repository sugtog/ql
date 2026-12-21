//! SSH 端末からのキーリピート。間隔がほぼ一定の時だけ、転送の揺れを吸収する。
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Cadence {
    // 直近のキー間隔と予測時刻からのずれ（ms）
    period: Option<f64>,
    offset: f64,
    pub due: Option<Instant>,
}

impl Cadence {
    pub fn step(&mut self, now: Instant, previous: Option<Instant>) {
        let dt = previous.map_or(0., |prev| (now - prev).as_secs_f64() * 1000.);
        if !(4.0..46.0).contains(&dt) {
            *self = Self::default();
            return;
        }
        if let Some(period) = self.period {
            // 一時的な揺れは次の提示で吸収し、キーリピート速度の変化には緩く追従。
            let error = self.offset + period - dt;
            if error.abs() <= 9. {
                self.period = Some(period - 0.1 * error);
                self.offset = 0.6 * error;
                let wait_ms = (2.5 + self.offset).clamp(0., 4.);
                self.due = Some(now + Duration::from_secs_f64(wait_ms / 1000.));
                return;
            }
        }
        *self = Self {
            period: Some(dt),
            ..Default::default()
        };
    }
}

#[cfg(test)]
#[test]
fn shortens_jitter_without_delaying_single_or_queued_steps() {
    let start = Instant::now();
    let mut repeat = Cadence::default();
    let mut previous = None;
    let mut times = vec![];
    for ms in [0, 17, 32, 52, 64, 85, 99, 118] {
        let now = start + Duration::from_millis(ms);
        repeat.step(now, previous);
        let due = repeat.due.unwrap_or(now);
        assert!(due >= now && due - now <= Duration::from_millis(4));
        if ms <= 17 {
            assert_eq!(due, now);
        }
        times.push(due);
        previous = Some(now);
    }
    assert!(
        times
            .windows(2)
            .all(|w| w[1] - w[0] < Duration::from_millis(20))
    );
    for ms in [119, 170] {
        repeat.step(start + Duration::from_millis(ms), previous);
        assert!(repeat.due.is_none());
    }
}
