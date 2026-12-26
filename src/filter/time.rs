//! 1時刻だけ描くときは、格子点ごとにフィルター全体を計算する必要がない。
//! 有効期間が同じ点に対して重みを共有し、元の面を一度ずつ積算する。
use super::{
    Check, Meta, Method, Plane, TimeFilter, butterworth, lanczos, periods_in_samples,
    validate_time_grid,
};
use anyhow::{Context, Result, ensure};
use rayon::prelude::*;
use std::collections::HashMap;

// ARCO ERA5 の時刻間隔は1時間。全時刻表を展開せず取得規模を見積もる。
pub(crate) fn hourly_radius(filter: &TimeFilter) -> usize {
    let first = filter.cutoff / 3600.;
    let second = filter.second.map(|s| s / 3600.);
    match filter.method {
        Method::Lanczos => lanczos::half_width(second.unwrap_or(first)),
        Method::Butterworth => {
            butterworth::Design::new(filter.pass, first, second).map_or(0, |plan| plan.radius())
        }
    }
}

enum Response {
    Lanczos(Vec<f64>),
    Butterworth(butterworth::Design),
}
impl Response {
    fn radius(&self) -> usize {
        match self {
            Self::Lanczos(k) => k.len() / 2,
            Self::Butterworth(d) => d.radius(),
        }
    }

    fn weights(&self, len: usize, target: usize) -> Result<Vec<f64>> {
        let mut w = vec![0.; len];
        match self {
            Self::Lanczos(kernel) => {
                let first = target as isize - (kernel.len() / 2) as isize;
                for (i, &k) in kernel.iter().enumerate() {
                    let j = lanczos::reflect_index(first + i as isize, 0, len - 1);
                    w[j] += k;
                }
            }
            Self::Butterworth(design) => {
                // 往復フィルターの周期畳み込み行列は対称。target に置いた
                // インパルスへの応答を元の標本に折り返すと、その行が得られる。
                let period = (2 * (len - 1)).max(1);
                let mut impulse = vec![0.; period];
                impulse[target] = 1.;
                design.circular(&mut impulse);
                w.copy_from_slice(&impulse[..len]);
                for i in len..period {
                    w[period - i] += impulse[i];
                }
                ensure!(
                    w.iter().all(|v| v.is_finite()),
                    "non-finite Butterworth response"
                );
            }
        }
        Ok(w)
    }
}

// 空間方向に分割しても、各点の積算順と f64 精度は保つ。
// 欠測があれば下の連続区間ごとの処理に戻り、同じ入力面を再利用する。
fn weighted_sum(samples: &[Plane], weights: &[f64], n: usize) -> Option<Plane> {
    // 256 MiB 以上の入力を積算する時だけ、効率コアも使えるようにする。
    // 通常の描画用ワーカーと環境変数で指定した並列度は変えない。
    if n.saturating_mul(samples.len()) < 64 * 1024 * 1024 {
        return sum_tiles(samples, weights, n);
    }
    static WORKERS: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
    let pool = WORKERS.get_or_init(|| {
        let threads = std::thread::available_parallelism().ok()?.get().min(6);
        if threads <= rayon::current_num_threads()
            || std::env::var_os("RAYON_NUM_THREADS").is_some()
        {
            return None;
        }
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("viloka-sum-{i}"))
            .start_handler(|_| crate::runtime::interactive(false))
            .build()
            .ok()
    });
    let sum = || sum_tiles(samples, weights, n);
    match pool {
        Some(p) => p.install(sum),
        None => sum(),
    }
}
fn sum_tiles(samples: &[Plane], weights: &[f64], n: usize) -> Option<Plane> {
    const BLOCK: usize = 32_768;
    let mut output = vec![0_f32; n];
    let finite = output
        .par_chunks_mut(BLOCK)
        .enumerate()
        .all(|(chunk, dst)| {
            let start = chunk * BLOCK;
            let mut tile = [0_f64; BLOCK];
            let sums = &mut tile[..dst.len()];
            // 4 時刻ずつ読み、格子ごとの加算順序と精度を保ったまま作業配列の往復を減らす。
            const STRIDE: usize = 4;
            let (groups, tail) = samples.as_chunks::<STRIDE>();
            let (blocks, rest) = weights.as_chunks::<STRIDE>();
            for (planes, w) in groups.iter().zip(blocks) {
                let rows = planes
                    .each_ref()
                    .map(|data| &data[start..start + dst.len()]);
                for (i, sum) in sums.iter_mut().enumerate() {
                    for k in 0..STRIDE {
                        *sum += w[k] * f64::from(rows[k][i]);
                    }
                }
            }
            for (data, &weight) in tail.iter().zip(rest) {
                for (sum, &value) in sums.iter_mut().zip(&data[start..start + dst.len()]) {
                    *sum += weight * f64::from(value);
                }
            }
            let mut ok = true;
            for (d, &sum) in dst.iter_mut().zip(sums.iter()) {
                ok &= sum.is_finite();
                *d = sum as f32;
            }
            ok
        });
    finite.then(|| output.into())
}

// 同一格子の重ね描きでは全成分が同じ時刻・応答を使う。
pub(crate) struct Window {
    target: usize,
    start: usize,
    end: usize,
    n: usize,
    response: Response,
    weights: Vec<f64>,
}

impl Window {
    pub(crate) fn new(filter: &TimeFilter, meta: &Meta, target: usize, arco: bool) -> Result<Self> {
        // ARCO の座標は Dataset::period が連続する毎正時として生成済み。
        // ファイル入力では間隔を検査し、時刻の抜けをまたがない。
        let grid = (!arco).then(|| validate_time_grid(meta)).transpose()?;
        let nt = meta.times.len();
        ensure!(nt >= 2, "time filtering needs at least two samples");
        ensure!(target < nt, "time index out of range");
        let (first, second) = periods_in_samples(filter, grid.as_ref().map_or(3600., |g| g.dt))?;
        let response = match filter.method {
            Method::Lanczos => Response::Lanczos(lanczos::kernel(filter.pass, first, second)?),
            Method::Butterworth => {
                Response::Butterworth(butterworth::Design::new(filter.pass, first, second)?)
            }
        };
        let radius = response.radius();
        let contiguous = |i: usize| {
            grid.as_ref()
                .is_none_or(|g| g.coords[i] - g.coords[i - 1] < 1.5 * g.dt)
        };
        let start = (target.saturating_sub(radius) + 1..=target)
            .rev()
            .find(|&i| !contiguous(i))
            .unwrap_or(target.saturating_sub(radius));
        let stop = target.saturating_add(radius).min(nt - 1);
        let end = (target + 1..=stop)
            .find(|&i| !contiguous(i))
            .unwrap_or(stop + 1);
        let weights = response.weights(end - start, target - start)?;
        let n = meta.nx() * meta.ny();
        ensure!(n > 0, "time filtering needs a horizontal grid");
        Ok(Self {
            target,
            start,
            end,
            n,
            response,
            weights,
        })
    }
    pub(crate) fn times(&self) -> std::ops::Range<usize> {
        self.start..self.end
    }
    pub(crate) fn fits(&self, bytes: usize) -> bool {
        self.times()
            .len()
            .saturating_mul(self.n)
            .saturating_mul(size_of::<f32>())
            <= bytes
    }
    pub(crate) fn apply(
        &self,
        read: impl FnMut(usize) -> Result<Plane>,
        check: &mut Check<'_>,
        keep: bool,
    ) -> Result<Plane> {
        self.apply_at(read, check, keep, None)
    }

    // 空間演算がなければ先に格子点を選べる。欠測の処理・積算順は全面と共通。
    pub(crate) fn apply_at(
        &self,
        mut read: impl FnMut(usize) -> Result<Plane>,
        check: &mut Check<'_>,
        keep: bool,
        points: Option<&[u32]>,
    ) -> Result<Plane> {
        let Self {
            target,
            start,
            end,
            n: cells,
            ref response,
            ref weights,
        } = *self;
        if let Some(indices) = points {
            ensure!(
                indices.iter().all(|&i| (i as usize) < cells),
                "grid point out of bounds"
            );
        }
        let n = points.map_or(cells, <[u32]>::len);
        let mut read_plane = |t: usize| {
            let p = read(t).with_context(|| format!("reading time sample {t}"))?;
            ensure!(p.len() == cells, "plane size does not match metadata");
            Ok::<_, anyhow::Error>(match points {
                None => p,
                Some(indices) => indices
                    .iter()
                    .map(|&i| p[i as usize])
                    .collect::<Vec<_>>()
                    .into(),
            })
        };
        let mut samples = Vec::new();
        if keep {
            for t in start..end {
                check(t - start, end - start)?;
                samples.push(read_plane(t)?);
            }
            if let Some(values) = weighted_sum(&samples, weights, n) {
                check(end - start - 1, end - start)?;
                return Ok(values);
            }
        }
        let mut plane = |t: usize| {
            check(t - start, end - start)?;
            match samples.get(t - start) {
                Some(data) => Ok(data.clone()),
                None => read_plane(t),
            }
        };
        let mut sums = vec![0.; n];
        let mut gaps = None;
        for (t, &weight) in (start..end).zip(weights) {
            let data = plane(t)?;
            for (sum, &x) in sums.iter_mut().zip(data.iter()) {
                *sum += weight * f64::from(x);
            }
            if data.iter().any(|v| !v.is_finite()) {
                let limits = gaps.get_or_insert_with(|| vec![(start, end); n]);
                for (bounds, &x) in limits.iter_mut().zip(data.iter()) {
                    if !x.is_finite() {
                        if t < target {
                            bounds.0 = t + 1;
                        } else {
                            bounds.1 = bounds.1.min(t);
                        }
                    }
                }
            }
        }
        // 海陸マスクのように対象時刻も欠測の点はここで確定。一時的な欠測の
        // 影響を受ける点だけ、直近の欠測までを有効区間として重みを作り直す。
        if let Some(limits) = gaps {
            let mut groups = HashMap::<_, Vec<usize>>::new();
            for (i, (a, b)) in limits.into_iter().enumerate() {
                if b == target {
                    sums[i] = f64::NAN;
                } else if (a, b) != (start, end) {
                    groups.entry((a, b)).or_default().push(i);
                    sums[i] = 0.;
                }
            }
            // 有効期間が格子点ごとに違っても重みの一時領域は約16 MiBずつに分ける。
            let mut remaining = groups.into_iter();
            loop {
                let (mut lo, mut hi, mut count) = (end, start, 0);
                let mut batch = vec![];
                for ((a, b), ids) in remaining.by_ref() {
                    batch.push((a, response.weights(b - a, target - a)?, ids));
                    lo = lo.min(a);
                    hi = hi.max(b);
                    count += b - a;
                    if count >= 2 * 1024 * 1024 {
                        break;
                    }
                }
                if batch.is_empty() {
                    break;
                }
                for t in lo..hi {
                    let data = plane(t)?;
                    for (a, weights, ids) in &batch {
                        if let Some(&w) = weights.get(t.wrapping_sub(*a)) {
                            for &i in ids {
                                sums[i] += w * f64::from(data[i]);
                            }
                        }
                    }
                }
            }
        }
        Ok(sums
            .into_iter()
            .map(|v| v as f32)
            .collect::<Vec<_>>()
            .into())
    }
}

/// 点の時系列と、残りの軸を点で固定した時間断面。点の抽出と時間
/// フィルターは交換できるため、必要な断面だけを保持して全時刻を一度で処理する。
pub(crate) fn section(
    filter: &TimeFilter,
    meta: &Meta,
    time_first: bool,
    values: &mut [f32],
    check: &mut Check<'_>,
) -> Result<()> {
    let grid = validate_time_grid(meta)?;
    let (first, second) = periods_in_samples(filter, grid.dt)?;
    let nt = grid.coords.len();
    let count = values.len() / nt;
    let mut stops = (1..nt)
        .filter(|&i| grid.coords[i] - grid.coords[i - 1] > 1.5 * grid.dt)
        .collect::<Vec<_>>();
    stops.push(nt);
    let mut line = vec![0.; nt];
    for i in 0..count {
        check(i, count)?;
        let at = |t| {
            if time_first {
                i * nt + t
            } else {
                t * count + i
            }
        };
        for (t, x) in line.iter_mut().enumerate() {
            *x = f64::from(values[at(t)]);
        }
        let mut start = 0;
        for &end in &stops {
            super::filter_runs(
                &mut line[start..end],
                filter.method,
                filter.pass,
                first,
                second,
                false,
            )?;
            start = end;
        }
        for (t, x) in line.iter().enumerate() {
            values[at(t)] = *x as f32;
        }
    }
    Ok(())
}

#[test]
fn tiled_sums_preserve_each_cells_time_order() {
    // 最後の空間タイル、時間窓の端数、重みがゼロの欠測を含める。
    let n = 32_768 + 7;
    let weights = [1., 1., -1., 0., -0.7, 1.03, -0.3, 0.19];
    let mut data = (0..weights.len())
        .map(|t| {
            let plane = (0..n)
                .map(|i| match t {
                    0 | 2 => 1.0e16,
                    _ => ((i + t) % 193) as f32 / 37.,
                })
                .collect::<Vec<_>>();
            Plane::new(plane)
        })
        .collect::<Vec<_>>();
    for m in 4..=8 {
        let result = sum_tiles(&data[..m], &weights[..m], n).unwrap();
        for (i, value) in result.iter().enumerate() {
            let mut expected = 0.;
            for t in 0..m {
                expected += weights[t] * f64::from(data[t][i]);
            }
            assert_eq!(value.to_bits(), (expected as f32).to_bits());
        }
    }
    std::sync::Arc::make_mut(&mut data[3])[n - 1] = f32::NAN;
    assert!(sum_tiles(&data, &weights, n).is_none());
}
