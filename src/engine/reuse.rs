//! 完成した格子と、その格子から求める色・風速の基準を別々に照合する。
use super::*;
use crate::model::Meta;

pub(crate) fn same_values(a: &View, b: &View) -> bool {
    a.axes == b.axes && a.series == b.series && same_slice(a, b)
}

fn same_slice(a: &View, b: &View) -> bool {
    a.var == b.var
        && (a.t == b.t || a.varies(Axis::Time))
        && (a.z == b.z || a.varies(Axis::Z))
        && a.shared == b.shared
        && a.time_limits == b.time_limits
        && a.wind == b.wind
        && a.overlay == b.overlay
        && Axis::ALL
            .into_iter()
            .all(|axis| a.varies(axis) || a.pick(axis) == b.pick(axis))
        && a.op == b.op
        && (a.op == Operation::Raw || a.baseline == b.baseline && a.smooth == b.smooth)
        && a.analysis == b.analysis
        && a.resample == b.resample
        && a.resample_input == b.resample_input
        && a.filters == b.filters
}

// 全格子があっても、別時刻・別の層を含む統計は表示中の面だけでは確定できない。
pub(crate) fn can_rebuild(f: &Frame, v: &View, fields: &[Meta], cloud: bool, native: bool) -> bool {
    let old = &f.view;
    if f.display.is_some() || (!same_values(old, v) && Extract::between(old, v).is_none()) {
        return false;
    }
    let m = &fields[v.var];
    if cloud
        && let Some(rows) = regional_rows(old, m)
        && !regional_rows(v, m).is_some_and(|r| rows.start <= r.start && r.end <= rows.end)
    {
        return false;
    }
    // 既に丸めた表示値の逆変換は行わない。
    if !native
        && !f
            .layers
            .iter()
            .all(|l| crate::units::native(&fields[l.var], old, l.var))
    {
        return false;
    }
    if old.restored_scale.is_none() && stats_key(old) == stats_key(v) {
        return true;
    }
    if quick_scale(v, m) {
        return v.range_at == Some(v.t);
    }
    (v.varies(Axis::Time) || crate::commands::positions(v, m, Axis::Time) <= 1)
        && (!v.all_levels || v.varies(Axis::Z) || crate::commands::positions(v, m, Axis::Z) <= 1)
}

#[derive(Clone, Copy)]
pub(super) enum Extract {
    Row(usize),
    Column(usize),
    Transpose,
}

impl Extract {
    fn apply<T: Copy>(self, data: &[T], nx: usize) -> Vec<T> {
        match self {
            Self::Row(j) => data[j * nx..(j + 1) * nx].to_vec(),
            Self::Column(i) => data.chunks_exact(nx).map(|row| row[i]).collect(),
            Self::Transpose => transpose(data, nx),
        }
    }

    // 固定軸の平均条件を保ったまま、2軸の入れ替えか時系列1本の抽出だけを行う。
    pub(super) fn between(source: &View, v: &View) -> Option<Self> {
        if source.series || !same_slice(source, v) {
            return None;
        }
        let [x, y] = source.axes;
        if v.series && source.varies(Axis::Time) {
            let Pick::Point(i) = v.pick(if x == Axis::Time { y } else { x }) else {
                return None;
            };
            Some(if x == Axis::Time {
                Self::Row(i)
            } else {
                Self::Column(i)
            })
        } else if !v.series && v.axes == [y, x] {
            Some(Self::Transpose)
        } else {
            None
        }
    }

    pub(super) fn layers(self, layers: &[Layer], nx: usize) -> Vec<Layer> {
        layers
            .iter()
            .map(|l| Layer {
                var: l.var,
                values: self.apply(&l.values, nx).into(),
                counts: l.counts.as_ref().map(|x| self.apply(x, nx)),
                samples: l.samples.as_ref().map(|x| self.apply(x, nx)),
                years: l.years,
                reference_years: l.reference_years.clone(),
                ..Default::default()
            })
            .collect()
    }
}

fn transpose<T: Copy>(data: &[T], nx: usize) -> Vec<T> {
    let mut out = Vec::with_capacity(data.len());
    for i in 0..nx {
        out.extend(data.iter().skip(i).step_by(nx).copied());
    }
    out
}

pub(crate) fn rebuild(f: &Frame, v: &View, fields: &[Meta]) -> Result<(Frame, Option<Bounds>)> {
    crate::units::validate(&fields[v.var], v)?;
    let mut next = if let Some(extract) = Extract::between(&f.view, v) {
        Frame {
            view: v.clone(),
            dims: Engine::dimensions(v, &fields[v.var]),
            layers: extract.layers(&f.layers, f.nx()),
            ..Default::default()
        }
    } else {
        Frame {
            view: v.clone(),
            ..f.clone()
        }
    };
    let mut shared = None;
    if f.view.restored_scale.is_some() || stats_key(&f.view) != stats_key(v) {
        let automatic = !v.exact_range && !v.all_levels;
        let mut b = Bounds {
            stats: vec![Stats::default(); next.layers.len()],
            sampled: quick_scale(v, &fields[v.var]),
            ..Default::default()
        };
        if automatic {
            b.samples = vec![Vec::new(); next.layers.len()];
        }
        let region = v
            .range_region
            .map(|r| next.dims.each_ref().map(|d| contributing_indices(d, r)));
        b.add(
            v,
            &next.dims,
            &next.layers,
            region.as_ref(),
            crate::units::wind_shift(fields, v)?,
        );
        if b.sampled {
            b.finish_estimate(fields, v, &next.layers);
        } else if automatic {
            b.robustify(v);
        }
        b.apply(&mut next);
        if b.sampled {
            shared = Some(b);
        }
    }
    crate::units::apply(fields, &mut next)?;
    crate::preset::apply_scale(&mut next)?;
    Ok((next, shared))
}
