//! 未集計の面だけを読み、全時刻の色範囲を層ごとに確定する。
//! 値の配列はメモリにだけ置き、確定した統計だけを次回にも利用する。
use crate::model::{Meta, Plane, Reader, Source};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

mod disk;
pub(crate) mod point;
mod scan;
pub mod sequence;
pub(crate) use disk::signature;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub min: f64,
    pub max: f64,
    pub count: u64,
}

impl Default for Stats {
    fn default() -> Self {
        Self {
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            count: 0,
        }
    }
}

impl Stats {
    #[inline]
    pub fn add(&mut self, value: f64) {
        if value.is_finite() {
            self.min = self.min.min(value);
            self.max = self.max.max(value);
            self.count += 1;
        }
    }
    pub(crate) fn plane(values: &[f32]) -> Self {
        // 複数の独立な極値を並行して更新し、有限な値だけを数える。
        const W: usize = 16;
        let mut lo = [f32::INFINITY; W];
        let mut hi = [f32::NEG_INFINITY; W];
        let mut counts = [0u64; W];
        let (blocks, tail) = values.as_chunks::<W>();
        for xs in blocks {
            for i in 0..W {
                let v = xs[i];
                let valid = v.is_finite();
                counts[i] += u64::from(valid);
                lo[i] = lo[i].min(if valid { v } else { f32::INFINITY });
                hi[i] = hi[i].max(if valid { v } else { f32::NEG_INFINITY });
            }
        }
        let mut out = Self {
            min: lo.into_iter().fold(f32::INFINITY, f32::min) as f64,
            max: hi.into_iter().fold(f32::NEG_INFINITY, f32::max) as f64,
            count: counts.iter().sum(),
        };
        for &v in tail {
            out.add(v as f64)
        }
        out
    }
    pub fn merge(&mut self, other: Self) {
        if other.count > 0 {
            self.min = self.min.min(other.min);
            self.max = self.max.max(other.max);
            self.count += other.count;
        }
    }
}

pub struct Store {
    pub meta: Meta,
    pub paths: Vec<PathBuf>,
    pub(crate) reader: Box<dyn Reader>,
    planes: Planes,
    point: Option<(point::Point, Plane)>,
    index: disk::Index,
    reads: usize,
}

impl Store {
    pub fn new(source: Source, cache: Option<PathBuf>) -> Self {
        let Source {
            meta,
            paths,
            reader,
        } = source;
        let index = disk::Index::new(&meta, &paths, cache);
        let mut store = Self {
            meta,
            paths,
            reader,
            planes: Planes::default(),
            point: None,
            index,
            reads: 0,
        };
        store.set_budget(32 * 1024 * 1024);
        store
    }

    pub(crate) fn take_planes(&mut self, previous: &mut Self) {
        self.planes = std::mem::take(&mut previous.planes);
    }

    pub fn set_budget(&mut self, bytes: usize) {
        self.planes.limit = bytes;
        self.planes.shrink();
    }
    pub(crate) fn set_prefetch(&mut self, enabled: bool) {
        self.planes.prefetch = enabled;
    }
    // 逆送りや数コマのジャンプで先頭を読み足す前に、重なる部分を残す。
    pub(crate) fn keep_window(&mut self, start: usize, z: usize, missing: &mut [bool]) {
        for (offset, need) in missing.iter_mut().enumerate() {
            *need |= self.planes.get((start + offset, z, None)).is_none();
        }
    }
    pub(crate) fn has_window(&self, times: std::ops::Range<usize>, z: usize) -> bool {
        times
            .into_iter()
            .all(|t| self.planes.data.contains_key(&(t, z, None)))
    }
    pub fn reads(&self) -> usize {
        self.reads
    }
    pub fn cache_warning(&self) -> Option<&str> {
        self.index.warning.as_deref()
    }

    /// t は表示期間内で振り直した番号でなく、全収録期間での位置。
    pub fn read(&mut self, t: usize, z: usize) -> Result<Plane> {
        let plane = self.read_for_display(t, z)?;
        self.record(t, z, &plane);
        Ok(plane)
    }

    // 公開データはファイル別の統計索引を持たない。コマ送りのたびに
    // 全格子点を集計せず、確定範囲を求めるときだけ stats で集計する。
    pub(crate) fn read_for_display(&mut self, t: usize, z: usize) -> Result<Plane> {
        self.validate(t, z)?;
        if let Some(plane) = self.planes.get((t, z, None)) {
            return Ok(plane);
        }
        self.reads += 1;
        let plane = self.reader.read(t, z)?;
        ensure!(
            self.meta.nx().checked_mul(self.meta.ny()) == Some(plane.len()),
            "格子と読み取った値の数が一致しません"
        );
        self.planes.put((t, z, None), plane.clone());
        Ok(plane)
    }

    /// 正規化済みの緯度行。統計索引は全球面に限る。
    pub(crate) fn rows(
        &mut self,
        t: usize,
        z: usize,
        rows: std::ops::Range<usize>,
    ) -> Result<Plane> {
        self.validate(t, z)?;
        ensure!(
            !rows.is_empty() && rows.end <= self.meta.ny(),
            "緯度行が範囲外です"
        );
        let nx = self.meta.nx();
        let key = (t, z, Some([rows.start, rows.end]));
        let (plane, first) = if let Some(all) = self.planes.get((t, z, None)) {
            (all, 0)
        } else if let Some(part) = self.planes.get(key) {
            return Ok(part);
        } else if let Some(hit) = self.planes.covering_rows(t, z, &rows) {
            hit
        } else if let Some(part) = self.reader.read_rows(t, z, rows.clone())? {
            ensure!(part.len() == nx * rows.len(), "緯度行の形状が一致しません");
            self.reads += 1;
            self.planes.put(key, part.clone());
            return Ok(part);
        } else {
            (self.read_for_display(t, z)?, 0)
        };
        Ok(plane[(rows.start - first) * nx..(rows.end - first) * nx]
            .to_vec()
            .into())
    }

    fn record(&mut self, t: usize, z: usize, plane: &[f32]) -> Stats {
        let (part, key) = self.entry(t, z);
        part.values
            .entry(key)
            .or_insert_with(|| {
                part.dirty = true;
                disk::Record {
                    stats: Stats::plane(plane),
                    color: None,
                }
            })
            .stats
    }

    pub(crate) fn cached_stats(&mut self, t: usize, z: usize) -> Result<Option<Stats>> {
        self.validate(t, z)?;
        let (part, key) = self.entry(t, z);
        Ok(part.values.get(&key).map(|entry| entry.stats))
    }

    /// 短い時系列を開き直したとき、色の決定だけのために全時刻を再読しない。
    pub(crate) fn color_stats(
        &mut self,
        t: usize,
        z: usize,
        compute: impl FnOnce(&[f32], Stats) -> Stats,
    ) -> Result<(Stats, Stats)> {
        self.validate(t, z)?;
        let (part, key) = self.entry(t, z);
        if let Some(&disk::Record { stats, color }) = part.values.get(&key) {
            if stats.count == 0 {
                return Ok((stats, stats));
            }
            if let Some([min, max]) = color {
                return Ok((
                    stats,
                    Stats {
                        min: min.into(),
                        max: max.into(),
                        ..stats
                    },
                ));
            }
        }
        let plane = self.read_for_display(t, z)?;
        let stats = self.record(t, z, &plane);
        let color = compute(&plane, stats);
        if stats.count > 0 {
            let (part, key) = self.entry(t, z);
            part.values.get_mut(&key).unwrap().color = Some([color.min as f32, color.max as f32]);
            part.dirty = true;
        }
        Ok((stats, color))
    }

    pub fn stats(&mut self, t: usize, z: usize) -> Result<Stats> {
        if let Some(stats) = self.cached_stats(t, z)? {
            return Ok(stats);
        }
        let plane = self.read_for_display(t, z)?;
        Ok(self.record(t, z, &plane))
    }

    pub fn flush(&mut self) -> Result<()> {
        self.index.flush(&self.paths)
    }

    /// メタデータを保つ差し替えにも対応するため、明示的な再集計では面も捨てる。
    pub fn clear_stats(&mut self) {
        self.point = None;
        self.planes = Planes {
            limit: self.planes.limit,
            ..Planes::default()
        };
        self.index.reset();
        // 公開データの統計索引はメモリのみ。全時刻×全層の走査は不要。
        if self.paths.is_empty() {
            return;
        }
        // 未訪問の月の古い統計も次の flush で破棄する。
        for t in 0..self.meta.nt() {
            for z in 0..self.meta.nz() {
                self.entry(t, z);
            }
        }
    }

    fn validate(&self, t: usize, z: usize) -> Result<()> {
        ensure!(
            t < self.meta.nt() && z < self.meta.nz(),
            "時刻または層が範囲外です。t={t}, z={z}"
        );
        Ok(())
    }

    fn entry(&mut self, t: usize, z: usize) -> (&mut disk::Part, disk::Key) {
        // 月別ファイルを追加しても、以前の面は絶対日時・層の値で検索できる。
        let files = self.reader.source_part(t, z).unwrap_or_default();
        let part = self.index.part(files, &self.paths);
        let time = self
            .meta
            .times
            .get(t)
            .map_or(i64::MIN, |x| x.seconds(self.meta.calendar));
        let level = self
            .meta
            .levels
            .get(z)
            .map_or(f64::NAN.to_bits(), |x| x.to_bits());
        (part, (time, level))
    }
}

// 全面と部分読みを同じメモリ上限で管理する。部分読みを全球面や統計に流用しない。
type Position = (usize, usize, Option<[usize; 2]>);

#[derive(Default)]
struct Planes {
    data: BTreeMap<Position, (Plane, u64)>,
    order: BTreeMap<u64, Position>,
    age: u64,
    bytes: usize,
    limit: usize,
    prefetch: bool,
}

impl Planes {
    // 同じ時刻・層で、要求の先頭行以前から始まる帯だけを調べる。
    fn covering_rows(
        &mut self,
        t: usize,
        z: usize,
        rows: &std::ops::Range<usize>,
    ) -> Option<(Plane, usize)> {
        let last = (t, z, Some([rows.start, usize::MAX]));
        let band = self
            .data
            .range((t, z, None)..=last)
            .rev()
            .find_map(|(key, _)| key.2.filter(|[_, end]| *end >= rows.end))?;
        Some((self.get((t, z, Some(band)))?, band[0]))
    }

    fn get(&mut self, key: Position) -> Option<Plane> {
        let (plane, prev) = self.data.get_mut(&key)?;
        self.order.remove(prev);
        self.age += 1;
        self.order.insert(self.age, key);
        *prev = self.age;
        Some(plane.clone())
    }
    fn put(&mut self, key: Position, plane: Plane) {
        let bytes = plane.capacity() * size_of::<f32>();
        if bytes > self.limit || bytes == 0 || (self.prefetch && self.bytes + bytes > self.limit) {
            return;
        }
        self.age += 1;
        self.data.insert(key, (plane, self.age));
        self.order.insert(self.age, key);
        self.bytes += bytes;
        self.shrink();
    }
    fn shrink(&mut self) {
        while self.bytes > self.limit {
            let (_, key) = self.order.pop_first().unwrap();
            self.bytes -= self.data.remove(&key).unwrap().0.capacity() * size_of::<f32>();
        }
    }
}
