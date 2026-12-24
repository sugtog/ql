//! 表示中の1枚でなく、対象範囲の全コマの極値から色と階級を決める。
pub mod bar;

use crate::{analysis::Analysis, model::Meta, view::View};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

const NAMES: &[&str] = include!("../assets/colors/names.rs");
// 連続色表は各256色。末尾の kochi.jma_precip だけは元の9色。
const RGB: &[u8; ((NAMES.len() - 1) * 256 + 9) * 3] = include_bytes!("../assets/colors/lut.rgb");
const RAIN: [f64; 9] = [0., 0.2, 1., 5., 10., 20., 30., 50., 80.];
pub const MISSING: [u8; 3] = [0xCC; 3];

// 一覧の1行は1種類。RdBu_r は同梱した青→赤が既定なので、逆向きの名前が RdBu。
static PALETTES: [&str; NAMES.len() + 1] = {
    let mut names = [""; NAMES.len() + 1];
    let mut i = 0;
    while i < NAMES.len() {
        names[i] = NAMES[i];
        i += 1;
    }
    names[NAMES.len()] = "mpl.gray";
    names
};

static REVERSED: std::sync::LazyLock<[String; PALETTES.len()]> =
    std::sync::LazyLock::new(|| PALETTES.map(reverse_name));

pub fn palettes() -> &'static [&'static str] {
    &PALETTES
}

pub(crate) fn reverse_name(name: &str) -> String {
    match name.strip_suffix("_r") {
        Some(base) => base.to_owned(),
        None => format!("{name}_r"),
    }
}

pub(crate) fn palette_pairs() -> impl Iterator<Item = [&'static str; 2]> {
    PALETTES
        .iter()
        .zip(REVERSED.iter())
        .map(|(&a, b)| [a, b.as_str()])
}

// 系列を省いた名前でも一意なら受け付ける。設定・描画・直接入力で同じ正式名を使う。
fn lookup(arg: &str) -> Option<(usize, bool, &'static str)> {
    let mut matches = palette_pairs().enumerate().filter_map(|(i, pair)| {
        let name = pair.into_iter().find(|p| {
            p.eq_ignore_ascii_case(arg) || p.split_once('.').unwrap().1.eq_ignore_ascii_case(arg)
        })?;
        Some((i, name != PALETTES[i], name))
    });
    let found = matches.next()?;
    matches.next().is_none().then_some(found)
}

pub(crate) fn palette_name(arg: &str) -> Option<&'static str> {
    lookup(arg).map(|(_, _, name)| name)
}

/// Parse a small, stable set of CSS-like colours used by display settings.
/// Palette names are deliberately not accepted here: land masks are an opaque
/// annotation and must not depend on a data palette.
pub fn parse_color(value: &str) -> Option<[u8; 3]> {
    let value = value.trim();
    let hex = value.strip_prefix('#').unwrap_or(value);
    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some([
            u8::from_str_radix(&hex[0..2], 16).ok()?,
            u8::from_str_radix(&hex[2..4], 16).ok()?,
            u8::from_str_radix(&hex[4..6], 16).ok()?,
        ]);
    }
    let name = value.to_ascii_lowercase();
    let named = match name.as_str() {
        "black" => [0, 0, 0],
        "white" => [255, 255, 255],
        "blue" => [29, 88, 173],
        "red" => [201, 48, 44],
        "green" => [22, 133, 72],
        "orange" => [238, 120, 21],
        "yellow" => [255, 212, 46],
        "purple" => [125, 66, 184],
        "gray" | "grey" => [128, 128, 128],
        "cyan" => [0, 222, 246],
        "magenta" => [211, 36, 150],
        "navy" => [14, 35, 89],
        "teal" => [8, 129, 133],
        _ => return None,
    };
    Some(named)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Temperature,
    Moisture,
    Humidity,
    U,
    V,
    Vertical,
    Speed,
    Rain,
    Direction,
    Other,
}

fn key(s: &str) -> String {
    s.trim().to_ascii_lowercase().replace([' ', '-'], "_")
}

fn labels(meta: &Meta) -> [String; 3] {
    [
        key(&meta.standard_name),
        key(&meta.long_name),
        key(meta.name.rsplit('/').next().unwrap_or_default()),
    ]
}

/// 入力時点で既に偏差・差分の変数。配色と温度の単位変換で共用する。
pub(crate) fn anomaly(meta: &Meta) -> bool {
    labels(meta).iter().any(|s| {
        s.split('_')
            .any(|v| matches!(v, "anomaly" | "anom" | "difference" | "diff"))
    })
}

/// 単位だけから積算降水量を降水強度とみなしたり、値の符号から気温を偏差とみなしたりしない。
pub fn classify(meta: &Meta) -> Kind {
    use Kind::*;
    let units = meta
        .units
        .to_ascii_lowercase()
        .replace([' ', '*', '^'], "")
        .replace(['−', '⁻'], "-")
        .replace('¹', "1");
    let mm_hour = matches!(
        units.as_str(),
        "mm/h" | "mm/hr" | "mm/hour" | "mmh-1" | "mmhr-1" | "mmhour-1"
    );
    let [standard, long, name] = labels(meta);
    for label in [&standard, &long, &name] {
        let kind = match label.as_str() {
            "air_temperature" | "sea_surface_temperature" | "surface_temperature" => Temperature,
            "temperature" | "2_metre_temperature" | "dew_point_temperature" => Temperature,
            "t" | "ta" | "temp" | "tmp" | "sst" | "t2m" | "2t" | "tas" | "skt" => Temperature,
            "specific_humidity" | "humidity_mixing_ratio" | "total_column_water_vapour" => Moisture,
            "atmosphere_mass_content_of_water_vapor" | "precipitable_water" => Moisture,
            "q" | "hus" | "sphum" | "spfh" | "tcwv" | "pwat" | "pw" | "prw" => Moisture,
            "relative_humidity" | "rh" | "r" | "hur" | "hurs" => Humidity,
            "eastward_wind" | "u_component_of_wind" | "zonal_wind" => U,
            "u" | "ua" | "uas" | "uwnd" | "ugrd" | "u10" | "10u" | "u100" | "100u" => U,
            "northward_wind" | "v_component_of_wind" | "meridional_wind" => V,
            "v" | "va" | "vas" | "vwnd" | "vgrd" | "v10" | "10v" | "v100" | "100v" => V,
            // 未回転の格子相対風を真東・真北の風の組として自動認識しない。
            "grid_eastward_wind" | "grid_northward_wind" | "x_wind" | "y_wind" => Other,
            "upward_air_velocity" | "lagrangian_tendency_of_air_pressure" => Vertical,
            "vertical_velocity" | "omega" | "ω" | "wap" | "w" | "wvel" | "vvel" => Vertical,
            "wind_speed" | "windspeed" | "speed" | "si10" | "wspd" | "sfcwind" => Speed,
            "wind_from_direction"
            | "wind_to_direction"
            | "wind_direction"
            | "direction"
            | "wdir"
            | "phase"
                if !units.starts_with("rad") =>
            {
                Direction
            }
            "precipitation" | "precipitation_flux" | "precipitation_rate" if mm_hour => Rain,
            "precipitationcal" | "lwe_precipitation_rate" | "rainfall_rate" if mm_hour => Rain,
            "rain" | "pr" | "tp" | "prate" | "precip" | "rainrate" if mm_hour => Rain,
            _ => continue,
        };
        // たとえば海流の東向き成分が u という名前でも水平風とは組まない。
        if matches!(kind, U | V)
            && label != &standard
            && !matches!(standard.as_str(), "" | "unknown" | "undefined")
        {
            return Other;
        }
        return kind;
    }
    Other
}

impl Kind {
    fn palette(self) -> &'static str {
        use Kind::*;
        match self {
            Temperature => "kochi.cmthermal",
            Moisture => "kochi.vapor",
            Humidity => "mpl.YlGnBu",
            U | V | Vertical => "kochi.diversus_v3",
            Speed => "cmocean.speed",
            Rain => "kochi.jma_precip",
            Direction => "cmocean.phase",
            Other => "mpl.viridis",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scale {
    pub palette: String,
    /// N 色に対して N+1 個の昇順の境界。全欠測は空。
    pub levels: Vec<f64>,
    pub colors: Vec<[u8; 3]>,
    /// 定数場ではその値のみ。自動発散色では計算用の 0 も含み、カラーバーには境界だけを表示する。
    pub ticks: Vec<f64>,
    pub lines: Vec<f64>,
    pub cyclic: bool,
    /// 集計期間内に下限未満・上限超過があればそれぞれ色帯の端を三角にする。
    pub extend: [bool; 2],
    pub under: [u8; 3],
    pub over: [u8; 3],
}

// 単精度の元格子と倍精度の等値線の双方で、境界値は同じ階級に含める。
// 0.7f32 と 0.7f64 の間を補間しても色の順序が逆転しないようにする。
#[inline]
pub fn lower_cut(bound: f64) -> f64 {
    bound.min(f64::from(bound as f32))
}

#[inline]
pub fn upper_cut(bound: f64) -> f64 {
    bound.max(f64::from(bound as f32))
}

impl Scale {
    /// 0 の等値線を残し、塗り分けの境界からだけ除いた場合。
    fn merged_zero(&self) -> bool {
        self.ticks.len() > self.levels.len()
    }

    pub(crate) fn legacy_diverging(&self, min: f64, max: f64) -> bool {
        let bound = min.abs().max(max.abs());
        self.merged_zero()
            && bound.is_finite()
            && bound > 0.
            && self.ticks == AutoScale::Legacy.diverging_ticks(bound)
            && self.ticks != AutoScale::Standard.diverging_ticks(bound)
    }

    /// 海岸線のコントラストは表示幅によらず、中央色を元の2区間分として評価する。
    pub(crate) fn coast_colors(&self) -> impl Iterator<Item = &[u8; 3]> {
        let middle = self
            .merged_zero()
            .then(|| &self.colors[self.levels.partition_point(|&v| v < 0.) - 1]);
        self.colors.iter().chain(middle)
    }

    /// 降水強度の凡例は等幅の9階級とし、最後の表示は「80+」。
    pub fn rain_bins(&self) -> bool {
        self.ticks == RAIN
    }

    #[inline]
    fn normalize(&self, v: f64) -> f64 {
        if !self.cyclic || (0.0..360.0).contains(&v) {
            return v;
        }
        let a = v.rem_euclid(360.);
        if a == 360. { 0. } else { a }
    }

    /// 下端を含み、上端は最終階級のみ含む。風向の0度と360度は同じ色。
    #[inline]
    pub fn color(&self, value: f64) -> [u8; 3] {
        if !value.is_finite() || self.colors.is_empty() {
            return MISSING;
        }
        let v = self.normalize(value);
        let n = self.colors.len();
        if v < lower_cut(self.levels[0]) {
            return self.under;
        }
        if v > upper_cut(self.levels[n]) {
            return self.over;
        }
        let i = self.levels[1..n].partition_point(|&bound| lower_cut(bound) <= v);
        self.colors[i]
    }

    /// 元格子の有効値について [下限未満、上限超過] の件数を返す。
    pub fn outside_counts(&self, values: &[f32]) -> [usize; 2] {
        self.outside_iter(values.iter().copied())
    }

    pub(crate) fn outside_iter(&self, values: impl Iterator<Item = f32>) -> [usize; 2] {
        let [lo, .., hi] = self.levels.as_slice() else {
            return [0, 0];
        };
        let mut counts = [0, 0];
        let open_end = self.rain_bins();
        let (lo, hi) = (lower_cut(*lo), upper_cut(*hi));
        for x in values {
            if x.is_finite() {
                let v = self.normalize(f64::from(x));
                counts[0] += usize::from(v < lo);
                counts[1] += usize::from(!open_end && v > hi);
            }
        }
        counts
    }
}

fn sample(table: usize, reverse: bool, fraction: f64) -> [u8; 3] {
    let n = if PALETTES[table] == "kochi.jma_precip" {
        9
    } else {
        256
    };
    let i = ((fraction * n as f64) as usize).min(n - 1);
    let i = if reverse { n - 1 - i } else { i };
    if table == NAMES.len() {
        return [i as u8; 3];
    }
    let start = 3 * (table * 256 + i);
    [RGB[start], RGB[start + 1], RGB[start + 2]]
}

fn brightness([r, g, b]: [u8; 3]) -> u16 {
    (21 * r as u16 + 72 * g as u16 + 7 * b as u16) / 100
}

// 色表の両端を使う。隣の階級とほぼ同色のときだけ、明暗の順を保って差を広げる。
fn extension(end: [u8; 3], bin: [u8; 3]) -> [u8; 3] {
    if end.iter().zip(bin).any(|(&a, b)| a.abs_diff(b) >= 24) {
        return end;
    }
    if brightness(end) > brightness(bin) {
        end.map(|x| x + (255 - x) / 4)
    } else {
        end.map(|x| x - x / 4)
    }
}

const STEPS: &[f64] = &[1., 2., 2.5, 5., 10., 20.];
// 発散型は正負で同じ刻みを使う。候補の間を補い、片側が3色まで減るのを防ぐ。
const DIVERGING_STEPS: &[f64] = &[1., 1.5, 2., 2.5, 3., 4., 5., 7.5, 10.];

// 目標の区間数に近い候補に絞り、同程度なら両端の余白が小さいものを選ぶ。
fn nice_ticks(lo: f64, hi: f64, target: f64, steps: &[f64]) -> Vec<f64> {
    let span = hi - lo;
    let decade = 10f64.powf((span / target).log10().floor());
    let mut best_score = f64::INFINITY;
    let mut ticks = vec![lo, hi];
    for &k in steps {
        let step = k * decade;
        let first = (lo / step).floor();
        let last = (hi / step).ceil();
        let count = last - first;
        let score = (count - target).abs() + (count * step / span - 1.);
        if score < best_score && count >= 1. {
            best_score = score;
            ticks = (0..=count as usize)
                .map(|i| (first + i as f64) * step)
                .collect();
            // 浮動小数点の丸めで極値をはみ出させない。
            ticks[0] = ticks[0].min(lo);
            let end = ticks.last_mut().unwrap();
            *end = end.max(hi);
        }
    }
    ticks.dedup();
    ticks
}

fn manual_ticks([lo, hi, step]: [f64; 3]) -> Result<Vec<f64>> {
    ensure!(
        lo.is_finite() && hi.is_finite() && step.is_finite() && lo < hi && step > 0.,
        "色の範囲は下限 < 上限、間隔は正の数で指定してください"
    );
    let n = (hi - lo) / step;
    ensure!(n <= 4096., "階級数が多すぎます。間隔を広げてください");
    // 小数の演算誤差で末尾にごく狭い区間を作ったり、ゼロ線を失ったりしない。
    let count = if (n - n.round()).abs() <= 8. * f64::EPSILON * n {
        n.round()
    } else {
        n.ceil()
    };
    let mut ticks: Vec<_> = (0..count as usize)
        .map(|i| {
            let v = lo + i as f64 * step;
            if i > 0 && v.abs() <= 4. * f64::EPSILON * lo.abs() {
                0.
            } else {
                v
            }
        })
        .collect();
    ticks.push(hi);
    ensure!(
        ticks.len() >= 2 && ticks.windows(2).all(|v| v[0] < v[1]),
        "色の間隔が小さすぎます"
    );
    Ok(ticks)
}

/// `manual` は [下限, 上限, 間隔]。パレットのみの変更では階級を再解釈しない。
pub fn scale(
    meta: &Meta,
    anomaly_mode: bool,
    min: f64,
    max: f64,
    palette: Option<&str>,
    manual: Option<[f64; 3]>,
) -> Result<Scale> {
    scale_transform(
        meta,
        anomaly_mode,
        [min, max],
        palette,
        manual,
        false,
        AutoScale::Standard,
    )
}

struct PaletteDefaults {
    rain: bool,
    cyclic: bool,
    signed: bool,
    name: &'static str,
}

fn palette_defaults(meta: &Meta, anomaly_mode: bool, custom: bool) -> PaletteDefaults {
    let kind = classify(meta);
    let anomaly = anomaly_mode || anomaly(meta);
    let signed = anomaly
        || matches!(kind, Kind::U | Kind::V | Kind::Vertical)
        || kind == Kind::Other
            && labels(meta).iter().any(|s| {
                matches!(
                    s.as_str(),
                    "atmosphere_relative_vorticity"
                        | "relative_vorticity"
                        | "vorticity"
                        | "divergence_of_wind"
                        | "wind_divergence"
                        | "divergence"
                        | "vo"
                        | "vort"
                        | "div"
                )
            });
    let name = if anomaly {
        "cmocean.balance"
    } else if signed {
        "kochi.diversus_v3"
    } else if custom && kind == Kind::Rain {
        "cmocean.rain"
    } else if custom && kind == Kind::Direction {
        "mpl.viridis"
    } else {
        kind.palette()
    };
    PaletteDefaults {
        rain: kind == Kind::Rain && !anomaly && !custom,
        cyclic: kind == Kind::Direction && !anomaly && !custom,
        signed,
        name,
    }
}

// 微分した量の符号と単位は元変数とは異なる。例えば降水強度の勾配は発散色で示す。
fn plot_defaults(meta: &Meta, view: &View, primary: bool) -> PaletteDefaults {
    if primary
        && matches!(
            view.analysis,
            Analysis::GradMag
                | Analysis::Gradient(_)
                | Analysis::Convergence(_)
                | Analysis::Divergence(_)
                | Analysis::Curl(_)
        )
    {
        let signed = view.analysis != Analysis::GradMag;
        return PaletteDefaults {
            rain: false,
            cyclic: false,
            signed,
            name: if signed {
                "cmocean.balance"
            } else {
                "mpl.viridis"
            },
        };
    }
    let custom = primary
        && (view.analysis.derived() || view.transform.factor != 1. || view.transform.offset != 0.);
    palette_defaults(meta, view.difference(), custom)
}

pub(crate) fn default_palette(meta: &Meta, view: &View) -> &'static str {
    plot_defaults(meta, view, true).name
}

pub(crate) fn diverging(meta: &Meta, view: &View) -> bool {
    plot_defaults(meta, view, true).signed
}

pub(crate) fn plot_scale(
    meta: &Meta,
    view: &View,
    primary: bool,
    range: [f64; 2],
    auto: AutoScale,
) -> Result<Scale> {
    build_scale(
        plot_defaults(meta, view, primary),
        range,
        if primary {
            view.palette.as_deref()
        } else {
            None
        },
        if primary { view.levels } else { None },
        auto,
    )
}

#[derive(Clone, Copy)]
pub(crate) enum AutoScale {
    Standard,
    Trimmed,
    Legacy,
}

impl AutoScale {
    fn diverging_ticks(self, bound: f64) -> Vec<f64> {
        match self {
            // 0 の両側を統合した後で負5色・中央1色・正5色を目標にする。
            Self::Standard => nice_ticks(-bound, bound, 12., DIVERGING_STEPS),
            Self::Trimmed => nice_ticks(-bound, bound, 16., STEPS),
            Self::Legacy => nice_ticks(-bound, bound, 10., STEPS),
        }
    }
}

/// 任意の ax+b を施した値には、mm/h 専用の階級も度単位の折り返しも適用しない。
pub(crate) fn scale_transform(
    meta: &Meta,
    anomaly_mode: bool,
    range: [f64; 2],
    palette: Option<&str>,
    manual: Option<[f64; 3]>,
    custom: bool,
    auto: AutoScale,
) -> Result<Scale> {
    build_scale(
        palette_defaults(meta, anomaly_mode, custom),
        range,
        palette,
        manual,
        auto,
    )
}

fn build_scale(
    PaletteDefaults {
        rain,
        cyclic,
        signed,
        name,
    }: PaletteDefaults,
    [min, max]: [f64; 2],
    palette: Option<&str>,
    manual: Option<[f64; 3]>,
    auto: AutoScale,
) -> Result<Scale> {
    let requested = palette.unwrap_or(name);
    let (table, reverse, name) = lookup(requested)
        .ok_or_else(|| anyhow::anyhow!("配色が見つかりません。指定名 {requested}"))?;
    let sample = |fraction| sample(table, reverse, fraction);
    let mut s = Scale {
        palette: name.to_string(),
        levels: vec![],
        ticks: vec![],
        lines: vec![],
        colors: vec![],
        cyclic,
        extend: [false; 2],
        under: sample(0.),
        over: sample(1.),
    };
    if let Some(values) = manual {
        s.ticks = manual_ticks(values)?;
    } else if !min.is_finite() || !max.is_finite() {
        return Ok(s);
    } else if !(max - min).is_finite() || min > max {
        anyhow::bail!("色の範囲が不正です。下限 {min}、上限 {max}");
    } else if min == max {
        let v = s.normalize(min);
        let pad = 0.5 * v.abs().max(1.);
        let fraction = if rain {
            (RAIN.partition_point(|b| *b <= v) as f64 - 0.5) / 9.
        } else if s.cyclic {
            v / 360.
        } else if signed && v != 0. {
            0.5 + 0.25 * v.signum()
        } else {
            0.5
        };
        s.levels = vec![(v - pad).max(-f64::MAX), (v + pad).min(f64::MAX)];
        s.ticks = vec![v];
        s.colors.push(sample(fraction));
        return Ok(s);
    } else if rain {
        s.ticks = RAIN.to_vec();
        s.levels = s.ticks.clone();
        s.levels.push(max.max(100.));
    } else if s.cyclic {
        s.ticks = (0..=12).map(|i| i as f64 * 30.).collect();
    } else {
        let bound = min.abs().max(max.abs());
        s.ticks = if signed {
            ensure!((2. * bound).is_finite(), "対称な色範囲を設定できません");
            auto.diverging_ticks(bound)
        } else {
            nice_ticks(min, max, 10., STEPS)
        };
    }
    s.lines = s.ticks.clone();
    if s.levels.is_empty() {
        s.levels = s.ticks.clone();
        // 手動指定では両側に階級がある 0 だけを除き、範囲の端点は残す。
        if manual.map_or(signed, |[lo, hi, _]| lo < 0. && hi > 0.) {
            s.levels.retain(|&v| v != 0.);
        }
    }
    let white_zero = manual.is_some() && s.merged_zero();
    let n = s.levels.len() - 1;
    let lo = s.levels[0];
    let width = s.levels[n] - lo;
    s.colors = s
        .levels
        .windows(2)
        .enumerate()
        .map(|(i, pair)| {
            if white_zero && pair[0] < 0. && pair[1] > 0. {
                return [255; 3];
            }
            let fraction = if s.rain_bins() {
                (i as f64 + 0.5) / n as f64
            } else {
                ((pair[0] - lo) * 0.5 + (pair[1] - lo) * 0.5) / width
            };
            sample(fraction)
        })
        .collect();
    s.under = extension(s.under, s.colors[0]);
    s.over = if s.rain_bins() {
        s.colors[n - 1] // 80 mm/h 以上はすべて同じ階級
    } else {
        extension(s.over, s.colors[n - 1])
    };
    if min.is_finite() && max.is_finite() {
        let (a, b) = (s.normalize(min), s.normalize(max));
        s.extend = [
            a.min(b) < lower_cut(lo),
            !s.rain_bins() && a.max(b) > upper_cut(s.levels[n]),
        ];
    }
    Ok(s)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn field(name: &str, units: &str) -> Meta {
        Meta {
            name: name.into(),
            units: units.into(),
            ..Meta::default()
        }
    }

    #[test]
    fn metadata_before_sign_and_aliases() {
        let mut t = field("t", "°C");
        let s = scale(&t, false, -7., 6., None, None).unwrap();
        assert_eq!(s.palette, "kochi.cmthermal");
        assert!(s.levels.contains(&0.));
        t.standard_name = "relative_humidity".into();
        assert_eq!(classify(&t), Kind::Humidity);
        assert_eq!(classify(&field("u10", "m s**-1")), Kind::U);
        assert_eq!(classify(&field("10v", "m/s")), Kind::V);
        assert_eq!(classify(&field("q", "kg kg-1")), Kind::Moisture);
        assert_eq!(classify(&field("w", "Pa s-1")), Kind::Vertical);
        assert_eq!(classify(&field("speed", "m/s")), Kind::Speed);
        assert_eq!(classify(&field("tendency", "1")), Kind::Other);
        let mut grid = field("u", "m/s");
        grid.standard_name = "grid_eastward_wind".into();
        assert_ne!(classify(&grid), Kind::U);
    }

    #[test]
    fn sequential_covers_every_frame() {
        let t = field("t", "K");
        let s = scale(&t, false, 252.3, 298.6, None, None).unwrap();
        assert_eq!(
            s.levels,
            (50..=60).map(|i| 5. * i as f64).collect::<Vec<_>>()
        );
        let demo = scale(&t, false, 236.65, 313.76, None, None).unwrap();
        assert_eq!(
            demo.levels,
            (23..=32).map(|i| 10. * i as f64).collect::<Vec<_>>()
        );
        assert_eq!(demo.colors[0], [15, 84, 134]);
        assert_eq!(demo.colors[8], [137, 29, 9]);
        for (lo, hi) in [
            (0.000004, 0.0000087),
            (-0.5, 0.57),
            (-8.9e13, -2.1e13),
            (-1.1, -1.09999),
            (1.1, 2.2),
        ] {
            let s = scale(&t, false, lo, hi, None, None).unwrap();
            assert!(s.levels[0] <= lo && *s.levels.last().unwrap() >= hi);
            assert!(s.levels.windows(2).all(|v| v[0] < v[1]));
            assert_eq!(s.colors.len() + 1, s.levels.len());
        }
    }

    #[test]
    fn coast_contrasts_with_the_merged_neutral_band() -> Result<()> {
        let t = field("t", "K");
        for palette in ["cmocean.balance", "cmocean.balance_r"] {
            let s = scale(&t, true, -18., 18., Some(palette), None)?;
            assert_eq!(
                s.levels,
                [-18., -15., -12., -9., -6., -3., 3., 6., 9., 12., 15., 18.]
            );
            assert_eq!(crate::coast::line_gray(s.coast_colors()), 0);
        }
        Ok(())
    }

    #[test]
    fn derived_scales_use_the_sign_and_units_of_the_result() -> Result<()> {
        use crate::view::Axis;
        let rain = field("precipitation", "mm/hr");
        let mut view = View::default();
        for (analysis, signed) in [
            (Analysis::Gradient(Axis::Lon), true),
            (Analysis::GradMag, false),
            (
                Analysis::Integral {
                    axis: Axis::Time,
                    bounds: [0., 1800.],
                },
                false,
            ),
        ] {
            view.analysis = analysis;
            let scale = plot_scale(&rain, &view, true, [1., 3.], AutoScale::Standard)?;
            assert_eq!(scale.palette, default_palette(&rain, &view));
            assert!(!scale.rain_bins() && !scale.cyclic);
            assert_eq!(scale.merged_zero(), signed);
            assert_eq!(diverging(&rain, &view), signed);
            assert_eq!(scale.levels[0] < 0., signed);
        }
        Ok(())
    }

    #[test]
    fn positive_anomaly_is_still_diverging() {
        let t = field("t", "K");
        let s = scale(&t, true, 2., 10., None, None).unwrap();
        assert_eq!(s.palette, "cmocean.balance");
        assert_eq!(s.levels, [-10., -8., -6., -4., -2., 2., 4., 6., 8., 10.]);
        assert_eq!(s.ticks, [-10., -8., -6., -4., -2., 0., 2., 4., 6., 8., 10.]);
        assert!(s.lines.contains(&0.));
        assert_eq!(s.color(-1.), s.color(1.));
        assert_ne!(s.color(-3.), s.color(3.));
        let alt = scale(&t, true, 2., 10., Some("mpl.RdBu_r"), None).unwrap();
        assert_eq!(alt.levels, s.levels);
        assert_ne!(alt.colors, s.colors);
    }

    #[test]
    fn half_hourly_rain_rate_has_open_ended_last_bin() {
        let rain = field("precipitation", "mm/hr");
        let s = scale(&rain, false, 0., 125., None, None).unwrap();
        assert!(s.rain_bins());
        assert_eq!(s.ticks, [0., 0.2, 1., 5., 10., 20., 30., 50., 80.]);
        assert!(s.levels[9] >= 125.);
        assert_eq!(s.color(0.), [137, 137, 137]);
        assert_eq!(s.color(0.2), [241, 241, 254]);
        assert_eq!(s.color(80.), [179, 0, 104]);
        assert_eq!(s.color(160.), s.color(80.));
        assert_eq!(s.outside_counts(&[0., 80., 160., f32::NAN]), [0, 0]);
        assert_ne!(s.color(f64::NAN), s.color(0.));
        assert_eq!(classify(&field("pr", "mm h-1")), Kind::Rain);
        assert_ne!(classify(&field("precipitation", "mm/day")), Kind::Rain);
        assert_ne!(classify(&field("tp", "mm")), Kind::Rain);
    }

    #[test]
    fn wrapped_direction_and_signed_departure() {
        let wind = field("wind_from_direction", "degrees");
        let s = scale(&wind, false, -5., 359., None, None).unwrap();
        assert!(s.cyclic);
        assert_eq!(s.levels.first(), Some(&0.));
        assert_eq!(s.levels.last(), Some(&360.));
        assert_eq!(s.color(0.), s.color(360.));
        assert_eq!(s.color(0.), s.color(-1e-30));
        assert_eq!(s.color(-1.), s.color(359.));
        let dep = scale(&wind, true, -5., 12., None, None).unwrap();
        assert!(!dep.cyclic);
        assert_eq!(dep.palette, "cmocean.balance");
    }

    #[test]
    fn arbitrary_transform_drops_unit_specific_limits() -> Result<()> {
        let angle = scale_transform(
            &field("wdir", "degrees"),
            false,
            [-80., 720.],
            None,
            None,
            true,
            AutoScale::Standard,
        )?;
        assert!(!angle.cyclic);
        assert_ne!(angle.color(20.), angle.color(380.));
        let rain = scale_transform(
            &field("pr", "mm/h"),
            false,
            [0., 240.],
            None,
            None,
            true,
            AutoScale::Standard,
        )?;
        assert!(!rain.rain_bins());
        assert_ne!(rain.color(90.), rain.color(150.));
        Ok(())
    }

    #[test]
    fn manual_zero_and_overflow() {
        let u = field("u", "m/s");
        let s = scale(&u, false, -20., 12., None, Some([-10., 10., 2.])).unwrap();
        assert_eq!(s.levels, [-10., -8., -6., -4., -2., 2., 4., 6., 8., 10.]);
        assert!(s.lines.contains(&0.));
        assert_eq!(s.color(-1.), [255; 3]);
        assert_eq!(s.color(1.), [255; 3]);
        assert_eq!(s.extend, [true, true]);
        assert_eq!(s.color(-20.), s.under);
        assert_eq!(s.color(12.), s.over);
        assert_eq!(s.color(10.), *s.colors.last().unwrap());
        assert!(scale(&u, false, -20., 12., Some("unknown"), None).is_err());
        for manual in [
            [4., 2., 2.],
            [1., 4., 0.],
            [0., 4., 1e-20],
            [f64::NAN, 1., 2.],
        ] {
            assert!(scale(&u, false, -20., 12., None, Some(manual)).is_err());
        }
    }

    #[test]
    fn manual_merge_requires_an_interior_zero_tick() -> Result<()> {
        let m = field("t", "°C");
        let make = |levels| scale(&m, false, -4., 2., Some("viridis_r"), Some(levels));
        let s = make([-4., 2., 1.])?;
        assert_eq!(s.levels, [-4., -3., -2., -1., 1., 2.]);
        assert_eq!(s.color(-1.), [255; 3]);
        assert_eq!(s.color(0.5), [255; 3]);
        assert_ne!(s.color(1.), [255; 3]);
        assert_eq!(s.coast_colors().last(), Some(&[255; 3]));
        for range in [[0., 2., 1.], [-2., 0., 1.], [-1.5, 1.5, 1.]] {
            let s = make(range)?;
            assert_eq!(s.levels, s.ticks);
            assert!(!s.colors.contains(&[255; 3]));
        }
        Ok(())
    }

    #[test]
    fn extend_follows_the_data_bounds_and_keeps_in_range_colors() -> Result<()> {
        let q = field("q", "g/kg");
        let make = |lo, hi| scale(&q, false, lo, hi, None, Some([0., 5., 1.]));
        let exact = make(0., 5.)?;
        assert_eq!(exact.extend, [false, false]);
        assert_eq!(make(-0.1, 5.)?.extend, [true, false]);
        assert_eq!(
            make(f64::INFINITY, f64::NEG_INFINITY)?.extend,
            [false, false]
        );
        // ERA5 の 1000 hPa・100 時刻の極値。上限外も比湿の青系のまま示す。
        let extended = make(0.006827526, 22.78448)?;
        assert_eq!(extended.extend, [false, true]);
        assert_eq!(extended.colors, exact.colors);
        assert_ne!(extended.over, extended.color(5.));
        let [r, g, b] = extended.color(21.266659);
        assert!(r < g && g < b);
        let auto = scale(&q, false, 0.006827526, 22.78448, None, None)?;
        assert_eq!(auto.extend, [false, false]);
        assert!(auto.levels[0] >= 0. && *auto.levels.last().unwrap() >= 22.78448);
        let rain = scale(&field("pr", "mm/h"), false, 0., 140., None, None)?;
        assert_eq!(rain.extend, [false, false]);
        let angle = scale(&field("wdir", "degrees"), false, -5., 362., None, None)?;
        assert_eq!(angle.extend, [false, false]);
        Ok(())
    }

    #[test]
    fn no_data_and_constant() {
        let rain = field("rain", "mm/h");
        let missing = scale(&rain, false, f64::INFINITY, f64::NEG_INFINITY, None, None).unwrap();
        assert!(missing.levels.is_empty());
        assert_eq!(missing.color(0.), MISSING);
        let constant = scale(&rain, false, 0., 0., None, None).unwrap();
        assert_eq!(constant.ticks, [0.]);
        assert_eq!(constant.colors.len(), 1);
        assert_eq!(constant.color(0.), [137, 137, 137]);
    }

    #[test]
    fn all_bundled_tables_are_reachable() {
        assert_eq!(palettes().len(), 26);
        for name in palettes() {
            let s = scale(&field("t", "K"), false, 252.3, 298.6, Some(name), None).unwrap();
            assert_eq!(&s.palette, name);
            assert_ne!(s.colors[0], s.colors[9]);
        }
    }

    #[test]
    fn jet_and_turbo_match_matplotlib() -> Result<()> {
        for (short, reference) in [
            ("jet", [[0, 0, 128], [125, 255, 122], [128, 0, 0]]),
            ("turbo", [[48, 18, 59], [164, 252, 60], [122, 4, 3]]),
        ] {
            let s = scale(
                &field("t", "K"),
                false,
                0.,
                256.,
                Some(short),
                Some([0., 256., 1.]),
            )?;
            assert_eq!(s.palette, format!("mpl.{short}"));
            assert_eq!([s.colors[0], s.colors[128], s.colors[255]], reference);
        }
        Ok(())
    }

    #[test]
    fn every_palette_reverses_its_lut_without_reversing_levels() -> Result<()> {
        let m = field("t", "K");
        assert!(palettes().contains(&"mpl.RdBu_r"));
        assert!(!palettes().contains(&"mpl.RdBu"));
        assert!(!palettes().contains(&"mpl.gray_r"));
        for &name in palettes() {
            let other = name
                .strip_suffix("_r")
                .map_or_else(|| format!("{name}_r"), str::to_owned);
            let ramp = |p: &str| scale(&m, false, -1., 257., Some(p), Some([0., 256., 1.]));
            let a = ramp(name)?;
            let b = ramp(other.split_once('.').unwrap().1)?;
            assert_eq!(b.palette, other);
            assert_eq!(a.levels, b.levels);
            assert_eq!(a.ticks, b.ticks);
            assert_eq!((a.under, a.over), (b.over, b.under));
            assert!(a.colors.iter().eq(b.colors.iter().rev()), "{name}");
        }
        let rain = scale(
            &field("precip", "mm/h"),
            false,
            0.,
            125.,
            Some("jma_precip_r"),
            None,
        )?;
        assert!(rain.rain_bins());
        assert_eq!(rain.color(0.), [179, 0, 104]);
        assert_eq!(rain.color(160.), [137; 3]);
        assert!(!rain.extend[1]);
        Ok(())
    }

    #[test]
    fn gray_palettes_are_available_in_both_directions_and_short_names() {
        for (name, short, first, last) in [
            ("mpl.gray", "gray", [0; 3], [255; 3]),
            ("mpl.gray_r", "gray_r", [255; 3], [0; 3]),
        ] {
            let direct = scale(&field("t", "K"), false, 252.3, 298.6, Some(name), None).unwrap();
            let alias = scale(&field("t", "K"), false, 252.3, 298.6, Some(short), None).unwrap();
            assert_eq!(direct.palette, name);
            assert_eq!(alias.palette, name);
            assert_eq!(direct.under, first);
            assert_eq!(direct.over, last);
            let bins = scale(
                &field("t", "K"),
                false,
                0.,
                1.,
                Some(name),
                Some([0., 1., 0.5]),
            )
            .unwrap();
            assert_eq!(
                bins.colors,
                if first == [0; 3] {
                    vec![[64; 3], [192; 3]]
                } else {
                    vec![[191; 3], [63; 3]]
                }
            );
            assert!(direct.colors.windows(2).all(|pair| {
                if first == [0; 3] {
                    pair[0][0] < pair[1][0]
                } else {
                    pair[0][0] > pair[1][0]
                }
            }));
        }
    }
    #[test]
    fn metadata_must_not_create_false_wind_pairs() {
        let mut m = field("u", "m/s");
        assert_eq!(classify(&m), Kind::U);
        m.standard_name = "eastward_sea_water_velocity".into();
        assert_ne!(classify(&m), Kind::U);
        m.standard_name = "grid_eastward_wind".into();
        assert_ne!(classify(&m), Kind::U);
        m.standard_name = "eastward_wind".into();
        assert_eq!(classify(&m), Kind::U);
        m.standard_name = "eastward_wind_speed_shear".into();
        assert_ne!(classify(&m), Kind::U);
    }

    #[test]
    fn finite_neighbors_and_extreme_inputs_do_not_panic() {
        let m = field("extreme", "K");
        let s = scale(&m, false, 1., 1f64.next_up(), None, None).unwrap();
        assert!(s.levels.windows(2).all(|p| p[0] < p[1]));
        assert!(s.levels.len() >= 2);
        assert!(scale(&m, false, -f64::MAX, f64::MAX, None, None).is_err());
        assert!(scale(&m, false, 2., 1., None, None).is_err());
    }

    #[test]
    fn decimal_thresholds_match_f32_data() {
        let m = field("q", "kg/kg");
        let s = scale(&m, false, -0.5, 0.5, None, Some([-0.3, 0.3, 0.1])).unwrap();
        assert_eq!(s.colors.len(), 5);
        assert!(s.ticks.contains(&0.));
        assert_eq!(s.color(0.3f32.into()), s.colors[4]);
        assert_eq!(s.color((-0.3f32).into()), s.colors[0]);
        assert_eq!(s.color(0.3f32.next_up().into()), s.over);
        assert_eq!(s.color((-0.3f32).next_down().into()), s.under);
        let exact = scale(
            &m,
            false,
            (-0.3f32).into(),
            0.3f32.into(),
            None,
            Some([-0.3, 0.3, 0.1]),
        )
        .unwrap();
        assert_eq!(exact.extend, [false, false]);
        assert_eq!(
            s.outside_counts(&[-0.4, -0.3, 0.3, 0.3f32.next_up(), 1., f32::NAN]),
            [1, 2]
        );
        // 元格子と等値線の補間値との間で、階級の順序を逆転させない。
        let between = |v: f64| (v + f64::from(v as f32)) * 0.5;
        assert_eq!(s.color(between(-0.3)), s.colors[0]);
        assert_eq!(s.color(between(-0.2)), s.colors[1]);
        assert_eq!(s.color(between(0.3)), s.colors[4]);
    }
    #[test]
    fn signed_fields_and_unknowns_follow_different_defaults() {
        let mut m = field("vort", "s-1");
        m.standard_name = "atmosphere_relative_vorticity".into();
        let signed = scale(&m, false, -2.1e-5, 2.7e-5, None, None).unwrap();
        assert_eq!(signed.palette, "kochi.diversus_v3");
        assert_eq!(
            signed.levels.first().copied(),
            signed.levels.last().map(|v| -*v)
        );
        assert!(!signed.levels.contains(&0.));
        let other = scale(&field("unknown", ""), false, -2.1, 2.7, None, None).unwrap();
        assert_eq!(other.palette, "mpl.viridis");
        let dep = scale(&field("sst_anomaly", "K"), false, 1., 3., None, None).unwrap();
        assert_eq!(dep.palette, "cmocean.balance");
    }
}
