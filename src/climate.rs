//! 対象日時と同じ月・日・時刻の多年平均。各格子で気候値・偏差を求めてから断面を作る。
mod cycle;
mod daily;
pub use daily::worker;
mod field;

use crate::{
    engine::Check,
    model::Meta,
    store::Store,
    time::Stamp,
    view::{Axis, Layer, Operation, Pick, View},
};
use anyhow::{Context, Result, ensure};
use cycle::Cycle;
use field::Field;
use std::{
    collections::{BTreeMap, HashMap, hash_map::Entry},
    f64::consts::PI,
    sync::{Arc, LazyLock},
};

const BUDGET: usize = 128 * 1024 * 1024;
const HALF: usize = 60;
const TAPS: usize = HALF * 2 + 1;

// kochi の低域通過 Lanczos と同じ重み。遮断周期60日、窓の半幅60日。
static KERNEL: LazyLock<[f64; TAPS]> = LazyLock::new(|| {
    let sinc = |x: f64| {
        if x == 0. {
            1.
        } else {
            (PI * x).sin() / (PI * x)
        }
    };
    let weights: [f64; TAPS] = std::array::from_fn(|i| {
        let k = i as f64 - HALF as f64;
        sinc(2. * k / 60.) * sinc(k / (HALF + 1) as f64)
    });
    let sum = weights.iter().sum::<f64>();
    weights.map(|w| w / sum)
});

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
struct Target {
    var: usize,
    other: Option<usize>,
}

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
struct Key {
    target: Target,
    z: usize,
    slot: usize,
    smooth: bool,
}

/// 同じ月日・時刻をまとめて走査し、他の年でも同じ気候値を使う。
/// 元の時刻列は変えない。時間平均は隣り合う窓どうしで標本を再利用する。
pub fn scan_order(v: &View, m: &Meta, nt: usize) -> Vec<usize> {
    let mut order: Vec<_> = (0..nt).collect();
    if nt > 1
        && v.op != Operation::Raw
        && !v.axes.contains(&Axis::Time)
        && matches!(v.pick(Axis::Time), Pick::Point(_))
    {
        order.sort_by_key(|&i| {
            let t = m.times[i];
            (t.month, t.day, t.hour, t.minute, t.second)
        });
    }
    order
}

/// 気候値だけを保持し、異なる年の同じ日や偏差の計算に再利用する。
/// 参照先を入れ替えた場合は clear する。
#[derive(Default)]
pub struct Climate {
    baseline: [i32; 2],
    indices: HashMap<Target, Arc<Cycle>>,
    fields: HashMap<Key, (Arc<Field>, u64)>,
    order: BTreeMap<u64, Key>,
    age: u64,
    bytes: usize,
}

impl Climate {
    pub fn clear(&mut self) {
        *self = Self::default()
    }

    pub fn evaluate(
        &mut self,
        stores: &mut [Store],
        v: &View,
        when: Stamp,
        z: usize,
        check: &mut Check<'_>,
    ) -> Result<Vec<Layer>> {
        self.evaluate_with_observations(stores, None, v, when, z, check)
    }

    /// 一部だけ開いた日や月では、偏差の実値に開いていない時刻を混ぜない。
    pub(crate) fn evaluate_with_observations(
        &mut self,
        stores: &mut [Store],
        mut observed: Option<&mut [Store]>,
        v: &View,
        when: Stamp,
        z: usize,
        check: &mut Check<'_>,
    ) -> Result<Vec<Layer>> {
        ensure!(v.op != Operation::Raw, "気候値または偏差を選択してください");
        if self.baseline != v.baseline {
            self.clear();
            self.baseline = v.baseline;
        }
        let ids = v.layers();
        let mut out: Vec<Layer> = vec![];
        // 風の2成分は同じ観測を同時に集計する。
        let targets = ids.len() - usize::from(v.wind.is_some());
        let mut done = 0;
        for &var in &ids {
            if out.iter().any(|l| l.var == var) {
                continue;
            }
            let target = match v.wind {
                Some([u, w]) if var == u || var == w => Target {
                    var: u,
                    other: Some(w),
                },
                _ => Target { var, other: None },
            };
            let cycle = match self.indices.entry(target) {
                Entry::Occupied(e) => e.get().clone(),
                Entry::Vacant(e) => {
                    let c = Cycle::new(stores, target, v.baseline)
                        .with_context(|| format!("変数 {}", stores[target.var].meta.name))?;
                    e.insert(Arc::new(c)).clone()
                }
            };
            check(done, targets)?;
            if v.smooth {
                cycle
                    .validate_smoothing()
                    .with_context(|| format!("変数 {}", stores[var].meta.name))?;
            }
            let leap = cycle.interpolate(when);
            let mut at = |date, part| {
                self.field(
                    stores,
                    &cycle,
                    Key {
                        target,
                        z,
                        slot: cycle.slot(date),
                        smooth: v.smooth,
                    },
                    &mut |i, n| {
                        if targets > 1 {
                            check(done, targets)
                        } else if leap {
                            check(part, 2)
                        } else {
                            check(i, n)
                        }
                    },
                )
            };
            let mean = if leap {
                // 2月29日は年周期から除外し、平滑化後の2月28日と3月1日で復元する。
                let feb = at(Stamp { day: 28, ..when }, 0)?;
                let mar = at(
                    Stamp {
                        month: 3,
                        day: 1,
                        ..when
                    },
                    1,
                )?;
                let mut leap = feb.as_ref().clone();
                leap.add_delta(&mar, &feb, 0.5);
                if cycle.direction {
                    leap.normalize()
                }
                Arc::new(leap)
            } else {
                at(when, 0)?
            };
            done += 1;
            out.extend(mean.output(
                observed.as_deref_mut().unwrap_or(stores),
                &cycle,
                when,
                z,
                v.op == Operation::Anomaly,
            )?);
        }
        out.sort_by_key(|l| ids.iter().position(|&id| id == l.var));
        Ok(out)
    }

    fn field(
        &mut self,
        stores: &mut [Store],
        cycle: &Cycle,
        key: Key,
        check: &mut Check<'_>,
    ) -> Result<Arc<Field>> {
        if let Some((field, age)) = self.fields.get_mut(&key) {
            self.order.remove(age);
            self.age += 1;
            *age = self.age;
            self.order.insert(self.age, key);
            return Ok(field.clone());
        }
        if !key.smooth {
            let mean = Arc::new(Field::mean(cycle, stores, key.slot, key.z, check)?);
            self.remember(key, mean.clone());
            return Ok(mean);
        }
        // 小さい格子は平滑化前の窓を保持する。窓が入らない場合は、複数日の
        // 加重和を同時に更新し、日付が1日進むたびの121日分の読み直しを避ける。
        let n_values = if cycle.direction || cycle.target.other.is_some() {
            2
        } else {
            1
        };
        let bytes = cycle.n * (size_of::<u16>() + n_values * size_of::<f64>());
        let capacity = BUDGET / bytes;
        let reuse = capacity >= TAPS + 2;
        let block = if reuse {
            1
        } else {
            (capacity / 2).clamp(1, 16)
        };
        let first = key.slot / block * block;
        let n = block.min(cycle.days - first);
        if !reuse {
            // 窓の原点、加算中の面、各出力日の加重和を置く領域を空ける。
            self.reserve((n + 2) * bytes);
        }
        // 進捗は平滑化に使う日数で数える。各年の読み込み中も中止を受け付ける。
        let days = n + 2 * HALF;
        // 原点の日を先に、その後は窓の左端から順に処理する。
        let slots: Vec<_> = std::iter::once(first)
            .chain(
                (0..days)
                    .filter(|&k| k != HALF)
                    .map(|k| (first + cycle.days + k - HALF) % cycle.days),
            )
            .collect();
        let mut window = (!reuse).then(|| daily::Window::new(bytes));
        let mut daily = |step: usize| {
            let slot = slots[step];
            check(step, days)?;
            if let Some(window) = &mut window
                && let Some(field) =
                    window.next(cycle, stores, &slots[step..], key.z, &mut || {
                        check(step, days)
                    })?
            {
                return Ok(Arc::new(field));
            }
            let check = &mut |_, _| check(step, days);
            if reuse {
                self.field(
                    stores,
                    cycle,
                    Key {
                        slot,
                        smooth: false,
                        ..key
                    },
                    check,
                )
            } else {
                Field::mean(cycle, stores, slot, key.z, check).map(Arc::new)
            }
        };
        let origin = daily(0)?;
        let mut sums = vec![origin.as_ref().clone(); n];
        for k in 0..days {
            if k == HALF {
                continue;
            }
            let day = daily(k + usize::from(k < HALF))?;
            for (j, sum) in sums
                .iter_mut()
                .enumerate()
                .take(k + 1)
                .skip(k.saturating_sub(2 * HALF))
            {
                sum.add_delta(&day, &origin, KERNEL[k - j])
            }
        }
        let mut selected = None;
        for (j, mut sum) in sums.into_iter().enumerate() {
            if cycle.direction {
                sum.normalize()
            }
            let slot = first + j;
            let result = Arc::new(sum);
            if slot == key.slot {
                selected = Some(result.clone())
            }
            self.remember(Key { slot, ..key }, result);
        }
        selected.context("平滑化する日付が範囲外です")
    }

    fn reserve(&mut self, size: usize) {
        while self.bytes > BUDGET.saturating_sub(size) {
            let (_, old) = self.order.pop_first().unwrap();
            self.bytes -= self.fields.remove(&old).unwrap().0.bytes()
        }
    }
    fn remember(&mut self, key: Key, field: Arc<Field>) {
        let size = field.bytes();
        if size > BUDGET {
            return;
        }
        if let Some((prev, age)) = self.fields.remove(&key) {
            self.order.remove(&age);
            self.bytes -= prev.bytes();
        }
        self.reserve(size);
        self.age += 1;
        self.order.insert(self.age, key);
        self.fields.insert(key, (field, self.age));
        self.bytes += size;
    }
}

#[cfg(test)]
mod tests;
