//! 地図の経緯線と目盛。読める間隔の主目盛だけを置き、位置を追える場合は補助線を省く。
use super::{EPS, Map, Point, Projection::*};
use crate::{
    render::{Pen, rgb, rgba},
    text::Fonts,
    view::GridStyle,
};
use anyhow::Result;
use cairo::{Context, FillRule, LineJoin};

struct Label {
    text: String,
    at: Point,
    half: Point,
}

fn ticks(a: f64, b: f64, target: f64, include_first: bool) -> Vec<f64> {
    let raw = (b - a) / target;
    let power = 10_f64.powf(raw.log10().floor().min(-1.));
    let step = [90., 60., 45., 30., 20., 15., 10., 5., 2., 1.]
        .into_iter()
        .chain([5., 2., 1.].map(|x| x * power))
        .filter(|&x| x <= b - a)
        .min_by(|x, y| (x / raw).ln().abs().total_cmp(&(y / raw).ln().abs()))
        .unwrap_or(raw);
    let lo = if include_first {
        (a / step - 1e-9).ceil()
    } else {
        (a / step + 1e-9).floor() + 1.
    };
    let hi = (b / step - 1e-9).ceil() - 1.;
    (0..(hi - lo + 1.) as usize)
        .map(|i| (lo + i as f64) * step)
        .collect()
}

fn degrees(value: f64, lon: bool) -> String {
    let v = if lon {
        (value + 180.).rem_euclid(360.) - 180.
    } else {
        value
    };
    let suffix = if v.abs() < EPS || (v.abs() - 180.).abs() < EPS {
        ""
    } else if lon {
        if v < 0. { "W" } else { "E" }
    } else if v < 0. {
        "S"
    } else {
        "N"
    };
    let n = format!("{:.6}", v.abs());
    format!("{}°{suffix}", n.trim_end_matches('0').trim_end_matches('.'))
}

fn line(cr: &Context, path: &[Point]) {
    if let Some((&a, rest)) = path.split_first() {
        cr.move_to(a[0], a[1]);
        for &[x, y] in rest {
            cr.line_to(x, y);
        }
    }
}

fn paths(map: &Map, lon: bool, value: f64) -> Vec<Vec<Point>> {
    let [west, east, south, north] = map.region;
    if lon {
        map.polyline(&[[value, south], [value, north]])
    } else {
        map.polyline(&[[west, value], [(west + east) * 0.5, value], [east, value]])
    }
}

fn radial([x, y]: Point, [cx, cy]: Point) -> Point {
    let d = (x - cx).hypot(y - cy).max(EPS);
    [(x - cx) / d, (y - cy) / d]
}

/// Plate Carrée の直交ラベル・目盛は呼び出し側で描き、ここでは経緯線を描く。
pub fn draw(cr: &Context, fonts: &Fonts, map: &Map, unit: f64) -> Result<()> {
    draw_styled(
        cr,
        Pen::new(fonts, unit, false),
        map,
        GridStyle {
            enabled: true,
            ..GridStyle::default()
        },
    )
}
pub(crate) fn draw_styled(
    cr: &Context,
    pen @ Pen {
        fonts,
        u: unit,
        theme,
        ..
    }: Pen<'_>,
    map: &Map,
    style: GridStyle,
) -> Result<()> {
    let [x, y, w, h] = map.rect;
    if w < 50. * unit || h < 40. * unit || (!style.enabled && !style.labels) {
        return Ok(());
    }
    let size = 14. * unit;
    let [west, east, south, north] = map.region;
    let height = north - south;
    let span = east - west;
    let middle = [x + w * 0.5, y + h * 0.5];
    let full = span >= 360. - EPS;
    let polar = matches!(map.projection, NorthPolarStereo | SouthPolarStereo)
        || (matches!(map.projection, LambertAzimuthalEqualArea | Orthographic)
            && map.center[1].abs() >= 90. - EPS);
    let flat = matches!(map.projection, Mollweide | Robinson | EqualEarth);
    // Plate Carrée の経緯度ラベルは直交軸で描くため、ここでは線だけを担当する。
    let draw_labels = style.labels && map.projection != PlateCarree;
    let radial_view = polar || map.projection == LambertConformal;
    // 正角円錐図法で円錐の頂点が向く極は、座標原点ではなく標準緯線で決まる。
    let pole_south = if map.projection == LambertConformal {
        map.parallels[0] + map.parallels[1] < 0.
    } else {
        polar && map.center[1] < 0.
    };
    let outer = if pole_south { north } else { south };
    let inline =
        full && !polar && matches!(map.projection, LambertAzimuthalEqualArea | Orthographic);
    let lon_count = if full && polar {
        (w / unit / 42.).clamp(4., 8.)
    } else if full && map.projection == Orthographic {
        (w / unit / 30.).clamp(6., 12.)
    } else if full && !flat {
        (w / unit / 60.).clamp(4., 8.)
    } else {
        (w / unit / 92.).clamp(3., 6.)
    };
    let lat_count = if full && radial_view {
        (h / unit / 120.).clamp(2., 4.)
    } else {
        (h / unit / 54.).clamp(3., 6.)
    };
    let mut labels: Vec<Label> = Vec::new();
    let mut add = |text: String, p: Point, dir: Point| {
        let half = [fonts.width(cr, &text, size) * 0.5, size * 0.52];
        let interior = dir == [0., 0.];
        for padding in [5., 10., 17., 26.] {
            let at = [
                p[0] + dir[0] * (half[0] + padding * unit),
                p[1] + dir[1] * (half[1] + padding * unit),
            ];
            let gap = 4. * unit;
            if at[0] - half[0] < x - 60. * unit
                || at[0] + half[0] > x + w + 44. * unit
                || at[1] - half[1] < y - 22. * unit
                || at[1] + half[1] > y + h + 28. * unit
                || labels
                    .iter()
                    .any(|q| (0..2).all(|i| (q.at[i] - at[i]).abs() < q.half[i] + half[i] + gap))
            {
                return false;
            }
            // 地図の曲線境界や極域の内周で文字が切れない位置だけを採用する。
            let matches_region = [-1., 0., 1.].into_iter().all(|i| {
                [-1., 0., 1.].into_iter().all(|j| {
                    map.inverse(at[0] + i * (half[0] + unit), at[1] + j * (half[1] + unit))
                        .is_some()
                        == interior
                })
            });
            if matches_region {
                labels.push(Label { text, at, half });
                return true;
            }
            if interior {
                break;
            }
        }
        false
    };

    cr.save()?;
    cr.set_fill_rule(FillRule::EvenOdd);
    cr.new_path();
    for ring in &map.rings {
        line(cr, ring);
        cr.close_path();
    }
    cr.clip();
    // 対応する角度を書けた線のみ描画。緯線が直線の図法は左側の目盛で位置が分かる。
    let mut marks = vec![];
    for lon in ticks(west, east, lon_count, full && !flat) {
        let prefer_inline = inline || (map.projection == Mollweide && outer.abs() > 72.);
        let mut placed = false;
        if draw_labels
            && !prefer_inline
            && let Some(p) = map.forward(lon, outer)
        {
            let dir = if flat {
                [0., 1.]
            } else if full && polar {
                radial(p, middle)
            } else {
                let inner = outer + ((south + north) * 0.5 - outer) * 0.001;
                map.forward(lon, inner).map_or([0., 1.], |q| radial(p, q))
            };
            placed = add(degrees(lon, true), p, dir);
        }
        if draw_labels && !placed && (prefer_inline || !flat) {
            for f in [0.36, 0.64, 0.5] {
                if let Some(p) = map.forward(lon, south + height * f)
                    && add(degrees(lon, true), p, [0., 0.])
                {
                    break;
                }
            }
        }
        if style.enabled {
            for path in paths(map, true, lon) {
                line(cr, &path);
            }
        }
    }
    for lat in ticks(south, north, lat_count, false) {
        let mut placed = false;
        if draw_labels
            && !(inline || full && radial_view)
            && let Some(p) = map.forward(west, lat)
        {
            let dir = if flat {
                [-1., 0.]
            } else {
                map.forward(west + span * 0.001, lat)
                    .map_or([-1., 0.], |q| radial(p, q))
            };
            placed = add(degrees(lat, false), p, dir);
            if flat && placed {
                marks.push(p);
            }
        }
        if draw_labels && !placed && !flat {
            for offset in [-0.082, 0.082, -0.17, 0.] {
                let lon = map.center[0] + span * offset;
                if let Some(p) = map.forward(lon, lat)
                    && add(degrees(lat, false), p, [0., 0.])
                {
                    break;
                }
            }
        }
        if style.enabled {
            for path in paths(map, false, lat) {
                line(cr, &path);
            }
        }
    }
    if style.enabled {
        pen.stroke_grid(cr, style)?;
    }
    cr.restore()?;

    cr.save()?;
    rgba(cr, theme.tick, 0.8);
    cr.set_line_width(0.85 * unit);
    for [px, py] in marks {
        cr.move_to(px, py);
        cr.line_to(px - 3. * unit, py);
    }
    cr.stroke()?;
    cr.set_line_join(LineJoin::Round);
    cr.set_line_width(2.8 * unit);
    for label in labels {
        let [px, py] = label.at;
        let baseline = py + 0.35 * size;
        rgba(cr, theme.canvas, 0.93);
        fonts.path(cr, px, baseline, &label.text, size, 0.5)?;
        cr.stroke()?;
        rgb(cr, theme.tick);
        fonts.draw(cr, px, baseline, &label.text, size, 0.5)?;
    }
    cr.restore()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projection::Projection;
    use cairo::{Format, ImageSurface};

    #[test]
    fn labels_across_dates_and_seam() {
        let labels: Vec<_> = ticks(170., 190., 3., false)
            .into_iter()
            .map(|x| degrees(x, true))
            .collect();
        assert_eq!(labels, ["175°E", "180°", "175°W"]);
        assert_eq!(ticks(0., 360., 6., true), [0., 60., 120., 180., 240., 300.]);
        assert_eq!(degrees(-0.25, false), "0.25°S");
    }

    #[test]
    fn grid_lines_render_for_every_projection() -> Result<()> {
        let fonts = Fonts::new()?;
        let surface = ImageSurface::create(Format::Rgb24, 800, 500)?;
        let cr = Context::new(&surface)?;
        let style = GridStyle {
            enabled: true,
            labels: false,
            ..GridStyle::default()
        };
        for projection in Projection::ALL {
            let map = Map::new(
                projection,
                [-150., 150., -60., 60.],
                [0., 0., 800., 500.],
                None,
            )?;
            draw_styled(&cr, Pen::new(&fonts, 1., false), &map, style)?;
        }
        Ok(())
    }
}
