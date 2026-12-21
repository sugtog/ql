//! Time and horizontal scale filters used by plots and exported frames.
//!
//! 元の面に時間フィルター、次に水平フィルターをかける。
//! 欠測・時刻の抜けをまたがず、全球経度だけを周期境界とする。

mod butterworth;
mod lanczos;
pub(crate) mod time;

use crate::{
    engine::Check,
    model::{Meta, Plane},
};
use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::fmt;

const KM_PER_DEGREE: f64 = 111.195_080_233_532_9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Method {
    Lanczos,
    Butterworth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pass {
    Lowpass,
    Highpass,
    Bandpass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimeUnit {
    Hour,
    Day,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DistanceUnit {
    Degree,
    Kilometer,
}

/// A time cutoff is stored in seconds.  `second` is present only for a band
/// pass and is the longer period.  Keeping SI values makes deserialised
/// settings independent of the command's spelling (`24h` and `1d`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimeFilter {
    pub method: Method,
    pub pass: Pass,
    pub cutoff: f64,
    pub second: Option<f64>,
    pub unit: TimeUnit,
}

/// A horizontal cutoff is stored in the unit supplied by the user.  A degree
/// cutoff is converted separately for longitude and latitude at evaluation
/// time; this matters on a longitude/latitude grid because km per degree of
/// longitude changes with latitude.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpaceFilter {
    pub method: Method,
    pub pass: Pass,
    pub cutoff: f64,
    pub second: Option<f64>,
    pub unit: DistanceUnit,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SpaceFilters {
    pub lon: Option<SpaceFilter>,
    pub lat: Option<SpaceFilter>,
}

/// Active filters.  `space.lon` and `space.lat` are independent so a command
/// such as `filter off lon` does not unexpectedly disable the latitude filter.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Filters {
    pub time: Option<TimeFilter>,
    pub space: SpaceFilters,
}

// 短縮形。単独の x は水平両軸、space の後の x は経度軸。
pub(crate) fn domain(word: &str) -> &str {
    match word {
        "t" => "time",
        "horizontal" | "x" => "space",
        "longitude" => "lon",
        "latitude" | "y" => "lat",
        _ => word,
    }
}

impl Filters {
    pub fn active(&self) -> bool {
        self.time.is_some() || self.space.lon.is_some() || self.space.lat.is_some()
    }

    /// Compact English label suitable for a plot annotation or status line.
    pub fn label(&self) -> String {
        let mut labels = Vec::new();
        if let Some(f) = &self.time {
            labels.push(format!("T:{}", time_label(f)));
        }
        match (&self.space.lon, &self.space.lat) {
            (Some(x), Some(y)) if x == y => labels.push(format!("XY:{}", space_label(x))),
            (x, y) => {
                if let Some(f) = x {
                    labels.push(format!("X:{}", space_label(f)));
                }
                if let Some(f) = y {
                    labels.push(format!("Y:{}", space_label(f)));
                }
            }
        }
        labels.join(" | ")
    }

    /// Apply the arguments after the leading `filter` command.
    ///
    /// Supported forms include:
    ///
    /// ```text
    /// time lanczos lowpass 10d
    /// space butterworth bandpass 300km 1000km
    /// space lon lanczos lowpass 5deg
    /// off                 off time / off space / off lon / off lat
    /// ```
    pub fn apply_command(&mut self, args: &[&str]) -> Result<()> {
        ensure!(!args.is_empty(), "filter needs time, space, or off");
        let first = args[0].to_ascii_lowercase();
        match domain(&first) {
            "off" => self.apply_off(&args[1..]),
            "time" => {
                if args.get(1).is_some_and(|s| s.eq_ignore_ascii_case("off")) {
                    ensure!(args.len() == 2, "time off takes no extra arguments");
                    self.time = None;
                    return Ok(());
                }
                self.time = Some(parse_time_filter(&args[1..])?);
                Ok(())
            }
            "space" => {
                let (axis, rest) = parse_space_axis(&args[1..])?;
                if rest.first().is_some_and(|s| s.eq_ignore_ascii_case("off")) {
                    ensure!(rest.len() == 1, "space off takes no extra arguments");
                    self.clear_space(axis);
                    return Ok(());
                }
                let filter = parse_space_filter(rest)?;
                self.set_space(axis, filter);
                Ok(())
            }
            "lon" | "lat" => {
                let axis = parse_axis(first.as_str()).context("unknown space axis")?;
                if args.get(1).is_some_and(|s| s.eq_ignore_ascii_case("off")) {
                    ensure!(args.len() == 2, "axis off takes no extra arguments");
                    self.clear_space(Some(axis));
                    return Ok(());
                }
                self.set_space(Some(axis), parse_space_filter(&args[1..])?);
                Ok(())
            }
            _ => bail!("unknown filter domain: {}", args[0]),
        }
    }

    fn apply_off(&mut self, args: &[&str]) -> Result<()> {
        if args.len() == 2
            && matches!(
                args[0].to_ascii_lowercase().as_str(),
                "space" | "horizontal"
            )
            && let Ok(axis) = parse_axis(&args[1].to_ascii_lowercase())
        {
            self.clear_space(Some(axis));
            return Ok(());
        }
        ensure!(args.len() <= 1, "off takes at most one target");
        match args
            .first()
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
            .map(domain)
        {
            None | Some("all") => *self = Self::default(),
            Some("time") => self.time = None,
            Some("space") => self.space = SpaceFilters::default(),
            Some("lon") => self.space.lon = None,
            Some("lat") => self.space.lat = None,
            Some(other) => bail!("unknown filter target: {other}"),
        }
        Ok(())
    }

    fn set_space(&mut self, axis: Option<SpaceAxis>, filter: SpaceFilter) {
        match axis {
            Some(SpaceAxis::Lon) => self.space.lon = Some(filter),
            Some(SpaceAxis::Lat) => self.space.lat = Some(filter),
            None => {
                self.space.lon = Some(filter.clone());
                self.space.lat = Some(filter);
            }
        }
    }

    fn clear_space(&mut self, axis: Option<SpaceAxis>) {
        match axis {
            Some(SpaceAxis::Lon) => self.space.lon = None,
            Some(SpaceAxis::Lat) => self.space.lat = None,
            None => self.space = SpaceFilters::default(),
        }
    }

    /// 元データの面を順に読み、指定時刻に対する重みを格子点ごとに積算する。
    pub fn apply_time<F>(
        &self,
        mut read: F,
        meta: &Meta,
        target: usize,
        check: &mut Check<'_>,
    ) -> Result<Plane>
    where
        F: FnMut(usize) -> Result<Plane>,
    {
        let Some(filter) = &self.time else {
            ensure!(target < meta.nt(), "time index out of range");
            check(0, 1)?;
            return read(target);
        };
        time::Window::new(filter, meta, target, false)?.apply(read, check, false)
    }

    /// Apply configured longitude/latitude filters to an unfiltered plane.
    /// `target` is retained in the API so callers can use one evaluation path
    /// for archive-backed time and space filters; it is checked for bounds.
    pub fn apply_space(
        &self,
        plane: &Plane,
        meta: &Meta,
        target: usize,
        check: &mut Check<'_>,
    ) -> Result<Plane> {
        ensure!(target < meta.nt(), "time index out of range");
        check(0, 1)?;
        apply_space_filters(&self.space, plane, meta, check)
    }

    /// Apply time first and horizontal filters second.
    pub fn apply<F>(
        &self,
        read: F,
        meta: &Meta,
        target: usize,
        check: &mut Check<'_>,
    ) -> Result<Plane>
    where
        F: FnMut(usize) -> Result<Plane>,
    {
        let plane = self.apply_time(read, meta, target, check)?;
        self.apply_space(&plane, meta, target, check)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpaceAxis {
    Lon,
    Lat,
}

fn parse_axis(s: &str) -> Result<SpaceAxis> {
    match s {
        "lon" | "longitude" | "x" => Ok(SpaceAxis::Lon),
        "lat" | "latitude" | "y" => Ok(SpaceAxis::Lat),
        _ => bail!("unknown space axis: {s}"),
    }
}

fn parse_space_axis<'a>(args: &'a [&'a str]) -> Result<(Option<SpaceAxis>, &'a [&'a str])> {
    if let Some(&first) = args.first()
        && let Ok(axis) = parse_axis(&first.to_ascii_lowercase())
    {
        return Ok((Some(axis), &args[1..]));
    }
    // Also accept `... lon`/`... lat` as a trailing helpful qualifier.
    if let Some(&last) = args.last()
        && let Ok(axis) = parse_axis(&last.to_ascii_lowercase())
    {
        return Ok((Some(axis), &args[..args.len() - 1]));
    }
    Ok((None, args))
}

fn parse_method(s: &str) -> Result<Method> {
    match s.to_ascii_lowercase().as_str() {
        "lanczos" | "lan" => Ok(Method::Lanczos),
        "butterworth" | "butter" | "but" => Ok(Method::Butterworth),
        _ => bail!("unknown filter method: {s}"),
    }
}

fn parse_pass(s: &str) -> Result<Pass> {
    match s.to_ascii_lowercase().as_str() {
        "lowpass" | "low" | "lp" => Ok(Pass::Lowpass),
        "highpass" | "high" | "hp" => Ok(Pass::Highpass),
        "bandpass" | "band" | "bp" => Ok(Pass::Bandpass),
        _ => bail!("unknown filter pass: {s}"),
    }
}

fn parse_time_filter(args: &[&str]) -> Result<TimeFilter> {
    ensure!(
        args.len() >= 3,
        "time filter syntax: time METHOD PASS CUTOFF [CUTOFF]"
    );
    let method = parse_method(args[0])?;
    let pass = parse_pass(args[1])?;
    let (first, unit) = parse_duration(args[2])?;
    let second = if pass == Pass::Bandpass {
        ensure!(args.len() == 4, "bandpass needs two time cutoffs");
        let (value, unit2) = parse_duration(args[3])?;
        ensure!(
            unit == unit2,
            "time bandpass cutoffs must use the same unit"
        );
        Some(value)
    } else {
        ensure!(args.len() == 3, "lowpass/highpass takes one time cutoff");
        None
    };
    let (cutoff, second) = order_cutoffs(first, second);
    Ok(TimeFilter {
        method,
        pass,
        cutoff,
        second,
        unit,
    })
}

fn parse_space_filter(args: &[&str]) -> Result<SpaceFilter> {
    ensure!(
        args.len() >= 3,
        "space filter syntax: space METHOD PASS CUTOFF [CUTOFF]"
    );
    let method = parse_method(args[0])?;
    let pass = parse_pass(args[1])?;
    let (first, unit) = parse_distance(args[2])?;
    let second = if pass == Pass::Bandpass {
        ensure!(args.len() == 4, "bandpass needs two space cutoffs");
        let (value, unit2) = parse_distance(args[3])?;
        ensure!(
            unit == unit2,
            "space bandpass cutoffs must use the same unit"
        );
        Some(value)
    } else {
        ensure!(args.len() == 3, "lowpass/highpass takes one space cutoff");
        None
    };
    let (cutoff, second) = order_cutoffs(first, second);
    Ok(SpaceFilter {
        method,
        pass,
        cutoff,
        second,
        unit,
    })
}

fn order_cutoffs(first: f64, second: Option<f64>) -> (f64, Option<f64>) {
    match second {
        Some(second) if second < first => (second, Some(first)),
        _ => (first, second),
    }
}

fn parse_number_unit(text: &str, units: &[(&'static str, f64)]) -> Result<(f64, &'static str)> {
    let text = text.trim().to_ascii_lowercase();
    let (number, unit) = units
        .iter()
        .find_map(|&(suffix, scale)| text.strip_suffix(suffix).map(|n| (n, (suffix, scale))))
        .ok_or_else(|| anyhow::anyhow!("cutoff needs a unit: {text}"))?;
    let value: f64 = number
        .trim()
        .parse()
        .with_context(|| format!("invalid cutoff: {text}"))?;
    ensure!(
        value.is_finite() && value > 0.0,
        "cutoff must be positive: {text}"
    );
    Ok((value * unit.1, unit.0))
}

fn parse_duration(text: &str) -> Result<(f64, TimeUnit)> {
    let (seconds, suffix) = parse_number_unit(
        text,
        &[
            ("hours", 3600.),
            ("hour", 3600.),
            ("hrs", 3600.),
            ("hr", 3600.),
            ("h", 3600.),
            ("days", 86400.),
            ("day", 86400.),
            ("d", 86400.),
        ],
    )?;
    let unit = if suffix.starts_with('d') {
        TimeUnit::Day
    } else {
        TimeUnit::Hour
    };
    Ok((seconds, unit))
}

fn parse_distance(text: &str) -> Result<(f64, DistanceUnit)> {
    let (value, suffix) = parse_number_unit(
        text,
        &[
            ("kilometers", 1.),
            ("kilometer", 1.),
            ("kms", 1.),
            ("km", 1.),
            ("degrees", 1.),
            ("degree", 1.),
            ("deg", 1.),
        ],
    )?;
    let unit = if suffix.starts_with('k') {
        DistanceUnit::Kilometer
    } else {
        DistanceUnit::Degree
    };
    Ok((value, unit))
}

fn method_short(method: Method) -> &'static str {
    match method {
        Method::Lanczos => "Lan",
        Method::Butterworth => "But",
    }
}

fn pass_short(pass: Pass) -> &'static str {
    match pass {
        Pass::Lowpass => "LP",
        Pass::Highpass => "HP",
        Pass::Bandpass => "BP",
    }
}

fn trim_number(value: f64) -> String {
    if (value - value.round()).abs() < 1.0e-10 {
        format!("{}", value.round() as i64)
    } else {
        format!("{value:.4}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

fn time_value_label(seconds: f64, unit: TimeUnit) -> String {
    let (value, suffix) = match unit {
        TimeUnit::Hour => (seconds / 3600., "h"),
        TimeUnit::Day => (seconds / 86400., "d"),
    };
    format!("{}{suffix}", trim_number(value))
}

fn distance_value_label(value: f64, unit: DistanceUnit) -> String {
    format!(
        "{}{}",
        trim_number(value),
        if unit == DistanceUnit::Kilometer {
            "km"
        } else {
            "deg"
        }
    )
}

fn time_label(filter: &TimeFilter) -> String {
    let cut = filter
        .second
        .map(|s| {
            format!(
                "{}-{}",
                time_value_label(filter.cutoff, filter.unit),
                time_value_label(s, filter.unit)
            )
        })
        .unwrap_or_else(|| time_value_label(filter.cutoff, filter.unit));
    format!(
        "{} {} {}",
        method_short(filter.method),
        pass_short(filter.pass),
        cut
    )
}

fn space_label(filter: &SpaceFilter) -> String {
    let cut = filter
        .second
        .map(|s| {
            format!(
                "{}-{}",
                distance_value_label(filter.cutoff, filter.unit),
                distance_value_label(s, filter.unit)
            )
        })
        .unwrap_or_else(|| distance_value_label(filter.cutoff, filter.unit));
    format!(
        "{} {} {}",
        method_short(filter.method),
        pass_short(filter.pass),
        cut
    )
}

fn time_coordinates(meta: &Meta) -> Result<Vec<f64>> {
    ensure!(!meta.times.is_empty(), "time filtering needs a time axis");
    let coords: Vec<f64> = meta
        .times
        .iter()
        .map(|t| t.seconds(meta.calendar) as f64)
        .collect();
    ensure!(
        coords.iter().all(|x| x.is_finite()),
        "time coordinates are not finite"
    );
    ensure!(
        coords.windows(2).all(|w| w[1] > w[0]),
        "time coordinates must increase"
    );
    Ok(coords)
}

struct TimeGrid {
    coords: Vec<f64>,
    dt: f64,
}

fn validate_time_grid(meta: &Meta) -> Result<TimeGrid> {
    let coords = time_coordinates(meta)?;
    ensure!(
        coords.len() >= 2,
        "time filtering needs at least two samples"
    );
    let dt = coords
        .windows(2)
        .map(|w| w[1] - w[0])
        .fold(f64::INFINITY, f64::min);
    // Nonuniform native cadence is ambiguous.  Exact multiples are accepted
    // as gaps and kept in separate segments; drifting intervals are rejected.
    for pair in coords.windows(2) {
        let spacing = pair[1] - pair[0];
        let multiple = spacing / dt;
        ensure!(
            multiple.is_finite() && (multiple - multiple.round()).abs() < 1.0e-5,
            "time spacing must be regular; found a non-integral gap"
        );
    }
    Ok(TimeGrid { coords, dt })
}

fn periods_in_samples(filter: &TimeFilter, dt: f64) -> Result<(f64, Option<f64>)> {
    let first = filter.cutoff / dt;
    let second = filter.second.map(|x| x / dt);
    ensure!(first > 2.0, "周期は時間間隔の2倍より長くしてください");
    if let Some(second) = second {
        ensure!(second > first, "time bandpass cutoffs must be ordered");
    }
    Ok((first, second))
}

fn axis_spacing(coords: &[f64], cyclic: bool) -> Result<f64> {
    ensure!(
        coords.len() >= 2,
        "space filtering needs at least two coordinates"
    );
    ensure!(
        coords.iter().all(|x| x.is_finite()),
        "space coordinates are not finite"
    );
    let direction = (coords[1] - coords[0]).signum();
    ensure!(direction != 0.0, "space coordinates must be monotonic");
    ensure!(
        coords
            .windows(2)
            .all(|w| (w[1] - w[0]).signum() == direction),
        "space coordinates must be monotonic"
    );
    let mut spacings: Vec<f64> = coords.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
    if !spacings.iter().all(|x| *x > 0.0) {
        bail!("space coordinates must be strictly monotonic");
    }
    if cyclic {
        let wrap = 360.0 - (coords[coords.len() - 1] - coords[0]).abs();
        ensure!(
            wrap > 0.0,
            "cyclic longitude span must be below 360 degrees"
        );
        spacings.push(wrap);
    }
    let spacing = spacings[0];
    ensure!(
        spacings.iter().all(|x| (*x / spacing - 1.0).abs() < 1.0e-3),
        "space coordinates must have regular spacing"
    );
    Ok(spacing)
}

fn cutoff_degrees(
    filter: &SpaceFilter,
    axis: SpaceAxis,
    latitude: f64,
) -> Result<(Option<f64>, Option<f64>)> {
    let to_degrees = |value: f64| -> Result<Option<f64>> {
        match filter.unit {
            DistanceUnit::Degree => Ok(Some(value)),
            DistanceUnit::Kilometer => {
                let scale = if axis == SpaceAxis::Lon {
                    KM_PER_DEGREE * latitude.to_radians().cos().abs()
                } else {
                    KM_PER_DEGREE
                };
                if scale.is_finite() && scale > 1.0e-6 {
                    Ok(Some(value / scale))
                } else {
                    // Longitude has no physical extent at a pole.  `None` asks
                    // the caller to use that row's zero-wavenumber mean.
                    Ok(None)
                }
            }
        }
    };
    let first = to_degrees(filter.cutoff)?;
    let second = filter.second.map(to_degrees).transpose()?.flatten();
    ensure!(
        first.is_none_or(|x| x.is_finite()) && second.is_none_or(|x| x.is_finite()),
        "space cutoff is not finite"
    );
    Ok((first, second))
}

fn validate_space_cutoff(
    first: f64,
    second: Option<f64>,
    spacing: f64,
) -> Result<(f64, Option<f64>)> {
    let a = first / spacing;
    let b = second.map(|x| x / spacing);
    ensure!(a > 2.0, "波長は格子間隔の2倍より長くしてください");
    if let Some(b) = b {
        ensure!(b > a, "space bandpass cutoffs must be ordered");
    }
    Ok((a, b))
}

fn finite_segments(values: &[f64]) -> Vec<(usize, usize)> {
    let mut segments = Vec::new();
    let mut start = None;
    for (i, x) in values.iter().enumerate() {
        if x.is_finite() {
            start.get_or_insert(i);
        } else if let Some(first) = start.take() {
            segments.push((first, i - 1));
        }
    }
    if let Some(first) = start {
        segments.push((first, values.len() - 1));
    }
    segments
}

fn pole_line(values: &mut [f64], pass: Pass, cyclic: bool) {
    let split = if cyclic {
        values.iter().position(|v| !v.is_finite()).unwrap_or(0)
    } else {
        0
    };
    values.rotate_left(split);
    for (start, end) in finite_segments(values) {
        let mean = values[start..=end].iter().sum::<f64>() / (end - start + 1) as f64;
        for value in &mut values[start..=end] {
            *value = match pass {
                Pass::Lowpass => mean,
                Pass::Highpass => *value - mean,
                Pass::Bandpass => 0.0,
            };
        }
    }
    values.rotate_right(split);
}

fn filter_line(
    values: &mut [f64],
    filter: &SpaceFilter,
    spacing: f64,
    periodic: bool,
) -> Result<()> {
    let (first, second) = validate_space_cutoff(filter.cutoff, filter.second, spacing)?;
    filter_runs(values, filter.method, filter.pass, first, second, periodic)
}

fn filter_runs(
    values: &mut [f64],
    method: Method,
    pass: Pass,
    first: f64,
    second: Option<f64>,
    periodic: bool,
) -> Result<()> {
    let filter_segment = |line: &mut [f64], cyclic| -> Result<()> {
        let result = match method {
            Method::Lanczos => lanczos::line(line, pass, first, second, cyclic)?,
            Method::Butterworth => butterworth::line(line, pass, first, second, cyclic)?,
        };
        line.copy_from_slice(&result);
        Ok(())
    };
    // 欠測を含む全球経度では欠測位置を切れ目にして、日付変更線はつなぐ。
    let Some(gap) = values.iter().position(|x| !x.is_finite()) else {
        return filter_segment(values, periodic);
    };
    if periodic {
        values.rotate_left(gap);
    }
    for (start, end) in finite_segments(values) {
        filter_segment(&mut values[start..=end], false)?;
    }
    if periodic {
        values.rotate_right(gap);
    }
    Ok(())
}

fn transform_lon(
    values: &mut [f64],
    filter: &SpaceFilter,
    meta: &Meta,
    check: &mut Check<'_>,
    pass: Option<Pass>,
) -> Result<()> {
    let spacing = axis_spacing(&meta.lon, meta.cyclic)?;
    let nx = meta.nx();
    let block = 128;
    for (k, chunk) in values.chunks_mut(nx * block).enumerate() {
        check(k * block, meta.ny())?;
        chunk
            .par_chunks_mut(nx)
            .enumerate()
            .try_for_each(|(i, line)| {
                let latitude = meta.lat[k * block + i];
                let (cutoff, second) = cutoff_degrees(filter, SpaceAxis::Lon, latitude)?;
                let pass = pass.unwrap_or(filter.pass);
                if let Some(cutoff) = cutoff {
                    let local = SpaceFilter {
                        pass,
                        cutoff,
                        second,
                        unit: DistanceUnit::Degree,
                        ..filter.clone()
                    };
                    filter_line(line, &local, spacing, meta.cyclic)
                } else {
                    pole_line(line, pass, meta.cyclic);
                    Ok(())
                }
            })?;
    }
    Ok(())
}

fn transform_lat(
    values: &mut [f64],
    filter: &SpaceFilter,
    meta: &Meta,
    check: &mut Check<'_>,
    pass: Option<Pass>,
) -> Result<()> {
    let spacing = axis_spacing(&meta.lat, false)?;
    let (nx, ny) = (meta.nx(), meta.ny());
    let (cutoff, second) = cutoff_degrees(filter, SpaceAxis::Lat, 0.)?;
    let local = SpaceFilter {
        pass: pass.unwrap_or(filter.pass),
        cutoff: cutoff.context("latitude km scale is undefined")?,
        second,
        unit: DistanceUnit::Degree,
        ..filter.clone()
    };
    // 連続した列をまとめて転置すると、並列計算のために面全体を複製せずに済む。
    let block = nx.min(128);
    let mut cols = vec![0.; block * ny];
    for x in (0..nx).step_by(block) {
        check(x, nx)?;
        let width = (nx - x).min(block);
        let used = &mut cols[..width * ny];
        used.par_chunks_mut(ny)
            .enumerate()
            .try_for_each(|(j, line)| {
                for (v, row) in line.iter_mut().zip(values.chunks_exact(nx)) {
                    *v = row[x + j];
                }
                filter_line(line, &local, spacing, false)
            })?;
        for (y, row) in values.chunks_exact_mut(nx).enumerate() {
            for (dst, column) in row[x..x + width].iter_mut().zip(used.chunks_exact(ny)) {
                *dst = column[y];
            }
        }
    }
    Ok(())
}

fn lowpass_2d(
    values: &mut [f64],
    lon: &SpaceFilter,
    lat: &SpaceFilter,
    meta: &Meta,
    check: &mut Check<'_>,
) -> Result<()> {
    transform_lon(values, lon, meta, check, Some(Pass::Lowpass))?;
    transform_lat(values, lat, meta, check, Some(Pass::Lowpass))
}

fn lowpass_component(filter: &SpaceFilter, long: bool) -> Result<SpaceFilter> {
    if long {
        Ok(SpaceFilter {
            pass: Pass::Lowpass,
            cutoff: filter.second.context("bandpass needs two cutoffs")?,
            second: None,
            ..filter.clone()
        })
    } else {
        Ok(SpaceFilter {
            pass: Pass::Lowpass,
            second: None,
            ..filter.clone()
        })
    }
}

fn apply_space_filters(
    filters: &SpaceFilters,
    plane: &Plane,
    meta: &Meta,
    check: &mut Check<'_>,
) -> Result<Plane> {
    let n = meta.nx() * meta.ny();
    ensure!(plane.len() == n, "plane size does not match metadata");
    if filters.lon.is_none() && filters.lat.is_none() {
        return Ok(plane.clone());
    }
    let mut values: Vec<f64> = plane.iter().map(|&x| f64::from(x)).collect();
    match (&filters.lon, &filters.lat) {
        (Some(lon), Some(lat)) if lon.pass == lat.pass && lon.pass == Pass::Lowpass => {
            lowpass_2d(&mut values, lon, lat, meta, check)?;
        }
        (Some(lon), Some(lat)) if lon.pass == lat.pass && lon.pass == Pass::Highpass => {
            // 2-D high-pass is I minus the separable low-pass component.  Two
            // independent 1-D high-passes would incorrectly retain diagonal
            // low-frequency structure.
            lowpass_2d(&mut values, lon, lat, meta, check)?;
            for (low, &raw) in values.iter_mut().zip(plane.iter()) {
                *low = f64::from(raw) - *low;
            }
        }
        (Some(lon), Some(lat)) if lon.pass == lat.pass && lon.pass == Pass::Bandpass => {
            let short_lon = lowpass_component(lon, false)?;
            let short_lat = lowpass_component(lat, false)?;
            let long_lon = lowpass_component(lon, true)?;
            let long_lat = lowpass_component(lat, true)?;
            let mut long = values.clone();
            lowpass_2d(&mut values, &short_lon, &short_lat, meta, check)?;
            lowpass_2d(&mut long, &long_lon, &long_lat, meta, check)?;
            for (short, low) in values.iter_mut().zip(long) {
                *short -= low;
            }
        }
        _ => {
            // A single active axis, or deliberately mixed axis specifications,
            // retains the natural one-dimensional operation.
            if let Some(lon) = &filters.lon {
                transform_lon(&mut values, lon, meta, check, None)?;
            }
            if let Some(lat) = &filters.lat {
                transform_lat(&mut values, lat, meta, check, None)?;
            }
        }
    }
    Ok(values
        .into_iter()
        .map(|x| x as f32)
        .collect::<Vec<_>>()
        .into())
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Lanczos => "lanczos",
            Self::Butterworth => "butterworth",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::{Calendar, Stamp};
    use std::sync::Arc;

    fn meta(nt: usize) -> Meta {
        Meta {
            lon: vec![0., 1., 2., 3.],
            lat: vec![0., 1., 2.],
            times: (0..nt)
                .map(|i| {
                    Stamp::default()
                        .add_seconds(i as i64 * 86_400, Calendar::Gregorian)
                        .unwrap()
                })
                .collect::<Vec<_>>()
                .into(),
            calendar: Calendar::Gregorian,
            cyclic: false,
            ..Default::default()
        }
    }

    #[test]
    fn documented_aliases_choose_the_same_axes_with_values_and_off() -> Result<()> {
        let mut filters = Filters::default();
        filters.apply_command(&["t", "lan", "lp", "24h"])?;
        for name in ["space", "x", "horizontal"] {
            filters.apply_command(&[name, "butter", "hp", "30deg"])?;
            assert!(filters.space.lon.is_some());
            assert_eq!(filters.space.lon, filters.space.lat);
            filters.apply_command(&["off", "y"])?;
            assert!(filters.space.lat.is_none() && filters.space.lon.is_some());
            filters.apply_command(&[name, "off"])?;
            assert!(filters.space.lon.is_none() && filters.time.is_some());
        }
        filters.apply_command(&["space", "x", "lan", "lp", "30deg"])?;
        assert!(filters.space.lon.is_some() && filters.space.lat.is_none());
        Ok(())
    }

    #[test]
    fn parses_and_turns_off_independent_axes() {
        let mut f = Filters::default();
        f.apply_command(&["time", "lanczos", "lowpass", "10d"])
            .unwrap();
        f.apply_command(&["space", "butterworth", "bandpass", "300km", "1000km"])
            .unwrap();
        assert!(f.active());
        assert!(f.label().contains("T:Lan LP 10d"));
        assert!(f.label().contains("XY:But BP 300km-1000km"));
        f.apply_command(&["off", "lon"]).unwrap();
        assert!(f.space.lon.is_none() && f.space.lat.is_some());
        f.apply_command(&["filter"]).unwrap_err();
        f.apply_command(&["off"]).unwrap();
        assert!(!f.active());
    }

    #[test]
    fn lanczos_does_not_cross_nan() {
        let mut f = Filters::default();
        f.apply_command(&["time", "lanczos", "lowpass", "3d"])
            .unwrap();
        let m = meta(9);
        let planes: Vec<Plane> = (0..9)
            .map(|t| {
                let mut p = vec![t as f32; 12];
                if t == 4 {
                    p[0] = f32::NAN;
                }
                Arc::new(p)
            })
            .collect();
        let mut check = |_, _| Ok(());
        let out = f
            .apply_time(|t| Ok(planes[t].clone()), &m, 4, &mut check)
            .unwrap();
        assert!(out[0].is_nan());
        assert!(out[1].is_finite());
    }

    #[test]
    fn butterworth_is_zero_phase_for_a_sine() {
        let mut f = Filters::default();
        f.apply_command(&["time", "butterworth", "lowpass", "8d"])
            .unwrap();
        let m = meta(128);
        let planes: Vec<Plane> = (0..128)
            .map(|t| Arc::new(vec![(0.2 * t as f64).sin() as f32; 12]))
            .collect();
        let mut check = |_, _| Ok(());
        let a = f
            .apply_time(|t| Ok(planes[t].clone()), &m, 40, &mut check)
            .unwrap();
        let mut check = |_, _| Ok(());
        let b = f
            .apply_time(|t| Ok(planes[t].clone()), &m, 80, &mut check)
            .unwrap();
        // Compare the phase-correct output with the original sinusoid's local
        // zero crossing: no one-sample causal delay is allowed.
        // scipy.signal.filtfilt(butter(4, 2/8), ...) gives 0.98934652 and
        // -0.28789989 at these two interior samples (round-off/edge padding
        // differences are below 1e-3 here).
        assert!((a[0] - 0.989_346_5).abs() < 1.0e-3);
        assert!((b[0] + 0.28789989).abs() < 1.0e-3);
    }

    #[test]
    fn butterworth_pass_types_have_the_expected_dc_response() {
        let input = vec![1.0; 128];
        let low = butterworth::line(&input, Pass::Lowpass, 8., None, false).unwrap();
        let high = butterworth::line(&input, Pass::Highpass, 8., None, false).unwrap();
        let band = butterworth::line(&input, Pass::Bandpass, 4., Some(16.), false).unwrap();
        assert!(low.iter().all(|&x| (x - 1.).abs() < 1.0e-6));
        assert!(high.iter().all(|&x| x.abs() < 1.0e-6));
        assert!(band.iter().all(|&x| x.abs() < 1.0e-6));
    }

    #[test]
    fn cyclic_longitude_is_used_only_when_declared() {
        let mut f = Filters::default();
        f.apply_command(&["space", "lon", "lanczos", "lowpass", "180deg"])
            .unwrap();
        let mut m = meta(1);
        m.lon = (0..8).map(|i| i as f64 * 45.).collect();
        m.lat = vec![0.];
        m.cyclic = true;
        let plane: Plane = Arc::new((0..8).map(|i| if i == 0 { 1. } else { 0. }).collect());
        let mut check = |_, _| Ok(());
        let out = f.apply_space(&plane, &m, 0, &mut check).unwrap();
        assert!(out[7].abs() > 0.01);
    }

    #[test]
    fn space_rejects_nonuniform_grids_and_uses_pole_mean_for_km() {
        let mut f = Filters::default();
        f.apply_command(&["space", "lon", "lanczos", "lowpass", "300km"])
            .unwrap();
        let mut m = meta(1);
        m.lon = vec![0., 1., 2., 4.];
        m.lat = vec![0., 1.];
        let plane: Plane = Arc::new(vec![0.; 8]);
        let mut check = |_, _| Ok(());
        assert!(f.apply_space(&plane, &m, 0, &mut check).is_err());

        m.lon = vec![0., 1., 2., 3.];
        m.lat = vec![90.];
        let plane: Plane = Arc::new(vec![1., 2., 3., 4.]);
        let mut check = |_, _| Ok(());
        let output = f.apply_space(&plane, &m, 0, &mut check).unwrap();
        assert!(output.iter().all(|&x| (x - 2.5).abs() < 1.0e-6));
    }

    #[test]
    fn near_pole_lanczos_uses_the_zonal_mean_and_preserves_gaps() -> Result<()> {
        let mut m = meta(1);
        m.lon = (0..360).map(f64::from).collect();
        m.lat = vec![89.999, 90.];
        m.cyclic = true;
        let mut input = vec![2.; 720];
        input[0] = 362.;
        input[360] = 361.;
        input[361] = f32::NAN;
        let plane = Arc::new(input);
        for pass in ["lowpass", "highpass", "bandpass"] {
            let mut filters = Filters::default();
            let mut command = vec!["lon", "lanczos", pass, "500km"];
            if pass == "bandpass" {
                command.push("1000km");
            }
            filters.apply_command(&command)?;
            let output = filters.apply_space(&plane, &m, 0, &mut |_, _| Ok(()))?;
            for (&x, &y) in plane.iter().zip(output.iter()) {
                if !x.is_finite() {
                    assert!(y.is_nan());
                    continue;
                }
                let expected = match pass {
                    "lowpass" => 3.,
                    "highpass" => x - 3.,
                    _ => 0.,
                };
                assert!((expected - y).abs() < 1e-6, "{pass}: {x} -> {y}");
            }
        }
        Ok(())
    }

    #[test]
    fn folded_lanczos_matches_direct_convolution() -> Result<()> {
        let input = [1., -1., 4., 9., 3., 8.];
        for (pass, second) in [
            (Pass::Lowpass, None),
            (Pass::Highpass, None),
            (Pass::Bandpass, Some(21.7)),
        ] {
            let weights = lanczos::kernel(pass, 5.2, second)?;
            for cyclic in [false, true] {
                let output = lanczos::line(&input, pass, 5.2, second, cyclic)?;
                for (i, &y) in output.iter().enumerate() {
                    let sum: f64 = weights
                        .iter()
                        .enumerate()
                        .map(|(j, &w)| {
                            let p = (i + j) as isize - (weights.len() / 2) as isize;
                            let k = if cyclic {
                                p.rem_euclid(input.len() as isize) as usize
                            } else {
                                lanczos::reflect_index(p, 0, input.len() - 1)
                            };
                            input[k] * w
                        })
                        .sum();
                    assert!((y - sum).abs() < 1e-12);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn constant_fields_keep_dc_and_missing_cells_stay_missing() {
        let mut f = Filters::default();
        f.apply_command(&["space", "lon", "lanczos", "lowpass", "180deg"])
            .unwrap();
        let mut m = meta(1);
        m.lon = vec![0., 45., 90., 135., 180., 225., 270., 315.];
        m.lat = vec![0.];
        m.cyclic = true;
        let mut raw = vec![2.5_f32; 8];
        raw[3] = f32::NAN;
        let mut check = |_, _| Ok(());
        let output = f.apply_space(&Arc::new(raw), &m, 0, &mut check).unwrap();
        assert!(output[3].is_nan());
        for (i, &x) in output.iter().enumerate() {
            if i != 3 {
                assert!((x - 2.5).abs() < 1.0e-5);
            }
        }
    }

    #[test]
    fn two_axis_high_and_band_pass_keep_a_wave_on_one_axis() {
        let mut m = meta(1);
        m.lon = (0..32).map(|i| i as f64 * 11.25).collect();
        m.lat = (0..32).map(|i| i as f64).collect();
        m.cyclic = true;
        let raw: Vec<f32> = (0..32)
            .flat_map(|_| (0..32).map(|x| (std::f64::consts::TAU * x as f64 / 10.).sin() as f32))
            .collect();
        let plane: Plane = Arc::new(raw);
        for command in [
            ["space", "lanczos", "highpass", "180deg", ""],
            ["space", "lanczos", "bandpass", "60deg", "180deg"],
        ] {
            let args: Vec<_> = command.iter().copied().filter(|x| !x.is_empty()).collect();
            let mut f = Filters::default();
            f.apply_command(&args).unwrap();
            let mut check = |_, _| Ok(());
            let out = f.apply_space(&plane, &m, 0, &mut check).unwrap();
            let rms = out
                .iter()
                .map(|&x| f64::from(x).powi(2))
                .sum::<f64>()
                .sqrt();
            assert!(rms > 0.5, "two-axis {:?} removed the one-axis wave", args);
        }
    }
    #[test]
    fn butterworth_matches_frequency_response_at_seam_and_reflected_edges() -> Result<()> {
        use std::f64::consts::PI;
        for (n, periodic) in [(144, true), (73, false)] {
            for period in [2.4_f64, 8., 32., 9000.] {
                let omega = 2. * PI * 9. / 144.;
                let phase = if periodic { 0.37 } else { 0. };
                let signal = (0..n)
                    .map(|i| (i as f64 * omega + phase).cos())
                    .collect::<Vec<_>>();
                let gain = 1. / (1. + ((omega / 2.).tan() / (PI / period).tan()).powi(8));
                for (pass, response) in [(Pass::Lowpass, gain), (Pass::Highpass, 1. - gain)] {
                    let y = butterworth::line(&signal, pass, period, None, periodic)?;
                    for (&orig, &sample) in signal.iter().zip(&y) {
                        assert!(
                            (sample - orig * response).abs() < 1e-8,
                            "P={period} {sample} != {}",
                            orig * response
                        );
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn time_weights_agree_with_full_sections_at_edges_gaps_and_missing_points() -> Result<()> {
        // 時間軸にも格子ごとにも異なる切れ目を作る。
        let mut m = meta(366);
        std::sync::Arc::make_mut(&mut m.times).remove(70);
        let records = (0..m.nt())
            .map(|t| {
                let mut p = (0..12)
                    .map(|k| ((t + k) as f32 * 0.3).sin() + if t < 70 { 11. } else { -3. })
                    .collect::<Vec<_>>();
                p[0] = f32::NAN;
                if t == 67 || t == 105 {
                    p[1] = f32::NAN;
                }
                if t % 3 == 0 {
                    p[2] = f32::NAN;
                }
                std::sync::Arc::new(p)
            })
            .collect::<Vec<_>>();
        for method in ["butterworth", "lanczos"] {
            for pass in ["lowpass", "highpass", "bandpass"] {
                let mut args = vec!["time", method, pass, "4d"];
                if pass == "bandpass" {
                    args.push("7d");
                }
                let mut f = Filters::default();
                f.apply_command(&args)?;
                let mut all = records
                    .iter()
                    .flat_map(|v| v.iter().copied())
                    .collect::<Vec<_>>();
                time::section(
                    f.time.as_ref().unwrap(),
                    &m,
                    false,
                    &mut all,
                    &mut |_, _| Ok(()),
                )?;
                for target in [0, 1, 66, 67, 68, 69, 70, 110, 217, 364] {
                    let out = f.apply_time(
                        |t| {
                            assert_eq!(t < 70, target < 70, "gap crossed");
                            Ok(records[t].clone())
                        },
                        &m,
                        target,
                        &mut |_, _| Ok(()),
                    )?;
                    for (&x, &y) in out.iter().zip(&all[target * 12..]) {
                        assert!(
                            (x - y).abs() < 2e-6 || (x.is_nan() && y.is_nan()),
                            "{method} {pass} #{target}: {x} {y}"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn cached_time_sum_matches_ordered_sum_for_finite_and_missing_planes() -> Result<()> {
        let mut m = meta(50);
        m.lon = (0..1440).map(|i| i as f64 * 0.25).collect();
        let n = m.nx() * m.ny();
        m.times = (0..50)
            .map(|i| {
                Stamp::default()
                    .add_seconds(i as i64 * 3600, Calendar::Gregorian)
                    .unwrap()
            })
            .collect::<Vec<_>>()
            .into();
        let mut filters = Filters::default();
        filters.apply_command(&["time", "lanczos", "lowpass", "1d"])?;
        let filter = filters.time.as_ref().unwrap();
        for missing in [
            None,
            Some(f32::NAN),
            Some(f32::INFINITY),
            Some(f32::NEG_INFINITY),
        ] {
            let records = (0..50)
                .map(|t| {
                    let mut plane = (0..n)
                        .map(|i| (t as f32 * 0.13 + i as f32 * 0.21).sin())
                        .collect::<Vec<_>>();
                    if t == 20
                        && let Some(value) = missing
                    {
                        plane[n - 1] = value;
                    }
                    Arc::new(plane)
                })
                .collect::<Vec<_>>();
            for target in [0, 1, 20, 25, 49] {
                let expected = time::Window::new(filter, &m, target, false)?.apply(
                    |t| Ok(records[t].clone()),
                    &mut |_, _| Ok(()),
                    false,
                )?;
                let mut reads = Vec::new();
                let window = time::Window::new(filter, &m, target, true)?;
                assert!(window.fits(50 * n * size_of::<f32>()));
                let actual = window.apply(
                    |t| {
                        reads.push(t);
                        Ok(records[t].clone())
                    },
                    &mut |_, _| Ok(()),
                    true,
                )?;
                assert_eq!(reads, (0..50).collect::<Vec<_>>());
                // 矢印を描く点だけに絞っても、欠測の両側・端点の扱いは同じ。
                let points = [(n - 1) as u32, 1, 0, 1];
                let selected = window.apply_at(
                    |t| Ok(records[t].clone()),
                    &mut |_, _| Ok(()),
                    true,
                    Some(&points),
                )?;
                assert_eq!(selected.len(), points.len());
                for (&value, index) in selected.iter().zip(points) {
                    assert_eq!(value.to_bits(), actual[index as usize].to_bits());
                }
                assert!(
                    actual
                        .iter()
                        .zip(expected.iter())
                        .all(|(x, y)| { x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan()) })
                );
            }
        }
        Ok(())
    }

    #[test]
    fn long_archive_reads_each_needed_plane_once() -> Result<()> {
        let m = meta(2000);
        for method in ["butterworth", "lanczos"] {
            let mut f = Filters::default();
            f.apply_command(&["time", method, "lowpass", "4d"])?;
            let mut requested = Vec::new();
            let data = Arc::new(vec![12.; 12]);
            let filtered = f.apply_time(
                |t| {
                    requested.push(t);
                    Ok(data.clone())
                },
                &m,
                1000,
                &mut |_, _| Ok(()),
            )?;
            assert!(requested.len() < 160 && requested.windows(2).all(|x| x[0] + 1 == x[1]));
            assert_eq!(data, filtered);
        }
        Ok(())
    }

    #[test]
    fn cyclic_missing_line_connects_the_two_ends() -> Result<()> {
        let data = [1., 1., f64::NAN, 4., 4., 3., 2., 0.];
        for method in [Method::Butterworth, Method::Lanczos] {
            let mut direct = data;
            let mut moved = data;
            moved.rotate_left(2);
            filter_runs(&mut direct, method, Pass::Lowpass, 4., None, true)?;
            filter_runs(&mut moved, method, Pass::Lowpass, 4., None, false)?;
            moved.rotate_right(2);
            assert!(direct[2].is_nan());
            assert_eq!(direct.map(f64::to_bits), moved.map(f64::to_bits));
        }
        Ok(())
    }
}
