//! GRIB1/2 の索引はヘッダーだけから作る。必要な面を指定した時点で値を展開する。
mod grid;
mod index;
mod raw;
#[cfg(test)]
mod tests;

use crate::{
    model::{Meta, Plane, Reader, Source},
    time::{Calendar, Stamp},
};
use anyhow::{Context, Result, ensure};
use grid::Grid;
use raw::{File, Handle};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::Arc,
};

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Record {
    offset: i64,
    part: usize,
    scan: u8,
}

struct Field {
    file: File,
    nx: usize,
    ny: usize,
    nz: usize,
    rows: Vec<HashMap<usize, Record>>,
}
impl Reader for Field {
    fn read(&mut self, t: usize, z: usize) -> Result<Plane> {
        ensure!(t < self.rows.len() && z < self.nz, "GRIB t={t}, z={z}");
        let n = self.nx * self.ny;
        let Some(r) = self.rows[t].get(&z) else {
            return Ok(vec![f32::NAN; n].into());
        };
        let values = self.file.at(r.offset, |s| {
            for _ in 0..r.part {
                s.next()?.context("GRIB field")?;
            }
            let mut h = s.next()?.context("GRIB message")?;
            ensure!(h.offset()? == r.offset, "GRIB offset={}", r.offset);
            h.values(n)
        })?;
        Ok(grid::unpack(&values, self.nx, self.ny, r.scan).into())
    }
}

pub fn open(path: &Path) -> Result<Vec<Source>> {
    open_checked(path, &|| Ok(()))
}
pub(crate) fn open_checked(path: &Path, check: &dyn Fn() -> Result<()>) -> Result<Vec<Source>> {
    let file = File::new(path)?;
    let index = index::Index::new(path, &file, crate::config::cache_dir())?;
    let series = match index.as_ref().and_then(index::Index::read) {
        Some(s) => s,
        None => {
            let s = scan(&file, check)?;
            if let Some(index) = index {
                index.save(&s);
            }
            s
        }
    };
    Ok(series.into_iter().map(|g| g.finish(&file, path)).collect())
}

fn scan(file: &File, check: &dyn Fn() -> Result<()>) -> Result<Vec<Series>> {
    let mut series: Vec<Series> = vec![];
    let mut grids = HashMap::new();
    file.at(0, |s| {
        let mut previous = None;
        let mut part = 0;
        while let Some(mut h) = s.next()? {
            check()?;
            let offset = h.offset()?;
            // セクション1〜3を共有する複数フィールドは同じ offset を持つ。
            part = if previous == Some(offset) {
                part + 1
            } else {
                0
            };
            previous = Some(offset);
            let kind = h.text(c"gridType")?;
            ensure!(
                kind == "regular_ll" || kind == "regular_gg",
                "GRIB {kind} は未対応です。経度・緯度がそれぞれ1次元の直交格子が必要です"
            );
            let scan = u8::try_from(h.long(c"scanningMode")?)?;
            let hash = h.text(c"md5GridSection")?;
            let grid = match grids.entry(hash) {
                std::collections::hash_map::Entry::Occupied(e) => Arc::clone(e.get()),
                std::collections::hash_map::Entry::Vacant(e) => {
                    Arc::clone(e.insert(Arc::new(Grid::read(&h, scan, &kind)?)))
                }
            };
            let rec = Record { offset, part, scan };
            let (key, z, period) =
                metadata(&mut h).with_context(|| format!("GRIB @ {offset} #{}", part + 1))?;
            let group = if let Some(i) = series.iter().position(|s| s.key == key && s.grid == grid)
            {
                &mut series[i]
            } else {
                series.push(Series {
                    key,
                    grid,
                    levels: vec![],
                    rows: BTreeMap::new(),
                });
                series.last_mut().unwrap()
            };
            group.add(z, period, rec)?;
        }
        ensure!(!series.is_empty(), "GRIB メッセージがありません");
        Ok(())
    })?;
    Ok(series)
}

#[derive(PartialEq, Serialize, Deserialize)]
struct Key {
    meta: Meta,
    parameter: String,
}
#[derive(Serialize, Deserialize)]
struct Series {
    key: Key,
    grid: Arc<Grid>,
    levels: Vec<Level>,
    rows: BTreeMap<Stamp, Row>,
}
#[derive(PartialEq, Clone, Copy, Serialize, Deserialize)]
struct Level {
    coord: f64,
    bounds: Option<[f64; 2]>,
}

#[derive(PartialEq, Clone, Copy, Serialize, Deserialize)]
struct Period {
    reference: Stamp,
    start: i64,
    end: i64,
}
#[derive(Serialize, Deserialize)]
struct Row {
    period: Period,
    fields: HashMap<usize, Record>,
}

impl Series {
    fn add(&mut self, level: Option<Level>, period: Period, rec: Record) -> Result<()> {
        let z = match level {
            Some(lev) => {
                let i = self.levels.iter().position(|l| l.coord == lev.coord);
                if let Some(i) = i {
                    ensure!(self.levels[i] == lev, "GRIB level={}", lev.coord);
                    i
                } else {
                    self.levels.push(lev);
                    self.levels.len() - 1
                }
            }
            None => 0,
        };
        let valid = period
            .reference
            .add_seconds(period.end, Calendar::Gregorian)?;
        let row = self.rows.entry(valid).or_insert_with(|| Row {
            period,
            fields: HashMap::new(),
        });
        ensure!(
            row.period == period,
            "GRIB {} {valid} の期間が一致しません",
            self.key.meta.name
        );
        if let Some(other) = row.fields.insert(z, rec) {
            anyhow::bail!(
                "GRIB {} {valid} の同一面が重複しています。@ {} / @ {}",
                self.key.meta.name,
                other.offset,
                rec.offset
            )
        }
        Ok(())
    }
    fn finish(self, file: &File, path: &Path) -> Source {
        let mut meta = self.key.meta;
        meta.lon = self.grid.lon.clone();
        meta.lat = self.grid.lat.clone();
        for lev in self.levels {
            meta.levels.push(lev.coord);
            if let Some(bounds) = lev.bounds {
                meta.bounds_z.push(bounds)
            }
        }
        let mut rows = Vec::with_capacity(self.rows.len());
        for (time, row) in self.rows {
            std::sync::Arc::make_mut(&mut meta.times).push(time);
            meta.durations
                .push((row.period.end - row.period.start) as f64);
            rows.push(row.fields)
        }
        if meta.durations.iter().any(|&d| d <= 0.) {
            meta.durations.clear()
        } else {
            // GRIB の積算・平均は有効時刻が区間の終端。
            for (&t, &duration) in meta.times.iter().zip(&meta.durations) {
                let end = t.seconds(meta.calendar) as f64;
                meta.bounds_time.push([end - duration, end]);
            }
        }
        let reader = Box::new(Field {
            file: file.clone(),
            nx: meta.nx(),
            ny: meta.ny(),
            nz: meta.nz(),
            rows,
        });
        Source {
            meta,
            paths: vec![path.into()],
            reader,
        }
    }
}

fn metadata(h: &mut Handle<'_>) -> Result<(Key, Option<Level>, Period)> {
    let edition = h.long(c"edition")?;
    ensure!(matches!(edition, 1 | 2), "GRIB edition={edition}");
    let mut m = Meta {
        name: h.text(c"shortName")?,
        long_name: h.text(c"name")?,
        standard_name: h.text(c"cfName")?,
        units: h.text(c"units")?,
        ..Default::default()
    };
    if m.standard_name == "unknown" {
        m.standard_name.clear()
    }
    let centre = h.text(c"centre")?;
    let sub = h.long(c"subCentre")?;
    let (table, parameter) = if edition == 1 {
        (
            h.long(c"table2Version")?.to_string(),
            h.long(c"indicatorOfParameter")?.to_string(),
        )
    } else {
        (
            format!(
                "{}/{}",
                h.long(c"tablesVersion")?,
                h.long(c"localTablesVersion")?
            ),
            format!(
                "{}.{}.{}",
                h.long(c"discipline")?,
                h.long(c"parameterCategory")?,
                h.long(c"parameterNumber")?
            ),
        )
    };
    let z_type = h.text(c"typeOfLevel")?;
    let level = vertical(h, &z_type, edition, &mut m)?;
    let step = h.text(c"stepType")?;
    let period = period(h)?;
    m.cell_methods = match step.as_str() {
        "instant" => "time: point".into(),
        "avg" => "time: mean".into(),
        "accum" => "time: sum".into(),
        "max" => "time: maximum".into(),
        "min" => "time: minimum".into(),
        other => format!("time: {other}"),
    };
    let data_type = if h.has(c"dataType") {
        h.text(c"dataType")?
    } else {
        String::new()
    };
    let process = if h.has(c"typeOfGeneratingProcess") {
        h.long(c"typeOfGeneratingProcess")?
    } else {
        -1
    };
    let fc = matches!(process, 2..=6 | 10 | 11 | 13..=15 | 18 | 22)
        || matches!(data_type.as_str(), "fc" | "pf" | "cf" | "em" | "es" | "ef")
        || (period.end != 0 && (step == "instant" || (process < 0 && data_type != "an")));
    // 同じ気圧軸に Pa と hPa が混在しても別変数に分けない。
    let z_type = if z_type == "isobaricInPa" {
        "isobaricInhPa".into()
    } else {
        z_type
    };
    let mut variant = vec![z_type];
    if fc {
        variant.push(format!("init {}", period.reference))
    }
    if h.has(c"perturbationNumber") {
        let n = h.long(c"perturbationNumber")?;
        if edition == 2
            || n != 0
            || matches!(data_type.as_str(), "pf" | "cf")
            || (h.has(c"numberOfForecastsInEnsemble")
                && h.long(c"numberOfForecastsInEnsemble")? > 0)
        {
            variant.push(format!("member {n}"))
        }
    }
    if step != "instant" {
        variant.push(step)
    }
    if !data_type.is_empty() {
        variant.push(data_type)
    }
    if process >= 0 {
        variant.push(format!("process {process}"))
    }
    variant.push(format!("GRIB{edition} {centre}/{sub} table {table}"));
    if m.name == "unknown" {
        variant.push(format!("parameter {parameter}"))
    }
    m.variant = variant.join(", ");
    Ok((Key { meta: m, parameter }, level, period))
}

fn period(h: &mut Handle<'_>) -> Result<Period> {
    let date = h.long(c"dataDate")?;
    let time = h.long(c"dataTime")?;
    let reference = Stamp::new(
        (date / 10000) as i32,
        ((date / 100) % 100) as u8,
        (date % 100) as u8,
        (time / 100) as u8,
        (time % 100) as u8,
        h.long(c"second")? as u8,
        Calendar::Gregorian,
    )?;
    // GRIB2 の統計区間に明記された終点を、ecCodes で単位を変更する前に読む。
    let cal = Calendar::Gregorian;
    let end = if h.has(c"yearOfEndOfOverallTimeInterval") {
        Some(
            Stamp::new(
                h.long(c"yearOfEndOfOverallTimeInterval")?.try_into()?,
                h.long(c"monthOfEndOfOverallTimeInterval")?.try_into()?,
                h.long(c"dayOfEndOfOverallTimeInterval")?.try_into()?,
                h.long(c"hourOfEndOfOverallTimeInterval")?.try_into()?,
                h.long(c"minuteOfEndOfOverallTimeInterval")?.try_into()?,
                h.long(c"secondOfEndOfOverallTimeInterval")?.try_into()?,
                cal,
            )?
            .seconds(cal)
                - reference.seconds(cal),
        )
    } else {
        None
    };
    // 月・年を30日・365日へ近似しない。短い予報は秒単位で読み、30分刻みも保つ。
    let unit = h.long(c"indicatorOfUnitOfTimeRange")?;
    let months = match unit {
        3 => 1,
        4 => 12,
        5 => 120,
        6 => 360,
        7 => 1200,
        _ => 0,
    };
    h.step_unit(if months > 0 { unit } else { 13 })?;
    let elapsed = |step: i64| -> Result<i64> {
        if months == 0 {
            return Ok(step);
        }
        let n = i32::try_from(step.checked_mul(months).context("GRIB forecastTime")?)?;
        Ok(reference.add_months(n, cal)?.seconds(cal) - reference.seconds(cal))
    };
    let start = elapsed(h.long(c"startStep")?)?;
    let end = match end {
        Some(v) => v,
        None => elapsed(h.long(c"endStep")?)?,
    };
    ensure!(end >= start, "GRIB stepRange={start}..{end}");
    Ok(Period {
        reference,
        start,
        end,
    })
}

fn vertical(h: &Handle<'_>, kind: &str, edition: i64, m: &mut Meta) -> Result<Option<Level>> {
    let (unit, down) = match kind {
        "isobaricInhPa"
        | "isobaricInPa"
        | "isobaricLayer"
        | "isobaricLayerHighPrecision"
        | "isobaricLayerMixedPrecision" => ("hPa", true),
        "heightAboveGround"
        | "heightAboveGroundHighPrecision"
        | "heightAboveSea"
        | "heightAboveGroundLayer"
        | "heightAboveSeaLayer" => ("m", false),
        "depthBelowLand" | "depthBelowSea" | "depthBelowLandLayer" | "depthBelowSeaLayer" => {
            ("m", true)
        }
        "hybrid" | "hybridLayer" | "hybridHeight" | "hybridPressure" => ("model level", true),
        "sigma" | "sigmaLayer" | "sigmaLayerHighPrecision" => ("sigma", true),
        "theta" | "thetaLayer" | "potentialTemperature" => ("K", false),
        _ => return Ok(None),
    };
    m.z_unit = unit.into();
    m.z_down = down;
    // GRIB1 の表3では、同じ物理座標でも単層と層境界の倍率が異なる。
    let convert = |value: f64, bottom: bool| match (edition, kind) {
        (_, "isobaricInPa") => value / 100.,
        (1, "isobaricLayer") => value * 10.,
        (1, "isobaricLayerMixedPrecision") if !bottom => value * 10.,
        (1, "isobaricLayerHighPrecision" | "isobaricLayerMixedPrecision") => 1100. - value,
        (1, "heightAboveGroundLayer" | "heightAboveSeaLayer") => value * 100.,
        (
            1,
            "heightAboveGroundHighPrecision"
            | "depthBelowLand"
            | "depthBelowLandLayer"
            | "sigmaLayer",
        ) => value / 100.,
        (1, "sigma") => value / 10000.,
        (1, "sigmaLayerHighPrecision") => 1.1 - value / 1000.,
        (1, "thetaLayer") => 475. - value,
        _ => value,
    };
    let coord = convert(h.double(c"level")?, false);
    let bounds = if kind.contains("Layer") {
        Some([
            convert(h.double(c"topLevel")?, false),
            convert(h.double(c"bottomLevel")?, true),
        ])
    } else {
        None
    };
    Ok(Some(Level { coord, bounds }))
}
