use super::*;

fn close(x: f64, y: f64) {
    assert!((x - y).abs() < 1e-10, "actual {x}, expected {y}");
}

#[test]
fn interpolation_matches_a_plane_on_all_four_triangles() {
    let linear = |x: f64, y: f64| 2.0 - 3.0 * x + 5.0 * y;
    for x in 0..=20 {
        for y in 0..=20 {
            let (x, y) = (x as f64 / 20., y as f64 / 20.);
            close(interpolate([2., -1., 4., 7.], x, y, false), linear(x, y));
            close(interpolate([7.; 4], x, y, false), 7.);
        }
    }
}

#[test]
fn angular_wrap_and_singular_direction() {
    let angles = [359., 1., 1., 359.];
    close(interpolate(angles, 0.25, 0.5, true), 359.5);
    close(interpolate(angles, 0.5, 0.5, true), 0.);
    close(interpolate(angles, 0.75, 0.5, true), 0.5);
    assert!(interpolate([0., 90., 180., 270.], 0.5, 0.5, true).is_nan());
}

#[test]
fn missing_corner_retains_only_the_valid_triangle() {
    let mut values = [0., 2., 6., 4.];
    for (k, (x, y)) in [(0., 0.), (1., 0.), (1., 1.), (0., 1.)]
        .into_iter()
        .enumerate()
    {
        let old = values[k];
        values[k] = f32::NAN;
        assert!(interpolate(values, x, y, false).is_nan());
        close(
            interpolate(values, 1. - x, 1. - y, false),
            2. * (1. - x) + 4. * (1. - y),
        );
        close(interpolate(values, 0.5, 0.5, false), 3.);
        values[k] = old;
    }
    assert!(interpolate([1., f32::NAN, 2., f32::NAN], 0.5, 0.5, false).is_nan());
}

fn area(r: &[[f64; 2]]) -> f64 {
    r.windows(2)
        .map(|p| p[0][0] * p[1][1] - p[0][1] * p[1][0])
        .sum::<f64>()
        / 2.
}

#[test]
fn constant_fields_exact_levels_and_strict_overflow() {
    for (v, bin) in [
        (-0.1, UNDER),
        (0., 0),
        (0.5, 0),
        (1., 1),
        (2., 1),
        (2.01, OVER),
    ] {
        let fills = bands(&[v; 12], 4, &[0., 1., 2.], false);
        assert_eq!(fills.len(), 1);
        assert_eq!(fills[0].0, bin);
        assert_eq!(fills[0].1.len(), 1);
        close(area(&fills[0].1[0]), 6.);
        assert!(isolines(&[v; 12], 4, &[v as f64], false).is_empty());
    }
}

#[test]
fn straight_lines_shape_lower_and_upper_regions() {
    let z = [0., 1., 2., 3., 0., 1., 2., 3., 0., 1., 2., 3.];
    let levels = [0.5, 1., 1.25, 1.5];
    let paths = isolines(&z, 4, &levels, false);
    assert_eq!(paths.len(), 4);
    for (level, path) in paths {
        for p in &path {
            close(p[0], level);
        }
        close(path[0][1], 2.);
        close(path.last().unwrap()[1], 0.);
    }
    let fills = bands(&z, 4, &levels, false);
    assert_eq!(fills.len(), 5);
    for (bin, rings) in fills {
        let expected = match bin {
            UNDER | 0 => 1.,
            1 | 2 => 0.5,
            OVER => 3.,
            _ => unreachable!(),
        };
        assert_eq!(rings.len(), 1);
        let r = &rings[0];
        assert_eq!(r.first(), r.last());
        close(area(r), expected);
    }
}

#[test]
fn angular_zero_wrap_is_a_single_contour_and_two_bands() {
    let z = [359., 1., 359., 1., 359., 1.];
    let levels = [0., 90., 180., 270., 360.];
    let paths = isolines(&z, 2, &levels, true);
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0].0, 0.);
    for p in &paths[0].1 {
        close(p[0], 0.5)
    }
    let fills = bands(&z, 2, &levels, true);
    assert_eq!(fills.len(), 2);
    for (i, rs) in fills {
        assert!(i == 0 || i == 3);
        assert_eq!(rs.len(), 1);
        close(area(&rs[0]), 1.);
    }
}

#[test]
fn missing_island_is_a_hole() {
    let mut z = [1.; 25];
    z[12] = f32::NAN;
    let fills = bands(&z, 5, &[0., 2.], false);
    assert_eq!(fills.len(), 1);
    let rings = &fills[0].1;
    assert_eq!(rings.len(), 2);
    assert!(rings.iter().any(|r| area(r) == 16.));
    assert!(rings.iter().any(|r| area(r) == -2.));
    let strips: Vec<_> = band_strips(&z, 5, &[0., 2.], false, 1).collect();
    assert_eq!(strips.len(), 2);
    for (_, rings) in strips {
        close(rings.iter().map(|r| area(r)).sum(), 7.);
    }
}

#[test]
fn mesh_merges_touching_cells_but_keeps_holes_and_time_gaps() {
    let x = [[0., 1.], [1., 2.], [2., 3.], [5., 6.]];
    let y = [[3., 2.], [2., 1.], [1., 0.]];
    let mut values = [0; 12];
    values[5] = 1;
    let colors = mesh(&x, &y, &values);
    let mut areas: Vec<_> = colors[0].1.iter().map(|r| area(r)).collect();
    areas.sort_by(f64::total_cmp);
    assert_eq!(areas, [-1., 3., 9.]);
    close(area(&colors[1].1[0]), 1.);
}

#[test]
fn flat_f32_values_on_decimal_levels() {
    for (v, expected) in [(0.1, 0), (0.7, 1), (0.9, 2), (1.1, 2)] {
        let fills = bands(&[v; 6], 3, &[0.1, 0.7, 0.9, 1.1], false);
        assert_eq!(fills.len(), 1);
        assert_eq!(fills[0].0, expected, "value={v}");
    }
    let fills = bands(&[0.7, 0.7, 1.2, 0.7, 0.7, 1.2], 3, &[0.1, 0.7, 1.1], false);
    assert_eq!(fills.len(), 2);
    assert_eq!(fills[0].0, 1);
    assert_eq!(fills[1].0, OVER);
}

#[test]
fn decimal_threshold_splits_neighboring_f32_values_in_half() {
    for level in [0.7_f32, 1.1_f32] {
        let row = [level.next_down(), level.next_up()];
        let z = [row, row].concat();
        let levels = [0.1, 0.7, 1.1];
        let fills = bands(&z, 2, &levels, false);
        assert_eq!(fills.len(), 2);
        for (_, rings) in fills {
            close(area(&rings[0]), 0.5);
        }
        let lines = isolines(&z, 2, &levels, false);
        assert_eq!(lines.len(), 1);
        for point in &lines[0].1 {
            close(point[0], 0.5);
        }
    }
}

#[test]
fn cyclic_triangle_normalizes_the_first_valid_vertex() {
    let v = [f32::NAN, -45., 5., 30.];
    close(interpolate(v, 1., 0., true), 315.);
    close(interpolate(v, 1., 0.5, true), 340.);
    let fills = bands(
        &[v[0], v[1], v[3], v[2]],
        2,
        &[0., 90., 180., 270., 360.],
        true,
    );
    close(
        fills
            .iter()
            .flat_map(|(_, rs)| rs.iter().map(|r| area(r)))
            .sum::<f64>(),
        0.5,
    );
}

#[test]
fn saddle_connections_are_identical_for_fill_and_lines() {
    let data = [1., -1., -1., 1.];
    let fill = bands(&data, 2, &[-1., 0., 1.], false);
    let lines = isolines(&data, 2, &[0.], false);
    assert_eq!(lines.len(), 2);
    assert_eq!(fill.len(), 2);
    for (_, rings) in fill {
        close(rings.iter().map(|p| area(p)).sum(), 0.5);
        for (_, line) in &lines {
            for edge in line.windows(2) {
                assert!(
                    rings
                        .iter()
                        .any(|r| r.windows(2).any(|e| e == edge || e == [edge[1], edge[0]]))
                );
            }
        }
    }
}

#[test]
fn long_isolines_cross_row_partitions_in_order() {
    // 4行周期で傾斜を変える平面。各境界は全行を貫く開いた折れ線になる。
    let nx = 257;
    let data: Vec<_> = (0..100 * nx)
        .map(|i| 64. + (i % nx) as f32 * 0.25 + (i / nx % 4) as f32 * 0.5)
        .collect();
    let levels = [75.125, 92., 109.5];
    let lines = isolines(&data, nx, &levels, false);
    // ここでは角度の折り返しがなく、循環用の三角形処理でも座標が一致する。
    assert_eq!(lines, isolines(&data, nx, &levels, true));
    assert_eq!(lines.len(), levels.len());
    for ((_, line), &z) in lines.iter().zip(&levels) {
        close(line[0][1], 99.);
        close(line.last().unwrap()[1], 0.);
        let rows: Vec<_> = line.iter().filter(|p| p[1].fract() == 0.).collect();
        assert_eq!(rows.len(), 100);
        for (j, &&[x, y]) in rows.iter().rev().enumerate() {
            close(y, j as f64);
            close(64. + x * 0.25 + (j % 4) as f64 * 0.5, z);
        }
    }
}
