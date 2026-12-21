//! 4次 Butterworth の二次セクションを往復適用する。
//! 全球の経度は周期境界、その他は両端を二重に数えない偶対称拡張とする。
//! 固定長のパディングに頼らず、拡張後の一周期で初期・終端状態を一致させる。

use super::Pass;
use anyhow::{Context, Result, ensure};
use std::f64::consts::PI;

#[derive(Clone, Copy)]
struct Section {
    b0: f64,
    b1: f64,
    a1: f64,
    a2: f64,
}

impl Section {
    fn new(k: f64, damping: f64, high: bool) -> Self {
        // k = tan(π/P) は双一次変換で遮断周期 P を保つための補正。
        let norm = 1. / (1. + k * damping + k * k);
        let b0 = if high { norm } else { k * k * norm };
        Self {
            b0,
            b1: if high { -2. * b0 } else { 2. * b0 },
            a1: 2. * (k * k - 1.) * norm,
            a2: (1. - k * damping + k * k) * norm,
        }
    }

    #[inline]
    fn step(self, x: f64, state: &mut [f64; 2]) -> f64 {
        let y = self.b0 * x + state[0];
        *state = [
            self.b1 * x - self.a1 * y + state[1],
            self.b0 * x - self.a2 * y,
        ];
        y
    }

    fn periodic(self, line: &mut [f64]) {
        // 1 周後の状態は M^n s + b。M の列とゼロ初期値の応答 b を同時に求める。
        let (mut p, mut q, mut b) = (1., 0., [0., 0.]);
        for &x in line.iter() {
            (p, q) = (-self.a1 * p - self.a2 * q, p);
            self.step(x, &mut b);
        }
        // M^n = [[p, q], [-a2*q, p+a1*q]]。 (I - M^n)s = b。
        let (a, c, d) = (1. - p, self.a2 * q, 1. - p - self.a1 * q);
        let det = a * d + c * q;
        let mut state = [(d * b[0] + q * b[1]) / det, (a * b[1] - c * b[0]) / det];
        for x in line {
            *x = self.step(*x, &mut state);
        }
    }
}

pub(super) struct Design {
    stages: Vec<(f64, bool, [Section; 2])>,
}
impl Design {
    pub(super) fn new(pass: Pass, first: f64, second: Option<f64>) -> Result<Self> {
        ensure!(
            first.is_finite() && first > 2.,
            "cutoff period must exceed two grid steps"
        );
        let stage = |period: f64, high| {
            let k = (PI / period).tan();
            let sections = [3., 1.].map(|m| Section::new(k, 2. * (m * PI / 8.).sin(), high));
            (k, high, sections)
        };
        let mut stages = Vec::with_capacity(2);
        if pass == Pass::Bandpass {
            let long = second.context("bandpass needs two cutoffs")?;
            ensure!(
                long.is_finite() && long > first,
                "bandpass cutoffs must be ordered"
            );
            stages.push(stage(long, true));
        }
        stages.push(stage(first, pass == Pass::Highpass));
        Ok(Self { stages })
    }

    /// 最も減衰の遅い極も r^n ≦ exp(-28) になるまで両側を読む。
    pub(super) fn radius(&self) -> usize {
        self.stages
            .iter()
            .flat_map(|(_, _, s)| s)
            .map(|s| {
                if s.a2 >= 1. {
                    usize::MAX
                } else {
                    (-56. / s.a2.ln()).ceil() as usize
                }
            })
            .max()
            .unwrap()
    }

    pub(super) fn circular(&self, data: &mut [f64]) {
        for &(k, high, sections) in &self.stages {
            let n = data.len() as f64;
            // 短い連続区間で通過域が直流またはナイキスト成分に限られる極限。
            // 他成分の利得が倍精度の丸め以下になるときは特異な初期条件を解かない。
            let dc_only = k * n < 0.01;
            if dc_only || k > 100. * n {
                let signs = |i: usize| {
                    if dc_only || i.is_multiple_of(2) {
                        1.
                    } else {
                        -1.
                    }
                };
                let retained = if dc_only || data.len().is_multiple_of(2) {
                    data.iter()
                        .enumerate()
                        .map(|(i, x)| x * signs(i))
                        .sum::<f64>()
                        / n
                } else {
                    0.
                };
                for (i, x) in data.iter_mut().enumerate() {
                    let y = retained * signs(i);
                    *x = if dc_only == high { *x - y } else { y };
                }
                continue;
            }
            for _ in 0..2 {
                for s in sections {
                    s.periodic(data);
                }
                data.reverse();
            }
        }
    }
}

/// 非周期の有効区間を x0, x1, …, xN, x(N−1), …, x1 に拡張して往復する。
pub(super) fn line(
    values: &[f64],
    pass: Pass,
    first: f64,
    second: Option<f64>,
    periodic: bool,
) -> Result<Vec<f64>> {
    let design = Design::new(pass, first, second)?;
    let mut out = values.to_vec();
    if !periodic && out.len() > 2 {
        out.extend(values[1..values.len() - 1].iter().rev());
    }
    if !out.is_empty() {
        design.circular(&mut out);
    }
    out.truncate(values.len());
    ensure!(
        out.iter().all(|x| x.is_finite()),
        "non-finite Butterworth response"
    );
    Ok(out)
}
