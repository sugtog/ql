//! PDF は海岸線を短いパスに分割し、近接する島をまとめて一度ずつ描く。
use super::*;
use crate::projection::Point;

const TOLERANCE: f64 = 0.08; // pt。300 dpi で 1/3 画素。
const MAX_EDGES: usize = 48;
const TILE: f64 = 4.; // 近い島をまとめるための区分。座標自体は丸めない。

struct Stroke<'a> {
    parts: Vec<&'a [Point]>,
}

impl Stroke<'_> {
    fn draw(&self, cr: &Context) -> Result<()> {
        for part in &self.parts {
            path(cr, part, false);
        }
        cr.stroke()?;
        Ok(())
    }
}

fn tile(x: f64) -> i32 {
    (x / TILE).floor() as i32
}

fn strokes(lines: &Lines) -> Vec<Stroke<'_>> {
    let mut parts = Vec::new();
    for line in lines {
        // 隣のパスと端点を共有する。1区間も省かず、同じ線分を二度引かない。
        for i in (0..line.len().saturating_sub(1)).step_by(MAX_EDGES) {
            let p = &line[i..(i + MAX_EDGES + 1).min(line.len())];
            let left = p.iter().map(|v| v[0]).fold(f64::INFINITY, f64::min);
            let top = p.iter().map(|v| v[1]).fold(f64::INFINITY, f64::min);
            parts.push(((tile(left), tile(top)), p));
        }
    }
    parts.sort_by_key(|p| p.0);
    let mut strokes = Vec::new();
    for nearby in parts.chunk_by(|a, b| a.0 == b.0) {
        let mut left = 0;
        for &(_, part) in nearby {
            if part.len() - 1 > left {
                strokes.push(Stroke { parts: Vec::new() });
                left = MAX_EDGES;
            }
            let stroke = strokes.last_mut().unwrap();
            stroke.parts.push(part);
            left -= part.len() - 1;
        }
    }
    strokes
}

pub(super) fn draw(cr: &Context, map: &Map, key: &Key) -> Result<()> {
    fill(cr, map, key, TOLERANCE)?;
    let parts = lines(key.resolution)
        .par_iter()
        .flat_map_iter(|line| projected(map, line, TOLERANCE))
        .collect();
    cr.new_path();
    set_pen(cr, key);
    for s in strokes(&parts) {
        s.draw(cr)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn land_uses_the_coastline_scale_and_tolerance() -> Result<()> {
        for (region, export, vector, scale) in [
            (crate::view::WORLD, false, false, 50),
            ([120., 150., 20., 50.], false, false, 10),
            (crate::view::WORLD, true, false, 10),
            (crate::view::WORLD, true, true, 10),
        ] {
            let map = Map::new(Projection::PlateCarree, region, [0., 0., 640., 320.], None)?;
            let coast = Key::new(&map, 1., export, 0, None);
            let key = Key::new(&map, 1., export, 0, Some([1, 2, 3]));
            assert_eq!(key.resolution, coast.resolution);
            assert_eq!(key.resolution, scale);
            let reference = ImageSurface::create(Format::ARgb32, 640, 320)?;
            let image = ImageSurface::create(Format::ARgb32, 640, 320)?;
            let tolerance = if vector {
                TOLERANCE
            } else {
                RASTER_PATH_TOLERANCE
            };
            // マスクを塗った上に通常の海岸線を1回だけ描いた結果と比較する。
            let cr = Context::new(&reference)?;
            let [x, y, w, h] = map.rect;
            cr.rectangle(x, y, w, h);
            cr.clip();
            fill(&cr, &map, &key, tolerance)?;
            if vector {
                draw(&cr, &map, &coast)?;
            } else {
                stroke(&cr, &map, &coast, tolerance)?;
            }
            drop(cr);
            let actual = Context::new(&image)?;
            actual.rectangle(x, y, w, h);
            actual.clip();
            Cache::default().draw(&actual, &map, key, vector)?;
            drop(actual);
            assert!(
                *image.take_data()? == *reference.take_data()?,
                "{region:?}, export={export}, vector={vector}"
            );
        }
        Ok(())
    }

    #[test]
    fn paths_have_few_edges_and_preserve_each_segment_once() {
        let lines = vec![
            (0..=MAX_EDGES * 3 + 2).map(|x| [x as f64, 3.]).collect(),
            vec![[3., 2.], [4., 1.], [3., 2.]],
            vec![[3., 2.], [3., 1.]],
            vec![[5., 5.]],
        ];
        let paths = strokes(&lines);
        let edges = |p: &[Point]| p.len() - 1;
        assert!(
            paths
                .iter()
                .all(|s| s.parts.iter().map(|p| edges(p)).sum::<usize>() <= MAX_EDGES)
        );
        let mut actual: Vec<_> = paths
            .iter()
            .flat_map(|s| &s.parts)
            .flat_map(|p| p.windows(2))
            .collect();
        for segment in lines.iter().flat_map(|p| p.windows(2)) {
            let i = actual.iter().position(|s| *s == segment).unwrap();
            actual.swap_remove(i);
        }
        assert!(actual.is_empty());
    }
}
