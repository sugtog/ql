//! 各交点の出辺をつないで折れ線を作る。方向が逆の重複辺は平らな尾根などで生じる。
use super::paths::{Edge, Path, Point};
use std::collections::HashMap;

const NONE: usize = usize::MAX;

struct Junction {
    first: usize,
    balance: isize,
}
impl Default for Junction {
    fn default() -> Self {
        Self {
            first: NONE,
            balance: 0,
        }
    }
}

fn angle(a: Point, b: Point, c: Point) -> f64 {
    let (u, v) = (b[0] - a[0], b[1] - a[1]);
    let (x, y) = (c[0] - b[0], c[1] - b[1]);
    (u * y - v * x).atan2(u * x + v * y)
}

pub(super) fn stitch(edges: Vec<Edge>, filled: bool) -> Vec<Path> {
    if !filled
        && edges.len() > 128
        && let Some(lines) = chains(&edges)
    {
        return lines;
    }
    let n = edges.len();
    let mut starts = HashMap::<usize, Junction>::with_capacity(n);
    let mut next = vec![NONE; n];
    let mut active = vec![true; n];
    for (i, [a, b]) in edges.iter().enumerate() {
        let end = starts.entry(b.key).or_default();
        end.balance -= 1;
        let mut j = end.first;
        while j != NONE {
            if active[j] && edges[j][1].key == a.key {
                active[i] = false;
                active[j] = false;
                break;
            }
            j = next[j];
        }
        let start = starts.entry(a.key).or_default();
        start.balance += 1;
        next[i] = start.first;
        start.first = i;
    }

    let mut out = Vec::new();
    // 始点が図外や欠測域にある開いた線を先に取り出し、残った閉曲線をたどる。
    for open in [true, false] {
        if open && filled {
            continue;
        }
        for i in 0..n {
            let start = edges[i][0];
            if !active[i] || (open && starts[&start.key].balance <= 0) {
                continue;
            }
            let mut line = vec![start.p];
            let mut j = i;
            loop {
                active[j] = false;
                let [a, b] = edges[j];
                if b.key == start.key {
                    line.push(start.p);
                    break;
                }
                line.push(b.p);
                let mut k = starts[&b.key].first;
                j = NONE;
                while k != NONE {
                    // 等値点で二つの領域が接する場合は左折して別々に閉じる。
                    if active[k]
                        && (j == NONE
                            || angle(a.p, b.p, edges[k][1].p) > angle(a.p, b.p, edges[j][1].p))
                    {
                        j = k;
                    }
                    k = next[k];
                }
                if j == NONE {
                    break;
                }
            }
            if !filled || (line.len() >= 4 && line.first() == line.last()) {
                out.push(line)
            }
        }
    }
    out
}

// 等値線のほとんどの交点は入辺・出辺が1本ずつ。いずれかが
// 複数ある特異点や、対になった逆方向の辺は通常の接続処理に任せる。
fn chains(edges: &[Edge]) -> Option<Vec<Path>> {
    let n = edges.len();
    // 格子点の識別子だけを照合し、鎖をたどる間は整数の添字だけを使う。
    let len = (n * 2).next_power_of_two();
    let mut outgoing = vec![NONE; len];
    let mask = len - 1;
    let shift = usize::BITS - len.ilog2();
    let find = |outgoing: &[usize], key: usize| {
        let mut slot = key.wrapping_mul(0x9e3779b97f4a7c15u64 as usize) >> shift;
        while outgoing[slot] != NONE && edges[outgoing[slot]][0].key != key {
            slot = (slot + 1) & mask;
        }
        slot
    };
    for (i, [a, _]) in edges.iter().enumerate() {
        let slot = find(&outgoing, a.key);
        if outgoing[slot] != NONE {
            return None;
        }
        outgoing[slot] = i;
    }
    let mut next = vec![NONE; n];
    let mut head = vec![true; n];
    for (i, [a, b]) in edges.iter().enumerate() {
        let j = outgoing[find(&outgoing, b.key)];
        if j != NONE {
            if !head[j] || edges[j][1].key == a.key {
                return None;
            }
            next[i] = j;
            head[j] = false;
        }
    }
    let mut out = Vec::new();
    let mut active = vec![true; n];
    for open in [true, false] {
        for i in 0..n {
            if !active[i] || (open && !head[i]) {
                continue;
            }
            let mut path = vec![edges[i][0].p];
            let mut j = i;
            while j != NONE && active[j] {
                active[j] = false;
                path.push(edges[j][1].p);
                j = next[j];
            }
            if j == i {
                *path.last_mut().unwrap() = edges[i][0].p;
            }
            out.push(path);
        }
    }
    Some(out)
}
