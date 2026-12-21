//! 気候値・偏差の計算を済ませた水平面から、指定した横軸・縦軸の場を作る。
use crate::{
    analysis::{Analysis, integral},
    color::{Kind, classify},
    model::Meta,
    render::geometry::bounds,
    view::{Axis, Dimension, Layer, Operation, Pick, View},
};
use anyhow::{Result, ensure};
use std::sync::Arc;

pub(crate) mod section;
#[cfg(test)]
mod tests;

fn averaging(v: &View, a: Axis) -> bool {
    !v.varies(a) && matches!(v.pick(a), Pick::Mean(..))
}

/// 1軸の元の位置と、出力の1次元配列で移動する量。平均する軸は移動量が0。
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Sample {
    index: usize,
    offset: usize,
    weight: f64,
}
fn select(v: &View, m: &Meta, a: Axis, width: usize, use_area: bool) -> Result<Vec<Sample>> {
    let n = length(m, a);
    let stride = if a == v.axes[0] {
        1
    } else if a == v.axes[1] && !v.series {
        width
    } else {
        0
    };
    let (first, last) = if stride == 0 {
        (v.pick(a).first(), v.pick(a).last())
    } else {
        (0, n.saturating_sub(1))
    };
    ensure!(
        first < n && last < n && (first <= last || a == Axis::Lon),
        "{} の範囲を確認してください",
        a.name()
    );
    let last = if first > last { last + n } else { last };

    // セル面積の指定があるときは経度幅と緯度帯の面積を重ねて掛けない。
    let measure = averaging(v, a)
        && match a {
            Axis::Lon | Axis::Lat => !use_area,
            Axis::Z => m.z_unit.eq_ignore_ascii_case("hPa") || m.z_unit.eq_ignore_ascii_case("Pa"),
            Axis::Time => false,
        };
    let cells = if measure {
        let edges = match a {
            Axis::Lon => &m.bounds_lon,
            Axis::Lat => &m.bounds_lat,
            Axis::Z => &m.bounds_z,
            Axis::Time => unreachable!(),
        };
        bounds(&Dimension {
            axis: a,
            values: a.coords(m),
            bounds: edges.clone(),
            cyclic: a == Axis::Lon && m.cyclic,
        })
    } else {
        vec![]
    };

    (first..=last)
        .map(|i| {
            let index = i % n;
            let weight = if !measure {
                1.
            } else {
                let [lo, hi] = cells[index];
                let metric = |x: f64| match a {
                    Axis::Lat => x.clamp(-90., 90.).to_radians().sin(),
                    Axis::Z => x.max(0.),
                    _ => x,
                };
                (metric(hi) - metric(lo)).abs()
            };
            ensure!(
                weight.is_finite() && weight > 0.,
                "{} のセル境界が不正です",
                a.name()
            );
            Ok(Sample {
                index,
                offset: index * stride,
                weight,
            })
        })
        .collect()
}
fn length(m: &Meta, a: Axis) -> usize {
    match a {
        Axis::Lon => m.nx(),
        Axis::Lat => m.ny(),
        Axis::Time => m.nt(),
        Axis::Z => m.nz(),
    }
}

fn time_weights<'a>(v: &View, m: &'a Meta) -> Result<&'a [f64]> {
    if !averaging(v, Axis::Time) || v.pick(Axis::Time).first() == v.pick(Axis::Time).last() {
        return Ok(&[]);
    }
    let method = m.time_method().unwrap_or_default();
    if method.eq_ignore_ascii_case("sum") {
        // 積算量は標本ごとの値をそのまま平均する。降水強度には換算しない。
        return Ok(&[]);
    }
    if method.eq_ignore_ascii_case("mean") && !m.durations.is_empty() {
        ensure!(
            m.durations.len() == m.nt() && m.durations.iter().all(|d| d.is_finite() && *d > 0.),
            "{} の時間区間が不正です",
            m.name
        );
        return Ok(&m.durations);
    }
    let mut steps = m
        .times
        .windows(2)
        .map(|t| t[1].seconds(m.calendar) - t[0].seconds(m.calendar));
    let first = steps.next();
    ensure!(
        steps.all(|d| Some(d) == first)
            && (method.eq_ignore_ascii_case("point")
                || m.durations.windows(2).all(|w| w[0] == w[1])),
        "{} の代表時間が不明です。時間境界を指定してください",
        m.name
    );
    Ok(&[])
}

struct Mean {
    sum: Vec<f64>,
    weight: Vec<f64>,
    samples: Vec<u32>,
    cos: Option<Vec<f64>>,
}
impl Mean {
    fn new(size: usize, direction: bool) -> Self {
        Self {
            sum: vec![0.; size],
            weight: vec![0.; size],
            samples: vec![0; size],
            cos: direction.then(|| vec![0.; size]),
        }
    }
    fn add(&mut self, i: usize, value: f64, weight: f64) {
        if let Some(cos) = &mut self.cos {
            let (s, c) = value.to_radians().sin_cos();
            self.sum[i] += weight * s;
            cos[i] += weight * c;
        } else {
            self.sum[i] += weight * value;
        }
        self.weight[i] += weight;
        self.samples[i] += 1;
    }
    fn finish(self, layer: &mut Layer, signed: bool) {
        let values = self
            .sum
            .into_iter()
            .zip(self.weight)
            .enumerate()
            .map(|(i, (s, w))| {
                if w == 0. {
                    return f32::NAN;
                }
                let Some(cos) = &self.cos else {
                    return (s / w) as f32;
                };
                // 正反対の風向が釣り合う場合など、合成ベクトルがゼロなら向きは未定義。
                if s.hypot(cos[i]) <= 1e-12 * w {
                    return f32::NAN;
                }
                let angle = s.atan2(cos[i]).to_degrees();
                if signed {
                    return angle as f32;
                }
                let deg = angle.rem_euclid(360.) as f32;
                if deg == 360. { 0. } else { deg }
            })
            .collect();
        layer.values = Arc::new(values);
        layer.samples = Some(self.samples);
    }
}

struct Output<'a> {
    field: Layer,
    cols: Vec<Sample>,
    rows: Vec<Sample>,
    levels: Vec<Sample>,
    area: &'a [f64],
    durations: &'a [f64],
    partner: Option<usize>,
    mean: Option<Mean>,
}

/// read の引数は表示対象期間の時刻番号と、下から数えた鉛直面番号（ともに0始まり）。
/// 表示軸の転置にかかわらず、必要な水平面を1枚ずつ、各1回だけ読む。
pub fn slice(
    v: &View,
    fields: &[Meta],
    areas: &[Vec<f64>],
    read: &mut dyn FnMut(usize, usize) -> Result<Vec<Layer>>,
) -> Result<Vec<Layer>> {
    slice_rows(v, fields, areas, 0..fields[v.var].ny(), read)
}

/// 積分を先に完結させ、ほかの軸の平均では全区間がそろった列だけを使う。
/// 総和は倍精度。欠測は飛ばさずその列の積分を欠測にする。
fn integrate(
    m: &Meta,
    rows: &std::ops::Range<usize>,
    axis: Axis,
    weights: &[(usize, f64)],
    mut read: impl FnMut(usize) -> Result<Layer>,
) -> Result<Layer> {
    let (first, w0) = weights[0];
    let mut field = read(first)?;
    let nx = m.nx();
    match axis {
        Axis::Time | Axis::Z => {
            let mut sum: Vec<f64> = field.values.iter().map(|&x| f64::from(x) * w0).collect();
            for &(i, weight) in &weights[1..] {
                let next = read(i)?;
                for (s, &x) in sum.iter_mut().zip(next.values.iter()) {
                    *s += f64::from(x) * weight;
                }
                if let (Some(counts), Some(n)) = (&mut field.counts, next.counts) {
                    for (a, b) in counts.iter_mut().zip(n) {
                        *a = (*a).min(b);
                    }
                }
            }
            field.values = Arc::new(sum.into_iter().map(|x| x as f32).collect());
        }
        Axis::Lon | Axis::Lat => {
            let along_lon = axis == Axis::Lon;
            let values = Arc::make_mut(&mut field.values);
            for j in 0..if along_lon { rows.len() } else { nx } {
                let index = |i| {
                    if along_lon {
                        j * nx + i
                    } else {
                        (i - rows.start) * nx + j
                    }
                };
                let mut sum = 0.;
                let mut min_count = u16::MAX;
                for &(i, weight) in weights {
                    let k = index(i);
                    sum += f64::from(values[k]) * weight;
                    if let Some(n) = &field.counts {
                        min_count = min_count.min(n[k]);
                    }
                }
                if along_lon {
                    sum *= m.lat[rows.start + j].to_radians().cos();
                }
                // 断面化で参照する先頭の位置だけ積分結果で置き換える。
                values[index(first)] = sum as f32;
                if let Some(n) = &mut field.counts {
                    n[index(first)] = min_count;
                }
            }
        }
    }
    Ok(field)
}

/// 読み取り元だけを緯度帯に縮める。重みと出力先は元の全格子で決める。
pub(crate) fn slice_rows(
    v: &View,
    fields: &[Meta],
    areas: &[Vec<f64>],
    rows: std::ops::Range<usize>,
    read: &mut dyn FnMut(usize, usize) -> Result<Vec<Layer>>,
) -> Result<Vec<Layer>> {
    let m = &fields[v.var];
    if let Analysis::Integral { axis, bounds } = v.analysis {
        ensure!(
            !v.varies(axis) && v.layers().len() == 1,
            "積分する軸と変数を確認してください"
        );
        let weights = integral::weights(m, axis, bounds)?;
        if axis == Axis::Lat {
            ensure!(
                weights.iter().all(|(i, _)| rows.contains(i)),
                "緯度行が不足しています"
            );
        }
        let mut reduced = v.clone();
        reduced.analysis = Analysis::None;
        reduced.picks[axis as usize] = Some(Pick::Point(weights[0].0));
        let mut projected = |t, z| {
            let field = integrate(m, &rows, axis, &weights, |i| {
                let mut planes = match axis {
                    Axis::Time => read(i, z)?,
                    Axis::Z => read(t, i)?,
                    Axis::Lon | Axis::Lat => read(t, z)?,
                };
                ensure!(
                    planes.len() == 1
                        && planes[0].var == v.var
                        && planes[0].values.len() == m.nx() * rows.len()
                        && planes[0]
                            .counts
                            .as_ref()
                            .is_none_or(|c| c.len() == planes[0].values.len()),
                    "水平面の形状・変数が一致しません"
                );
                Ok(planes.pop().unwrap())
            })?;
            Ok(vec![field])
        };
        let mut out = slice_rows(&reduced, fields, areas, rows.clone(), &mut projected)?;
        let field = &mut out[0];
        let samples = field
            .samples
            .get_or_insert_with(|| vec![1; field.values.len()]);
        for (i, &x) in field.values.iter().enumerate() {
            if x.is_finite() {
                samples[i] *= weights.len() as u32;
            } else {
                samples[i] = 0;
                if let Some(n) = &mut field.counts {
                    n[i] = 0;
                }
            }
        }
        return Ok(out);
    }
    let width = length(m, v.axes[0]);
    let size = if v.series {
        width
    } else {
        width * length(m, v.axes[1])
    };
    let spatial = averaging(v, Axis::Lon) || averaging(v, Axis::Lat);
    let averaged = spatial || averaging(v, Axis::Time) || averaging(v, Axis::Z);
    let times = select(v, m, Axis::Time, width, false)?;
    let ids = v.layers();
    let mut out = Vec::new();
    for &var in &ids {
        let meta = &fields[var];
        // 格子中心が一致していても、面積・緯度境界・気圧境界は各変数の定義を使う。
        let area = if spatial {
            areas.get(var).map_or(&meta.area[..], Vec::as_slice)
        } else {
            &[]
        };
        ensure!(
            area.is_empty() || area.len() == m.nx() * m.ny(),
            "セル面積の形状が不正です"
        );
        let choose = |axis| select(v, meta, axis, width, !area.is_empty());
        let partner = match v.wind {
            Some([u, w]) if var == u => ids.iter().position(|&i| i == w),
            Some([u, w]) if var == w => ids.iter().position(|&i| i == u),
            _ => None,
        };
        let mut field = Layer {
            var,
            ..Default::default()
        };
        if !averaged {
            field.values = Arc::new(vec![f32::NAN; size])
        }
        let mut selected_rows = choose(Axis::Lat)?;
        if v.varies(Axis::Lat) {
            // 地図・緯度断面の軸は全域のまま保ち、未取得の行には NaN を残す。
            selected_rows.retain(|row| rows.contains(&row.index));
        }
        out.push(Output {
            field,
            cols: choose(Axis::Lon)?,
            rows: selected_rows,
            levels: choose(Axis::Z)?,
            area,
            partner,
            durations: time_weights(v, meta)?,
            mean: averaged.then(|| Mean::new(size, classify(meta) == Kind::Direction)),
        });
    }
    ensure!(
        out[0].rows.iter().all(|row| rows.contains(&row.index)),
        "緯度行が不足しています"
    );
    for level in 0..out[0].levels.len() {
        let z = out[0].levels[level].index;
        for t in &times {
            let planes = read(t.index, z)?;
            ensure!(
                planes.len() == ids.len()
                    && planes.iter().zip(&ids).all(|(p, &id)| p.var == id
                        && p.values.len() == m.nx() * rows.len()
                        && p.counts.as_ref().is_none_or(|c| c.len() == p.values.len())),
                "水平面の形状・変数が一致しません"
            );
            for (src, result) in planes.iter().zip(&mut out) {
                let field = &mut result.field;
                if field.years.is_none() && src.years.is_some() {
                    field.years = src.years;
                    field.reference_years.clone_from(&src.reference_years);
                }
                if src.counts.is_some() && field.counts.is_none() {
                    field.counts = Some(vec![u16::MAX; size])
                }
                let values = Arc::make_mut(&mut field.values);
                let partner = result.partner.map(|i| &planes[i].values);
                let z = &result.levels[level];
                let tz = z.weight * result.durations.get(t.index).copied().unwrap_or(1.);
                for y in &result.rows {
                    let start = (y.index - rows.start) * m.nx();
                    let row = t.offset + z.offset + y.offset;
                    for x in &result.cols {
                        let src_i = start + x.index;
                        let val = src.values[src_i];
                        let valid = val.is_finite() && partner.is_none_or(|p| p[src_i].is_finite());
                        let dst = row + x.offset;
                        if let Some(acc) = &mut result.mean {
                            if !valid {
                                continue;
                            }
                            // 欠測率の異なる行どうしを同じ重みで再平均しない。
                            let xy = if result.area.is_empty() {
                                x.weight * y.weight
                            } else {
                                result.area[y.index * m.nx() + x.index]
                            };
                            acc.add(dst, val as f64, tz * xy);
                        } else if valid {
                            values[dst] = val;
                        }
                        // 単一値の断面では、1年しかなく欠測になった場合も元の年数を残す。
                        if let (Some(from), Some(to)) = (&src.counts, &mut field.counts) {
                            to[dst] = to[dst].min(from[src_i]);
                        }
                    }
                }
            }
        }
    }
    Ok(out
        .into_iter()
        .map(|result| {
            let mut field = result.field;
            if let Some(acc) = result.mean {
                acc.finish(&mut field, v.op == Operation::Anomaly)
            }
            if averaged && let Some(years) = &mut field.counts {
                for (n, x) in years.iter_mut().zip(field.values.iter()) {
                    if !x.is_finite() {
                        *n = 0
                    }
                }
            }
            field
        })
        .collect())
}
