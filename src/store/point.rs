//! 長い時系列。netCDF-C の大域ロックは外さず、重い展開だけを別プロセスに分ける。
use super::{Plane, Store};
use crate::{
    engine::Check,
    model::Meta,
    nc::PointBlock,
    reduce::section::{Plan, Rows},
    runtime::ReadBudget,
    view::{Axis, Layer, Pick, View},
};
use anyhow::{Context, Result, ensure};
use bincode::Options;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    io::{self, Read, Write},
    ops::Range,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::OnceLock,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(crate) static EXE: OnceLock<PathBuf> = OnceLock::new();

/// ライブラリの呼び出し元を誤って再起動しないよう、Viloka 自身が起動時に登録する。
pub fn point_workers(executable: PathBuf) {
    let _ = EXE.set(executable);
}

pub(crate) const LIMIT: u64 = 32 * 1024 * 1024;
pub(crate) fn codec() -> impl Options {
    bincode::DefaultOptions::new().with_limit(LIMIT)
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Task {
    Point(PointBlock),
    Section(PointBlock, Plan),
    Stats(PointBlock),
}

fn respond<T: Serialize>(result: Result<T>) -> Result<()> {
    let values = result.map_err(|e| format!("{e:#}").chars().take(512).collect::<String>());
    codec().serialize_into(std::io::stdout().lock(), &values)?;
    Ok(())
}

pub fn point_worker() -> Result<()> {
    match codec().deserialize_from(std::io::stdin().lock())? {
        Task::Point(b) => respond(b.read().map(Rows::points)),
        Task::Section(b, p) => respond(p.read(&b)),
        Task::Stats(b) => respond(super::scan::statistics(&b)),
    }
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        // 途中の時刻でのエラー、次の図への切り替え、Ctrl+C でも全員を回収する。
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

pub(crate) struct Job {
    child: Process,
    output: Option<JoinHandle<io::Result<Vec<u8>>>>,
    pub(crate) range: Range<usize>,
}
impl Job {
    pub(crate) fn start(exe: &Path, task: &Task, start: usize) -> Result<Self> {
        let len = match task {
            Task::Point(b) | Task::Section(b, _) | Task::Stats(b) => b.len(),
        };
        Self::spawn(
            exe,
            "__point",
            &codec().serialize(task)?,
            start..start + len,
        )
    }
    pub(crate) fn spawn(exe: &Path, mode: &str, data: &[u8], range: Range<usize>) -> Result<Self> {
        let mut child = Process(
            Command::new(exe)
                .arg(mode)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?,
        );
        child.0.stdin.take().unwrap().write_all(data)?;
        // 断面がパイプ容量を超えても、子の終了を待つ間に出力を回収する。
        let stdout = child.0.stdout.take().unwrap();
        let output = thread::Builder::new().spawn(move || {
            let mut bytes = Vec::new();
            stdout.take(LIMIT + 1).read_to_end(&mut bytes)?;
            Ok(bytes)
        })?;
        Ok(Self {
            child,
            range,
            output: Some(output),
        })
    }

    pub(crate) fn collect<T: DeserializeOwned>(&mut self) -> Result<Option<T>> {
        let Some(status) = self.child.0.try_wait()? else {
            return Ok(None);
        };
        ensure!(
            status.success(),
            "時系列の読み取りに失敗しました（{status}）"
        );
        let bytes = self
            .output
            .take()
            .unwrap()
            .join()
            .map_err(|_| anyhow::anyhow!("計算結果を受け取れません"))??;
        let result: Result<T, String> = codec().deserialize(&bytes)?;
        Ok(Some(result.map_err(anyhow::Error::msg)?))
    }
}

#[derive(PartialEq)]
pub(super) struct Point {
    times: Range<usize>,
    xyz: [usize; 3],
}

impl Store {
    pub(crate) fn point_series(
        &mut self,
        times: Range<usize>,
        xyz: [usize; 3],
        check: &mut Check<'_>,
    ) -> Result<Option<Plane>> {
        let key = Point { times, xyz };
        if let Some((prev, values)) = &self.point
            && *prev == key
        {
            return Ok(Some(values.clone()));
        }
        let mut out = vec![f32::NAN; key.times.len()];
        let complete = self.time_blocks(key.times.clone(), xyz, None, check, |at, rows| {
            out[at].copy_from_slice(&rows.values);
        })?;
        if !complete {
            return Ok(None);
        }
        let values: Plane = out.into();
        self.point = Some((key, values.clone()));
        Ok(Some(values))
    }

    pub(crate) fn time_section(
        &mut self,
        v: &View,
        m: &Meta,
        area: &[f64],
        times: Range<usize>,
        check: &mut Check<'_>,
    ) -> Result<Option<Layer>> {
        // 複数層を合わせた平均と明示面積は、通常の集計器で全標本をまとめる。
        if !area.is_empty()
            || !m.area.is_empty()
            || (!v.varies(Axis::Z) && matches!(v.pick(Axis::Z), Pick::Mean(..)))
            || times.len() != m.nt()
            || times.len() < 16
        {
            return Ok(None);
        }
        let plan = Plan::new(v, m)?;
        if plan.width > 32768 || plan.axis_len() > 100_000 {
            return Ok(None);
        }
        let levels = if v.varies(Axis::Z) {
            0..m.nz()
        } else {
            let z = v.pick(Axis::Z).first();
            z..z + 1
        };
        // 公開データ・再格子化など、部分読み非対応の入力で巨大な出力を先に確保しない。
        if self
            .reader
            .point_block(times.start..times.start + 1, levels.start, 0, 0)?
            .is_none()
        {
            return Ok(None);
        }
        let total = times.len() * levels.len();
        let mut values = vec![f32::NAN; total * plan.width];
        let mut samples = plan.average.then(|| vec![0; values.len()]);
        for (i, z) in levels.clone().enumerate() {
            let mut progress = |t, _| check(i * times.len() + t, total);
            let complete = self.time_blocks(
                times.clone(),
                [0, 0, z],
                Some(&plan),
                &mut progress,
                |at, rows| {
                    for (local_t, t) in at.enumerate() {
                        for j in 0..plan.width {
                            let src = local_t * plan.width + j;
                            let row = i * plan.width + j;
                            let dst = if v.axes[0] == Axis::Time {
                                row * times.len() + t
                            } else {
                                t * plan.width * levels.len() + row
                            };
                            values[dst] = rows.values[src];
                            if let Some(counts) = &mut samples {
                                counts[dst] = rows.samples[src]
                            }
                        }
                    }
                },
            )?;
            if !complete {
                return Ok(None);
            }
        }
        Ok(Some(Layer {
            var: v.var,
            values: values.into(),
            samples,
            ..Default::default()
        }))
    }

    fn time_blocks(
        &mut self,
        times: Range<usize>,
        [x, y, z]: [usize; 3],
        plan: Option<&Plan>,
        check: &mut Check<'_>,
        mut emit: impl FnMut(Range<usize>, Rows),
    ) -> Result<bool> {
        let n = times.len();
        let mut jobs: Vec<Job> = Vec::new();
        let mut budget = ReadBudget::new();
        let mut next = 0;
        let mut done = 0;
        let since = Instant::now();
        let width = (n / 16)
            .clamp(4, 128)
            .min((1 << 20) / plan.map_or(1, |p| p.width));
        // 1プロセスのライブラリ、チャンクキャッシュと圧縮・展開用領域の見積もり。
        let bytes = (96 << 20) + 16 * self.meta.nx() * self.meta.ny();
        while done < n {
            check(done, n)?;
            let target = budget.workers(jobs.len().max(1), bytes);
            // 短い処理は親だけで済ませる。残りが長く、CPU・メモリに余力があるときだけ増やす。
            let parallel = EXE.get().filter(|_| {
                target > 1
                    && since.elapsed() >= Duration::from_millis(200)
                    && (!jobs.is_empty() || n - next >= 32)
            });
            while next < n && jobs.len() < target {
                let count = if parallel.is_some() {
                    width
                } else {
                    width.min(if plan.is_some() { 4 } else { 16 })
                };
                let range = times.start + next..times.start + (next + count).min(n);
                let Some(block) = self.reader.point_block(range, z, x, y)? else {
                    return Ok(false);
                };
                let end = next + block.len();
                ensure!(end > next && end <= n, "時系列の範囲が不正です");
                if let Some(exe) = parallel {
                    let task = match plan {
                        None => Task::Point(block),
                        Some(p) => Task::Section(block, p.clone()),
                    };
                    jobs.push(Job::start(exe, &task, next).context("時系列の並列読み取り")?);
                } else {
                    let rows = match plan {
                        None => Rows::points(block.read()?),
                        Some(p) => p.read(&block)?,
                    };
                    emit(next..end, rows);
                    done += block.len();
                }
                next = end;
                if parallel.is_none() {
                    break;
                }
            }
            let mut finished = false;
            for i in (0..jobs.len()).rev() {
                if let Some(rows) = jobs[i].collect::<Rows>()? {
                    let range = jobs.swap_remove(i).range;
                    let len = range.len() * plan.map_or(1, |p| p.width);
                    ensure!(
                        rows.values.len() == len
                            && (plan.is_none_or(|p| !p.average) || rows.samples.len() == len),
                        "時系列の長さが一致しません"
                    );
                    done += range.len();
                    emit(range, rows);
                    finished = true;
                }
            }
            if !finished && !jobs.is_empty() {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        self.reads += n;
        Ok(true)
    }
}

#[cfg(test)]
#[test]
fn native_sections_match_full_planes_in_both_orders() -> Result<()> {
    use crate::view::{Axis::*, Pick::*};
    let mut source = crate::open_file(Path::new("src/nc/coords.nc"))?.remove(0);
    let times = 2..42;
    let m = crate::view::opened(&source.meta, times.clone());
    let mut fast = Store::new(
        crate::open_file(Path::new("src/nc/coords.nc"))?.remove(0),
        None,
    );
    for (axes, series) in [
        ([Time, Z], true),
        ([Lon, Time], false),
        ([Time, Lat], false),
        ([Z, Time], false),
    ] {
        let v = View {
            axes,
            series,
            picks: [Some(Mean(3, 1)), Some(Mean(0, 1)), None, None],
            ..Default::default()
        };
        let old = crate::reduce::slice(&v, std::slice::from_ref(&m), &[], &mut |t, z| {
            Ok(vec![Layer {
                values: source.read(t + times.start, z)?,
                ..Default::default()
            }])
        })?;
        let new = fast
            .time_section(&v, &m, &[], times.clone(), &mut |_, _| Ok(()))?
            .unwrap();
        assert_eq!(new.samples, old[0].samples);
        assert!(
            new.values
                .iter()
                .map(|x| x.to_bits())
                .eq(old[0].values.iter().map(|x| x.to_bits()))
        );
    }
    // 経度が緯度より先のファイルでも、子プロセスで読む時刻と軸順を保つ。
    let mut raw = crate::open_file(Path::new("tests/data/temp_6h.nc"))?.remove(0);
    let block = raw.reader.point_block(1..4, 1, 0, 0)?.unwrap();
    let mut t = 1;
    block.for_each_plane(|plane| {
        assert_eq!(plane, raw.read(t, 1)?.as_slice());
        t += 1;
        Ok(())
    })?;
    assert_eq!(t, 4);
    Ok(())
}
