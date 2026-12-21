use super::*;

const WORLD: [f64; 4] = [-30., 330., -90., 90.];
const RECT: [f64; 4] = [10., 20., 1000., 600.];

fn world(projection: Projection) -> Map {
    Map::new(projection, WORLD, RECT, None).unwrap()
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-7, "{a} != {b}");
}

#[test]
fn projection_parameter_defaults_and_limits() {
    let region = [110., 150., -50., -10.];
    for projection in Projection::ALL {
        let map = Map::new(projection, region, RECT, None).unwrap();
        assert_eq!(map.center, projection.default_center(region));
        near(map.center[0], 130.);
        let expected_lat = match projection {
            NorthPolarStereo => 90.,
            SouthPolarStereo => -90.,
            _ => -30.,
        };
        near(map.center[1], expected_lat);
        assert!(Map::new(projection, WORLD, RECT, Some([0., 91.])).is_err());
    }
    assert_eq!(world(LambertConformal).parallels, [33., 45.]);
    let south = Map::new(LambertConformal, WORLD, RECT, Some([150., -40.])).unwrap();
    assert_eq!(south.parallels, [-33., -45.]);
    assert_eq!(south.region, [-30., 330., -90., 30.]);
    for p in [[0., 0.], [-20., 20.], [30., 90.], [f64::NAN, -60.]] {
        assert!(Map::with_parallels(LambertConformal, WORLD, RECT, None, Some(p)).is_err());
    }
}

#[test]
fn custom_lambert_conformal_and_tangent_cone() -> Result<()> {
    let make = |lat, parallels| {
        Map::with_parallels(
            LambertConformal,
            WORLD,
            RECT,
            Some([135., lat]),
            Some(parallels),
        )
    };
    // PROJ 9.7.1, +proj=lcc +R=1 +lon_0=135 +lat_0=-40 +lat_1=-12 +lat_2=-61.
    let map = make(-40., [-12., -61.])?;
    let [x, y] = map.raw.forward([147., -22.]).unwrap();
    near(x, 0.18257721437519558);
    near(y, 0.27690776134070494);
    assert!(make(-90., [30., 30.]).is_err());
    // 低緯度に標準緯線を置いても、極はどの経度から投影しても同じ1点。
    let low = make(15., [5., 10.])?;
    let pole = low.forward(135., 90.).unwrap();
    near(pole[0], low.forward(180., 90.).unwrap()[0]);
    near(pole[1], low.forward(180., 90.).unwrap()[1]);
    for (lat0, lines) in [(90., [30., 30.]), (-90., [-30., -30.]), (0., [-5., 35.])] {
        let map = make(lat0, lines)?;
        assert_eq!(map.center, [135., lat0]);
        let [x, y] = map.forward(142., 25.).unwrap();
        let [lon, lat] = map.inverse(x, y).unwrap();
        near(lon, 142.);
        near(lat, 25.);
    }
    Ok(())
}

#[test]
fn rectangular_edges_and_selection() {
    let map = world(Projection::PlateCarree);
    let [x, y, w, h] = map.rect;
    for (a, b) in map.rect.into_iter().zip([10., 70., 1000., 500.]) {
        near(a, b);
    }
    near(map.forward(-30., 0.).unwrap()[0], x);
    near(map.forward(330., 0.).unwrap()[0], x + w);
    near(map.forward(150., 90.).unwrap()[1], y);
    near(map.forward(150., -90.).unwrap()[1], y + h);
    near(
        map.forward(-170., 0.).unwrap()[0],
        map.forward(190., 0.).unwrap()[0],
    );
    near(map.inverse(x + w, y + h).unwrap()[0], 330.);
    let a = map.forward(170., -10.).unwrap();
    let b = map.forward(-170., 10.).unwrap();
    for (actual, expected) in map
        .selection(b, a)
        .unwrap()
        .into_iter()
        .zip([170., 190., -10., 10.])
    {
        near(actual, expected);
    }
    assert!(map.selection([0., 0.], [5., 5.]).is_none());
    assert!(map.selection(a, a).is_none());
}

#[test]
fn rectangular_geographic_clipping() {
    let map = world(Projection::PlateCarree);
    let pieces = map.polyline(&[[-40., 0.], [-20., 0.]]);
    assert_eq!(pieces.len(), 2);
    for part in &pieces {
        assert!(part.len() >= 2);
        assert!((part[0][0] - part.last().unwrap()[0]).abs() < 30.);
    }
    let cell = map.polygon(&[[-40., -5.], [-20., -5.], [-20., 5.], [-40., 5.]]);
    assert_eq!(cell.len(), 2);
    assert!(
        cell.iter()
            .all(|ring| (ring[0][0] - ring[1][0]).abs() < 30.)
    );
    let region = Map::new(Projection::PlateCarree, [170., 190., -15., 15.], RECT, None).unwrap();
    assert!(region.forward(0., 0.).is_none());
    assert!(region.forward(190., 16.).is_none());
    assert!(region.polyline(&[[5., 20.], [185., 20.]]).is_empty());
    assert_eq!(region.polyline(&[[178., 0.], [-178., 0.]]).len(), 1);
    let clipped = region.polyline(&[[150., 0.], [210., 0.]]);
    near(clipped[0][0][0], region.rect[0]);
    near(
        clipped[0].last().unwrap()[0],
        region.rect[0] + region.rect[2],
    );
}

#[test]
fn spherical_reference_and_round_trips() {
    // 同一の球面で PROJ 9.7.1 の (+R=1 +lon_0=150) により独立に計算した点。
    let reference = [
        [-0.4668755749084834, 0.7541567697867498],
        [-0.34525284766286807, 0.8066531077106486],
        [-0.3588590528532219, 0.7237912015786693],
        [-0.34908738206499007, 0.8300429712733058],
        [-0.3344342643188786, 0.8518443984950431],
        [-0.3894567122306426, -0.7726679581260079],
        [-2.0807304150850356, 4.128093497287886],
        [-0.36108275592681255, 0.753608235710958],
        [-0.3280538618051663, 0.6846743245287166],
    ];
    for (kind, expected) in Projection::ALL.into_iter().zip(reference) {
        let map = world(kind);
        let actual = map.raw.forward([123.25, 43.21]).unwrap();
        for i in 0..2 {
            let tol = if kind == Robinson { 3e-6 } else { 1e-10 };
            assert!(
                (actual[i] - expected[i]).abs() < tol,
                "{kind} {actual:?} != {expected:?}"
            );
        }
        let [a, b, w, h] = map.rect;
        assert!(
            w > 0. && h > 0. && a >= 9.999 && a + w <= 1010.001 && b >= 19.999 && b + h <= 620.001
        );
        for i in 0..=34 {
            for j in 0..19 {
                let (lon, lat) = (-21. + 10. * i as f64, -89. + 9.8 * j as f64);
                if let Some([x, y]) = map.forward(lon, lat) {
                    let [u, v] = map
                        .inverse(x, y)
                        .unwrap_or_else(|| panic!("{kind} {lon},{lat} => {x},{y}"));
                    assert!(
                        (lon - u).abs() < 1e-6 && (lat - v).abs() < 1e-6,
                        "{kind} {lon},{lat} => {u},{v}"
                    );
                }
            }
        }
    }
}

#[test]
fn horizon_antipode_and_polar_annulus() {
    let globe = world(Orthographic);
    assert!(globe.forward(-30., -12.).is_none());
    let pieces = globe.polyline(&[[180., 0.], [280., 0.]]);
    assert_eq!(pieces.len(), 1);
    near(pieces[0].last().unwrap()[0], globe.rect[0] + globe.rect[2]);
    let map = Map::new(LambertAzimuthalEqualArea, WORLD, RECT, Some([150., 37.])).unwrap();
    assert!(map.forward(-30., -37.).is_none());
    let parts = map.polyline(&[[325., -37.], [335., -37.]]);
    assert_eq!(parts.len(), 2);
    let [x, y, w, h] = map.rect;
    for piece in &parts {
        assert!(
            piece
                .windows(2)
                .all(|z| (z[1][0] - z[0][0]).hypot(z[1][1] - z[0][1]) < 0.1 * w)
        );
    }
    assert!(map.inverse(x + 1., y + 1.).is_none());
    near(map.inverse(x + w / 2., y + h / 2.).unwrap()[1], 37.);
    let ring = Map::new(NorthPolarStereo, [-30., 330., 40., 75.], RECT, None).unwrap();
    assert_eq!(ring.outline().len(), 2);
    assert!(ring.inverse(510., 320.).is_none());
    assert!(ring.selection([505., 315.], [515., 325.]).is_none());
    let polar = world(SouthPolarStereo);
    let [west, east, south, _] = polar.selection([430., 260.], [580., 380.]).unwrap();
    near(east - west, 360.);
    near(south, -90.);
    assert!(polar.direction(150., -90., 1., 1.).is_none());
    for lat in [0., -45., -85.] {
        let [dx, dy] = polar.direction(150., lat, 0., 1.).unwrap();
        near(dx, 0.);
        near(dy, -1.);
    }
}

#[test]
fn oblique_orthographic_keeps_horizon_around_inner_cutout() {
    let map = Map::new(
        Orthographic,
        [-30., 330., -70., 70.],
        RECT,
        Some([150., 45.]),
    )
    .unwrap();
    let [x, y, w, h] = map.rect;
    near(w, h);
    near(w, 600.);
    near(map.forward(150., 45.).unwrap()[0], x + w / 2.);
    near(map.forward(150., 45.).unwrap()[1], y + h / 2.);
    assert!(map.forward(150., 80.).is_none());
    assert_eq!(map.outline().len(), 2);
    let annulus = Map::new(
        Orthographic,
        [-30., 330., -30., 70.],
        RECT,
        Some([150., 90.]),
    )
    .unwrap();
    assert_eq!(annulus.outline().len(), 2);
    assert!(annulus.inverse(510., 320.).is_none());
    assert!(
        Map::new(
            Orthographic,
            [-30., 330., -60., 0.],
            RECT,
            Some([150., 90.])
        )
        .is_err()
    );
}

#[test]
fn hemisphere_covered_even_when_only_poles_on_edge_are_visible() {
    let outline = [
        [0., -90.],
        [180., -90.],
        [360., -90.],
        [360., 90.],
        [180., 90.],
        [0., 90.],
        [0., -90.],
    ];
    for (projection, origin) in [
        (Orthographic, [150., 0.]),
        (LambertAzimuthalEqualArea, [150., -90.]),
    ] {
        let map = Map::new(projection, WORLD, RECT, Some(origin)).unwrap();
        for offset in [0., -30., -180.] {
            let paths = map.polygon(&outline.map(|[x, y]| [x + offset, y]));
            let area = paths
                .iter()
                .map(|path| {
                    path.windows(2)
                        .map(|p| p[0][0] * p[1][1] - p[1][0] * p[0][1])
                        .sum::<f64>()
                        .abs()
                        / 2.
                })
                .sum::<f64>();
            assert!(
                (area / std::f64::consts::PI / 300_f64.powi(2) - 1.).abs() < 0.001,
                "{projection}, offset={offset}, area={area}"
            );
        }
    }
}

#[test]
fn selections_on_ring_and_across_antimeridian() {
    let map = Map::new(NorthPolarStereo, [-30., 330., 40., 80.], RECT, None).unwrap();
    let [x, y, w, h] = map.rect;
    let whole = map.selection([x, y], [x + w, y + h]).unwrap();
    assert_eq!(whole, map.region);
    let centered = map
        .selection([x + w * 0.25, y + h * 0.25], [x + w * 0.75, y + h * 0.75])
        .unwrap();
    near(centered[1] - centered[0], 360.);
    let seam = map
        .selection([x + w * 0.45, y + h * 0.1], [x + w * 0.55, y + h * 0.3])
        .unwrap();
    assert!(seam[1] - seam[0] < 30.);
    near((seam[0] + seam[1]) / 2., 330.);
}
