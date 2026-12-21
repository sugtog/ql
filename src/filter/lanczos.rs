//! Symmetric finite-impulse-response Lanczos filters.
//!
//! The kernel is defined in cycles per sample.  A low-pass filter with period
//! `p` has `fc = 1 / p`, and the other responses are formed from that
//! low-pass response.  The symmetric kernel is applied about the requested
//! sample, so it has zero phase (unlike a causal running filter).

use anyhow::{Result, ensure};
use std::f64::consts::PI;

use super::Pass;

/// Three-cutoff-period half-width.  This is deliberately a function of the
/// requested cutoff rather than a fixed number of samples so that the same
/// command has the same spectral definition at different cadences.
pub fn half_width(period_samples: f64) -> usize {
    (3.0 * period_samples).ceil().max(1.0) as usize
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1.0e-14 {
        1.0
    } else {
        (PI * x).sin() / (PI * x)
    }
}

fn lowpass(period_samples: f64, half: usize) -> Vec<f64> {
    let fc = 1.0 / period_samples;
    let mut kernel = Vec::with_capacity(2 * half + 1);
    for k in -(half as isize)..=(half as isize) {
        let kf = k as f64;
        kernel.push(sinc(2.0 * fc * kf) * sinc(kf / (half + 1) as f64));
    }
    let sum = kernel.iter().sum::<f64>();
    kernel.iter_mut().for_each(|x| *x /= sum);
    kernel
}

/// Return a centered, zero-phase kernel for a period-domain pass type.
/// `first` and `second` are periods in samples, with `first < second` for a
/// band pass.  A period is used rather than a frequency because this is what
/// the user-facing `10d`/`300km` syntax describes.
pub fn kernel(pass: Pass, first: f64, second: Option<f64>) -> Result<Vec<f64>> {
    ensure!(
        first.is_finite() && first > 2.0,
        "cutoff must be above Nyquist"
    );
    let (a, b) = match pass {
        Pass::Bandpass => {
            let b = second.ok_or_else(|| anyhow::anyhow!("bandpass needs two cutoffs"))?;
            ensure!(
                b.is_finite() && b > first,
                "bandpass cutoffs must be ordered"
            );
            (first, b)
        }
        _ => (first, first),
    };
    let half_a = half_width(a);
    let half_b = half_width(b);
    let half = half_a.max(half_b);
    ensure!(half <= 500_000, "Lanczos cutoff window is too large");
    let lp_a = lowpass(a, half);
    let lp_b = if pass == Pass::Bandpass {
        Some(lowpass(b, half))
    } else {
        None
    };
    let mut out = vec![0.0; 2 * half + 1];
    for i in 0..out.len() {
        out[i] = match pass {
            Pass::Lowpass => lp_a[i],
            Pass::Highpass => f64::from(i == half) - lp_a[i],
            // Periods are ordered short -> long.  LP(short) - LP(long)
            // therefore retains frequencies between the two cutoffs.
            Pass::Bandpass => lp_a[i] - lp_b.as_ref().unwrap()[i],
        };
    }
    Ok(out)
}

pub(super) fn reflect_index(i: isize, start: usize, end: usize) -> usize {
    let n = end - start + 1;
    if n <= 1 {
        return start;
    }
    let period = 2 * (n - 1);
    let mut r = (i - start as isize).rem_euclid(period as isize);
    if r >= n as isize {
        r = period as isize - r;
    }
    start + r as usize
}

/// 周期（または偶対称拡張の周期）に長いカーネルを折り畳む。
/// 1タップごとに連続する要素を積算し、各画素での剰余算を避ける。
pub(super) fn line(
    values: &[f64],
    pass: Pass,
    first: f64,
    second: Option<f64>,
    cyclic: bool,
) -> Result<Vec<f64>> {
    let n = values.len();
    if n <= 1 {
        return Ok(values
            .iter()
            .map(|&v| if pass == Pass::Lowpass { v } else { 0. })
            .collect());
    }
    let period = if cyclic { n } else { 2 * (n - 1) };
    // 短い緯線では km 指定が数十万格子に相当する。最も長い非定常波の
    // 周期の128倍を超えると、直流以外の応答はほぼゼロになる。
    let dc = 128. * period as f64;
    if first >= dc {
        // 鏡映周期では両端を1回、内部を2回ずつ数える。
        let mut sum = values.iter().sum::<f64>();
        if !cyclic {
            sum += values[1..n - 1].iter().sum::<f64>();
        }
        let mean = sum / period as f64;
        return Ok(values
            .iter()
            .map(|&x| match pass {
                Pass::Lowpass => mean,
                Pass::Highpass => x - mean,
                Pass::Bandpass => 0.,
            })
            .collect());
    }
    let half = half_width(second.unwrap_or(first).min(dc));
    let (weights, origin) = if 2 * half + 1 > period {
        // 全タップを生成せず、対称性を使って一周期に直接積算する。
        let folded = |p: f64| {
            if p >= dc {
                return vec![1. / period as f64; period];
            }
            let mut w = vec![0.; period];
            w[0] = 1.;
            for j in 1..=half {
                let x = j as f64;
                let coefficient = sinc(2. * x / p) * sinc(x / (half + 1) as f64);
                let i = j % period;
                w[i] += coefficient;
                w[if i == 0 { 0 } else { period - i }] += coefficient;
            }
            let sum = w.iter().sum::<f64>();
            w.iter_mut().for_each(|v| *v /= sum);
            w
        };
        let mut weights = folded(first);
        match pass {
            Pass::Lowpass => (),
            Pass::Highpass => {
                weights.iter_mut().for_each(|v| *v = -*v);
                weights[0] += 1.;
            }
            Pass::Bandpass => {
                let long = second.ok_or_else(|| anyhow::anyhow!("bandpass needs two cutoffs"))?;
                for (a, b) in weights.iter_mut().zip(folded(long)) {
                    *a -= b;
                }
            }
        }
        (weights, 0)
    } else {
        (kernel(pass, first, second)?, period - half)
    };
    let padded = (origin..origin + n + weights.len() - 1)
        .map(|j| {
            let i = j % period;
            values[if i < n { i } else { period - i }]
        })
        .collect::<Vec<_>>();
    let mut out = vec![0.; n];
    for (offset, w) in weights.into_iter().enumerate() {
        for (y, &x) in out.iter_mut().zip(&padded[offset..]) {
            *y += w * x;
        }
    }
    Ok(out)
}
