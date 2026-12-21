//! netCDF の索引作成時は座標と属性だけを取得し、物理量は t, z ごとに読む。
mod cf;
mod point;
mod raw;
#[cfg(test)]
mod tests;

use crate::model::{Meta, Plane, Reader, Source};
use crate::time::{Calendar, decode_cf_with_precision};
use anyhow::{Context, Result, bail, ensure};
use cf::{Axis, Packing, bounds, reference};
pub use point::PointBlock;
use raw::{File, Handle, Var};
use regex::Regex;
use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

struct Field {
    file: File,
    var: Arc<Var>,
    pack: Packing,
    x: usize,
    y: usize,
    t: Option<usize>,
    z: Option<usize>,
    start: Vec<usize>,
    count: Vec<usize>,
}

impl Reader for Field {
    fn point_block(
        &mut self,
        times: std::ops::Range<usize>,
        z: usize,
        x: usize,
        y: usize,
    ) -> Result<Option<PointBlock>> {
        PointBlock::new(self, times, z, x, y)
    }

    fn read(&mut self, t: usize, z: usize) -> Result<Plane> {
        for (axis, pos) in [(self.t, t), (self.z, z)] {
            if let Some(axis) = axis {
                self.start[axis] = pos;
            } else {
                ensure!(pos == 0, "{} に対応する軸がありません", self.var.path());
            }
        }
        let values = read_values(&self.file, &self.var, &self.pack, &self.start, &self.count)?;
        Ok(if self.x < self.y {
            transpose(&values, self.count[self.x], self.count[self.y])
        } else {
            values
        }
        .into())
    }
}

fn read_values(
    file: &File,
    var: &Var,
    pack: &Packing,
    start: &[usize],
    count: &[usize],
) -> Result<Vec<f32>> {
    if var.single_precision() {
        let mut data = file.with(|h| h.read_float(var, start, count))?;
        pack.decode_float(&mut data);
        Ok(data)
    } else {
        let data = file.with(|h| h.read(var, start, count))?;
        Ok(data.into_iter().map(|v| pack.decode(v) as f32).collect())
    }
}

/// 同じファイルの q, u, v は最初の読出し時にまとめて一度だけ検査する。
/// 各変数に全座標のコピーを残さず、物理量の面は個別に要求するまで読まない。
type DeferredReaders = Vec<Option<Box<dyn Reader>>>;
struct DeferredFile {
    path: PathBuf,
    id: crate::catalog::headers::Identity,
    readers: std::sync::Mutex<Option<DeferredReaders>>,
}
struct DeferredField {
    file: Arc<DeferredFile>,
    index: usize,
    reader: Option<Box<dyn Reader>>,
}
impl DeferredField {
    fn reader(&mut self) -> Result<&mut Box<dyn Reader>> {
        if self.reader.is_none() {
            let path = &self.file.path;
            let mut readers = self
                .file
                .readers
                .lock()
                .map_err(|_| anyhow::anyhow!("netCDF の索引を開けません"))?;
            if readers.is_none() {
                ensure!(
                    identity(path)? == self.file.id,
                    "{} が更新されました。開き直してください",
                    path.display()
                );
                let fields = open_uncached(path, &File::new(path)?)?;
                *readers = Some(fields.into_iter().map(|s| Some(s.reader)).collect());
            }
            self.reader = readers
                .as_mut()
                .and_then(|r| r.get_mut(self.index))
                .and_then(Option::take);
        }
        self.reader
            .as_mut()
            .context("netCDF の索引とファイルが一致しません")
    }
}

impl Reader for DeferredField {
    fn source_part(&self, _: usize, _: usize) -> Option<&[PathBuf]> {
        Some(std::slice::from_ref(&self.file.path))
    }

    fn read(&mut self, t: usize, z: usize) -> Result<Plane> {
        self.reader()?.read(t, z)
    }

    fn point_block(
        &mut self,
        times: std::ops::Range<usize>,
        z: usize,
        x: usize,
        y: usize,
    ) -> Result<Option<PointBlock>> {
        self.reader()?.point_block(times, z, x, y)
    }
}

fn transpose<T: Copy>(a: &[T], nx: usize, ny: usize) -> Vec<T> {
    (0..ny)
        .flat_map(|y| (0..nx).map(move |x| a[x * ny + y]))
        .collect()
}

fn measures(var: &Var) -> impl Iterator<Item = (&str, &str)> {
    // cell_measures ではコロン前後の空白はいずれも省略できる。
    static PAIR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:^|\s)(area|volume)\s*:\s*(\S+)").unwrap());
    PAIR.captures_iter(var.attr("cell_measures"))
        .map(|c| (c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str()))
}

// cell_methods は時間の標準名だけでなく実際の座標名、次元名を使うこともある。
fn time_methods(raw: &str, coord: &str, dim: Option<&str>) -> String {
    static AXIS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|\s)([^():\s]+)\s*:").unwrap());
    AXIS.replace_all(raw, |parts: &regex::Captures<'_>| {
        let name = &parts[2];
        if name == "time" || name == coord || Some(name) == dim {
            format!("{}time:", &parts[1])
        } else {
            parts[0].to_owned()
        }
    })
    .into_owned()
}

fn auxiliary(vars: &[Var]) -> HashSet<String> {
    let mut aux = HashSet::new();
    for var in vars {
        if [
            "flag_meanings",
            "flag_values",
            "flag_masks",
            "grid_mapping_name",
        ]
        .iter()
        .any(|k| var.strings.contains_key(*k) || var.numbers.contains_key(*k))
            || matches!(
                var.attr("standard_name"),
                "latitude" | "longitude" | "grid_longitude" | "grid_latitude" | "cell_area"
            )
        {
            aux.insert(var.path());
        }
        for (_, name) in measures(var) {
            if let Some(v) = reference(vars, var, name) {
                aux.insert(v.path());
            }
        }
        for attr in [
            "coordinates",
            "bounds",
            "climatology",
            "ancillary_variables",
            "grid_mapping",
        ] {
            for name in var.attr(attr).split_whitespace() {
                if let Some(v) = reference(vars, var, name.trim_end_matches(':')) {
                    aux.insert(v.path());
                }
            }
        }
    }
    aux
}

#[derive(Default)]
struct Axes<'a> {
    lon: Option<&'a Var>,
    lat: Option<&'a Var>,
    t: Option<&'a Var>,
    z: Option<&'a Var>,
}

fn position(data: &Var, coord: &Var) -> Option<usize> {
    let axis = coord.dims.first()?;
    data.dims.iter().position(|d| d.id == axis.id)
}

fn axes<'a>(vars: &'a [Var], data: &Var) -> Result<Axes<'a>> {
    let mut result = Axes::default();
    let coords = data
        .attr("coordinates")
        .split_whitespace()
        .chain(data.dims.iter().map(|d| d.name.as_str()))
        .filter_map(|name| reference(vars, data, name));
    for c in coords {
        if !c.numeric() {
            continue;
        }
        let Some(kind) = c.axis() else { continue };
        let slot = match kind {
            Axis::Lon => &mut result.lon,
            Axis::Lat => &mut result.lat,
            Axis::Time => &mut result.t,
            Axis::Z => &mut result.z,
        };
        if c.dims.len() > 1 {
            bail!(
                "{} は{}次元の座標です。1次元の経度・緯度、時刻、鉛直座標を指定してください",
                c.path(),
                c.dims.len()
            )
        }
        if c.dims.is_empty() && matches!(kind, Axis::Lon | Axis::Lat) {
            continue;
        }
        if !c.dims.is_empty() && position(data, c).is_none() {
            continue;
        }
        if let Some(previous) = slot {
            ensure!(
                std::ptr::eq(*previous, c),
                "座標が複数あります。{} と {}",
                previous.path(),
                c.path()
            );
        }
        *slot = Some(c);
    }
    // lon(x), lat(y) のように次元名と座標名が異なり coordinates が
    // 省略された場合は、同じ次元を使う地理座標が一意のときだけ採用する。
    for (kind, slot) in [(Axis::Lon, &mut result.lon), (Axis::Lat, &mut result.lat)] {
        if slot.is_some() {
            continue;
        }
        let mut candidates = vars.iter().filter(|v| {
            v.numeric()
                && v.dims.len() == 1
                && data.group.starts_with(&v.group)
                && position(data, v).is_some()
                && v.axis() == Some(kind)
        });
        *slot = candidates.next();
        ensure!(
            candidates.next().is_none(),
            "{} の地理座標を coordinates 属性で指定してください",
            data.path()
        );
    }
    Ok(result)
}

fn mapping(vars: &[Var], data: &Var) -> Result<()> {
    let Some(name) = data.attr("grid_mapping").split_whitespace().next() else {
        return Ok(());
    };
    let crs = reference(vars, data, name.trim_end_matches(':'))
        .with_context(|| format!("格子定義 {name} がありません"))?;
    let kind = crs.attr("grid_mapping_name");
    ensure!(
        kind == "latitude_longitude",
        "{} の格子 {kind} は未対応です。緯度・経度がそれぞれ1次元の格子を指定してください",
        data.path()
    );
    Ok(())
}

fn metadata(
    h: &Handle,
    vars: &[Var],
    data: &Var,
    lon: &Var,
    lat: &Var,
    axes: &Axes,
) -> Result<(Meta, bool)> {
    let mut unknown_z = false;
    let mut meta = Meta {
        name: data.path(),
        long_name: data.attr("long_name").into(),
        standard_name: data.attr("standard_name").into(),
        units: data.attr("units").into(),
        cell_methods: match axes.t {
            Some(t) => time_methods(
                data.attr("cell_methods"),
                &t.name,
                t.dims.first().map(|d| d.name.as_str()),
            ),
            None => data.attr("cell_methods").into(),
        },
        lon: lon.values(h)?,
        lat: lat.values(h)?,
        bounds_lon: bounds(h, vars, lon)?,
        bounds_lat: bounds(h, vars, lat)?,
        ..Meta::default()
    };
    for (coord, centers, edges) in [
        (lon, &mut meta.lon, &mut meta.bounds_lon),
        (lat, &mut meta.lat, &mut meta.bounds_lat),
    ] {
        if coord.radians() {
            for x in centers.iter_mut().chain(edges.iter_mut().flatten()) {
                let degrees = x.to_degrees();
                // 単精度の π/2 や 2π が、極や重複する経度をわずかに越えるのを防ぐ。
                let cardinal = (degrees / 90.).round() * 90.;
                *x = if coord.single_precision() && f64::from(cardinal.to_radians() as f32) == *x {
                    cardinal
                } else {
                    degrees
                };
            }
        }
    }
    if let Some(c) = axes.z {
        let (units, scale, down) = c.vertical()?;
        meta.z_unit = units;
        unknown_z = down.is_none();
        meta.z_down = down.unwrap_or_default();
        meta.levels = c.values(h)?.into_iter().map(|v| v * scale).collect();
        meta.bounds_z = bounds(h, vars, c)?
            .into_iter()
            .map(|b| b.map(|v| v * scale))
            .collect();
    }
    if let Some(c) = axes.t {
        let units = c.attr("units");
        meta.calendar = Calendar::parse(c.attr("calendar"))?;
        let values = c.values(h)?;
        meta.times = std::sync::Arc::new(decode_cf_with_precision(
            &values,
            units,
            meta.calendar,
            c.single_precision(),
        )?);
        if !c.attr("bounds").is_empty() {
            let edges = bounds(h, vars, c)?;
            let single = reference(vars, c, c.attr("bounds")).is_some_and(Var::single_precision);
            let times =
                decode_cf_with_precision(edges.as_flattened(), units, meta.calendar, single)?;
            for [start, end] in times.as_chunks::<2>().0 {
                let a = start.seconds(meta.calendar) as f64;
                let b = end.seconds(meta.calendar) as f64;
                ensure!(
                    a != b,
                    "{} に長さが0または不正な時間区間があります",
                    c.path()
                );
                meta.bounds_time.push([a.min(b), a.max(b)]);
                meta.durations.push((b - a).abs());
            }
        }
    }
    if let Some((_, name)) = measures(data).find(|(kind, _)| *kind == "area") {
        let area = reference(vars, data, name)
            .with_context(|| format!("格子の面積 {name} がありません"))?;
        let xy = position(area, lon).zip(position(area, lat));
        ensure!(
            area.dims.len() == 2 && xy.is_some(),
            "{name} の格子が異なります"
        );
        meta.area = area.values(h)?;
        if xy == Some((0, 1)) {
            meta.area = transpose(&meta.area, meta.nx(), meta.ny())
        }
        ensure!(
            meta.area.iter().all(|&v| v > 0.),
            "{name} に正でない面積があります"
        );
    }
    Ok((meta, unknown_z))
}

fn scalar_selectors(h: &Handle, vars: &[Var], data: &Var) -> Result<String> {
    // 同じ有効時刻でも初期日時やメンバーが異なる予報を結合しない。
    let mut choices = Vec::new();
    for name in data.attr("coordinates").split_whitespace() {
        let Some(c) = reference(vars, data, name) else {
            continue;
        };
        let fixed = c.fixed_chars() && c.dims.len() == 1 && position(data, c).is_none();
        if !c.dims.is_empty() && !fixed {
            continue;
        }
        let standard = c.attr("standard_name");
        let value = if standard == "forecast_reference_time" && c.numeric() {
            let cal = Calendar::parse(c.attr("calendar"))?;
            decode_cf_with_precision(&c.values(h)?, c.attr("units"), cal, c.single_precision())?[0]
                .to_string()
        } else if matches!(standard, "realization" | "forecast_reference_time")
            || matches!(
                c.name.as_str(),
                "number" | "member" | "realization" | "expver"
            )
        {
            h.labels(c, 1)?.remove(0)
        } else {
            continue;
        };
        choices.push(format!("{}={value}", c.name));
    }
    choices.sort();
    Ok(choices.join(", "))
}

fn sources(h: &Handle, file: &File, path: &Path, vars: &[Var], data: &Var) -> Result<Vec<Source>> {
    mapping(vars, data)?;
    let axes = axes(vars, data)?;
    let (Some(lon), Some(lat)) = (axes.lon, axes.lat) else {
        return Ok(vec![]);
    };
    let x = position(data, lon).context("経度軸がありません")?;
    let y = position(data, lat).context("緯度軸がありません")?;
    let t = axes.t.and_then(|v| position(data, v));
    let z = axes.z.and_then(|v| position(data, v));
    let active = [Some(x), Some(y), t, z];
    ensure!(
        active.into_iter().flatten().collect::<HashSet<_>>().len()
            == active.into_iter().flatten().count(),
        "独立した緯度・経度・時刻・鉛直の軸が必要です"
    );
    let (meta, unknown_z) = metadata(h, vars, data, lon, lat, &axes)?;
    let mut selections = vec![(vec![0; data.dims.len()], scalar_selectors(h, vars, data)?)];
    for (i, dim) in data.dims.iter().enumerate() {
        if active.contains(&Some(i)) {
            continue;
        }
        ensure!(dim.len > 0, "次元 {} が空です", dim.name);
        let labels = reference(vars, data, &dim.name)
            .filter(|v| {
                (v.dims.len() == 1 || (v.fixed_chars() && v.dims.len() == 2))
                    && v.dims[0].id == dim.id
            })
            .map(|v| h.labels(v, dim.len))
            .transpose()?;
        let mut expanded = vec![];
        for (start, prefix) in selections {
            for j in 0..dim.len {
                let mut start = start.clone();
                start[i] = j;
                let value = labels
                    .as_ref()
                    .map_or_else(|| format!("#{}", j + 1), |v| v[j].clone());
                expanded.push((
                    start,
                    format!(
                        "{}{}{}={}",
                        prefix,
                        if prefix.is_empty() { "" } else { ", " },
                        dim.name,
                        value
                    ),
                ));
            }
        }
        selections = expanded;
    }
    let mut count = vec![1; data.dims.len()];
    count[x] = meta.nx();
    count[y] = meta.ny();
    let var = Arc::new(data.clone());
    selections
        .into_iter()
        .flat_map(|(start, variant)| {
            if !unknown_z {
                return vec![(start, variant, meta.z_down)];
            }
            // ファイルの並びに依存せず、初回の変数選択で方向を指定する。
            let prefix = if variant.is_empty() {
                variant
            } else {
                format!("{variant}, ")
            };
            vec![
                (start.clone(), format!("{prefix}positive=up"), false),
                (start, format!("{prefix}positive=down"), true),
            ]
        })
        .map(|(start, variant, z_down)| {
            Ok(Source {
                meta: Meta {
                    variant,
                    z_down,
                    ..meta.clone()
                },
                paths: vec![path.into()],
                reader: Box::new(Field {
                    file: file.clone(),
                    var: var.clone(),
                    pack: Packing::new(data)?,
                    x,
                    y,
                    t,
                    z,
                    start,
                    count: count.clone(),
                }),
            })
        })
        .collect()
}

fn open_uncached(path: &Path, file: &File) -> Result<Vec<Source>> {
    file.with(|h| {
        let vars = h.variables()?;
        let aux = auxiliary(&vars);
        let mut output = vec![];
        for var in &vars {
            if var.dims.len() < 2 || !var.numeric() || aux.contains(&var.path()) {
                continue;
            }
            output.extend(
                sources(h, file, path, &vars, var)
                    .with_context(|| format!("変数 {}", var.path()))?,
            );
        }
        ensure!(
            !output.is_empty(),
            "緯度・経度がそれぞれ1次元の物理量がありません。変数 {}",
            vars.iter().map(Var::path).collect::<Vec<_>>().join(", ")
        );
        Ok(output)
    })
}

fn deferred(path: &Path, id: crate::catalog::headers::Identity, fields: Vec<Meta>) -> Vec<Source> {
    let file = Arc::new(DeferredFile {
        path: path.to_owned(),
        id,
        readers: std::sync::Mutex::new(None),
    });
    fields
        .into_iter()
        .enumerate()
        .map(|(index, meta)| Source {
            reader: Box::new(DeferredField {
                file: file.clone(),
                index,
                reader: None,
            }),
            meta,
            paths: vec![path.to_owned()],
        })
        .collect()
}

fn identity(path: &Path) -> Result<crate::catalog::headers::Identity> {
    let m = path.metadata()?;
    Ok(crate::catalog::headers::Identity {
        dev: m.dev(),
        ino: m.ino(),
        mtime: m.mtime(),
        mtime_nsec: m.mtime_nsec(),
        ctime: m.ctime(),
        ctime_nsec: m.ctime_nsec(),
        size: m.size(),
    })
}

/// netCDF のヘッダを再利用する。キャッシュが無い初回だけ全ファイルの座標を読む。
pub fn open(path: &Path) -> Result<Vec<Source>> {
    let cache = crate::config::cache_dir();
    open_with_cache(path, cache.as_deref())
}

pub(crate) fn open_with_cache(path: &Path, cache: Option<&Path>) -> Result<Vec<Source>> {
    open_source(path, cache, None)
}

/// 有効なヘッダがあるファイルでは形式判定のためだけに本体を開き直さない。
pub(crate) fn detect(path: &Path, check: &dyn Fn() -> Result<()>) -> Result<Vec<Source>> {
    open_source(path, crate::config::cache_dir().as_deref(), Some(check))
}

/// 並列で読むのは小さな検証済み索引だけ。欠落・変更・巨大なヘッダは通常経路で扱う。
pub(crate) fn cached(path: &Path, dir: &Path) -> Option<Result<Vec<Source>>> {
    if !path.extension()?.to_str()?.eq_ignore_ascii_case("nc") {
        return None;
    }
    let id = identity(path).ok()?;
    let fields = crate::catalog::headers::load_limited(path, id, dir, 128 * 1024)?;
    Some(
        deferred(path, id, fields)
            .into_iter()
            .map(crate::grid::normalize)
            .collect(),
    )
}

fn open_source(
    path: &Path,
    cache: Option<&Path>,
    sniff: Option<&dyn Fn() -> Result<()>>,
) -> Result<Vec<Source>> {
    let identity = identity(path)?;
    if let Some(dir) = cache
        && let Some(fields) = crate::catalog::headers::load(path, identity, dir)
    {
        return Ok(deferred(path, identity, fields));
    }
    if let Some(check) = sniff {
        use std::io::Read;
        let mut bytes = [0_u8; 256];
        let n = std::fs::File::open(path)?.read(&mut bytes)?;
        if !bytes.starts_with(b"CDF")
            && !bytes.starts_with(b"\x89HDF")
            && bytes[..n].windows(4).any(|tag| tag == b"GRIB")
        {
            return crate::grib::open_checked(path, check);
        }
    }
    let file = File::new(path)?;
    let output = open_uncached(path, &file).with_context(|| path.display().to_string())?;
    if let Some(dir) = cache {
        // キャッシュ不能な環境でも、物理量の読み取り自体は成功させる。
        let fields = output.iter().map(|field| field.meta.clone());
        let _ = crate::catalog::headers::save(path, identity, fields, dir);
    }
    Ok(output)
}
