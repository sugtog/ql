//! 同一ファイル内で連続する時刻をまとめる。プロセス間で C の変数番号は共有しない。
use super::{Field, File, Packing, Var, axes, position, read_values};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::path::Path;

const LIMIT: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PointBlock {
    file: File,
    name: String,
    start: Vec<usize>,
    len: usize,
    // 正規化後の経度・緯度から元の格子への対応。空なら同順。
    pub(crate) order: [Vec<usize>; 2],
}

fn supported(path: &Path) -> bool {
    path.to_str().is_some()
        && path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("nc"))
}

impl PointBlock {
    pub(super) fn new(
        field: &Field,
        times: Range<usize>,
        z: usize,
        x: usize,
        y: usize,
    ) -> Result<Option<Self>> {
        if !supported(&field.file.path) {
            return Ok(None);
        }
        let size = |axis: Option<usize>| axis.map_or(1, |i| field.var.dims[i].len);
        ensure!(
            !times.is_empty()
                && times.end <= size(field.t)
                && z < size(field.z)
                && x < field.count[field.x]
                && y < field.count[field.y],
            "時系列の指定が範囲外です"
        );
        // メンバーなどの固定次元は通常の水平面と同じ。
        let mut start = field.start.clone();
        start[field.x] = x;
        start[field.y] = y;
        if let Some(i) = field.t {
            start[i] = times.start;
        }
        if let Some(i) = field.z {
            start[i] = z;
        }
        Ok(Some(Self {
            file: field.file.clone(),
            name: field.var.path(),
            start,
            len: times.len().min(LIMIT),
            order: Default::default(),
        }))
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    fn variable(&self) -> Result<(Var, Option<usize>, [usize; 2])> {
        let path = &self.file.path;
        ensure!(
            (1..=LIMIT).contains(&self.len) && supported(path),
            "時系列の指定が範囲外です"
        );
        ensure!(
            self.file == File::new(path)?,
            "{} が更新されました。開き直してください",
            path.display()
        );
        self.file.with(|h| {
            let mut vars = h.variables()?;
            let index = vars
                .iter()
                .position(|v| v.numeric() && v.path() == self.name)
                .context("変数が見つかりません")?;
            let var = &vars[index];
            let a = axes(&vars, var)?;
            let x = a
                .lon
                .and_then(|v| position(var, v))
                .context("経度軸がありません")?;
            let y = a
                .lat
                .and_then(|v| position(var, v))
                .context("緯度軸がありません")?;
            let time = a.t.and_then(|v| position(var, v));
            let mut count = vec![1; var.dims.len()];
            ensure!(self.start.len() == count.len(), "次元数が一致しません");
            if let Some(t) = time {
                count[t] = self.len;
                h.point_cache(var, &self.start, &count, t)?;
            } else {
                ensure!(self.len == 1, "時刻軸がありません");
            }
            Ok((vars.swap_remove(index), time, [x, y]))
        })
    }

    pub(crate) fn read(&self) -> Result<Vec<f32>> {
        let (var, t, _) = self.variable()?;
        let mut count = vec![1; var.dims.len()];
        if let Some(t) = t {
            count[t] = self.len;
        }
        read_values(&self.file, &var, &Packing::new(&var)?, &self.start, &count)
    }

    pub(crate) fn for_each_plane(&self, f: impl FnMut(&[f32]) -> Result<()>) -> Result<()> {
        self.for_each_window(None, f)
    }

    // 各時刻に必要な長方形だけを取り、緯度×経度の選択順に揃える。
    // 日付変更線をまたいでいるときも、欠測の扱いは通常の面読みと同じ。
    pub(crate) fn for_each_window(
        &self,
        select: Option<[&[usize]; 2]>,
        mut f: impl FnMut(&[f32]) -> Result<()>,
    ) -> Result<()> {
        let (var, time, axes) = self.variable()?;
        let [x, y] = axes;
        let pack = Packing::new(&var)?;
        let mut start = self.start.clone();
        let mut count = vec![1; start.len()];
        let mut order: [Vec<usize>; 2] = Default::default();
        for (j, axis) in axes.into_iter().enumerate() {
            let n = var.dims[axis].len;
            let map = &self.order[j];
            let indices = &mut order[j];
            if let Some(s) = select {
                for &i in s[j] {
                    ensure!(i < n, "格子番号が範囲外です");
                    indices.push(if map.is_empty() {
                        i
                    } else {
                        *map.get(i).context("格子の形状が一致しません")?
                    });
                }
            } else if map.is_empty() {
                indices.extend(0..n);
            } else {
                indices.clone_from(map);
            }
            let lo = *indices.iter().min().context("格子が空です")?;
            let hi = *indices.iter().max().unwrap();
            ensure!(hi < n, "格子番号が範囲外です");
            start[axis] = lo;
            count[axis] = hi + 1 - lo;
            for i in indices {
                *i -= lo;
            }
        }
        let [cols, rows] = order;
        let direct =
            x > y && cols.iter().copied().eq(0..count[x]) && rows.iter().copied().eq(0..count[y]);
        let mut sorted = Vec::new();
        for i in 0..self.len {
            if let Some(t) = time {
                start[t] = self.start[t] + i;
            }
            let values = read_values(&self.file, &var, &pack, &start, &count)?;
            if direct {
                f(&values)?;
            } else {
                sorted.clear();
                for &row in &rows {
                    if x > y {
                        let line = &values[row * count[x]..];
                        sorted.extend(cols.iter().map(|&col| line[col]));
                    } else {
                        sorted.extend(cols.iter().map(|&col| values[col * count[y] + row]));
                    }
                }
                f(&sorted)?;
            }
        }
        Ok(())
    }
}
