//! 読み込み・平均・気候値は入力単位のまま計算し、完成した場と全時刻の極値を同じ式で変換する。
use crate::{
    model::Meta,
    view::{Frame, View},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock};

mod analysis;
pub(crate) use analysis::{analysis_choices, velocity_factor};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transform {
    /// None は比湿を g/kg、native は全レイヤーで入力値のまま。気温偏差の既定表示は K。
    pub unit: Option<String>,
    /// 単位変換後の値 x について factor * x + offset。
    pub factor: f64,
    pub offset: f64,
    /// 積算と平均の換算に使う区間。指定がなければファイル中の時間境界から求める。
    pub seconds: Option<f64>,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            unit: None,
            factor: 1.,
            offset: 0.,
            seconds: None,
        }
    }
}

const UNITS: &str = "入力単位と変換先の組み合わせを確認してください";
const INTERVAL: &str = "積算・平均の区間が不明または不均一です。正の秒数を指定してください";
const UNUSED: &str = "秒数を指定できるのは W m⁻² と J m⁻² の間の換算だけです";
const FINITE: &str = "倍率と加算値には有限の数値を指定してください";
const OVERFLOW: &str = "変換後の値が単精度の範囲を超えます";
/// ジオポテンシャル高度換算に使う標準重力。
const STANDARD_GRAVITY: f64 = 9.80665;
pub(crate) const MESSAGES: &[(&str, &str)] = &[
    (UNITS, "Check the source and target units"),
    (
        UNUSED,
        "Specify seconds only when converting between W m⁻² and J m⁻²",
    ),
    (
        INTERVAL,
        "Missing or variable integration interval. Specify a positive duration in seconds.",
    ),
    (FINITE, "Give a finite multiplier and offset"),
    (OVERFLOW, "The result exceeds the single-precision range"),
];

// CF・GRIB の表記とコマンドから入力しやすい ASCII 表記を共通化する。
pub(crate) fn canonical(s: &str) -> Option<&'static str> {
    let key = s
        .to_ascii_lowercase()
        .replace([' ', '*', '^', '_', '·'], "")
        .replace(['−', '⁻'], "-")
        .replace('¹', "1")
        .replace('²', "2");
    Some(match key.as_str() {
        "k" | "kelvin" | "degk" | "degreek" | "degreesk" | "degreekelvin" | "degreeskelvin" => "K",
        "°c" | "c" | "degc" | "degreec" | "degreesc" | "celsius" | "degreecelsius"
        | "degreescelsius" => "°C",
        "m" | "meter" | "metre" | "meters" | "metres" => "m",
        "gpm" | "geopotentialmeter" | "geopotentialmetre" => "gpm",
        // CF/GRIB の m² s⁻² は m2 s-2 / m**2 s**-2 / m2/s2 と書かれる。
        // m2 s2 や m2/s-2 は別次元なので受け付けない。
        "m2/s2" | "m2s-2" => "m²/s²",
        "kg/kg" | "kgkg-1" => "kg/kg",
        "g/kg" | "gkg-1" => "g/kg",
        "kg/m2" | "kgm-2" => "kg/m²",
        "mm" => "mm",
        "m/s" | "ms-1" => "m/s",
        "kt" | "kts" | "knot" | "knots" => "kt",
        "km/h" | "kmh-1" => "km/h",
        "pa" | "pascal" | "pascals" => "Pa",
        "hpa" | "hectopascal" | "hectopascals" | "mbar" | "mb" | "millibar" | "millibars" => "hPa",
        "kpa" => "kPa",
        "w/m2" | "wm-2" | "w/m-2" => "W/m²",
        "j/m2" | "jm-2" | "j/m-2" => "J/m²",
        _ => return None,
    })
}

/// 入力ファイルや保存条件の単位は保持し、描画と操作画面の表記だけをそろえる。
pub fn display(raw: &str) -> String {
    let raw = raw.trim();
    match raw {
        "kg/kg" => return "kg kg⁻¹".into(),
        "g/kg" => return "g kg⁻¹".into(),
        "m/s" | "m s**-1" | "m s-1" => return "m s⁻¹".into(),
        "km/h" => return "km h⁻¹".into(),
        "m²/s²" => return "m² s⁻²".into(),
        "W/m²" | "W/m-2" => return "W m⁻²".into(),
        "J/m²" | "J/m-2" => return "J m⁻²".into(),
        "1" | "N/A" | "n/a" => return raw.into(),
        _ if raw.len() > 1 && canonical(raw) == Some("°C") => return "°C".into(),
        _ if raw.chars().all(char::is_alphabetic) => return raw.into(),
        _ => {}
    }
    // CO2 や PM10 のような物質名の数字と、m2 のような単位の指数を区別する。
    static FACTOR: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"^([A-Z]{2,}[0-9]+|[a-zA-ZµμΩ°%]+|10)(?:\^?([+−⁺⁻-]?)([0-9⁰¹²³⁴⁵⁶⁷⁸⁹]+))?$",
        )
        .unwrap()
    });
    let expr = raw.replace("**", "^").replace(['*', '·'], " ");
    let mut result = String::with_capacity(raw.len());
    for (i, part) in expr.split('/').enumerate() {
        let part = part.trim();
        if part.is_empty() {
            return raw.into();
        }
        if i == 0 && part == "1" {
            continue;
        }
        let group = part.strip_prefix('(').and_then(|p| p.strip_suffix(')'));
        for (j, term) in group.unwrap_or(part).split_whitespace().enumerate() {
            let Some(c) = FACTOR.captures(term) else {
                return raw.into();
            };
            if !result.is_empty() {
                result.push(' ');
            }
            result.push_str(match &c[1] {
                "hr" | "hour" | "hours" => "h",
                "sec" | "second" | "seconds" => "s",
                u => u,
            });
            // スラッシュ直後の因子、括弧でまとめた場合は括弧内の全因子を反転する。
            let divide = i > 0 && (j == 0 || group.is_some());
            let negative = c
                .get(2)
                .is_some_and(|m| matches!(m.as_str(), "-" | "−" | "⁻"));
            let digits = c.get(3).map_or("1", |m| m.as_str());
            if divide != negative {
                result.push('⁻');
            } else if matches!(digits, "1" | "¹") {
                continue;
            }
            result.extend(digits.chars().map(|d| match d.to_digit(10) {
                Some(n) => ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'][n as usize],
                None => d,
            }));
        }
    }
    result
}

fn specific(m: &Meta) -> bool {
    let standard = m.standard_name.trim();
    if !matches!(standard, "" | "unknown" | "undefined") {
        return standard.eq_ignore_ascii_case("specific_humidity")
            || standard.eq_ignore_ascii_case("specific_humidity_anomaly");
    }
    m.long_name.trim().eq_ignore_ascii_case("specific humidity")
        || matches!(
            m.name
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str(),
            "q" | "q2m" | "hus" | "huss" | "sphum" | "spfh"
        )
}

fn source(m: &Meta) -> Option<&'static str> {
    if m.units.trim() == "1" && specific(m) {
        Some("kg/kg")
    } else {
        canonical(&m.units)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GeopotentialKind {
    /// ジオポテンシャル Φ（m² s⁻²）。
    Potential,
    /// ジオポテンシャル高度 Z = Φ / g₀（m または gpm）。
    Height,
}

pub(crate) fn geopotential_kind(m: &Meta) -> Option<GeopotentialKind> {
    let from = source(m)?;
    let standard = m.standard_name.trim().to_ascii_lowercase();
    let explicit_geometric = matches!(
        standard.as_str(),
        "height" | "altitude" | "geometric_height" | "geometric_altitude"
    );

    // 幾何高度は m だけを理由にジオポテンシャル高度へ変換しない。
    // 不整合な標準名で m² s⁻² と書かれていても同様に除外する。
    if explicit_geometric {
        return None;
    }
    if matches!(standard.as_str(), "geopotential" | "geopotential_anomaly") {
        return (from == "m²/s²").then_some(GeopotentialKind::Potential);
    }
    if matches!(
        standard.as_str(),
        "geopotential_height" | "geopotential_height_anomaly"
    ) {
        return matches!(from, "m" | "gpm").then_some(GeopotentialKind::Height);
    }

    // 明示された別の標準名は、同じ次元でも運動エネルギー等として扱う。
    if !matches!(standard.as_str(), "" | "unknown" | "undefined") {
        return None;
    }

    // 標準名のない GrADS や旧 NetCDF は long_name の明記を使う。
    let text = format!("{} {} {}", m.long_name, m.standard_name, m.name)
        .to_ascii_lowercase()
        .replace([' ', '_', '-'], "");
    let name = m.name.rsplit('/').next().unwrap_or("").to_ascii_lowercase();
    if matches!(from, "m" | "gpm") && (text.contains("geopotentialheight") || name == "gh") {
        return Some(GeopotentialKind::Height);
    }

    // 標準名を省く入力では long_name または z がジオポテンシャルの識別子。
    if from == "m²/s²" && (text.contains("geopotential") || name == "z" || name == "geopotential")
    {
        Some(GeopotentialKind::Potential)
    } else if from == "gpm" {
        // gpm は単位自体が geopotential metre なので、説明名がなくても明確。
        Some(GeopotentialKind::Height)
    } else {
        None
    }
}

fn alternatives(source: &str) -> &'static [&'static str] {
    match source {
        "K" | "°C" => &["K", "°C"],
        "kg/kg" | "g/kg" => &["g/kg", "kg/kg"],
        "m/s" | "kt" | "km/h" => &["m/s", "kt", "km/h"],
        "Pa" | "hPa" | "kPa" => &["hPa", "Pa", "kPa"],
        "W/m²" | "J/m²" => &["W/m²", "J/m²"],
        _ => &[],
    }
}

fn unit_alternatives(m: &Meta, from: &str) -> &'static [&'static str] {
    match geopotential_kind(m) {
        Some(GeopotentialKind::Potential) => &["m²/s²", "m"],
        Some(GeopotentialKind::Height) => &["m", "m²/s²"],
        None => alternatives(from),
    }
}

pub fn choices(m: &Meta) -> Vec<String> {
    let from = source(m).unwrap_or("");
    unit_alternatives(m, from)
        .iter()
        .map(|s| s.to_string())
        .collect()
}

fn duration(m: &Meta, seconds: Option<f64>) -> Result<f64> {
    if let Some(s) = seconds {
        ensure!(s.is_finite() && s > 0., "{INTERVAL}");
        return Ok(s);
    }
    // 時刻同士の間隔は積算時間を保証しない。明示的な区間だけを使う。
    let mut intervals = m
        .durations
        .iter()
        .copied()
        .chain(m.bounds_time.iter().map(|[a, b]| (b - a).abs()));
    let first = intervals.next().context(INTERVAL)?;
    ensure!(
        first.is_finite()
            && first > 0.
            && (m.durations.is_empty() || m.durations.len() == m.nt())
            && (m.bounds_time.is_empty() || m.bounds_time.len() == m.nt())
            && intervals.all(|s| s == first),
        "{INTERVAL}"
    );
    Ok(first)
}

/// 各群の基準単位で表した1単位の大きさ。
fn ratio(unit: &str) -> f64 {
    match unit {
        "g/kg" => 0.001,
        "kt" => 1852. / 3600.,
        "km/h" => 1. / 3.6,
        "hPa" => 100.,
        "kPa" => 1000.,
        _ => 1.,
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Conversion {
    label: Option<&'static str>,
    scale: f64,
    shift: f64,
}

impl Conversion {
    pub(crate) fn value(self, x: f32) -> f32 {
        (f64::from(x) * self.scale + self.shift) as f32
    }
}

fn conversion(m: &Meta, v: &View, id: usize) -> Result<Conversion> {
    // 主変数自身は、風の第2成分（w/omega）でも常に換算する。
    // 副成分までそろえるのは、同じ次元の水平 u/v ペアだけに限る。
    let horizontal_pair = v
        .wind
        .is_some_and(|pair| !v.vertical_section() && pair.contains(&v.var) && pair.contains(&id));
    let main = id == v.var || horizontal_pair;
    let transform = &v.transform;
    let (selection, factor, offset) = if main {
        (
            transform.unit.as_deref(),
            transform.factor,
            transform.offset,
        )
    } else {
        // 旧版で入力値のまま保存した副レイヤーにも自動換算を掛けない。
        (transform.unit.as_deref().filter(|&u| u == "native"), 1., 0.)
    };
    ensure!(factor.is_finite() && offset.is_finite(), "{FINITE}");
    // 積分・微分後の量には、元の比湿の自動換算や気温の原点移動を適用しない。
    if id == v.var
        && let Some((_, multiplier)) = analysis::quantity(m, v)?
    {
        ensure!(transform.seconds.is_none(), "{UNUSED}");
        let scale = multiplier * factor;
        ensure!(scale.is_finite(), "{OVERFLOW}");
        return Ok(Conversion {
            label: None,
            scale,
            shift: offset,
        });
    }
    let from = source(m).unwrap_or("");
    let difference = || v.difference() || crate::color::anomaly(m);
    let label = match selection {
        None | Some("auto") => match from {
            "kg/kg" | "g/kg" if specific(m) => Some("g/kg"),
            "°C" if difference() => Some("K"),
            _ => None,
        },
        Some("native")
            if v.difference()
                && matches!(from, "K" | "°C")
                && crate::color::classify(m) == crate::color::Kind::Temperature =>
        {
            Some("K")
        }
        Some("native") => None,
        Some(text) => {
            let to = canonical(text).context(UNITS)?;
            ensure!(unit_alternatives(m, from).contains(&to), "{UNITS}");
            Some(to)
        }
    };
    let to = label.unwrap_or(from);
    // 秒指定は積算・平均の W m⁻² ↔ J m⁻² だけで使う。
    if !matches!((from, to), ("W/m²", "J/m²") | ("J/m²", "W/m²")) {
        ensure!(!main || transform.seconds.is_none(), "{UNUSED}");
    }
    let multiplier = match (geopotential_kind(m), from, to) {
        (Some(GeopotentialKind::Potential), "m²/s²", "m") => STANDARD_GRAVITY.recip(),
        (Some(GeopotentialKind::Height), "m" | "gpm", "m²/s²") => STANDARD_GRAVITY,
        _ => match (from, to) {
            ("W/m²", "J/m²") => duration(m, transform.seconds)?,
            ("J/m²", "W/m²") => duration(m, transform.seconds)?.recip(),
            _ => ratio(from) / ratio(to),
        },
    };
    // 偏差には絶対温度の原点移動を加えない。利用者の定数加算は最後に行う。
    let origin = match (from, to) {
        ("K", "°C") if !difference() => -273.15,
        ("°C", "K") if !difference() => 273.15,
        _ => 0.,
    };
    let scale = multiplier * factor;
    let shift = origin * factor + offset;
    ensure!(scale.is_finite() && shift.is_finite(), "{OVERFLOW}");
    Ok(Conversion {
        label,
        scale,
        shift,
    })
}

pub fn validate(m: &Meta, v: &View) -> Result<()> {
    conversion(m, v, v.var).map(|_| ())
}

pub fn unit(m: &Meta, v: &View, id: usize) -> String {
    if id == v.var
        && let Ok(Some((label, _))) = analysis::quantity(m, v)
    {
        return label;
    }
    let label = conversion(m, v, id)
        .ok()
        .and_then(|c| c.label)
        .unwrap_or(&m.units);
    display(label)
}

/// 単位だけでは曖昧な m を、単位メニューでは物理量付きで示す。
pub(crate) fn menu_label(m: &Meta, target: &str, english: bool) -> String {
    let Some(to) = canonical(target) else {
        return display(target);
    };
    let Some(kind) = geopotential_kind(m) else {
        return display(to);
    };
    let name = match (kind, to) {
        (GeopotentialKind::Potential, "m") | (GeopotentialKind::Height, "m") => {
            if english {
                "Geopotential height"
            } else {
                "ジオポテンシャル高度"
            }
        }
        (GeopotentialKind::Potential, "m²/s²") | (GeopotentialKind::Height, "m²/s²") => {
            if english {
                "Geopotential"
            } else {
                "ジオポテンシャル"
            }
        }
        _ => return display(to),
    };
    format!("{} ({name})", display(to))
}

/// 変換先が別の物理量になったとき、図題に補足する英語名。
pub(crate) fn converted_name(m: &Meta, v: &View, id: usize) -> Option<&'static str> {
    let kind = geopotential_kind(m)?;
    let target = canonical(&unit(m, v, id))?;
    match (kind, target) {
        (GeopotentialKind::Potential, "m") => Some("Geopotential height"),
        (GeopotentialKind::Height, "m²/s²") => Some("Geopotential"),
        _ => None,
    }
}

pub fn formula(v: &View) -> String {
    let a = v.transform.factor;
    let b = v.transform.offset;
    if a == 1. && b == 0. {
        return String::new();
    }
    let number = |n: f64| {
        if n != 0. && !(1e-5..1e7).contains(&n.abs()) {
            format!("{n:e}")
        } else {
            n.to_string()
        }
    };
    let mut text = if a == 1. {
        "x → x".into()
    } else {
        format!("x → {}x", number(a).replace('-', "−"))
    };
    if b != 0. {
        text.push_str(if b < 0. { " − " } else { " + " });
        text.push_str(&number(b.abs()));
    }
    text
}

/// 乗算だけなら風速の統計を再利用できる。成分への加算時だけ合成風速を再集計する。
pub(crate) fn wind_shift(fields: &[Meta], v: &View) -> Result<Option<Conversion>> {
    let Some(pair) = v.wind else {
        return Ok(None);
    };
    if v.transform.offset == 0. || !pair.contains(&v.var) {
        return Ok(None);
    }
    // 統計へ先に加算値を反映する成分は主変数自身。鉛直断面で w/omega
    // を選んだ場合も、水平成分の換算を誤って使わない。
    conversion(&fields[v.var], v, v.var).map(Some)
}

pub(crate) fn native(m: &Meta, v: &View, id: usize) -> bool {
    conversion(m, v, id).is_ok_and(|c| c.scale == 1. && c.shift == 0.)
}

pub(crate) fn apply(fields: &[Meta], frame: &mut Frame) -> Result<()> {
    let v = &frame.view;
    for layer in &mut frame.layers {
        let c = conversion(&fields[layer.var], v, layer.var)?;
        if c.scale == 1. && c.shift == 0. {
            continue;
        }
        if c.shift == 0.
            && let Some(slot) = v
                .wind
                .and_then(|pair| pair.iter().position(|&id| id == layer.var))
        {
            if v.vertical_section() {
                frame.vertical_max[slot] *= c.scale.abs();
                frame.vertical_rms[slot] *= c.scale.abs();
            } else if slot == 0 {
                frame.wind_max *= c.scale.abs();
                frame.wind_rms *= c.scale.abs();
            }
        }
        if layer.min.is_finite() && layer.max.is_finite() {
            let first = c.value(layer.min as f32);
            let last = c.value(layer.max as f32);
            ensure!(first.is_finite() && last.is_finite(), "{OVERFLOW}");
            layer.min = f64::from(first.min(last));
            layer.max = f64::from(first.max(last));
        }
        if let (Some(min), Some(max)) = (layer.color_min, layer.color_max)
            && min.is_finite()
            && max.is_finite()
        {
            let first = c.value(min as f32);
            let last = c.value(max as f32);
            ensure!(first.is_finite() && last.is_finite(), "{OVERFLOW}");
            layer.color_min = Some(f64::from(first.min(last)));
            layer.color_max = Some(f64::from(first.max(last)));
        }
        // Store と気候値のキャッシュは入力単位で共有し、変換前の画面にも再利用する。
        if let Some(values) = Arc::get_mut(&mut layer.values) {
            for x in values {
                *x = c.value(*x);
            }
        } else {
            layer.values = Arc::new(layer.values.iter().map(|&x| c.value(x)).collect());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{time::Stamp, view::Layer};

    fn meta(units: &str) -> Meta {
        Meta {
            units: units.into(),
            ..Default::default()
        }
    }

    #[test]
    fn display_units_use_signed_powers_without_changing_input_keys() {
        for (input, expected) in [
            ("g/kg", "g kg⁻¹"),
            ("kg kg**-1", "kg kg⁻¹"),
            ("m/s", "m s⁻¹"),
            ("km/h", "km h⁻¹"),
            ("J/m²", "J m⁻²"),
            ("W/m^2", "W m⁻²"),
            ("mm/hr", "mm h⁻¹"),
            ("mm h-1", "mm h⁻¹"),
            ("kg/m2/s", "kg m⁻² s⁻¹"),
            ("kg / (m**2 s)", "kg m⁻² s⁻¹"),
            ("m^2/s²", "m² s⁻²"),
            ("1/s", "s⁻¹"),
            ("10^-12 mol mol−1", "10⁻¹² mol mol⁻¹"),
            ("µg m-3", "µg m⁻³"),
            ("kg CO2/m²", "kg CO2 m⁻²"),
            ("°C", "°C"),
            ("degC", "°C"),
            ("Celsius", "°C"),
            ("degrees_C", "°C"),
            ("degree_Celsius", "°C"),
            ("1", "1"),
            ("N/A", "N/A"),
            ("m of water equivalent", "m of water equivalent"),
        ] {
            assert_eq!(display(input), expected, "{input}");
            assert_eq!(display(expected), expected);
            assert_eq!(canonical(input), canonical(expected));
        }
        for input in ["m2 s-2", "m**2 s**-2", "m^2/s^2", "m² s⁻²"] {
            assert_eq!(canonical(input), Some("m²/s²"), "{input}");
        }
        for input in ["m2 s2", "m2/s-2", "m² s²", "m²/s⁻²"] {
            assert_eq!(canonical(input), None, "{input}");
        }
        assert_eq!(display("m2 s-2"), "m² s⁻²");
        assert_eq!(display("m²/s²"), "m² s⁻²");
    }

    #[test]
    fn geopotential_and_geopotential_height_use_standard_gravity() -> Result<()> {
        let potential = Meta {
            name: "z".into(),
            standard_name: "geopotential".into(),
            units: "m**2 s**-2".into(),
            ..Default::default()
        };
        let mut v = View::default();
        assert_eq!(choices(&potential), ["m²/s²", "m"]);
        v.transform.unit = Some("m".into());
        let height = 5000. * STANDARD_GRAVITY;
        assert!((conversion(&potential, &v, 0)?.value(height as f32) - 5000.).abs() < 1e-3);
        assert_eq!(unit(&potential, &v, 0), "m");
        assert_eq!(menu_label(&potential, "m", true), "m (Geopotential height)");
        assert_eq!(
            menu_label(&potential, "m", false),
            "m (ジオポテンシャル高度)"
        );
        assert_eq!(
            converted_name(&potential, &v, 0),
            Some("Geopotential height")
        );

        let height_meta = Meta {
            name: "gh".into(),
            standard_name: "geopotential_height".into(),
            units: "m".into(),
            ..Default::default()
        };
        v.transform.unit = Some("m² s⁻²".into());
        assert_eq!(choices(&height_meta), ["m", "m²/s²"]);
        assert!((conversion(&height_meta, &v, 0)?.value(5000.) - height as f32).abs() < 1e-2);
        assert_eq!(unit(&height_meta, &v, 0), "m² s⁻²");
        assert_eq!(
            menu_label(&height_meta, "m²/s²", true),
            "m² s⁻² (Geopotential)"
        );
        assert_eq!(converted_name(&height_meta, &v, 0), Some("Geopotential"));
        Ok(())
    }

    #[test]
    fn geometric_height_is_not_geopotential_height() -> Result<()> {
        for standard in ["height", "altitude", "geometric_height"] {
            let m = Meta {
                name: "height".into(),
                standard_name: standard.into(),
                units: "m".into(),
                ..Default::default()
            };
            assert!(choices(&m).is_empty(), "{standard}");
            let mut v = View::default();
            v.transform.unit = Some("m²/s²".into());
            assert!(validate(&m, &v).is_err(), "{standard}");
        }

        // 標準名がなくても説明名に明記されたものは bare height と区別する。
        let m = Meta {
            name: "gh".into(),
            long_name: "Geopotential height".into(),
            units: "m".into(),
            ..Default::default()
        };
        assert_eq!(choices(&m), ["m", "m²/s²"]);
        Ok(())
    }

    #[test]
    fn geopotential_needs_a_physical_identifier_and_gpm_is_height() -> Result<()> {
        let bare = meta("m2 s-2");
        assert!(choices(&bare).is_empty());

        let kinetic = Meta {
            standard_name: "specific_kinetic_energy".into(),
            units: "m2 s-2".into(),
            ..Default::default()
        };
        assert!(choices(&kinetic).is_empty());

        let z = Meta {
            name: "z".into(),
            units: "m2 s-2".into(),
            ..Default::default()
        };
        assert_eq!(choices(&z), ["m²/s²", "m"]);

        let gh = Meta {
            name: "gh".into(),
            units: "m".into(),
            ..Default::default()
        };
        assert_eq!(choices(&gh), ["m", "m²/s²"]);

        let gpm = Meta {
            name: "gh".into(),
            units: "gpm".into(),
            ..Default::default()
        };
        let mut v = View::default();
        v.transform.unit = Some("m²/s²".into());
        assert!(
            (conversion(&gpm, &v, 0)?.value(5000.) - (5000. * STANDARD_GRAVITY) as f32).abs()
                < 1e-2
        );
        assert_eq!(unit(&gpm, &v, 0), "m² s⁻²");

        // 秒はエネルギー・フラックス換算以外では受け付けない。
        let potential = Meta {
            standard_name: "geopotential".into(),
            units: "m2 s-2".into(),
            ..Default::default()
        };
        v.transform.seconds = Some(3600.);
        assert!(validate(&potential, &v).is_err());
        Ok(())
    }

    #[test]
    fn geopotential_conversion_applies_to_anomalies_without_an_offset() -> Result<()> {
        let m = Meta {
            name: "z".into(),
            standard_name: "geopotential".into(),
            units: "m2 s-2".into(),
            ..Default::default()
        };
        let mut f = Frame {
            layers: vec![Layer {
                min: -STANDARD_GRAVITY,
                max: STANDARD_GRAVITY,
                values: Arc::new(vec![-STANDARD_GRAVITY as f32, 0., STANDARD_GRAVITY as f32]),
                ..Default::default()
            }],
            ..Default::default()
        };
        f.view.op = crate::view::Operation::Anomaly;
        f.view.transform.unit = Some("m".into());
        apply(std::slice::from_ref(&m), &mut f)?;
        assert_eq!((f.layers[0].min, f.layers[0].max), (-1., 1.));
        assert_eq!(f.layers[0].values.as_slice(), &[-1., 0., 1.]);

        let anomaly = Meta {
            standard_name: "geopotential_anomaly".into(),
            ..m
        };
        assert!(validate(&anomaly, &f.view).is_ok());
        Ok(())
    }

    #[test]
    fn humidity_and_affine_preserve_missing_and_source() -> Result<()> {
        let m = Meta {
            name: "q".into(),
            ..meta("kg kg**-1")
        };
        let original = Arc::new(vec![0.001, f32::NAN, 0.019]);
        let mut f = Frame {
            layers: vec![Layer {
                min: 0.,
                max: 0.025,
                values: original.clone(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let v = &mut f.view;
        assert_eq!(unit(&m, v, 0), "g kg⁻¹");
        assert_eq!(choices(&m), ["g/kg", "kg/kg"]);
        v.transform.factor = -2.;
        v.transform.offset = 1.;
        assert_eq!(formula(v), "x → −2x + 1");
        apply(std::slice::from_ref(&m), &mut f)?;
        let out = &f.layers[0];
        assert_eq!((out.min, out.max), (-49., 1.));
        assert!((out.values[0] + 1.).abs() < 1e-6 && out.values[1].is_nan());
        assert_eq!(out.values[2], -37.);
        assert_eq!(original[2], 0.019);
        f.view.transform.unit = Some("native".into());
        f.view.transform.factor = 0.;
        f.layers[0].values = original;
        assert_eq!(unit(&m, &f.view, 0), "kg kg⁻¹");
        apply(&[m], &mut f)?;
        let out = &f.layers[0];
        assert_eq!((out.min, out.max), (1., 1.));
        assert!(out.values[1].is_nan());
        Ok(())
    }

    #[test]
    fn temperature_difference_and_independent_layers() -> Result<()> {
        let mut v = View::default();
        v.transform.unit = Some("C".into());
        let t = meta("K");
        assert!((conversion(&t, &v, 0)?.value(300.) - 26.85).abs() < 1e-5);
        assert_eq!(conversion(&t, &v, 1)?.value(300.), 300.);
        let difference = Meta {
            standard_name: "air_temperature_anomaly".into(),
            ..meta("K")
        };
        assert_eq!(conversion(&difference, &v, 0)?.value(-1.5), -1.5);
        v.op = crate::view::Operation::Anomaly;
        assert_eq!(conversion(&t, &v, 0)?.value(2.), 2.);
        assert!(validate(&meta("Pa"), &v).is_err());
        v.transform.unit = Some("hPa".into());
        assert_eq!(conversion(&meta("Pa"), &v, 0)?.value(101300.), 1013.);
        v.transform.unit = Some("kt".into());
        v.wind = Some([0, 1]);
        let u = meta("m s**-1");
        for id in [0, 1] {
            assert!((conversion(&u, &v, id)?.value(10.) - 19.438_444).abs() < 1e-5);
            assert_eq!(unit(&u, &v, id), "kt");
        }
        Ok(())
    }

    #[test]
    fn energy_uses_integration_bounds_not_time_spacing() -> Result<()> {
        let mut m = Meta {
            times: vec![
                Stamp::default(),
                Stamp {
                    hour: 6,
                    ..Default::default()
                },
            ]
            .into(),
            ..meta("J m**-2")
        };
        let mut v = View::default();
        v.transform.unit = Some("W/m2".into());
        assert!(validate(&m, &v).is_err());
        m.bounds_time = vec![[0., 3600.], [21600., 25200.]];
        assert_eq!(conversion(&m, &v, 0)?.value(7200.), 2.);
        assert_eq!(unit(&m, &v, 0), "W m⁻²");
        m.bounds_time[1][1] += 1800.;
        assert!(validate(&m, &v).is_err());
        v.transform.seconds = Some(0.);
        assert!(validate(&m, &v).is_err());
        v.transform.seconds = Some(1800.);
        assert_eq!(conversion(&m, &v, 0)?.value(7200.), 4.);
        v.transform.unit = Some("J/m²".into());
        assert_eq!(conversion(&meta("W m⁻²"), &v, 0)?.value(4.), 7200.);
        Ok(())
    }

    #[test]
    fn vertical_wind_converts_selected_component_and_scale() -> Result<()> {
        use crate::view::{Axis, Dimension, Layer, Mode};

        let fields = vec![
            Meta {
                name: "u".into(),
                standard_name: "eastward_wind".into(),
                units: "m s-1".into(),
                ..Default::default()
            },
            Meta {
                name: "w".into(),
                standard_name: "upward_air_velocity".into(),
                units: "Pa s-1".into(),
                ..Default::default()
            },
        ];
        let mut view = View {
            var: 0,
            mode: Mode::Wind,
            axes: [Axis::Lon, Axis::Z],
            wind: Some([0, 1]),
            transform: Transform {
                unit: Some("kt".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut frame = Frame {
            view: view.clone(),
            dims: [
                Dimension {
                    axis: Axis::Lon,
                    values: vec![0.],
                    ..Default::default()
                },
                Dimension {
                    axis: Axis::Z,
                    values: vec![1000.],
                    ..Default::default()
                },
            ],
            layers: vec![
                Layer {
                    var: 0,
                    min: 10.,
                    max: 10.,
                    values: vec![10.].into(),
                    ..Default::default()
                },
                Layer {
                    var: 1,
                    min: -1.,
                    max: -1.,
                    values: vec![-1.].into(),
                    ..Default::default()
                },
            ],
            vertical_max: [10., 1.],
            vertical_rms: [10., 1.],
            ..Default::default()
        };
        apply(&fields, &mut frame)?;
        let kt = 1852. / 3600.;
        assert!((frame.layer(0).values[0] - (10. / kt) as f32).abs() < 1e-5);
        assert_eq!(frame.layer(1).values[0], -1.);
        assert!((frame.vertical_max[0] - 10. / kt).abs() < 1e-12);
        assert_eq!(frame.vertical_max[1], 1.);
        assert!((frame.vertical_rms[0] - 10. / kt).abs() < 1e-12);
        assert_eq!(frame.vertical_rms[1], 1.);
        assert_eq!(unit(&fields[0], &view, 0), "kt");
        assert_eq!(unit(&fields[1], &view, 1), "Pa s⁻¹");

        // Selecting w makes it the main variable: only w is transformed and
        // its own vertical statistics use the same scale.
        view.var = 1;
        view.transform = Transform {
            factor: 2.,
            ..Default::default()
        };
        let mut vertical_main = Frame {
            view: view.clone(),
            layers: vec![
                Layer {
                    var: 0,
                    min: 10.,
                    max: 10.,
                    values: vec![10.].into(),
                    ..Default::default()
                },
                Layer {
                    var: 1,
                    min: -1.,
                    max: -1.,
                    values: vec![-1.].into(),
                    ..Default::default()
                },
            ],
            vertical_max: [10., 1.],
            vertical_rms: [10., 1.],
            ..Default::default()
        };
        apply(&fields, &mut vertical_main)?;
        assert_eq!(vertical_main.layer(0).values[0], 10.);
        assert_eq!(vertical_main.layer(1).values[0], -2.);
        assert_eq!(vertical_main.vertical_max, [10., 2.]);
        assert_eq!(vertical_main.vertical_rms, [10., 2.]);

        // A horizontal-speed target must not be accepted for Pa/s w, even
        // when w is selected as the main variable.
        view.transform.unit = Some("kt".into());
        assert!(validate(&fields[1], &view).is_err());

        // The affine term is included while collecting all-time statistics,
        // and follows the selected vertical component.
        view.transform = Transform {
            offset: 1.,
            ..Default::default()
        };
        assert!(wind_shift(&fields, &view)?.is_some());
        assert_eq!(wind_shift(&fields, &view)?.unwrap().value(-1.), 0.);
        assert_eq!(conversion(&fields[1], &view, 1)?.value(-1.), 0.);
        Ok(())
    }
}
