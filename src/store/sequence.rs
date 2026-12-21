//! 連続する時刻の水平面を先読み。平均・積分の加算順と精度は従来のままにする。
use super::{
    Plane, Store,
    point::{EXE, codec},
};
use crate::{model::Reader, nc::PointBlock, runtime::ReadBudget};
use anyhow::{Context, Result, ensure};
use bincode::Options;
use crossbeam_channel::{Receiver, RecvTimeoutError, bounded};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    ops::Range,
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};

/// 親子は同一端末の同一バイナリ。各時刻の値をそのまま連続したバイトで渡す。
pub fn worker() -> Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    loop {
        let (block, n): (PointBlock, usize) = codec().deserialize_from(&mut input)?;
        ensure!(block.len() == 1, "時刻数が一致しません");
        block.for_each_plane(|plane| {
            ensure!(plane.len() == n, "水平面の形状が一致しません");
            // SAFETY: f32 は隙間のない4バイトで、write_all の間だけ変更せずに参照する。
            let bytes = unsafe {
                std::slice::from_raw_parts(plane.as_ptr().cast(), std::mem::size_of_val(plane))
            };
            output.write_all(bytes)?;
            output.flush()?;
            Ok(())
        })?;
    }
}

struct Worker {
    child: Child,
    values: Receiver<io::Result<Plane>>,
}
impl Worker {
    fn new(exe: &Path, n: usize) -> Result<Self> {
        let mut child = Command::new(exe)
            .arg("__planes")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut output = child.stdout.take().unwrap();
        let (tx, values) = bounded(1);
        let job = Self { child, values };
        // 次の面を発注するのは親が前の面を受け取ってから。先読み量はワーカー数で決まる。
        std::thread::Builder::new().spawn(move || {
            loop {
                let mut data = vec![0f32; n];
                // SAFETY: 確保した f32 配列全体を一時的にバイトとして書き込む。どのビット列も f32 として有効。
                let bytes =
                    unsafe { std::slice::from_raw_parts_mut(data.as_mut_ptr().cast(), n * 4) };
                if let Err(e) = output.read_exact(bytes) {
                    let _ = tx.send(Err(e));
                    break;
                }
                if tx.send(Ok(data.into())).is_err() {
                    break;
                }
            }
        })?;
        Ok(job)
    }
    fn send(&mut self, block: PointBlock, n: usize) -> Result<()> {
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(&codec().serialize(&(block, n))?)?;
        Ok(())
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) struct Sequence {
    exe: &'static Path,
    end: usize,
    n: usize,
    budget: ReadBudget,
    queue: VecDeque<(usize, usize, Worker)>,
}
impl Sequence {
    pub(crate) fn new(times: Range<usize>, n: usize) -> Option<Self> {
        if times.len() < 32 || !(65536..=8 * 1024 * 1024).contains(&n) {
            return None;
        }
        Some(Self {
            exe: EXE.get()?,
            end: times.end,
            n,
            budget: ReadBudget::new(),
            queue: VecDeque::new(),
        })
    }

    pub(crate) fn read(
        &mut self,
        store: &mut Store,
        t: usize,
        z: usize,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Plane> {
        let cached = |i| store.planes.data.contains_key(&(i, z, None));
        let Some(plane) = self.prefetch(store.reader.as_mut(), t, z, cached, check)? else {
            return store.read(t, z);
        };
        store.reads += 1;
        store.planes.put((t, z, None), plane.clone());
        store.record(t, z, &plane);
        Ok(plane)
    }

    // リサンプリングでは区間集計前の水平面を Store に登録しない。
    pub(crate) fn prefetch(
        &mut self,
        reader: &mut dyn Reader,
        t: usize,
        z: usize,
        cached: impl Fn(usize) -> bool,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<Plane>> {
        if self
            .queue
            .front()
            .is_some_and(|(i, j, _)| (*i, *j) != (t, z))
        {
            self.queue.clear();
        }
        // 親は面の受信と集計を担当する。全域の転送は帯域も使うので同時に4面まで。
        let target = self
            .budget
            .workers(self.queue.len() + 1, (96 << 20) + self.n * 24)
            .saturating_sub(1)
            .min(4);
        let miss = |at: usize| at < self.end && !cached(at);
        if self.queue.is_empty() && (target == 0 || self.end.saturating_sub(t) < 16 || !miss(t)) {
            return Ok(None);
        }
        while self.queue.len() < target {
            let i = t + self.queue.len();
            if !miss(i) {
                break;
            }
            let Some(block) = reader.point_block(i..i + 1, z, 0, 0)? else {
                break;
            };
            let mut job = Worker::new(self.exe, self.n)?;
            job.send(block, self.n)?;
            self.queue.push_back((i, z, job));
        }
        let Some((_, _, mut job)) = self.queue.pop_front() else {
            return Ok(None);
        };
        let plane = loop {
            match job.values.recv_timeout(Duration::from_millis(10)) {
                Ok(Ok(plane)) => break plane,
                Ok(Err(e)) => return Err(e).context("時間集計の入力面を受信できません"),
                Err(RecvTimeoutError::Timeout) => check()?,
                Err(RecvTimeoutError::Disconnected) => {
                    anyhow::bail!("時間集計の読み込みが停止しました")
                }
            }
        };
        let next = t + self.queue.len() + 1;
        if self.queue.len() < target
            && miss(next)
            && let Some(block) = reader.point_block(next..next + 1, z, 0, 0)?
        {
            job.send(block, self.n)?;
            self.queue.push_back((next, z, job));
        }
        Ok(Some(plane))
    }
}
