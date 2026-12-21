//! 三角形を横切る等値線と、有効域の外周だけから塗りの閉曲線をつくる。
//! 格子ごとの塗りつぶしは行わず、同じ階級内の継ぎ目を PDF に残さない。
use super::stitch::stitch;
use super::{Cell, OVER, UNDER, angle};
use crate::color::{lower_cut, upper_cut};
use rayon::prelude::*;

pub(super) type Point = [f64; 2];
pub(super) type Path = Vec<Point>;

/// 隣り合うセルで同じ交点を共有するための格子上の識別子。
/// 丸めた座標で接続すると、非常に狭い階級の境界が消えてしまう。
#[derive(Clone, Copy)]
pub(super) struct Node {
    pub key: usize,
    pub p: Point,
}
pub(super) type Edge = [Node; 2];

#[derive(Clone, Copy)]
struct Vertex {
    p: Point,
    z: f64,
    // 半格子単位の位置に、各等値線用の空きを確保。
    id: usize,
}

impl Vertex {
    fn node(self) -> Node {
        Node {
            key: self.id * 2,
            p: self.p,
        }
    }
}

#[derive(Clone, Copy)]
struct Cut {
    z: f64,
    id: usize,
    low: usize,
    high: usize,
    strict: bool,
}

impl Cut {
    fn high_side(self, v: f64) -> bool {
        if self.strict { v > self.z } else { v >= self.z }
    }
    fn cross(self, a: Vertex, b: Vertex) -> Node {
        let (lo, hi) = if a.z < b.z { (a, b) } else { (b, a) };
        if self.z == lo.z {
            return lo.node();
        }
        if self.z == hi.z {
            return hi.node();
        }
        let w = (self.z - lo.z) / (hi.z - lo.z);
        Node {
            key: a.id + b.id + self.id + 1,
            p: [
                lo.p[0] + w * (hi.p[0] - lo.p[0]),
                lo.p[1] + w * (hi.p[1] - lo.p[1]),
            ],
        }
    }
}

fn cuts(levels: &[f64], cyclic: bool, filled: bool) -> Vec<Cut> {
    let n = levels.len();
    let basic = levels.iter().enumerate().map(|(id, &z)| Cut {
        z,
        id,
        low: id,
        high: id + 1,
        strict: filled && id + 1 == n,
    });
    if !cyclic {
        return basic.collect();
    }
    // 0°と360°は同じ境界。端点を省いた手動階級でも折り返し位置で色を切り替える。
    let mut one = Vec::new();
    let seam = levels.iter().position(|&z| z == 0. || z == 360.);
    if seam.is_some() || filled {
        let low = levels.partition_point(|&l| l < 360.);
        let high = levels.partition_point(|&l| l <= 0.);
        if !filled || low != high {
            one.push(Cut {
                z: 0.,
                id: seam.unwrap_or(n),
                low,
                high,
                strict: false,
            });
        }
    }
    one.extend(basic.filter(|c| c.z > 0. && c.z < 360.));
    let mut out = Vec::with_capacity(3 * one.len());
    for shift in [-360., 0., 360.] {
        out.extend(one.iter().map(|c| Cut {
            z: c.z + shift,
            ..*c
        }));
    }
    out
}

fn cell(data: &[f32], nx: usize, i: usize, cyclic: bool) -> Option<Cell> {
    Cell::new(
        [data[i], data[i + 1], data[i + nx + 1], data[i + nx]],
        cyclic,
    )
}

#[derive(Clone)]
struct Tracer<'a> {
    data: &'a [f32],
    nx: usize,
    next_row: usize,
    valid: Vec<bool>,
    levels: Vec<f64>,
    cuts: Vec<Cut>,
    cyclic: bool,
    filled: bool,
    edges: Vec<Vec<Edge>>,
}

impl<'a> Tracer<'a> {
    fn new(data: &'a [f32], nx: usize, levels: &[f64], cyclic: bool, filled: bool) -> Option<Self> {
        if nx < 2
            || data.len() / nx < 2
            || !data.len().is_multiple_of(nx)
            || levels.len() <= usize::from(filled)
            || levels.iter().any(|l| !l.is_finite())
            || !levels.windows(2).all(|l| l[0] < l[1])
        {
            return None;
        }
        // 単精度の値と10進数の境界がわずかにずれる場合も、画面と同じ位置で区切る。
        let mut adjusted: Vec<_> = levels.iter().copied().map(lower_cut).collect();
        if levels.len() > 1 {
            let last = levels.len() - 1;
            adjusted[last] = upper_cut(levels[last]);
        }
        let valid = if filled && (cyclic || !data.iter().all(|x| x.is_finite())) {
            (0..data.len())
                .map(|i| {
                    i + nx + 1 < data.len()
                        && i % nx + 1 < nx
                        && cell(data, nx, i, cyclic).is_some()
                })
                .collect()
        } else {
            Vec::new()
        };
        Some(Self {
            data,
            nx,
            next_row: 0,
            valid,
            cuts: cuts(&adjusted, cyclic, filled),
            levels: adjusted,
            cyclic,
            filled,
            edges: Vec::new(),
        })
    }
    fn hidden(&self, k: usize) -> bool {
        !self.valid.is_empty() && !self.valid[k]
    }
    fn triangle(&mut self, a: Vertex, b: Vertex, c: Vertex, cuts: std::ops::Range<usize>) {
        for &cut in &self.cuts[cuts] {
            let (ha, hb, hc) = (cut.high_side(a.z), cut.high_side(b.z), cut.high_side(c.z));
            if ha == hb && hb == hc {
                continue;
            }
            // 孤立した頂点を先頭に回し、高い側を左に見て線を引く。
            let (p, q, r, high) = if ha == hb {
                (c, a, b, hc)
            } else if hb == hc {
                (a, b, c, ha)
            } else {
                (b, c, a, hb)
            };
            let mut s = [cut.cross(p, q), cut.cross(p, r)];
            if s[0].key == s[1].key {
                continue;
            }
            if !high {
                s.reverse()
            }
            if self.filled {
                self.edges[cut.high].push(s);
                self.edges[cut.low].push([s[1], s[0]]);
            } else {
                self.edges[cut.id].push(s);
            }
        }
    }

    // 有効域と欠測・図外の境界。各交点でその辺を隣り合う階級に分配する。
    fn border(&mut self, a: Vertex, b: Vertex) {
        let reverse = a.z > b.z;
        let (a, b) = if reverse { (b, a) } else { (a, b) };
        let mut start = a.node();
        let mut end_bin = None;
        let first = self.cuts.partition_point(|c| c.z <= a.z);
        for &cut in &self.cuts[first..] {
            if cut.z >= b.z {
                break;
            }
            let next = cut.cross(a, b);
            self.edges[cut.low].push(if reverse {
                [next, start]
            } else {
                [start, next]
            });
            start = next;
            end_bin = Some(cut.high);
        }
        let bin = end_bin.unwrap_or_else(|| {
            let mid = 0.5 * (a.z + b.z);
            let z = if self.cyclic { angle(mid) } else { mid };
            let last = self.levels[self.levels.len() - 1];
            if z == last {
                self.levels.len() - 1
            } else {
                self.levels.partition_point(|&l| l <= z)
            }
        });
        let end = b.node();
        self.edges[bin].push(if reverse { [end, start] } else { [start, end] });
    }

    // 欠測のない通常の等値線は、各格子点の属する区間を一度だけ調べる。
    // 等値なら高い側。隣接点が同じ区間のときは二分探索を省ける。
    fn classify(&self, j: usize, row: &mut [usize]) {
        let mut bin = 0;
        let (mut lo, mut hi) = (f64::NEG_INFINITY, self.levels[0]);
        for (&x, index) in self.data[j * self.nx..(j + 1) * self.nx].iter().zip(row) {
            let x = f64::from(x);
            if x < lo || x >= hi {
                bin = self.levels.partition_point(|&v| v <= x);
                lo = if bin == 0 {
                    f64::NEG_INFINITY
                } else {
                    self.levels[bin - 1]
                };
                hi = self.levels.get(bin).copied().unwrap_or(f64::INFINITY);
            }
            *index = bin;
        }
    }

    // 大きい塗りは格子点に沿って分割し、境界を閉じてから順次 PDF に渡す。
    // 等値線は破線やラベルの連続性が必要なため、途中で切らない。
    fn trace(&mut self, max_edges: usize) -> Option<Vec<Vec<Edge>>> {
        let nx = self.nx;
        let ny = self.data.len() / nx;
        let first_row = self.next_row;
        if first_row + 1 >= ny {
            return None;
        }
        self.edges = vec![Vec::new(); self.levels.len() + usize::from(self.filled)];
        let stride = 4 * nx;
        let slots = self.levels.len() + 2;
        let scalar = !self.cyclic
            && !self.filled
            && self.data[first_row * nx..].iter().all(|z| z.is_finite());
        let mut above = if scalar { vec![0; nx] } else { Vec::new() };
        let mut below = above.clone();
        if scalar {
            self.classify(first_row, &mut above);
        }
        for j in first_row..ny - 1 {
            if scalar {
                std::mem::swap(&mut below, &mut above);
                self.classify(j + 1, &mut above);
            }
            let close = j + 2 == ny
                || (self.filled && self.edges.iter().map(Vec::len).sum::<usize>() >= max_edges);
            for i in 0..nx - 1 {
                let k = j * nx + i;
                let (c, first, last, cut_cell) = if scalar {
                    let (a, b, d, e) = (below[i], below[i + 1], above[i], above[i + 1]);
                    let first = a.min(b).min(d.min(e));
                    let last = a.max(b).max(d.max(e));
                    if first == last {
                        continue;
                    }
                    let values = [
                        self.data[k],
                        self.data[k + 1],
                        self.data[k + nx + 1],
                        self.data[k + nx],
                    ];
                    (
                        Cell {
                            v: values.map(f64::from),
                            missing: None,
                        },
                        first,
                        last,
                        true,
                    )
                } else {
                    let Some(c) = cell(self.data, nx, k, self.cyclic) else {
                        continue;
                    };
                    let min = c.v.into_iter().fold(f64::INFINITY, f64::min);
                    let max = c.v.into_iter().fold(f64::NEG_INFINITY, f64::max);
                    let first = self.cuts.partition_point(|cut| cut.z < min);
                    let last = self.cuts.partition_point(|cut| cut.z <= max);
                    (c, first, last, first < last && min != max)
                };
                let outer = [
                    j == first_row || self.hidden(k - nx),
                    i + 2 == nx || self.hidden(k + 1),
                    close || self.hidden(k + nx),
                    i == 0 || self.hidden(k - 1),
                ];
                if !cut_cell && !(self.filled && (c.missing.is_some() || outer.contains(&true))) {
                    continue;
                }
                let v = |x, y, z| Vertex {
                    p: [i as f64 + x as f64 * 0.5, j as f64 + y as f64 * 0.5],
                    z,
                    id: ((2 * j + y) * stride + 2 * i + x) * slots,
                };
                let [a, b, d, e] = c.v;
                let p = [v(0, 0, a), v(2, 0, b), v(2, 2, d), v(0, 2, e)];
                if let Some(missing) = c.missing {
                    let [r, s, t] = [
                        p[(missing + 1) % 4],
                        p[(missing + 2) % 4],
                        p[(missing + 3) % 4],
                    ];
                    if cut_cell {
                        self.triangle(r, s, t, first..last)
                    }
                    if self.filled {
                        self.border(t, r)
                    }
                } else if cut_cell {
                    let center = v(1, 1, c.center());
                    for n in 0..4 {
                        self.triangle(p[n], p[(n + 1) % 4], center, first..last);
                    }
                }
                if self.filled {
                    for n in 0..4 {
                        let (r, s) = (p[n], p[(n + 1) % 4]);
                        if outer[n] && r.z.is_finite() && s.z.is_finite() {
                            self.border(r, s)
                        }
                    }
                }
            }
            if close {
                self.next_row = j + 1;
                break;
            }
        }
        Some(std::mem::take(&mut self.edges))
    }
}

/// 各等値線を連続する折れ線にし、線の値と組にして返す。閉曲線は始点を繰り返す。
pub fn isolines(data: &[f32], nx: usize, levels: &[f64], cyclic: bool) -> Vec<(f64, Path)> {
    let mut out = Vec::new();

    let Some(mut tracer) = Tracer::new(data, nx, levels, cyclic, false) else {
        return out;
    };
    // 切るのはセルの探索だけ。格子点の識別子と辺の順番を保ったまま
    // 階級ごとに連結するので、行の境界で破線やラベルが途切れない。
    let rows = data.len() / nx - 1;
    let parts = (4 * rayon::current_num_threads())
        .min(data.len().div_ceil(24_576))
        .min(rows);
    let groups = if parts == 1 {
        tracer
            .trace(usize::MAX)
            .unwrap()
            .into_iter()
            .map(|edges| stitch(edges, false))
            .collect()
    } else {
        let step = rows.div_ceil(parts);
        let stripes: Vec<_> = (0..rows)
            .into_par_iter()
            .step_by(step)
            .map(|start| {
                let mut sub = tracer.clone();
                sub.next_row = start;
                sub.data = &data[..((start + step).min(rows) + 1) * nx];
                sub.trace(usize::MAX).unwrap()
            })
            .collect();
        let mut groups = vec![Vec::with_capacity(stripes.len()); levels.len()];
        for row in stripes {
            for (group, edges) in groups.iter_mut().zip(row) {
                group.push(edges)
            }
        }
        groups
            .into_par_iter()
            .map(|group| {
                let mut edges = Vec::with_capacity(group.iter().map(Vec::len).sum());
                for row in group {
                    edges.extend(row);
                }
                stitch(edges, false)
            })
            .collect::<Vec<_>>()
    };
    for (lines, &level) in groups.into_iter().zip(levels) {
        out.extend(lines.into_iter().map(|line| (level, line)));
    }
    out
}

pub(crate) fn band_strips<'a>(
    data: &'a [f32],
    nx: usize,
    levels: &[f64],
    cyclic: bool,
    max_edges: usize,
) -> impl Iterator<Item = (usize, Vec<Path>)> + 'a {
    let mut tracer = Tracer::new(data, nx, levels, cyclic, true);
    let n = levels.len();
    std::iter::from_fn(move || tracer.as_mut()?.trace(max_edges)).flat_map(move |groups| {
        groups
            .into_iter()
            .enumerate()
            .filter_map(move |(k, edges)| {
                let rings = stitch(edges, true);
                let bin = if k == 0 {
                    UNDER
                } else if k == n {
                    OVER
                } else {
                    k - 1
                };
                (!rings.is_empty()).then_some((bin, rings))
            })
    })
}

/// 同じ階級に属する全閉曲線をまとめて返す。穴も含め偶奇規則で塗る。
/// 上限と一致する値は最上階級に含め、それ以外の境界では高い側を採る。
pub fn bands(data: &[f32], nx: usize, levels: &[f64], cyclic: bool) -> Vec<(usize, Vec<Path>)> {
    band_strips(data, nx, levels, cyclic, usize::MAX).collect()
}
