//! 親が統計索引を管理し、長い未読区間だけ別プロセスで展開する。
use super::{
    Stats, Store, disk,
    point::{EXE, Job, Task},
};
use crate::{engine::Check, nc::PointBlock, runtime::ReadBudget};
use anyhow::{Result, ensure};
use std::{ops::Range, time::Duration};

pub(super) fn statistics(block: &PointBlock) -> Result<Vec<Stats>> {
    let mut out = Vec::with_capacity(block.len());
    block.for_each_plane(|values| {
        out.push(Stats::plane(values));
        Ok(())
    })?;
    Ok(out)
}

impl Store {
    /// 索引にも表示用のメモリにもない、同じファイルの連続した時刻だけを渡す。
    fn missing_block(&mut self, range: Range<usize>, z: usize) -> Result<Option<PointBlock>> {
        if range.len() < 4
            || self.planes.data.contains_key(&(range.start, z, None))
            || self.cached_stats(range.start, z)?.is_some()
        {
            return Ok(None);
        }
        let Some(block) = self.reader.point_block(range.clone(), z, 0, 0)? else {
            return Ok(None);
        };
        if block.len() < 4 {
            return Ok(None);
        }
        for t in range.start + 1..range.start + block.len() {
            if self.planes.data.contains_key(&(t, z, None)) || self.cached_stats(t, z)?.is_some() {
                if t - range.start < 4 {
                    return Ok(None);
                }
                return self.reader.point_block(range.start..t, z, 0, 0);
            }
        }
        Ok(Some(block))
    }

    pub(crate) fn stats_range(
        &mut self,
        times: Range<usize>,
        z: usize,
        budget: &mut ReadBudget,
        check: &mut Check<'_>,
    ) -> Result<Stats> {
        let mut total = Stats::default();
        let mut jobs: Vec<Job> = Vec::new();
        let mut next = times.start;
        let bytes = (96 << 20) + 16 * self.meta.nx() * self.meta.ny();
        let width = (times.len() / 12).clamp(16, 128);
        // 子の完了順に関係なく、元の時刻順に集約する。
        for t in times.clone() {
            let mut progress = || check(t - times.start, times.len());
            progress()?;
            // 終盤だけ子を起動するのは避ける。余力の計測は同じ要求の次の層にも引き継ぐ。
            if let Some(exe) = EXE
                .get()
                .filter(|_| !jobs.is_empty() || times.end - t >= 32)
            {
                next = next.max(t);
                loop {
                    let target = budget.workers(jobs.len().max(1), bytes);
                    while target > 1 && jobs.len() < target && next < times.end {
                        let range = next..(next + width).min(times.end);
                        let Some(block) = self.missing_block(range, z)? else {
                            break;
                        };
                        let job = Job::start(exe, &Task::Stats(block), next)?;
                        next = job.range.end;
                        jobs.push(job);
                    }
                    if !jobs.iter().any(|job| job.range.start == t) {
                        break;
                    }
                    let active = jobs.len();
                    for i in (0..jobs.len()).rev() {
                        if let Some(stats) = jobs[i].collect::<Vec<Stats>>()? {
                            let range = jobs.swap_remove(i).range;
                            ensure!(
                                stats.len() == range.len(),
                                "水平面の統計の件数が一致しません"
                            );
                            self.reads += range.len();
                            for (at, s) in range.zip(stats) {
                                let (part, key) = self.entry(at, z);
                                part.values.insert(
                                    key,
                                    disk::Record {
                                        stats: s,
                                        color: None,
                                    },
                                );
                                part.dirty = true;
                            }
                        }
                    }
                    if active == jobs.len() {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    progress()?;
                }
            }
            total.merge(self.stats(t, z)?);
        }
        Ok(total)
    }
}

#[test]
fn split_at_cached_planes_and_preserve_the_exact_statistics() -> Result<()> {
    let mut e = crate::engine::Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let store = &mut e.stores[0];
    let block = store.missing_block(0..8, 1)?.unwrap();
    let stats = statistics(&block)?;
    assert_eq!(stats.len(), 8);
    for (t, s) in stats.iter().enumerate() {
        assert_eq!(*s, Stats::plane(&store.reader.read(t, 1)?));
    }
    store.read_for_display(5, 1)?;
    assert_eq!(store.missing_block(0..8, 1)?.unwrap().len(), 5);
    store.stats(4, 1)?;
    assert_eq!(store.missing_block(0..8, 1)?.unwrap().len(), 4);
    let mut expected = Stats::default();
    for s in &stats[1..7] {
        expected.merge(*s);
    }
    for _ in 0..2 {
        assert_eq!(
            store.stats_range(1..7, 1, &mut ReadBudget::new(), &mut |_, _| Ok(()))?,
            expected
        );
        assert_eq!(store.reads(), 6);
    }
    Ok(())
}
