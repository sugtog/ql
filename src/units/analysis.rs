//! 演算後の次元と入力単位に由来する倍率。積分の区間幅と重力加速度は積分側で扱う。
use super::{UNITS, canonical, display, ratio, source, specific};
use crate::{
    analysis::Analysis,
    model::Meta,
    view::{Axis, View},
};
use anyhow::{Result, ensure};

/// 風の微分では、各成分を先に m s⁻¹ にそろえる。
pub(crate) fn velocity_factor(m: &Meta) -> Result<f64> {
    match source(m) {
        Some(u @ ("m/s" | "kt" | "km/h")) => Ok(ratio(u)),
        _ => anyhow::bail!("{UNITS}"),
    }
}

fn pressure(m: &Meta) -> bool {
    matches!(canonical(&m.z_unit), Some("Pa" | "hPa"))
}

fn water_column_factor(m: &Meta, v: &View) -> Option<f64> {
    if matches!(v.analysis, Analysis::Integral { axis: Axis::Z, .. }) && pressure(m) && specific(m)
    {
        return source(m)
            .filter(|u| matches!(*u, "kg/kg" | "g/kg"))
            .map(ratio);
    }
    None
}

/// None のときは元の物理量の単位メニューをそのまま使う。
pub(crate) fn analysis_choices(m: &Meta, v: &View) -> Option<Vec<String>> {
    match v.analysis {
        Analysis::None | Analysis::Mean(_) => None,
        _ if water_column_factor(m, v).is_some() => Some(vec!["kg/m²".into(), "mm".into()]),
        _ => Some(vec![]),
    }
}

fn product(unit: &str, factor: &str) -> String {
    match unit {
        "" => String::new(),
        "1" => factor.into(),
        _ => format!("{unit} {factor}"),
    }
}

/// 時間積分の重みは秒。区間積算値は値そのものを加算する。
fn time_integral(m: &Meta, unit: &str) -> (String, f64) {
    if m.time_method()
        .is_some_and(|s| s.eq_ignore_ascii_case("sum"))
    {
        return (unit.into(), 1.);
    }
    if unit == "W m⁻²" {
        return ("J m⁻²".into(), 1.);
    }
    for (suffix, seconds) in [
        (" s⁻¹", 1.),
        (" h⁻¹", 3600.),
        (" d⁻¹", 86400.),
        (" day⁻¹", 86400.),
    ] {
        if let Some(amount) = unit.strip_suffix(suffix) {
            return (amount.into(), 1. / seconds);
        }
    }
    (product(unit, "s"), 1.)
}

pub(super) fn quantity(m: &Meta, v: &View) -> Result<Option<(String, f64)>> {
    use Analysis::{Convergence, Curl, Divergence, GradMag, Gradient, Integral};
    if matches!(v.analysis, Analysis::None | Analysis::Mean(_)) {
        return Ok(None);
    }
    let target = v.transform.unit.as_deref().unwrap_or("auto");
    if let Some(multiplier) = water_column_factor(m, v) {
        // 液体の水に換算すると 1 kg m⁻² = 1 mm。
        let label = match target {
            "auto" | "native" => "kg m⁻²",
            _ => match canonical(target) {
                Some("mm") => "mm",
                Some("kg/m²") => "kg m⁻²",
                _ => anyhow::bail!("{UNITS}"),
            },
        };
        return Ok(Some((label.into(), multiplier)));
    }
    ensure!(matches!(target, "auto" | "native"), "{UNITS}");
    let mut unit = display(&m.units);
    if source(m) == Some("°C")
        && (matches!(v.analysis, Gradient(_) | GradMag)
            || v.difference()
            || crate::color::anomaly(m))
    {
        unit = "K".into();
    }
    let result = match v.analysis {
        Convergence(_) | Divergence(_) | Curl(_) => ("s⁻¹".into(), 1.),
        Gradient(Axis::Time) => (product(&unit, "s⁻¹"), 1.),
        Gradient(Axis::Z) if pressure(m) => (product(&unit, "Pa⁻¹"), 1.),
        Gradient(_) | GradMag => {
            let label = match unit.as_str() {
                "m s⁻¹" => "s⁻¹".into(),
                "m² s⁻²" => "m s⁻²".into(),
                "m" => "1".into(),
                _ => product(&unit, "m⁻¹"),
            };
            (label, 1.)
        }
        Integral {
            axis: Axis::Time, ..
        } => time_integral(m, &unit),
        Integral { axis: Axis::Z, .. } if pressure(m) => match source(m) {
            Some(u @ ("kg/kg" | "g/kg")) => ("kg m⁻²".into(), ratio(u)),
            _ => (product(&unit, "kg m⁻²"), 1.),
        },
        Integral { .. } => (product(&unit, "m"), 1.),
        Analysis::None | Analysis::Mean(_) => unreachable!(),
    };
    Ok(Some(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        units::{apply, conversion, unit, validate},
        view::{Frame, Layer},
    };

    #[test]
    fn pressure_integral_uses_mass_fraction_and_keeps_display_bounds_in_sync() -> Result<()> {
        for (units, amount) in [("kg kg**-1", 25.), ("1", 25.), ("g/kg", 25_000.)] {
            let m = Meta {
                name: "q".into(),
                units: units.into(),
                z_unit: "hPa".into(),
                ..Default::default()
            };
            let mut f = Frame::default();
            f.view.analysis = Analysis::Integral {
                axis: Axis::Z,
                bounds: [1000., 500.],
            };
            f.layers.push(Layer {
                values: vec![amount, f32::NAN].into(),
                min: amount.into(),
                max: amount.into(),
                color_min: Some(0.),
                color_max: Some(amount.into()),
                ..Default::default()
            });
            apply(std::slice::from_ref(&m), &mut f)?;
            let a = &f.layers[0];
            assert_eq!(a.values[0], 25.);
            assert!(a.values[1].is_nan());
            assert_eq!((a.min, a.max, a.color_max), (25., 25., Some(25.)));
            assert_eq!(unit(&m, &f.view, 0), "kg m⁻²");
            for target in ["mm", "kg m⁻²", "kg/m2"] {
                f.view.transform.unit = Some(target.into());
                assert_eq!(conversion(&m, &f.view, 0)?.value(amount), 25.);
                assert_eq!(unit(&m, &f.view, 0), display(target));
            }
            f.view.transform.unit = Some("g/kg".into());
            assert!(validate(&m, &f.view).is_err());
            f.view.analysis = Analysis::Mean(Axis::Z);
            assert_eq!(unit(&m, &f.view, 0), "g kg⁻¹");
        }
        Ok(())
    }

    #[test]
    fn derived_units_match_the_coordinate_measure() -> Result<()> {
        let mut m = Meta {
            units: "degC".into(),
            z_unit: "hPa".into(),
            ..Default::default()
        };
        let mut v = View::default();
        for (axis, expected) in [
            (Axis::Lon, "K m⁻¹"),
            (Axis::Lat, "K m⁻¹"),
            (Axis::Z, "K Pa⁻¹"),
            (Axis::Time, "K s⁻¹"),
        ] {
            v.analysis = Analysis::Gradient(axis);
            assert_eq!(unit(&m, &v, 0), expected);
            assert_eq!(conversion(&m, &v, 0)?.value(-2.), -2.);
        }
        m.units = "km/h".into();
        assert_eq!(36. * velocity_factor(&m)?, 10.);
        v.analysis = Analysis::Curl(1);
        assert_eq!(unit(&m, &v, 0), "s⁻¹");
        v.analysis = Analysis::Integral {
            axis: Axis::Time,
            bounds: [0., 1800.],
        };
        m.units = "mm/hr".into();
        assert_eq!(unit(&m, &v, 0), "mm");
        assert_eq!(conversion(&m, &v, 0)?.value(1800. * 4.), 2.);
        m.units = "mm".into();
        m.cell_methods = "time: sum".into();
        assert_eq!(unit(&m, &v, 0), "mm");
        assert_eq!(conversion(&m, &v, 0)?.value(2.), 2.);
        Ok(())
    }
}
