//! CF 座標・格納値の解釈。欠測の判定はスケール変換より先に行う。
use super::raw::{Handle, Var};
use anyhow::{Context, Result, bail, ensure};

#[derive(Debug)]
pub(super) struct Packing {
    scale: f64,
    offset: f64,
    min: f64,
    max: f64,
    missing: Vec<f64>,
    wrap: f64,
}

impl Packing {
    pub fn new(var: &Var) -> Result<Self> {
        let unsigned = var.attr("_Unsigned").eq_ignore_ascii_case("true");
        let wrap = match (unsigned, var.dtype) {
            (true, 1) => 256.0,
            (true, 3) => 65536.0,
            (true, 4) => 4294967296.0,
            (true, 10) => 18446744073709551616.0,
            _ => 0.0,
        };
        let convert = |v: f64| if v < 0.0 { v + wrap } else { v };
        let scalar = |key: &str, default: f64| -> Result<f64> {
            let Some(values) = var.numbers.get(key) else {
                return Ok(default);
            };
            ensure!(
                values.len() == 1,
                "{} の {key} はスカラーで指定してください",
                var.path()
            );
            Ok(values[0])
        };
        // netcdf.h の NC_FILL_*。符号付きバイトは明示された場合のみ欠測とする。
        let fill = match var.dtype {
            3 => -32767.,
            4 => -2147483647.,
            5 | 6 => 9.969209968386869e36,
            7 => 255.,
            8 => 65535.,
            9 => 4294967295.,
            10 => -9223372036854775806.,
            11 => 18446744073709551614.,
            _ => f64::NAN,
        };
        let mut missing = vec![convert(scalar("_FillValue", fill)?)];
        if let Some(values) = var.numbers.get("missing_value") {
            missing.extend(values.iter().copied().map(convert));
        }
        let (min, max) = if let Some(range) = var.numbers.get("valid_range") {
            ensure!(
                range.len() == 2,
                "{} の valid_range は2値必要です",
                var.path()
            );
            (convert(range[0]), convert(range[1]))
        } else {
            (
                convert(scalar("valid_min", f64::NEG_INFINITY)?),
                convert(scalar("valid_max", f64::INFINITY)?),
            )
        };
        let scale = scalar("scale_factor", 1.)?;
        let offset = scalar("add_offset", 0.)?;
        ensure!(
            min <= max && scale.is_finite() && offset.is_finite(),
            "{} の有効範囲またはスケールが不正です",
            var.path()
        );
        Ok(Self {
            scale,
            offset,
            min,
            max,
            missing,
            wrap,
        })
    }

    pub fn decode(&self, value: f64) -> f64 {
        let v = if value < 0. { value + self.wrap } else { value };
        if !v.is_finite() || v < self.min || v > self.max || self.missing.contains(&v) {
            f64::NAN
        } else {
            v * self.scale + self.offset
        }
    }

    pub fn decode_float(&self, a: &mut [f32]) {
        if self.scale == 1.
            && self.offset == 0.
            && self.min.is_infinite()
            && self.max.is_infinite()
            && self.missing.len() == 1
        {
            let fill = self.missing[0] as f32;
            for v in a {
                if *v == fill || !v.is_finite() {
                    *v = f32::NAN;
                }
            }
        } else {
            for v in a {
                *v = self.decode(*v as f64) as f32;
            }
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(super) enum Axis {
    Lon,
    Lat,
    Z,
    Time,
}

pub(super) fn pressure_scale(units: &str) -> Option<f64> {
    match units.to_ascii_lowercase().as_str() {
        "pa" | "pascal" | "pascals" => Some(0.01),
        "hpa" | "hectopascal" | "hectopascals" | "millibar" | "millibars" | "mb" | "mbar" => {
            Some(1.)
        }
        "kpa" => Some(10.),
        "bar" | "bars" => Some(1000.),
        _ => None,
    }
}

impl Var {
    pub fn radians(&self) -> bool {
        matches!(
            self.attr("units").to_ascii_lowercase().as_str(),
            "rad" | "radian" | "radians"
        )
    }

    pub fn axis(&self) -> Option<Axis> {
        use Axis::*;
        let name = self.name.to_ascii_lowercase();
        let units = self.attr("units").to_ascii_lowercase();
        let axis = self.attr("axis").to_ascii_uppercase();
        let standard = self.attr("standard_name");
        let angular = units.replace('_', "");
        if matches!(
            standard,
            "grid_latitude"
                | "grid_longitude"
                | "projection_x_coordinate"
                | "projection_y_coordinate"
        ) {
            return None;
        }
        if matches!(
            angular.as_str(),
            "degreeeast" | "degreeseast" | "degreee" | "degreese"
        ) || standard == "longitude"
        {
            return Some(Lon);
        }
        if matches!(
            angular.as_str(),
            "degreenorth" | "degreesnorth" | "degreen" | "degreesn"
        ) || standard == "latitude"
        {
            return Some(Lat);
        }
        if angular.is_empty() || angular == "degrees" || angular == "degree" || self.radians() {
            if matches!(
                name.as_str(),
                "lon" | "longitude" | "long" | "nav_lon" | "xlon"
            ) || axis == "X"
            {
                return Some(Lon);
            }
            if matches!(name.as_str(), "lat" | "latitude" | "nav_lat" | "ylat") || axis == "Y" {
                return Some(Lat);
            }
        }
        if standard == "forecast_reference_time" {
            return None;
        }
        if standard == "time"
            || axis == "T"
            || units.contains(" since ")
            || matches!(name.as_str(), "time" | "valid_time" | "date")
        {
            return Some(Time);
        }
        if axis == "Z"
            || !self.attr("positive").is_empty()
            || pressure_scale(&units).is_some()
            || matches!(
                standard,
                "air_pressure" | "altitude" | "depth" | "height" | "geopotential_height"
            )
            || matches!(
                name.as_str(),
                "plev"
                    | "lev"
                    | "level"
                    | "pressure"
                    | "isobaricinhpa"
                    | "pressure_level"
                    | "height"
                    | "altitude"
                    | "depth"
                    | "z"
            )
        {
            return Some(Z);
        }
        None
    }

    pub fn vertical(&self) -> Result<(String, f64, Option<bool>)> {
        let units = self.attr("units");
        let pressure = pressure_scale(units);
        let down = match self.attr("positive").to_ascii_lowercase().as_str() {
            "down" => true,
            "up" => false,
            "" if pressure.is_some() => true,
            "" if self.attr("standard_name") == "depth" || self.name == "depth" => true,
            "" if matches!(
                self.attr("standard_name"),
                "altitude" | "height" | "geopotential_height"
            ) || matches!(self.name.as_str(), "height" | "altitude") =>
            {
                false
            }
            "" => return Ok((units.into(), 1., None)),
            _ => bail!(
                "{} の鉛直方向が不明です。positive 属性に up / down を設定してください",
                self.path()
            ),
        };
        ensure!(
            pressure.is_none() || down,
            "{} の気圧座標と positive 属性が矛盾しています",
            self.path()
        );
        Ok((
            if pressure.is_some() { "hPa" } else { units }.into(),
            pressure.unwrap_or(1.),
            Some(down),
        ))
    }

    pub fn values(&self, h: &Handle) -> Result<Vec<f64>> {
        let mut data = h
            .read(self, &vec![0; self.dims.len()], &self.shape())
            .with_context(|| self.path())?;
        let pack = Packing::new(self)?;
        for value in &mut data {
            *value = pack.decode(*value);
        }
        ensure!(
            data.iter().all(|v| v.is_finite()),
            "{} の座標・境界・面積に欠測があります",
            self.path()
        );
        Ok(data)
    }
}

pub(super) fn reference<'a>(vars: &'a [Var], owner: &Var, name: &str) -> Option<&'a Var> {
    if name.starts_with('/') {
        return vars.iter().find(|v| v.path() == name[1..]);
    }
    if name.contains('/') {
        let path = std::path::Path::new(&owner.group).join(name);
        let mut components = vec![];
        for part in path.components() {
            match part {
                std::path::Component::ParentDir => {
                    components.pop()?;
                }
                std::path::Component::Normal(s) => components.push(s.to_str()?),
                _ => {}
            }
        }
        let resolved = components.join("/");
        return vars.iter().find(|v| v.path() == resolved);
    }
    vars.iter()
        .filter(|v| v.name == name && owner.group.starts_with(&v.group))
        .max_by_key(|v| v.group.len())
}

pub(super) fn bounds(h: &Handle, vars: &[Var], coord: &Var) -> Result<Vec<[f64; 2]>> {
    let name = coord.attr("bounds");
    if name.is_empty() {
        return Ok(vec![]);
    }
    let var = reference(vars, coord, name)
        .with_context(|| format!("{} の境界 {name} がありません", coord.path()))?;
    let n = coord.dims.first().map_or(1, |d| d.len);
    let transpose = match var.dims.as_slice() {
        [vertices] if coord.dims.is_empty() && vertices.len == 2 => false,
        [a, b] if coord.dims.first().is_some_and(|d| d.id == a.id) && b.len == 2 => false,
        [a, b] if coord.dims.first().is_some_and(|d| d.id == b.id) && a.len == 2 => true,
        _ => bail!("{} の境界は各座標につき2値で指定してください", coord.path()),
    };
    let values = var.values(h)?;
    Ok((0..n)
        .map(|i| {
            if transpose {
                [values[i], values[i + n]]
            } else {
                [values[2 * i], values[2 * i + 1]]
            }
        })
        .collect())
}
