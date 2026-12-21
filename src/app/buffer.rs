//! 明示的に選んだ区間だけ、未表示の地図を表示用キャッシュに準備する。
//! 1時間ずつ隣をたどり、上限を超えて通信要求を積まない。
use super::*;

const DEFAULT: isize = 60;
const MAX: usize = 240;
const WINDOW: usize = 4;

pub(super) struct Buffer {
    views: Vec<View>,
    done: usize,
}

impl Control {
    pub(super) fn can_buffer(&self) -> bool {
        self.cloud()
            && self.m().nt() > 1
            && self.view.projection == crate::projection::Projection::PlateCarree
            && !self.view.filters.active()
            && crate::stream::eligible(&self.view, self.m())
    }

    pub(super) fn buffer_command(&self, arg: &str) -> Result<Effect> {
        ensure!(
            self.can_buffer(),
            "{}",
            tr(
                self.english(),
                "buffer は公開 ERA5 の通常の PlateCarree 地図で使えます",
                "Use buffer on an unfiltered PlateCarree map of public ERA5"
            )
        );
        let count = if arg.is_empty() {
            if self.m().nt() - self.view.t <= DEFAULT as usize
                && self.view.t > self.m().nt() - self.view.t - 1
            {
                -DEFAULT
            } else {
                DEFAULT
            }
        } else {
            arg.parse::<isize>().context("buffer 60 / buffer -60")?
        };
        ensure!(
            (1..=MAX).contains(&count.unsigned_abs()),
            "buffer  ±1–{MAX}"
        );
        Ok(Effect::Buffer(count))
    }
}

impl App {
    pub(super) fn begin_buffer(&mut self, count: isize) -> Result<()> {
        ensure!(
            !self.busy && self.screen.picture.is_some(),
            "{}",
            tr(
                self.c.english(),
                "最初の図を表示してから実行してください",
                "Wait for the first frame"
            )
        );
        let mut v = self.c.view.clone();
        let mut views = Vec::new();
        for _ in 0..count.unsigned_abs() {
            let t = v.t;
            commands::step(&mut v, self.c.m(), Axis::Time, count.signum())?;
            if t == v.t {
                break;
            }
            views.push(v.clone());
        }
        ensure!(
            !views.is_empty(),
            "{}",
            tr(
                self.c.english(),
                "期間の端です。逆向きには buffer の符号を変えてください",
                "End of period. Reverse the sign of the buffer count."
            )
        );
        self.direction = count.signum();
        // 準備開始前に届いた面は、この方向の描画待ちに入っていないことがある。
        if let Some(frame) = self.cache.get(&views[0]) {
            self.warm(frame);
        }
        self.buffer = Some(Buffer { views, done: 0 });
        self.fill_buffer()
    }

    pub(super) fn fill_buffer(&mut self) -> Result<()> {
        let Some(mut b) = self.buffer.take() else {
            return Ok(());
        };
        let n = b.views.len();
        while b.done < n && self.cache.contains(&b.views[b.done]) {
            b.done += 1;
        }
        let en = self.c.english();
        if b.done == n {
            self.c.notice = if b.views.iter().all(|v| self.cache.contains(v)) {
                tr(
                    en,
                    &format!("{n} コマ準備完了"),
                    &format!("{n} frames ready"),
                )
            } else {
                tr(
                    en,
                    "表示用メモリの上限です。短い区間を選んでください",
                    "Display cache full. Prepare a shorter interval.",
                )
            };
            self.notice_until = None;
            return Ok(());
        }
        self.c.notice = tr(
            en,
            &format!("先読み中: {} / {n}  Esc で中止", b.done),
            &format!("Buffering: {} / {n}  Esc to stop", b.done),
        );
        for v in b.views.iter().skip(b.done).take(WINDOW) {
            if self.cache.contains(v) || self.in_transit(v) {
                continue;
            }
            self.incoming.push((self.id, v.clone()));
            self.client.tx.send(self.plane_request(v.clone(), true))?;
        }
        self.buffer = Some(b);
        Ok(())
    }

    pub(super) fn stop_buffer(&mut self, stop_requests: bool) -> Result<()> {
        if self.buffer.take().is_none() {
            return Ok(());
        }
        self.c.notice.clear();
        if stop_requests {
            self.id += 1;
            self.incoming.clear();
            self.client.tx.send(Request::Cancel(self.id))?;
        }
        Ok(())
    }
}
