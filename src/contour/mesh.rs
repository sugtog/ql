//! 隣り合う同色セルどうしの内部の辺を省き、外周だけを閉じる。
use super::paths::{Edge, Node, Path, Point};
use super::stitch::stitch;
use std::collections::BTreeMap;

/// x, y の各セル端は対応する軸の向き。非連続な端は別の節点として扱う。
pub(crate) fn mesh<T: Copy + Ord>(xs: &[Point], ys: &[Point], values: &[T]) -> Vec<(T, Vec<Path>)> {
    let nx = xs.len();
    debug_assert_eq!(values.len(), nx * ys.len());
    let mut groups = BTreeMap::<T, Vec<Edge>>::new();
    for (j, y) in ys.iter().enumerate() {
        let start_y = j == 0 || ys[j - 1][1] != y[0];
        let end_y = j + 1 == ys.len() || ys[j + 1][0] != y[1];
        let iy = [2 * j + usize::from(start_y), 2 * j + 2];
        for (i, x) in xs.iter().enumerate() {
            let k = j * nx + i;
            let v = values[k];
            let start_x = i == 0 || xs[i - 1][1] != x[0];
            let end_x = i + 1 == nx || xs[i + 1][0] != x[1];
            let exposed = [
                start_y || values[k - nx] != v,
                end_x || values[k + 1] != v,
                end_y || values[k + nx] != v,
                start_x || values[k - 1] != v,
            ];
            if !exposed.contains(&true) {
                continue;
            }
            let ix = [2 * i + usize::from(start_x), 2 * i + 2];
            let vertex = |a: usize, b: usize| Node {
                key: ix[a] + (2 * nx + 1) * iy[b],
                p: [x[a], y[b]],
            };
            let p = [vertex(0, 0), vertex(1, 0), vertex(1, 1), vertex(0, 1)];
            let edges = groups.entry(v).or_default();
            for n in 0..4 {
                if exposed[n] {
                    let mut e = [p[n], p[(n + 1) % 4]];
                    if (x[1] < x[0]) != (y[1] < y[0]) {
                        e.reverse();
                    }
                    edges.push(e);
                }
            }
        }
    }
    groups
        .into_iter()
        .map(|(v, edges)| (v, stitch(edges, true)))
        .collect()
}
