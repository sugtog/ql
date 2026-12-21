//! 軸の座標だけを結合し、値は必要なファイルの1面にアクセスする。
use super::{Meta, Source};
use crate::model::{Plane, Reader};
use crate::time::Stamp;
use anyhow::{Result, ensure};
use std::collections::BTreeMap;
use std::path::PathBuf;

struct Part {
    // 同じ層の月別ファイルが時刻順なら、ファイルごとの終端だけで検索できる。
    end: usize,
    paths: Vec<PathBuf>,
    reader: Box<dyn Reader>,
    levels: Vec<f64>,
}

struct Row {
    duration: Option<f64>,
    bounds: Option<[f64; 2]>,
    // 同時刻に異なる層を収録するファイル番号と、それぞれのローカル時刻。
    references: Vec<(usize, usize)>,
}

type Rows = BTreeMap<Option<Stamp>, Row>;

struct Group {
    meta: Meta,
    parts: Vec<Part>,
    rows: Rows,
    conflict: Option<PathBuf>,
}

#[derive(Default)]
pub(super) struct Groups(Vec<Group>);

impl Groups {
    pub fn add(&mut self, source: Source, warnings: &mut Vec<String>) {
        let Source {
            meta,
            paths,
            reader,
        } = source;
        let mut part = Part {
            end: meta.nt(),
            paths,
            reader,
            levels: meta.levels.clone(),
        };
        let mut conflict = None;
        for group in &mut self.0 {
            if !same_series(&group.meta, &meta) {
                continue;
            }

            if group.rows.is_empty() {
                if !meta.times.is_empty()
                    && group.meta.times.last() < meta.times.first()
                    && group.meta.levels == meta.levels
                    && group.meta.bounds_z == meta.bounds_z
                {
                    std::sync::Arc::make_mut(&mut group.meta.times)
                        .extend(meta.times.iter().copied());
                    group.meta.bounds_time.extend(meta.bounds_time);
                    group.meta.durations.extend(meta.durations);
                    part.end = group.meta.times.len();
                    group.parts.push(part);
                    return;
                }
                // 順不同や別々の気圧面が後から来たときだけ時刻別索引へ移行する。
                let mut begin = 0;
                for (i, item) in group.parts.iter().enumerate() {
                    index(&mut group.rows, &group.meta, i, begin..item.end);
                    begin = item.end;
                }
            }
            if let Some(i) = group.conflicts(&meta) {
                let a = group.parts[i].paths.first().cloned().unwrap_or_default();
                let b = part.paths.first().cloned().unwrap_or_default();
                if conflict.is_none() {
                    warnings.push(format!(
                        "{} の時刻・層または区間が競合します。{} と {} から選択してください。",
                        meta.name,
                        a.display(),
                        b.display()
                    ));
                }
                group.conflict.get_or_insert(a);
                conflict = Some(b);
                continue;
            }
            index(&mut group.rows, &meta, group.parts.len(), 0..meta.nt());
            group.parts.push(part);
            group.add_levels(&meta);
            return;
        }
        self.0.push(Group {
            meta,
            parts: vec![part],
            rows: BTreeMap::new(),
            conflict,
        });
    }

    pub fn finish(self) -> Vec<Source> {
        self.0.into_iter().map(Group::finish).collect()
    }
}

pub(super) fn same_series(a: &Meta, b: &Meta) -> bool {
    a.name == b.name
        && a.variant == b.variant
        && a.standard_name == b.standard_name
        && (!a.standard_name.is_empty() || a.long_name == b.long_name)
        && a.units == b.units
        && a.calendar == b.calendar
        && a.cell_methods == b.cell_methods
        && a.times.is_empty() == b.times.is_empty()
        && a.bounds_time.is_empty() == b.bounds_time.is_empty()
        && a.durations.is_empty() == b.durations.is_empty()
        && a.z_unit == b.z_unit
        && a.z_down == b.z_down
        && a.levels.is_empty() == b.levels.is_empty()
        && a.bounds_z.is_empty() == b.bounds_z.is_empty()
        && a.lon == b.lon
        && a.lat == b.lat
        && a.cyclic == b.cyclic
        && a.bounds_lon == b.bounds_lon
        && a.bounds_lat == b.bounds_lat
        && a.area == b.area
}

fn index(rows: &mut Rows, meta: &Meta, part: usize, range: std::ops::Range<usize>) {
    for (local_t, t) in range.enumerate() {
        rows.entry(meta.times.get(t).copied())
            .or_insert_with(|| Row {
                duration: meta.durations.get(t).copied(),
                bounds: meta.bounds_time.get(t).copied(),
                references: vec![],
            })
            .references
            .push((part, local_t));
    }
}

impl Group {
    fn conflicts(&self, m: &Meta) -> Option<usize> {
        if !m.bounds_z.is_empty() {
            for (k, &lev) in m.levels.iter().enumerate() {
                if let Some(j) = self.meta.levels.iter().position(|&z| z == lev)
                    && m.bounds_z[k] != self.meta.bounds_z[j]
                {
                    return self.parts.iter().position(|p| p.levels.contains(&lev));
                }
            }
        }
        for t in 0..m.nt() {
            let Some(row) = self.rows.get(&m.times.get(t).copied()) else {
                continue;
            };
            for &(i, _) in &row.references {
                let levels = &self.parts[i].levels;
                if row.duration != m.durations.get(t).copied()
                    || row.bounds != m.bounds_time.get(t).copied()
                    || levels.is_empty()
                    || m.levels.iter().any(|z| levels.contains(z))
                {
                    return Some(i);
                }
            }
        }
        None
    }

    fn add_levels(&mut self, m: &Meta) {
        for (j, &lev) in m.levels.iter().enumerate() {
            let position = self.meta.levels.binary_search_by(|z| {
                if m.z_down {
                    lev.total_cmp(z)
                } else {
                    z.total_cmp(&lev)
                }
            });
            if let Err(i) = position {
                self.meta.levels.insert(i, lev);
                if let Some(bounds) = m.bounds_z.get(j) {
                    self.meta.bounds_z.insert(i, *bounds);
                }
            }
        }
    }

    fn finish(mut self) -> Source {
        let mut meta = self.meta;
        if let Some(path) = self.conflict {
            if !meta.variant.is_empty() {
                meta.variant.push_str(", ");
            }
            meta.variant.push_str(&path.to_string_lossy());
        }
        if self.parts.len() == 1 {
            let part = self.parts.pop().unwrap();
            return Source {
                meta,
                paths: part.paths,
                reader: part.reader,
            };
        }
        if !self.rows.is_empty() {
            std::sync::Arc::make_mut(&mut meta.times).clear();
            meta.bounds_time.clear();
            meta.durations.clear();
        }
        let mut rows = Vec::with_capacity(self.rows.len());
        for (time, row) in self.rows {
            if let Some(time) = time {
                std::sync::Arc::make_mut(&mut meta.times).push(time);
            }
            if let Some(duration) = row.duration {
                meta.durations.push(duration);
            }
            if let Some(bounds) = row.bounds {
                meta.bounds_time.push(bounds);
            }
            rows.push(row.references);
        }
        let paths = self
            .parts
            .iter()
            .flat_map(|p| p.paths.iter().cloned())
            .collect();
        let reader = Box::new(Merged {
            nt: meta.nt(),
            size: meta.nx() * meta.ny(),
            levels: meta.levels.clone(),
            rows,
            parts: self.parts,
            missing: None,
        });
        Source {
            meta,
            paths,
            reader,
        }
    }
}

struct Merged {
    nt: usize,
    size: usize,
    levels: Vec<f64>,
    rows: Vec<Vec<(usize, usize)>>,
    parts: Vec<Part>,
    missing: Option<Plane>,
}

impl Merged {
    fn locate(&self, t: usize, z: usize) -> Option<(usize, usize, usize)> {
        if self.rows.is_empty() {
            if t >= self.nt || z >= self.levels.len().max(1) {
                return None;
            }
            let i = self.parts.partition_point(|p| p.end <= t);
            let start = if i == 0 { 0 } else { self.parts[i - 1].end };
            return Some((i, t - start, z));
        }
        for &(i, local_t) in self.rows.get(t)? {
            if self.levels.is_empty() && z == 0 {
                return Some((i, local_t, 0));
            }
            let level = self.levels.get(z)?;
            if let Some(local_z) = self.parts[i].levels.iter().position(|lev| lev == level) {
                return Some((i, local_t, local_z));
            }
        }
        None
    }
}

impl Reader for Merged {
    fn point_block(
        &mut self,
        times: std::ops::Range<usize>,
        z: usize,
        x: usize,
        y: usize,
    ) -> Result<Option<crate::nc::PointBlock>> {
        ensure!(
            !times.is_empty() && times.end <= self.nt && z < self.levels.len().max(1),
            "時系列の指定が範囲外です"
        );
        let Some((i, first, level)) = self.locate(times.start, z) else {
            return Ok(None);
        };
        let n = times
            .enumerate()
            .take_while(|&(k, t)| self.locate(t, z) == Some((i, first + k, level)))
            .count();
        self.parts[i]
            .reader
            .point_block(first..first + n, level, x, y)
    }

    fn read(&mut self, t: usize, z: usize) -> Result<Plane> {
        ensure!(
            t < self.nt && z < self.levels.len().max(1),
            "時刻・層の範囲外です。t={t}, z={z}"
        );
        if let Some((i, local_t, local_z)) = self.locate(t, z) {
            self.parts[i].reader.read(local_t, local_z)
        } else {
            // ある層にだけ存在しない時刻を、隣り合う時刻から補間しない。
            Ok(self
                .missing
                .get_or_insert_with(|| vec![f32::NAN; self.size].into())
                .clone())
        }
    }

    fn source_part(&self, t: usize, z: usize) -> Option<&[PathBuf]> {
        let (i, local_t, local_z) = self.locate(t, z)?;
        let p = &self.parts[i];
        Some(p.reader.source_part(local_t, local_z).unwrap_or(&p.paths))
    }
}
