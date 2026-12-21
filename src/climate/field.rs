//! 多年平均と周期フィルターで共有する倍精度の1面。ベクトルは共通マスクを使う。
use super::{Cycle, Target};
use crate::{engine::Check, model::Plane, store::Store, time::Stamp, view::Layer};
use anyhow::{Context, Result};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Field {
    x: Vec<f64>,
    y: Vec<f64>,
    count: Vec<u16>,
}
impl Target {
    fn read(
        self,
        stores: &mut [Store],
        (i, j): (usize, usize),
        z: usize,
    ) -> Result<(Plane, Option<Plane>)> {
        let mut read = |id: usize, t| {
            let store = &mut stores[id];
            let z = if store.meta.levels.is_empty() { 0 } else { z };
            store.read_for_display(t, z)
        };
        Ok((
            read(self.var, i)?,
            self.other.map(|id| read(id, j)).transpose()?,
        ))
    }
}

impl Field {
    pub(super) fn new(n: usize, pair: bool) -> Self {
        Self {
            x: vec![0.; n],
            y: if pair { vec![0.; n] } else { vec![] },
            count: vec![0; n],
        }
    }
    pub fn bytes(&self) -> usize {
        (self.x.len() + self.y.len()) * size_of::<f64>() + self.count.len() * size_of::<u16>()
    }
    pub fn mean(
        c: &Cycle,
        stores: &mut [Store],
        slot: usize,
        z: usize,
        check: &mut Check<'_>,
    ) -> Result<Self> {
        let mut mean = Self::new(c.n, c.direction || c.target.other.is_some());
        if let Some(samples) = c.slots.get(&slot) {
            for (k, &position) in samples.iter().enumerate() {
                check(k, samples.len())?;
                let (a, b) = c.target.read(stores, position, z)?;
                mean.push(&a, b.as_deref().map(Vec::as_slice), c.direction);
            }
        }
        mean.finish(c.direction);
        Ok(mean)
    }

    pub(super) fn push(&mut self, a: &[f32], b: Option<&[f32]>, direction: bool) {
        if let Some(b) = b {
            for (i, (&u, &v)) in a.iter().zip(b.iter()).enumerate() {
                if u.is_finite() && v.is_finite() {
                    self.x[i] += f64::from(u);
                    self.y[i] += f64::from(v);
                    self.count[i] += 1;
                }
            }
        } else {
            for (i, &x) in a.iter().enumerate() {
                if !x.is_finite() {
                    continue;
                }
                if direction {
                    let (sin, cos) = f64::from(x).to_radians().sin_cos();
                    self.x[i] += cos;
                    self.y[i] += sin;
                } else {
                    self.x[i] += f64::from(x);
                }
                self.count[i] += 1;
            }
        }
    }

    pub(super) fn finish(&mut self, direction: bool) {
        for values in [&mut self.x, &mut self.y] {
            for (value, &n) in values.iter_mut().zip(&self.count) {
                *value = if n >= 2 {
                    *value / f64::from(n)
                } else {
                    f64::NAN
                }
            }
        }
        if direction {
            self.normalize();
        }
    }

    /// 風向は合成方向が不定なら欠測。日別方向を平滑化するときも各日を等しく扱う。
    pub fn normalize(&mut self) {
        for (x, y) in self.x.iter_mut().zip(&mut self.y) {
            let length = x.hypot(*y);
            if length > 1e-12 {
                *x /= length;
                *y /= length;
            } else {
                *x = f64::NAN;
                *y = f64::NAN;
            }
        }
    }

    /// 日別気候値が欠測なら、対応する窓全体を欠測とする。年数は窓内の最少値。
    pub fn add_delta(&mut self, day: &Self, origin: &Self, weight: f64) {
        // 窓内の1日を基準にして差を畳み込み、定数場の偏差を厳密に0に保つ。
        for ((total, x), x0) in self.x.iter_mut().zip(&day.x).zip(&origin.x) {
            *total += weight * (x - x0)
        }
        for ((total, y), y0) in self.y.iter_mut().zip(&day.y).zip(&origin.y) {
            *total += weight * (y - y0)
        }
        for (min, n) in self.count.iter_mut().zip(&day.count) {
            *min = (*min).min(*n)
        }
    }

    pub fn output(
        &self,
        stores: &mut [Store],
        c: &Cycle,
        when: Stamp,
        z: usize,
        anomaly: bool,
    ) -> Result<Vec<Layer>> {
        let (a, b) = if anomaly {
            let locate = |id: usize| {
                stores[id]
                    .meta
                    .times
                    .binary_search(&when)
                    .ok()
                    .with_context(|| {
                        format!("{} に {} の実値がありません", stores[id].meta.name, when)
                    })
            };
            let i = locate(c.target.var)?;
            let j = c.target.other.map(locate).transpose()?.unwrap_or(0);
            let (a, b) = c.target.read(stores, (i, j), z)?;
            (Some(a), b)
        } else {
            (None, None)
        };
        let mut x = Vec::with_capacity(c.n);
        let mut y = Vec::new();
        if c.target.other.is_some() {
            y.reserve_exact(c.n)
        }
        for i in 0..c.n {
            let mut cx = self.x[i];
            if c.direction {
                cx = self.y[i].atan2(cx).to_degrees().rem_euclid(360.);
            }
            if let Some(a) = &a {
                cx = f64::from(a[i]) - cx;
                if c.direction {
                    cx = (cx + 180.).rem_euclid(360.) - 180.;
                }
            } else if c.direction && cx as f32 == 360. {
                cx = 0.
            }
            if c.target.other.is_some() {
                let mut cy = self.y[i];
                if let Some(b) = &b {
                    cy = f64::from(b[i]) - cy
                }
                if !cx.is_finite() || !cy.is_finite() {
                    cx = f64::NAN;
                    cy = f64::NAN
                }
                y.push(cy as f32);
            }
            x.push(cx as f32)
        }
        let make = |var, values: Vec<f32>| Layer {
            var,
            values: values.into(),
            counts: Some(self.count.clone()),
            reference_years: c.years.clone(),
            years: Some([c.years[0], *c.years.last().unwrap()]),
            ..Default::default()
        };
        let mut layers = vec![make(c.target.var, x)];
        if let Some(id) = c.target.other {
            layers.push(make(id, y))
        }
        Ok(layers)
    }
}
