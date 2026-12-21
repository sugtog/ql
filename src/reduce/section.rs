//! 時刻ごとに独立な断面。面積の重み、欠測、風向の平均は通常の集計と共通にする。
use super::{Axis, Kind, Layer, Mean, Meta, Sample, View, averaging, classify, select};
use crate::nc::PointBlock;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct Plan {
    cols: Vec<Sample>,
    rows: Vec<Sample>,
    pub width: usize,
    pub average: bool,
    direction: bool,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Rows {
    pub values: Vec<f32>,
    pub samples: Vec<u32>,
}
impl Rows {
    pub fn points(values: Vec<f32>) -> Self {
        Self {
            values,
            samples: vec![],
        }
    }
}
impl Plan {
    pub fn new(v: &View, m: &Meta) -> Result<Self> {
        let cols = select(v, m, Axis::Lon, 1, false)?;
        let rows = select(v, m, Axis::Lat, 1, false)?;
        let width = if v.varies(Axis::Lon) {
            m.nx()
        } else if v.varies(Axis::Lat) {
            m.ny()
        } else {
            1
        };
        Ok(Self {
            cols,
            rows,
            width,
            average: averaging(v, Axis::Lon) || averaging(v, Axis::Lat),
            direction: classify(m) == Kind::Direction,
        })
    }

    pub fn axis_len(&self) -> usize {
        self.cols.len() + self.rows.len()
    }

    pub fn read(&self, block: &PointBlock) -> Result<Rows> {
        let x: Vec<_> = self.cols.iter().map(|p| p.index).collect();
        let y: Vec<_> = self.rows.iter().map(|p| p.index).collect();
        let n = block.len();
        ensure!(
            (1..=32768).contains(&self.width)
                && self.width * n <= 1 << 20
                && !x.is_empty()
                && !y.is_empty(),
            "断面の形状が不正です"
        );
        let size = n * self.width;
        let mut values = vec![f32::NAN; size];
        let mut mean = self.average.then(|| Mean::new(size, self.direction));
        let mut offset = 0;
        block.for_each_window(Some([&x, &y]), |plane| {
            for (iy, row) in self.rows.iter().enumerate() {
                for (ix, col) in self.cols.iter().enumerate() {
                    let v = plane[iy * x.len() + ix];
                    if v.is_finite() {
                        let i = offset + row.offset + col.offset;
                        if let Some(acc) = &mut mean {
                            acc.add(i, f64::from(v), col.weight * row.weight)
                        } else {
                            values[i] = v;
                        }
                    }
                }
            }
            offset += self.width;
            Ok(())
        })?;
        Ok(if let Some(acc) = mean {
            let mut layer = Layer::default();
            acc.finish(&mut layer, false);
            Rows {
                values: Arc::unwrap_or_clone(layer.values),
                samples: layer.samples.unwrap(),
            }
        } else {
            Rows::points(values)
        })
    }
}
