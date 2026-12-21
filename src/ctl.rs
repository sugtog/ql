//! GrADS の格子バイナリ。格納順は内側から X, Y, Z, VAR, T。
//! 水平面の位置をバイト単位で求め、その面だけを読む。
mod clock;
mod descriptor;
#[cfg(test)]
mod tests;

use crate::model::{Meta, Plane, Reader, Source};
use anyhow::{Context, Result, ensure};
use descriptor::Descriptor;
use std::{
    collections::HashSet,
    fs::{self, File},
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
    sync::Arc,
};

struct Part {
    paths: [PathBuf; 2],
    first: usize,
    end: usize,
    marker: u64,
}

struct Layout {
    parts: Vec<Part>,
    header: u64,
    bytes: u64,
    planes: u64,
    big: bool,
    undef: std::ops::RangeInclusive<f64>,
}

fn data_path(path: &Path, file: &str) -> PathBuf {
    match file.strip_prefix('^') {
        Some(local) => path.parent().unwrap_or(Path::new("")).join(local),
        None => file.into(),
    }
}

fn files(path: &Path, d: &Descriptor) -> Result<Vec<Part>> {
    let mut parts = vec![];
    let mut seen = HashSet::new();
    let mut first = 0;
    while first < d.times.len() {
        let (file, end) = if d.options.template {
            let file = clock::expand(&d.pattern, d.times[first])?;
            let mut end = first + 1;
            while end < d.times.len() && clock::expand(&d.pattern, d.times[end])? == file {
                end += 1;
            }
            (file, end)
        } else {
            (d.pattern.clone(), d.times.len())
        };
        ensure!(
            seen.insert(file.clone()),
            "同じ DSET が離れた時刻に現れます。{file}"
        );
        parts.push(Part {
            paths: [path.into(), data_path(path, &file)],
            first,
            end,
            marker: 0,
        });
        first = end;
    }
    Ok(parts)
}

// ファイルの全長で 4 / 8 バイトを区別し、境界で隣接レコード末尾と先頭をまとめて検査する。
fn inspect(path: &Path, n: u64, layout: &Layout, sequential: bool) -> Result<u64> {
    let size = fs::metadata(path)?.len();
    let body = size
        .checked_sub(layout.header)
        .context("FILEHEADER がファイル長を超えています")?;
    let width = body / n;
    let bytes = layout.bytes;
    ensure!(
        body.is_multiple_of(n)
            && if sequential {
                width == bytes + 8 || width == bytes + 16
            } else {
                width == bytes
            },
        "ファイル長が不正です。ヘッダー {} B、データ {bytes} B × {n} 面、実ファイル {size} B",
        layout.header
    );
    if !sequential {
        return Ok(0);
    }
    let marker = (width - bytes) / 2;
    ensure!(
        marker == 8 || bytes <= i32::MAX as u64,
        "4バイトのレコード長に収まりません"
    );
    let expected = if layout.big {
        bytes.to_be_bytes()
    } else {
        bytes.to_le_bytes()
    };
    let expected = if layout.big {
        &expected[8 - marker as usize..]
    } else {
        &expected[..marker as usize]
    };
    let f = File::open(path)?;
    let mut buf = [0u8; 16];
    for i in 0..=n {
        let left = if i > 0 { marker } else { 0 };
        let right = if i < n { marker } else { 0 };
        let offset = layout.header + i * width - left;
        let words = &mut buf[..(left + right) as usize];
        f.read_exact_at(words, offset)?;
        for (j, tag) in words.chunks_exact(marker as usize).enumerate() {
            ensure!(
                tag == expected,
                "SEQUENTIAL のレコード長が不正です。位置 {} B、期待値 {bytes} B",
                offset + j as u64 * marker
            );
        }
    }
    Ok(marker)
}

impl Layout {
    fn load(path: &Path, d: &Descriptor) -> Result<Self> {
        let cells = d
            .lon
            .len()
            .checked_mul(d.lat.len())
            .context("水平面が大きすぎます")?;
        let bytes = cells
            .checked_mul(4)
            .filter(|&n| n <= isize::MAX as usize)
            .context("水平面が大きすぎます")? as u64;
        let planes = d.vars.iter().map(|v| v.levels.len().max(1) as u64).sum();
        // GrADS のバイナリ入力は UNDEF ± |UNDEF| / 10^5 の範囲を欠測とする。
        let tolerance = d.undef.abs() / 1e5;
        let mut layout = Self {
            parts: vec![],
            header: d.header,
            bytes,
            planes,
            big: d.options.big.unwrap_or(cfg!(target_endian = "big")),
            undef: d.undef - tolerance..=d.undef + tolerance,
        };
        for mut part in files(path, d)? {
            let n = planes
                .checked_mul((part.end - part.first) as u64)
                .context("レコード数が多すぎます")?;
            let file = &part.paths[1];
            part.marker = inspect(file, n, &layout, d.options.sequential)
                .with_context(|| file.display().to_string())?;
            layout.parts.push(part);
        }
        Ok(layout)
    }
    fn part(&self, t: usize) -> Option<&Part> {
        self.parts.get(self.parts.partition_point(|p| p.end <= t))
    }
}

struct Binary {
    layout: Arc<Layout>,
    start: u64,
    nz: usize,
    current: Option<(usize, File)>,
}
impl Reader for Binary {
    fn source_part(&self, t: usize, z: usize) -> Option<&[PathBuf]> {
        if z >= self.nz {
            return None;
        }
        Some(&self.layout.part(t)?.paths)
    }
    fn read(&mut self, t: usize, z: usize) -> Result<Plane> {
        let l = &self.layout;
        ensure!(z < self.nz, "層が範囲外です");
        let p = l.part(t).context("時刻が範囲外です")?;
        let file = &p.paths[1];
        if self.current.as_ref().is_none_or(|(s, _)| *s != p.first) {
            self.current = Some((
                p.first,
                File::open(file).with_context(|| file.display().to_string())?,
            ));
        }
        let rec = (t - p.first) as u64 * l.planes + self.start + z as u64;
        let offset = l.header + rec * (l.bytes + 2 * p.marker) + p.marker;
        let mut buf = vec![0u8; l.bytes as usize];
        self.current
            .as_ref()
            .unwrap()
            .1
            .read_exact_at(&mut buf, offset)
            .with_context(|| format!("{} ({offset} B)", file.display()))?;
        let values = buf
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&w| {
                let v = if l.big {
                    f32::from_be_bytes(w)
                } else {
                    f32::from_le_bytes(w)
                };
                if !v.is_finite() || l.undef.contains(&f64::from(v)) {
                    f32::NAN
                } else {
                    v
                }
            })
            .collect::<Vec<_>>();
        Ok(values.into())
    }
}
pub fn open(path: &Path) -> Result<Vec<Source>> {
    let text = fs::read_to_string(path).with_context(|| path.display().to_string())?;
    let d = descriptor::parse(path, &text)?;
    let layout = Arc::new(Layout::load(path, &d)?);
    let mut paths = vec![path.to_owned()];
    paths.extend(layout.parts.iter().map(|f| f.paths[1].clone()));
    let mut start = 0;
    let mut fields = Vec::with_capacity(d.vars.len());
    for var in d.vars {
        let has_z = !var.levels.is_empty();
        let meta = Meta {
            name: var.name,
            long_name: var.long_name,
            standard_name: var.standard_name,
            units: var.units,
            lon: d.lon.clone(),
            lat: d.lat.clone(),
            levels: var.levels,
            z_unit: if has_z {
                d.z_unit.clone()
            } else {
                String::new()
            },
            z_down: has_z && d.z_down,
            times: d.times.clone().into(),
            calendar: d.options.calendar,
            ..Meta::default()
        };
        let nz = meta.nz();
        let reader = Box::new(Binary {
            layout: layout.clone(),
            start,
            nz,
            current: None,
        });
        fields.push(Source {
            meta,
            paths: paths.clone(),
            reader,
        });
        start += nz as u64;
    }
    Ok(fields)
}
