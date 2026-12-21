//! Zarr v2 metadata and coordinate handling for the ARCO-ERA5 store.

use super::{FieldName, blosc, http};
use crate::time::{Calendar, Stamp};
use anyhow::{Context, Result, ensure};
use serde_json::Value;

const COORD_LIMIT: usize = 2 * 1024 * 1024;
pub(super) struct Dataset {
    pub(super) base: String,
    pub(super) valid_start: Stamp,
    pub(super) valid_stop: Stamp,
    pub(super) latest: Stamp,
    pub(super) epoch: u64,
    pub(super) time_len: usize,
    metadata: Value,
    coordinates: Coordinates,
}

#[derive(Clone)]
pub(super) struct Coordinates {
    pub(super) lon: Vec<f64>,
    pub(super) lat: Vec<f64>,
    pub(super) levels: Vec<f64>,
}

pub(super) struct FieldAttrs {
    pub(super) long_name: String,
    pub(super) standard_name: String,
    pub(super) units: String,
}

impl Dataset {
    pub(super) fn open(
        base: &str,
        check: &dyn Fn() -> Result<()>,
        transfer: &http::Transfer<'_>,
    ) -> Result<Self> {
        let base = base.trim_end_matches('/').to_owned();
        check()?;
        // 各座標は既知の配列の先頭チャンク1個。メタデータ待ちを直列に重ねない。
        let get = |name: &str| transfer.get(&format!("{base}/{name}/0"), COORD_LIMIT);
        let [bytes, lon, lat, levels] = std::thread::scope(|scope| -> Result<_> {
            let lon = scope.spawn(|| get("longitude"));
            let lat = scope.spawn(|| get("latitude"));
            let levels = scope.spawn(|| get("level"));
            let bytes = transfer.get_metadata(&base)?;
            Ok([
                bytes,
                lon.join()
                    .map_err(|_| anyhow::anyhow!("経度を取得できません"))??,
                lat.join()
                    .map_err(|_| anyhow::anyhow!("緯度を取得できません"))??,
                levels
                    .join()
                    .map_err(|_| anyhow::anyhow!("気圧面を取得できません"))??,
            ])
        })?;
        check()?;
        use std::hash::{Hash, Hasher};
        let mut hash = std::hash::DefaultHasher::new();
        bytes.hash(&mut hash);
        let mut root: Value =
            serde_json::from_slice(&bytes).context("ARCO-ERA5 metadata が JSON ではありません")?;
        let metadata = root
            .get_mut("metadata")
            .map(Value::take)
            .context("ARCO-ERA5 metadata に metadata オブジェクトがありません")?;
        let root = metadata
            .get(".zgroup")
            .and_then(|v| v.get("zarr_format"))
            .and_then(Value::as_u64)
            .context("ARCO-ERA5 は Zarr v2 metadata が必要です")?;
        ensure!(root == 2, "未対応の ARCO-ERA5 Zarr format です。{root}");
        let root_attrs = object(&metadata, ".zattrs")?;
        let valid_start = stamp_attr(root_attrs, "valid_time_start", false)?;
        let valid_stop = stamp_attr(root_attrs, "valid_time_stop", true)?;
        let latest = if root_attrs
            .get("valid_time_stop_era5t")
            .is_some_and(|v| !v.is_null())
        {
            stamp_attr(root_attrs, "valid_time_stop_era5t", true)?.max(valid_stop)
        } else {
            valid_stop
        };
        let time = array_1d(&metadata, "time")?;
        let time_meta = object(&metadata, "time/.zattrs")?;
        ensure!(
            text_attr(time_meta, "units")? == "hours since 1900-01-01 00:00:00"
                && text_attr(time_meta, "calendar")? == "proleptic_gregorian",
            "ARCO-ERA5 の基準時刻または暦が変わりました"
        );
        ensure!(
            time.chunks[0] > 0 && time.shape[0] > 0,
            "ARCO-ERA5 の時刻座標が空です"
        );
        let coordinates = Coordinates {
            lon: coordinate(&lon, &metadata, "longitude", false)?,
            lat: coordinate(&lat, &metadata, "latitude", false)?,
            levels: coordinate(&levels, &metadata, "level", true)?,
        };
        ensure!(
            coordinates.lon.len() == 1440,
            "ARCO-ERA5 の経度格子が想定と異なります"
        );
        ensure!(
            coordinates.lat.len() == 721,
            "ARCO-ERA5 の緯度格子が想定と異なります"
        );
        ensure!(
            coordinates.levels.len() == 37,
            "ARCO-ERA5 の pressure levels が想定と異なります"
        );
        ensure!(valid_start <= valid_stop, "ERA5 の収録期間が逆転しています");
        let dataset = Self {
            base,
            valid_start,
            valid_stop,
            latest,
            epoch: hash.finish(),
            time_len: time.shape[0],
            metadata,
            coordinates,
        };
        // 公開期間と、将来の日付まで確保された格納領域を混同しない。
        dataset.index(&dataset.valid_start)?;
        dataset.index(&dataset.latest)?;
        Ok(dataset)
    }

    pub(super) fn coordinates(&self) -> Result<Coordinates> {
        Ok(self.coordinates.clone())
    }

    pub(super) fn field_attrs(&self, field: FieldName) -> Result<FieldAttrs> {
        validate_field(&self.metadata, field, self.time_len)?;
        let attrs = object(&self.metadata, &format!("{}/.zattrs", field.array()))?;
        Ok(FieldAttrs {
            long_name: text_attr(attrs, "long_name")?.into(),
            standard_name: attrs
                .get("standard_name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
            units: text_attr(attrs, "units")?.into(),
        })
    }
}

fn object<'a>(metadata: &'a Value, key: &str) -> Result<&'a serde_json::Map<String, Value>> {
    metadata
        .get(key)
        .and_then(Value::as_object)
        .with_context(|| format!("ARCO-ERA5 metadata に {key} がありません"))
}

fn text_attr<'a>(attrs: &'a serde_json::Map<String, Value>, key: &str) -> Result<&'a str> {
    attrs
        .get(key)
        .and_then(Value::as_str)
        .with_context(|| format!("ARCO-ERA5 metadata に属性 {key} がありません"))
}

fn stamp_attr(
    attrs: &serde_json::Map<String, Value>,
    key: &str,
    end_of_day: bool,
) -> Result<Stamp> {
    let text = text_attr(attrs, key)?;
    let stamp = Stamp::parse(text, Calendar::Gregorian)?;
    if end_of_day && !has_clock(text) {
        stamp.add_seconds(23 * 3600, Calendar::Gregorian)
    } else {
        Ok(stamp)
    }
}

fn has_clock(text: &str) -> bool {
    text.contains('T')
        || text.contains('t')
        || text.split_whitespace().count() > 1
        || text.contains(':')
}

fn array_1d(metadata: &Value, name: &str) -> Result<Array1> {
    let object = object(metadata, &format!("{name}/.zarray"))?;
    let shape = numbers(object, "shape")?;
    let chunks = numbers(object, "chunks")?;
    ensure!(
        shape.len() == 1 && chunks.len() == 1,
        "ARCO-ERA5 の {name} 座標は1次元が必要です"
    );
    ensure!(
        chunks[0] > 0 && chunks[0] <= shape[0].max(1),
        "ARCO-ERA5 の {name} chunk が不正です"
    );
    Ok(Array1 {
        shape: [shape[0]],
        chunks: [chunks[0]],
    })
}

struct Array1 {
    shape: [usize; 1],
    chunks: [usize; 1],
}

fn numbers(object: &serde_json::Map<String, Value>, key: &str) -> Result<Vec<usize>> {
    object
        .get(key)
        .and_then(Value::as_array)
        .with_context(|| format!("ARCO-ERA5 metadata に {key} がありません"))?
        .iter()
        .map(|v| {
            v.as_u64()
                .and_then(|x| usize::try_from(x).ok())
                .with_context(|| format!("ARCO-ERA5 metadata の {key} に整数がありません"))
        })
        .collect()
}

fn coordinate(bytes: &[u8], metadata: &Value, name: &str, pressure: bool) -> Result<Vec<f64>> {
    let info = array_1d(metadata, name)?;
    let raw = blosc::decompress_full(bytes, info.chunks[0], if pressure { 8 } else { 4 })?;
    let output = if pressure {
        raw.as_chunks::<8>()
            .0
            .iter()
            .map(|&v| i64::from_le_bytes(v) as f64)
            .collect::<Vec<_>>()
    } else {
        raw.as_chunks::<4>()
            .0
            .iter()
            .map(|&v| f32::from_le_bytes(v) as f64)
            .collect::<Vec<_>>()
    };
    ensure!(
        output.len() >= info.shape[0],
        "ARCO-ERA5 の {name} 座標が短すぎます"
    );
    let output = output[..info.shape[0]].to_vec();
    ensure!(
        output.iter().all(|x| x.is_finite()),
        "ARCO-ERA5 の {name} 座標に欠測があります"
    );
    if pressure {
        ensure!(
            output.windows(2).all(|x| x[0] <= x[1]),
            "ARCO-ERA5 の pressure levels が昇順ではありません"
        );
    }
    Ok(output)
}

fn validate_field(metadata: &Value, field: FieldName, time_len: usize) -> Result<()> {
    let name = field.array();
    let object = object(metadata, &format!("{name}/.zarray"))?;
    let shape = numbers(object, "shape")?;
    let chunks = numbers(object, "chunks")?;
    ensure!(
        shape.len() == 4 && chunks.len() == 4,
        "ARCO-ERA5 の {name} は4次元が必要です"
    );
    ensure!(
        shape[0] == time_len && shape[1..] == [37, 721, 1440],
        "ARCO-ERA5 の {name} 格子が想定と異なります"
    );
    ensure!(
        chunks[1..] == [37, 721, 1440] && chunks[0] == 1,
        "ARCO-ERA5 の {name} chunk が想定と異なります"
    );
    ensure!(
        object.get("dtype").and_then(Value::as_str) == Some("<f4"),
        "ARCO-ERA5 の {name} は little-endian f32 が必要です"
    );
    ensure!(
        object
            .get("compressor")
            .and_then(|v| v.get("id"))
            .and_then(Value::as_str)
            == Some("blosc"),
        "ARCO-ERA5 の {name} は Blosc 圧縮が必要です"
    );
    Ok(())
}
