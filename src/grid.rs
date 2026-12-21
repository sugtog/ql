//! 軸を一度だけ並べ替える。巨大な値配列は読み取った面だけを変換。
use crate::model::{Meta, Plane, Reader, Source};
use anyhow::{Result, ensure};

pub fn normalize(source: Source) -> Result<Source> {
    normalize_axes(source, false)
}

// ERA5 の時刻は period() が1時間ずつ生成する。共通軸を変数ごとに調べ直さない。
pub(crate) fn normalize_hourly(source: Source) -> Result<Source> {
    normalize_axes(source, true)
}

fn normalize_axes(source: Source, generated: bool) -> Result<Source> {
    let Source {
        mut meta,
        paths,
        reader,
    } = source;
    let (width, height) = (meta.nx(), meta.ny());
    ensure!(width > 0 && height > 0, "経度・緯度がありません");
    ensure!(
        meta.lat.iter().all(|y| (-90.00001..=90.00001).contains(y)),
        "緯度の範囲が不正です"
    );
    ensure!(
        meta.lon.iter().chain(&meta.levels).all(|x| x.is_finite()),
        "格子座標が欠測です"
    );
    let times = if generated {
        None
    } else {
        time_order(&meta.times)
    };
    let mut levels = by_value(&meta.levels);
    if meta.z_down {
        levels.reverse()
    }
    let rows = by_value(&meta.lat);
    let (cols, duplicates) = longitude_order(&mut meta)?;
    reorder(&mut meta.bounds_lon, &cols, width)?;
    for (&lon, p) in meta.lon.iter().zip(&mut meta.bounds_lon) {
        for v in p.iter_mut() {
            *v += 360. * ((lon - *v) / 360.).round()
        }
        p.sort_by(f64::total_cmp);
    }
    reorder(&mut meta.bounds_lat, &rows, height)?;
    reorder(&mut meta.bounds_z, &levels, levels.len())?;
    for pair in meta.bounds_lat.iter_mut().chain(&mut meta.bounds_z) {
        pair.sort_by(f64::total_cmp)
    }
    let time_len = meta.times.len();
    if let Some(order) = &times {
        let original = time_len;
        reorder(&mut meta.bounds_time, order, original)?;
        reorder(&mut meta.durations, order, original)?;
        meta.times = std::sync::Arc::new(order.iter().map(|&i| meta.times[i]).collect());
    } else {
        ensure!(
            meta.bounds_time.is_empty() || meta.bounds_time.len() == time_len,
            "座標と境界の長さが一致しません"
        );
        ensure!(
            meta.durations.is_empty() || meta.durations.len() == time_len,
            "座標と境界の長さが一致しません"
        );
    }
    reorder(&mut meta.levels, &levels, levels.len())?;
    reorder(&mut meta.lat, &rows, height)?;
    ensure!(
        (generated || distinct(&meta.times)) && distinct(&meta.levels) && distinct(&meta.lat),
        "{} の座標が重複しています",
        meta.name
    );
    if !meta.area.is_empty() {
        ensure!(
            meta.area.len() == width * height,
            "セル面積の形状が不正です"
        );
        meta.area = permute(&meta.area, &rows, &cols, width);
    }
    if levels.is_empty() {
        levels.push(0)
    }
    // ERA5 のように南北だけ反転する場合は、月・変数ごとの添字配列を残さない。
    let natural_lon = cols.iter().copied().eq(0..width);
    let order = if natural_lon && rows.iter().copied().eq(0..height) {
        Horizontal::Natural
    } else if natural_lon && rows.iter().copied().eq((0..height).rev()) {
        Horizontal::FlipLat
    } else {
        Horizontal::Reorder {
            rows,
            cols,
            duplicates,
        }
    };
    let inner = Ordered {
        reader,
        height,
        order,
        levels,
        times,
        time_count: meta.nt(),
        width,
    };
    Ok(Source {
        meta,
        paths,
        reader: Box::new(inner),
    })
}

fn by_value(a: &[f64]) -> Vec<usize> {
    let mut idx: Vec<_> = (0..a.len()).collect();
    idx.sort_by(|&i, &j| a[i].total_cmp(&a[j]));
    idx
}

type Duplicates = Vec<(usize, usize)>;

fn longitude_order(meta: &mut Meta) -> Result<(Vec<usize>, Duplicates)> {
    // [0°, 360°) で全ての差と継ぎ目が一致する全球格子は、並べ替え不要。
    let width = meta.nx();
    let step = 360. / width as f64;
    if width >= 2
        && step > 1e-8
        && meta.lon[0] >= 0.
        && meta.lon[width - 1] < 360.
        && meta.lon[0] + 360. - meta.lon[width - 1] == step
        && meta.lon.windows(2).all(|p| p[1] - p[0] == step)
    {
        meta.cyclic = true;
        return Ok(((0..width).collect(), vec![]));
    }
    let orig = &meta.lon;
    let degrees: Vec<_> = orig.iter().map(|v| v.rem_euclid(360.)).collect();
    let mut cols = by_value(&degrees);
    let mut duplicates = vec![];
    cols.dedup_by(|a, b| {
        let same = (degrees[*a] - degrees[*b]).abs() < 1e-8;
        if same {
            duplicates.push((*a, *b))
        }
        same
    });
    for &(i, j) in &duplicates {
        ensure!(
            ((orig[i] - orig[j]).abs() - 360.).abs() < 1e-6,
            "経度座標 {} が重複しています",
            orig[i]
        );
    }
    // 地域格子では最大の空白を切れ目にする。全球では 0° から東向き。
    let n = cols.len();
    let mut gaps = vec![degrees[cols[0]] + 360. - degrees[cols[n - 1]]];
    gaps.extend(cols.windows(2).map(|p| degrees[p[1]] - degrees[p[0]]));
    let seam = by_value(&gaps)[n - 1];
    let mut sorted = gaps.clone();
    sorted.sort_by(f64::total_cmp);
    let full_bounds: f64 = cols
        .iter()
        .filter_map(|&i| meta.bounds_lon.get(i))
        .map(|p| {
            let w = (p[1] - p[0]).abs().rem_euclid(360.);
            w.min(360. - w)
        })
        .sum();
    meta.cyclic = n >= 2
        && (meta.cyclic
            || (full_bounds - 360.).abs() < 1e-4
            || (!duplicates.is_empty() && gaps[seam] < 180.)
            || (gaps[seam] - 360. / n as f64).abs() < 1e-4_f64.max(sorted[n / 2] * 1e-5));
    if !meta.cyclic {
        cols.rotate_left(seam)
    }
    let start = degrees[cols[0]];
    meta.lon = cols
        .iter()
        .map(|&i| {
            if degrees[i] < start {
                degrees[i] + 360.
            } else {
                degrees[i]
            }
        })
        .collect();
    Ok((cols, duplicates))
}

fn time_order(times: &[crate::time::Stamp]) -> Option<Vec<usize>> {
    if times.windows(2).all(|pair| pair[0] <= pair[1]) {
        return None;
    }
    let mut order: Vec<_> = (0..times.len()).collect();
    order.sort_by_key(|&i| times[i]);
    Some(order)
}
fn distinct<T: PartialEq>(x: &[T]) -> bool {
    x.windows(2).all(|z| z[0] != z[1])
}
fn reorder<T: Copy>(x: &mut Vec<T>, idx: &[usize], original: usize) -> Result<()> {
    if !x.is_empty() {
        ensure!(x.len() == original, "座標と境界の長さが一致しません");
        *x = idx.iter().map(|&i| x[i]).collect()
    }
    Ok(())
}
fn permute<T: Copy>(x: &[T], rows: &[usize], cols: &[usize], width: usize) -> Vec<T> {
    let mut out = Vec::with_capacity(rows.len() * cols.len());
    let split = cols[0];
    let rotate = cols.len() == width && cols.iter().copied().eq((split..width).chain(0..split));
    for &j in rows {
        let row = &x[j * width..(j + 1) * width];
        if rotate {
            out.extend_from_slice(&row[split..]);
            out.extend_from_slice(&row[..split]);
        } else {
            out.extend(cols.iter().map(|&i| row[i]));
        }
    }
    out
}

enum Horizontal {
    Natural,
    FlipLat,
    Reorder {
        rows: Vec<usize>,
        cols: Vec<usize>,
        duplicates: Duplicates,
    },
}

struct Ordered {
    height: usize,
    reader: Box<dyn Reader>,
    order: Horizontal,
    levels: Vec<usize>,
    times: Option<Vec<usize>>,
    time_count: usize,
    width: usize,
}
fn flip_lat(values: &mut Plane, width: usize) {
    let n = values.len() / width;
    let (top, bottom) = std::sync::Arc::make_mut(values).split_at_mut(width * (n / 2));
    for (a, b) in top
        .chunks_exact_mut(width)
        .zip(bottom.rchunks_exact_mut(width))
    {
        a.swap_with_slice(b);
    }
}
impl Reader for Ordered {
    fn point_block(
        &mut self,
        times: std::ops::Range<usize>,
        z: usize,
        x: usize,
        y: usize,
    ) -> Result<Option<crate::nc::PointBlock>> {
        ensure!(
            !times.is_empty()
                && times.end <= self.time_count
                && z < self.levels.len()
                && x < self.width
                && y < self.height,
            "時系列の指定が範囲外です"
        );
        let (x, y) = match &self.order {
            Horizontal::Natural => (x, y),
            Horizontal::FlipLat => (x, self.height - 1 - y),
            Horizontal::Reorder {
                rows,
                cols,
                duplicates,
            } => {
                // 同じ経度の2列が完全に一致するかは通常の水平面で検証する。
                if !duplicates.is_empty() {
                    return Ok(None);
                }
                (cols[x], rows[y])
            }
        };
        let times = match &self.times {
            Some(indices) => crate::model::contiguous_times(indices, times)?,
            None => times,
        };
        let mut block = self.reader.point_block(times, self.levels[z], x, y)?;
        if let Some(b) = &mut block {
            match &self.order {
                Horizontal::Natural => {}
                Horizontal::FlipLat => b.order[1] = (0..self.height).rev().collect(),
                Horizontal::Reorder { rows, cols, .. } => b.order = [cols.clone(), rows.clone()],
            }
        }
        Ok(block)
    }

    fn read_rows(
        &mut self,
        t: usize,
        z: usize,
        rows: std::ops::Range<usize>,
    ) -> Result<Option<Plane>> {
        ensure!(
            t < self.time_count
                && z < self.levels.len()
                && !rows.is_empty()
                && rows.end <= self.height,
            "範囲外の緯度行です"
        );
        let time = self.times.as_ref().map_or(t, |times| times[t]);
        let native = match self.order {
            Horizontal::Reorder { .. } => return Ok(None),
            Horizontal::Natural => rows.clone(),
            Horizontal::FlipLat => self.height - rows.end..self.height - rows.start,
        };
        let Some(mut values) = self.reader.read_rows(time, self.levels[z], native)? else {
            return Ok(None);
        };
        ensure!(
            values.len() == self.width * rows.len(),
            "緯度行の長さが一致しません"
        );
        if matches!(self.order, Horizontal::FlipLat) {
            flip_lat(&mut values, self.width);
        }
        Ok(Some(values))
    }
    fn source_part(&self, t: usize, z: usize) -> Option<&[std::path::PathBuf]> {
        let time = match &self.times {
            Some(times) => *times.get(t)?,
            None if t < self.time_count => t,
            None => return None,
        };
        self.reader.source_part(time, *self.levels.get(z)?)
    }
    fn read(&mut self, t: usize, z: usize) -> Result<Plane> {
        ensure!(
            t < self.time_count && z < self.levels.len(),
            "時刻または層が範囲外です"
        );
        let source_time = self.times.as_ref().map_or(t, |times| times[t]);
        let mut v = self.reader.read(source_time, self.levels[z])?;
        ensure!(
            v.len() == self.width * self.height,
            "水平面と軸の大きさが一致しません"
        );
        let (rows, cols, duplicates) = match &self.order {
            Horizontal::Natural => return Ok(v),
            Horizontal::FlipLat => {
                flip_lat(&mut v, self.width);
                return Ok(v);
            }
            Horizontal::Reorder {
                rows,
                cols,
                duplicates,
            } => (rows, cols, duplicates),
        };
        for &(i, j) in duplicates {
            for row in v.chunks_exact(self.width) {
                ensure!(
                    row[i] == row[j] || (row[i].is_nan() && row[j].is_nan()),
                    "同じ経度を表す2列の値が一致しません"
                );
            }
        }
        Ok(permute(&v, rows, cols, self.width).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::Meta, time::Stamp};

    struct Values(Vec<f32>);
    impl Reader for Values {
        fn read(&mut self, t: usize, z: usize) -> Result<Plane> {
            Ok(self
                .0
                .iter()
                .map(|v| v + (100 * t + 10 * z) as f32)
                .collect::<Vec<_>>()
                .into())
        }
    }
    fn source(lon: &[f64], vals: &[f32]) -> Source {
        let meta = Meta {
            lon: lon.to_vec(),
            lat: vec![70., -10.],
            levels: vec![850., 1000.],
            z_down: true,
            times: vec![
                Stamp {
                    year: 2020,
                    ..Stamp::default()
                },
                Stamp {
                    year: 2019,
                    ..Stamp::default()
                },
            ]
            .into(),
            ..Meta::default()
        };
        Source {
            meta,
            paths: vec![],
            reader: Box::new(Values(vals.to_vec())),
        }
    }
    #[test]
    fn sorted_time_axis_keeps_identity_mapping() {
        let times = [
            Stamp {
                year: 2019,
                ..Stamp::default()
            },
            Stamp {
                year: 2020,
                ..Stamp::default()
            },
        ];
        assert!(time_order(&times).is_none());
        assert_eq!(time_order(&[times[1], times[0]]), Some(vec![1, 0]));

        let mut input = source(&[0.], &[3., 4.]);
        input.meta.times = times.to_vec().into();
        let mut hourly = source(&[0.], &[3., 4.]);
        hourly.meta.times = input.meta.times.clone();
        let mut hourly = normalize_hourly(hourly).unwrap();
        let mut normalized = normalize(input).unwrap();
        assert!(std::sync::Arc::ptr_eq(
            &hourly.meta.times,
            &normalized.meta.times
        ));
        for t in 0..2 {
            assert_eq!(hourly.read(t, 0).unwrap(), normalized.read(t, 0).unwrap());
        }
        assert_eq!(&**normalized.read(0, 0).unwrap(), &[14., 13.]);
        assert_eq!(&**normalized.read(1, 0).unwrap(), &[114., 113.]);
    }
    #[test]
    fn north_to_south_keeps_middle_row_and_shared_values() -> Result<()> {
        struct Shared(Plane);
        impl Reader for Shared {
            fn read(&mut self, _: usize, _: usize) -> Result<Plane> {
                Ok(self.0.clone())
            }
        }
        let raw: Plane = vec![1., 2., 3., 4., 5., 6.].into();
        let mut input = source(&[0., 1.], &[]);
        input.reader = Box::new(Shared(raw.clone()));
        input.meta.lat = vec![70., 0., -70.];
        let mut normalized = normalize(input)?;
        assert_eq!(&**normalized.read(0, 0)?, &[5., 6., 3., 4., 1., 2.]);
        assert_eq!(&**raw, &[1., 2., 3., 4., 5., 6.]);
        Ok(())
    }

    #[test]
    fn regular_world_still_checks_seam_and_bounds() -> Result<()> {
        let mut world = source(&[45., 135., 225., 315.], &[]);
        world.meta.bounds_lon = vec![[0., 90.], [90., 180.], [180., 270.], [270., 360.]];
        let grid = normalize(world)?.meta;
        assert!(grid.cyclic);
        assert_eq!(grid.lon, [45., 135., 225., 315.]);
        assert_eq!(grid.bounds_lon[3], [270., 360.]);
        assert!(!normalize(source(&[45., 135., 225.], &[]))?.meta.cyclic);
        assert!(normalize(source(&[45., 135., 135., 315.], &[])).is_err());
        Ok(())
    }

    #[test]
    fn orientation() {
        let mut s = normalize(source(
            &[-180., -90., 0., 90.],
            &[0., 1., 2., 3., 4., 5., 6., 7.],
        ))
        .unwrap();
        assert_eq!(s.meta.lon, [0., 90., 180., 270.]);
        assert!(s.meta.cyclic);
        assert_eq!(s.meta.times[0].year, 2019);
        assert_eq!(s.meta.levels, [1000., 850.]);
        assert_eq!(
            &**s.read(0, 0).unwrap(),
            &[116., 117., 114., 115., 112., 113., 110., 111.]
        );
    }
    #[test]
    fn crossing_and_duplicate() {
        let s = normalize(source(&[-5., 0., 5.], &[])).unwrap();
        assert_eq!(s.meta.lon, [355., 360., 365.]);
        assert!(!s.meta.cyclic);
        let mut s = normalize(source(
            &[0., 120., 240., 360.],
            &[1., 2., 3., 1., 4., 5., 6., 4.],
        ))
        .unwrap();
        assert_eq!(s.meta.nx(), 3);
        assert_eq!(s.read(1, 1).unwrap().len(), 6);
        let mut bad = normalize(source(
            &[0., 120., 240., 360.],
            &[1., 2., 3., 0., 4., 5., 6., 4.],
        ))
        .unwrap();
        assert!(bad.read(1, 1).is_err());
    }
}
