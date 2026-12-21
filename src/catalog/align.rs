//! 利用者が重ね描きを選んだときだけ、共通する時刻・層に制限する。
use super::{Catalog, Meta};
use crate::model::{Plane, Reader, Source, TimeAxis};
use anyhow::{Context, Result, ensure};
use std::{ops::Range, path::PathBuf};

pub(crate) fn same_grid(a: &Meta, b: &Meta) -> bool {
    a.lon == b.lon
        && a.lat == b.lat
        && a.cyclic == b.cyclic
        && (a.bounds_lon.is_empty() || b.bounds_lon.is_empty() || a.bounds_lon == b.bounds_lon)
        && (a.bounds_lat.is_empty() || b.bounds_lat.is_empty() || a.bounds_lat == b.bounds_lat)
}

struct Common {
    times: TimeAxis,
    // 単一面と多層を組み合わせる場合の鉛直軸は、多層の方に合わせる。
    z_down: bool,
    z_unit: String,
    levels: Vec<f64>,
}

fn common(selected: &[(&Meta, Range<usize>)]) -> Result<Common> {
    let (first, period) = selected.first().context("重ねる変数を選んでください。")?;
    let z_axis = selected
        .iter()
        .map(|s| s.0)
        .find(|m| !m.levels.is_empty())
        .unwrap_or(first);
    let mut levels = z_axis.levels.clone();
    let mut times = if first.times.is_empty() {
        TimeAxis::default()
    } else if period.start == 0 && period.end == first.times.len() {
        first.times.clone()
    } else {
        std::sync::Arc::new(first.times[period.clone()].to_vec())
    };
    for (m, p) in selected {
        ensure!(
            same_grid(first, m),
            "{} と {} の水平格子が異なります。",
            first.name,
            m.name
        );
        ensure!(
            m.calendar == first.calendar && m.times.is_empty() == first.times.is_empty(),
            "{} と {} は暦または時刻軸の有無が異なります。",
            first.name,
            m.name
        );
        if !m.times.is_empty() {
            if times
                .iter()
                .any(|t| m.times[p.clone()].binary_search(t).is_err())
            {
                std::sync::Arc::make_mut(&mut times)
                    .retain(|t| m.times[p.clone()].binary_search(t).is_ok());
            }
            ensure!(!times.is_empty(), "共通する時刻がありません。");
        }
        if !m.levels.is_empty() {
            ensure!(
                m.z_unit == z_axis.z_unit && m.z_down == z_axis.z_down,
                "{} と {} の鉛直軸の種類が異なります。",
                z_axis.name,
                m.name
            );
            levels.retain(|z| m.levels.contains(z));
            ensure!(!levels.is_empty(), "共通する層がありません。");
        }
    }
    Ok(Common {
        times,
        z_down: z_axis.z_down,
        z_unit: z_axis.z_unit.clone(),
        levels,
    })
}

/// 画面側の選択候補。引数は開いた期間に絞ったメタデータ。
pub fn align(fields: &[Meta], ids: &[usize]) -> Result<Vec<Meta>> {
    display_fields(fields, ids, &[])
}

pub(crate) fn display_fields(
    fields: &[Meta],
    ids: &[usize],
    shared: &[usize],
) -> Result<Vec<Meta>> {
    let mut out = fields.to_vec();
    if shared.len() > 1 {
        super::regrid::metadata(&mut out, shared)?;
    }
    let selected = ids
        .iter()
        .map(|&i| {
            let m = out.get(i).context("変数の番号が範囲外です。")?;
            Ok((m, 0..m.nt()))
        })
        .collect::<Result<Vec<_>>>()?;
    let shared = common(&selected)?;
    for &i in ids {
        mapping(&mut out[i], &shared, false);
    }
    Ok(out)
}

/// 読み込み側。通常表示の対象外にある過去・将来の標本は気候値の参照用に残す。
pub fn align_catalog(c: &mut Catalog, ids: &[usize]) -> Result<()> {
    let selected = ids
        .iter()
        .map(|&i| {
            let m = &c.fields.get(i).context("変数の番号が範囲外です。")?.meta;
            Ok((m, c.periods[i].clone()))
        })
        .collect::<Result<Vec<_>>>()?;
    let shared = common(&selected)?;
    // 全変数を検証してから一括で切り替える。大きなセル面積配列は複製しない。
    for (i, mut src) in std::mem::take(&mut c.fields).into_iter().enumerate() {
        if ids.contains(&i) {
            let shape = (src.meta.nt(), src.meta.levels.len());
            let (indices, period) = mapping(&mut src.meta, &shared, true);
            // 並び替え済みの軸を共通部分に絞るので、長さが同じなら添字も同じ。
            if shape != (src.meta.nt(), src.meta.levels.len()) {
                src.reader = Box::new(Subset {
                    reader: src.reader,
                    indices,
                });
            }
            c.periods[i] = period;
        }
        c.fields.push(src);
    }
    Ok(())
}

struct Indices {
    times: Vec<usize>,
    levels: Vec<usize>,
}

fn mapping(m: &mut Meta, s: &Common, archive: bool) -> (Indices, Range<usize>) {
    let mut period = 0..1;
    let times = if s.times.is_empty() {
        vec![0]
    } else {
        let mut ids: Vec<_> = s
            .times
            .iter()
            .map(|t| m.times.binary_search(t).unwrap())
            .collect();
        if archive {
            let (start, last) = (ids[0], ids[ids.len() - 1]);
            period = start..start + ids.len();
            ids = (0..start)
                .chain(ids)
                .chain(last + 1..m.times.len())
                .collect();
        }
        if !archive {
            m.times = s.times.clone();
        } else if ids.iter().enumerate().any(|(j, &i)| i != j) {
            m.times = std::sync::Arc::new(ids.iter().map(|&i| m.times[i]).collect());
        }
        if !m.durations.is_empty() {
            m.durations = ids.iter().map(|&i| m.durations[i]).collect();
        }
        if !m.bounds_time.is_empty() {
            m.bounds_time = ids.iter().map(|&i| m.bounds_time[i]).collect();
        }
        ids
    };
    let levels = if s.levels.is_empty() {
        vec![0]
    } else {
        let flat = m.levels.is_empty();
        let indices = if flat {
            m.z_unit = s.z_unit.clone();
            m.z_down = s.z_down;
            if !m.variant.is_empty() {
                m.variant.push_str(", ");
            }
            m.variant.push_str("single level");
            vec![0; s.levels.len()]
        } else {
            s.levels
                .iter()
                .map(|z| m.levels.iter().position(|v| z == v).unwrap())
                .collect()
        };
        if !m.bounds_z.is_empty() {
            m.bounds_z = indices.iter().map(|&i| m.bounds_z[i]).collect();
        }
        m.levels = s.levels.clone();
        indices
    };
    (Indices { times, levels }, period)
}

impl Catalog {
    /// 参照用の時刻は全て保持する。各時刻に対応する層番号のみ画面とそろえる。
    pub(crate) fn climate_fields(self, shown: &[Meta]) -> Result<Vec<Source>> {
        ensure!(self.fields.len() == shown.len(), "変数が見つかりません");
        self.fields
            .into_iter()
            .zip(shown)
            .map(|(mut src, m)| {
                // 水平平均に用いるのは表示側のセル面積。参照配列の複製は不要。
                src.meta.area = Vec::new();
                let full = &src.meta;
                ensure!(
                    full.name == m.name
                        && full.calendar == m.calendar
                        && full.units == m.units
                        && same_grid(full, m),
                    "重ねる変数の格子・軸が一致しません"
                );
                if full.levels.is_empty() {
                    // 単一面はどの表示層でも同じ水平面を参照する。
                    return Ok(src);
                }
                ensure!(
                    full.z_unit == m.z_unit && m.levels.iter().all(|z| full.levels.contains(z)),
                    "共通する層がありません。"
                );
                Ok(reference_levels(src, &m.levels))
            })
            .collect()
    }
}

pub(super) fn reference_levels(mut src: Source, levels: &[f64]) -> Source {
    if src.meta.levels == levels {
        return src;
    }
    let m = &mut src.meta;
    let indices = Indices {
        times: (0..m.nt()).collect(),
        levels: levels
            .iter()
            .map(|z| m.levels.iter().position(|v| z == v).unwrap())
            .collect(),
    };
    if !m.bounds_z.is_empty() {
        m.bounds_z = indices.levels.iter().map(|&i| m.bounds_z[i]).collect();
    }
    m.levels = levels.to_vec();
    src.reader = Box::new(Subset {
        reader: src.reader,
        indices,
    });
    src
}

struct Subset {
    reader: Box<dyn Reader>,
    indices: Indices,
}

impl Reader for Subset {
    fn point_block(
        &mut self,
        times: Range<usize>,
        z: usize,
        x: usize,
        y: usize,
    ) -> Result<Option<crate::nc::PointBlock>> {
        self.reader.point_block(
            crate::model::contiguous_times(&self.indices.times, times)?,
            *self.indices.levels.get(z).context("層の範囲外です。")?,
            x,
            y,
        )
    }

    fn read(&mut self, t: usize, z: usize) -> Result<Plane> {
        self.reader.read(
            *self.indices.times.get(t).context("時刻の範囲外です。")?,
            *self.indices.levels.get(z).context("層の範囲外です。")?,
        )
    }

    fn source_part(&self, t: usize, z: usize) -> Option<&[PathBuf]> {
        self.reader
            .source_part(*self.indices.times.get(t)?, *self.indices.levels.get(z)?)
    }
}
