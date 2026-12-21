//! 平滑化の各日は独立に読める。年を足す順番とフィルターの計算順は変えない。
use super::{Cycle, Field};
use crate::{
    nc::PointBlock,
    runtime::ReadBudget,
    store::{
        Store,
        point::{EXE, Job, LIMIT, codec},
    },
};
use anyhow::{Result, ensure};
use bincode::Options;
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, time::Duration};

#[derive(Serialize, Deserialize)]
struct Day {
    n: usize,
    direction: bool,
    samples: Vec<(PointBlock, Option<PointBlock>)>,
}

impl Day {
    fn plan(c: &Cycle, stores: &mut [Store], slot: usize, z: usize) -> Result<Option<Self>> {
        let Some(years) = c.slots.get(&slot) else {
            return Ok(None);
        };
        let mut block = |id: usize, t: usize| {
            let store = &mut stores[id];
            let z = if store.meta.levels.is_empty() { 0 } else { z };
            store.reader.point_block(t..t + 1, z, 0, 0)
        };
        let mut samples = Vec::with_capacity(years.len());
        for &(i, j) in years {
            let Some(a) = block(c.target.var, i)? else {
                return Ok(None);
            };
            let b = if let Some(id) = c.target.other {
                let Some(b) = block(id, j)? else {
                    return Ok(None);
                };
                Some(b)
            } else {
                None
            };
            samples.push((a, b));
        }
        Ok(Some(Self {
            n: c.n,
            direction: c.direction,
            samples,
        }))
    }

    fn mean(self) -> Result<Field> {
        let wind = self.samples.first().is_some_and(|s| s.1.is_some());
        ensure!(
            self.n <= LIMIT as usize / 10 && self.samples.len() <= u16::MAX as usize,
            "気候値の標本数が多すぎます"
        );
        let mut sum = Field::new(self.n, wind || self.direction);
        for (a, b) in self.samples {
            ensure!(
                a.len() == 1 && b.is_some() == wind && b.as_ref().is_none_or(|w| w.len() == 1),
                "日別気候値の入力面が不正です"
            );
            a.for_each_plane(|u| {
                ensure!(u.len() == self.n, "気候値の格子が一致しません");
                if let Some(b) = &b {
                    b.for_each_plane(|v| {
                        ensure!(v.len() == self.n, "風の格子が一致しません");
                        sum.push(u, Some(v), false);
                        Ok(())
                    })?;
                } else {
                    sum.push(u, None, self.direction);
                }
                Ok(())
            })?;
        }
        sum.finish(self.direction);
        Ok(sum)
    }
}

pub fn worker() -> Result<()> {
    let day: Day = codec().deserialize_from(std::io::stdin().lock())?;
    let result = day.mean().map_err(|e| format!("{e:#}"));
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    codec().serialize_into(&mut out, &result)?;
    std::io::Write::flush(&mut out)?;
    Ok(())
}

pub(super) struct Window {
    budget: ReadBudget,
    jobs: VecDeque<Job>,
    bytes: usize,
}

impl Window {
    pub fn new(bytes: usize) -> Self {
        Self {
            budget: ReadBudget::new(),
            jobs: VecDeque::new(),
            bytes,
        }
    }

    /// 先読みの数は利用可能なCPU・メモリに合わせる。未対応の入力は通常の平均に戻す。
    pub fn next(
        &mut self,
        c: &Cycle,
        stores: &mut [Store],
        slots: &[usize],
        z: usize,
        check: &mut impl FnMut() -> Result<()>,
    ) -> Result<Option<Field>> {
        let Some(exe) = EXE.get() else {
            return Ok(None);
        };
        // 子のチャンクキャッシュと展開する格子、親子が同時に保持する日別の積算面。
        let workers = self.budget.workers(
            self.jobs.len().max(1),
            (96 << 20) + c.n * 16 + self.bytes * 3,
        );
        if workers > 1 && self.bytes + 3 * c.n + 128 < LIMIT as usize {
            for &slot in slots.iter().take(workers).skip(self.jobs.len()) {
                check()?;
                let Some(day) = Day::plan(c, stores, slot, z)? else {
                    break;
                };
                let data = codec().serialize(&day)?;
                self.jobs
                    .push_back(Job::spawn(exe, "__climate", &data, slot..slot + 1)?);
            }
        }
        let Some(mut job) = self.jobs.pop_front() else {
            return Ok(None);
        };
        loop {
            check()?;
            if let Some(field) = job.collect::<Field>()? {
                ensure!(field.bytes() == self.bytes, "気候値の格子が一致しません");
                return Ok(Some(field));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn worker_and_plain_reader_match_for_both_wind_components() -> Result<()> {
    use super::Target;
    let input = || -> Result<Store> {
        let src = crate::open_file(std::path::Path::new("tests/data/temp_6h.nc"))?.remove(0);
        Ok(Store::new(src, None))
    };
    let mut stores = [input()?, input()?];
    let mut c = Cycle::new(
        &stores,
        Target {
            var: 0,
            other: Some(1),
        },
        [2022, 2023],
    )?;
    // 試験用に時刻の組を指定し、異なる標本の2成分を同じ順序で集計する。
    c.slots.insert(0, vec![(0, 1), (3, 2), (5, 7)]);
    let day = Day::plan(&c, &mut stores, 0, 1)?.unwrap();
    let expected = Field::mean(&c, &mut stores, 0, 1, &mut |_, _| Ok(()))?;
    let decoded: Day = codec().deserialize(&codec().serialize(&day)?)?;
    assert_eq!(
        codec().serialize(&decoded.mean()?)?,
        codec().serialize(&expected)?
    );
    Ok(())
}
