//! Google Cloud 上の ARCO-ERA5 Zarr を、必要な pressure level だけ読む入力。
//!
//! 指定層に対応する圧縮ブロックだけを Range GET で取得する。
//! 復元した格子はローカル入力と同じメモリキャッシュを使う。

mod ahead;
pub(crate) use ahead::Ahead;
mod blosc;
mod cache;
mod http;
mod policy;
pub use policy::CachePolicy;
mod zarr;

use crate::model::{Meta, Plane, Reader, Source, TimeAxis};
use crate::time::{Calendar, Stamp};
use anyhow::{Context, Result, bail, ensure};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex};

/// ARCO-ERA5 の 37 pressure levels・1 時間値。
pub const BASE_URL: &str = "https://storage.googleapis.com/gcp-public-data-arco-era5/ar/full_37-1h-0p25deg-chunk-1.zarr-v3";

const DEFAULT_HOURS: usize = 24;
const NX: usize = 1440;
const ROWS: Range<usize> = 0..721;
const PLANE_VALUES: usize = ROWS.end * NX;
pub(crate) const PLANE_BYTES: usize = PLANE_VALUES * size_of::<f32>();

fn level_bytes(level: usize, rows: Range<usize>) -> Range<usize> {
    let a = level * PLANE_BYTES;
    let row_bytes = NX * size_of::<f32>();
    a + rows.start * row_bytes..a + rows.end * row_bytes
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Request {
    fields: Vec<FieldName>,
    period: Period,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Period {
    Recent,
    Final,
    All,
    Dates(Stamp, Stamp),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct FieldName(&'static str, &'static str);

impl FieldName {
    // ARCO の同じ37気圧面上にある配列だけを列挙する。単一面の気象量は別格子。
    const PRESSURE: [Self; 11] = [
        Self("t", "temperature"),
        Self("q", "specific_humidity"),
        Self("z", "geopotential"),
        Self("u", "u_component_of_wind"),
        Self("v", "v_component_of_wind"),
        Self("w", "vertical_velocity"),
        Self("pv", "potential_vorticity"),
        Self("cc", "fraction_of_cloud_cover"),
        Self("ciwc", "specific_cloud_ice_water_content"),
        Self("clwc", "specific_cloud_liquid_water_content"),
        Self("o3", "ozone_mass_mixing_ratio"),
    ];

    fn parse(name: &str) -> Option<Self> {
        let input = name.trim().to_ascii_lowercase();
        let name = match input.as_str() {
            "air_temperature" => "t",
            "eastward_wind" => "u",
            "northward_wind" => "v",
            other => other,
        };
        Self::PRESSURE
            .into_iter()
            .find(|f| f.short() == name || f.array() == name)
    }

    fn short(self) -> &'static str {
        self.0
    }
    fn array(self) -> &'static str {
        self.1
    }
}

pub(crate) fn selection(args: &[String]) -> Result<(Vec<String>, Vec<String>)> {
    let names = |fields: &[FieldName]| fields.iter().map(|f| f.short().to_string()).collect();
    Ok((
        names(&parse_request(args)?.fields),
        names(&FieldName::PRESSURE),
    ))
}

/// 元の期間指定をそのまま保ち、足りない変数だけを追加する。
pub(crate) fn extend(args: &[String], additions: &[String]) -> Result<Vec<String>> {
    let old = parse_request(args)?;
    let mut fields = old.fields.clone();
    for s in additions {
        add_fields(s, &mut fields)?;
    }
    ensure!(
        fields.len() > old.fields.len(),
        "指定した変数はすでに開いています"
    );
    let mut args = args.to_vec();
    args.extend(
        fields[old.fields.len()..]
            .iter()
            .map(|f| f.short().to_owned()),
    );
    Ok(args)
}

/// Canonical ARCO-ERA5 source.
pub fn source() -> &'static str {
    BASE_URL
}

fn endpoint() -> String {
    std::env::var("VILOKA_ERA5_BASE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| source().to_owned())
}

pub(crate) fn display_source() -> String {
    public_url(&endpoint())
}

fn public_url(url: &str) -> String {
    // 接続に使ったミラーを表示し、URL内の認証情報は表示・転送しない。
    let url = url.split(['?', '#']).next().unwrap().trim_end_matches('/');
    if let Some((scheme, path)) = url.split_once("://") {
        let (authority, rest) = path.split_at(path.find('/').unwrap_or(path.len()));
        if let Some((_, host)) = authority.rsplit_once('@') {
            return format!("{scheme}://{host}{rest}");
        }
    }
    url.to_string()
}

// ファイル名や登録名の era5 だけでは通信しない。
pub(crate) fn requested(args: &[String]) -> bool {
    args.first().is_some_and(|name| name == "-g")
}

/// Validate the cloud shorthand without contacting Google Cloud.
pub fn validate(args: &[String]) -> Result<()> {
    parse_request(args).map(|_| ())
}

/// Open the requested fields and period from ARCO-ERA5.
pub fn open(args: &[String], check: &dyn Fn() -> Result<()>) -> Result<crate::catalog::Catalog> {
    open_with(args, check, &Default::default())
}

pub(crate) fn open_with(
    args: &[String],
    check: &dyn Fn() -> Result<()>,
    input: &crate::engine::ReadOptions,
) -> Result<crate::catalog::Catalog> {
    let request = parse_request(args)?;
    check()?;
    let base = endpoint();
    let dataset = zarr::Dataset::open(&base, check, &http::Transfer::new(input))?;
    let period: TimeAxis = Arc::new(dataset.period(request.period)?);
    let first = period.first().context("ERA5 の時刻範囲が空です")?;
    let coordinates = dataset.coordinates()?;
    let session = Arc::new(Session {
        base: dataset.base.clone(),
        fields: request.fields.clone(),
        first_time: dataset.index(first)?,
        times: period.len(),
        levels: coordinates.levels.len(),
        regular: coordinates
            .lat
            .iter()
            .copied()
            .eq(ROWS.map(|i| 90. - i as f64 / 4.))
            && coordinates
                .lon
                .iter()
                .copied()
                .eq((0..NX).map(|i| i as f64 / 4.))
            && coordinates.levels.windows(2).all(|p| p[0] < p[1]),
        queue: Mutex::default(),
        input: input.clone(),
        provisional: crate::engine::ReadOptions {
            cache_epoch: Some(dataset.epoch),
            ..input.clone()
        },
        last_final: dataset.index(&dataset.valid_stop)?,
        layouts: Mutex::new(LayoutCache::default()),
    });
    let fields = request
        .fields
        .into_iter()
        .map(|field| {
            crate::grid::normalize_hourly(dataset.source(
                field,
                &period,
                &coordinates,
                session.clone(),
            )?)
        })
        .collect::<Result<Vec<_>>>()?;
    input.ahead.attach(&session);
    Ok(crate::catalog::Catalog {
        periods: fields.iter().map(|_| 0..period.len()).collect(),
        fields,
        warnings: vec![],
    })
}

fn parse_request(args: &[String]) -> Result<Request> {
    ensure!(
        requested(args) && args.get(1).is_some_and(|s| s == "era5"),
        "vl -g era5 [VAR,...] [all|final|TIME|START..END]"
    );
    let mut fields = Vec::new();
    let mut times = Vec::new();
    let mut whole = None;
    let mut i = 2;
    while i < args.len() {
        let arg = args[i].trim();
        ensure!(!arg.is_empty(), "ERA5 の引数が空です");
        if matches!(arg, "all" | "final") {
            ensure!(whole.is_none(), "時刻範囲を複数指定できません");
            whole = Some(if arg == "all" {
                Period::All
            } else {
                Period::Final
            });
        } else if let Some(value) = arg
            .strip_prefix("--var=")
            .or_else(|| arg.strip_prefix("--vars="))
            .or_else(|| arg.strip_prefix("--field="))
        {
            add_fields(value, &mut fields)?;
        } else if arg == "--var" || arg == "--vars" || arg == "--field" {
            i += 1;
            ensure!(i < args.len(), "{arg} には変数名が必要です");
            add_fields(&args[i], &mut fields)?;
        } else if let Some(value) = arg.strip_prefix("--time=") {
            add_time(value, &mut times)?;
        } else if arg == "--time" {
            i += 1;
            ensure!(i < args.len(), "--time には時刻が必要です");
            add_time(&args[i], &mut times)?;
        } else if let Some(value) = arg.strip_prefix("--range=") {
            add_range(value, &mut times)?;
        } else if arg == "--range" {
            ensure!(i + 2 < args.len(), "--range には始端と終端が必要です");
            i += 1;
            add_time(&args[i], &mut times)?;
            i += 1;
            add_time(&args[i], &mut times)?;
        } else if arg.starts_with('-') {
            bail!("ERA5 のオプションを解釈できません。{arg}");
        } else if let Some((a, b)) = arg.split_once("..") {
            add_range_parts(a, b, &mut times)?;
        } else if is_field_list(arg) {
            add_fields(arg, &mut fields)?;
        } else if arg
            .as_bytes()
            .first()
            .is_none_or(|byte| !byte.is_ascii_digit())
        {
            // 日時らしい先頭数字のトークン以外は日時として再解釈せず、変数
            // 名の誤りをその場で案内する。日付の書式エラーは日時診断に残す。
            add_fields(arg, &mut fields)?;
        } else {
            add_time(arg, &mut times)?;
        }
        i += 1;
    }
    let period = match (whole, times.as_slice()) {
        (p, []) => p.unwrap_or(Period::Recent),
        (None, [t]) => Period::Dates(*t, *t),
        (None, [a, b]) => Period::Dates(*a, *b),
        _ => bail!("ERA5 の時刻は1点または1範囲で指定してください"),
    };
    Ok(Request { fields, period })
}

fn is_field_list(arg: &str) -> bool {
    let value = arg.trim_matches(['{', '}']);
    value.split(',').all(|s| FieldName::parse(s).is_some())
        && value
            .split(',')
            .next()
            .is_some_and(|s| !s.trim().is_empty())
}

fn add_fields(text: &str, fields: &mut Vec<FieldName>) -> Result<()> {
    let value = text.trim().trim_matches(['{', '}']);
    for name in value.split(',') {
        let name = name.trim();
        let field = FieldName::parse(name).with_context(|| {
            format!("ERA5 の変数を確認してください。{name}（vl -g era5 で一覧を表示）")
        })?;
        if !fields.contains(&field) {
            fields.push(field)
        }
    }
    ensure!(!fields.is_empty(), "ERA5 の変数がありません");
    Ok(())
}

fn add_time(text: &str, times: &mut Vec<Stamp>) -> Result<()> {
    let text = text.trim();
    if let Some((a, b)) = text.split_once("..") {
        return add_range_parts(a, b, times);
    }
    if let Some((a, b)) = text.split_once('/')
        && Stamp::parse(a.trim(), Calendar::Gregorian).is_ok()
        && Stamp::parse(b.trim(), Calendar::Gregorian).is_ok()
    {
        return add_range_parts(a, b, times);
    }
    times.push(Stamp::parse(text, Calendar::Gregorian)?);
    Ok(())
}

fn add_range(text: &str, times: &mut Vec<Stamp>) -> Result<()> {
    let (a, b) = text
        .split_once("..")
        .context("--range は START..END で指定してください")?;
    add_range_parts(a, b, times)
}

fn add_range_parts(a: &str, b: &str, times: &mut Vec<Stamp>) -> Result<()> {
    ensure!(times.is_empty(), "時刻範囲を複数指定できません");
    times.push(Stamp::parse(a.trim(), Calendar::Gregorian)?);
    times.push(Stamp::parse(b.trim(), Calendar::Gregorian)?);
    Ok(())
}

#[derive(Default)]
struct LayoutCache {
    map: HashMap<(FieldName, usize), Arc<blosc::Layout>>,
    order: std::collections::VecDeque<(FieldName, usize)>,
}

impl LayoutCache {
    fn get(&mut self, key: &(FieldName, usize)) -> Option<Arc<blosc::Layout>> {
        let layout = self.map.get(key)?.clone();
        self.order.retain(|old| old != key);
        self.order.push_back(*key);
        Some(layout)
    }

    fn put(&mut self, key: (FieldName, usize), value: Arc<blosc::Layout>) {
        self.map.insert(key, value);
        self.order.retain(|old| old != &key);
        self.order.push_back(key);
        while self.order.len() > 32 {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
    }
}

struct Session {
    base: String,
    fields: Vec<FieldName>,
    first_time: usize,
    times: usize,
    levels: usize,
    regular: bool,
    input: crate::engine::ReadOptions,
    provisional: crate::engine::ReadOptions,
    last_final: usize,
    layouts: Mutex<LayoutCache>,
    queue: Mutex<ahead::Queue>,
}

struct CloudReader {
    field: FieldName,
    cache: Arc<Session>,
}

impl Reader for CloudReader {
    fn read(&mut self, t: usize, z: usize) -> Result<Plane> {
        self.rows(t, z, ROWS)
    }

    fn read_rows(&mut self, t: usize, z: usize, rows: Range<usize>) -> Result<Option<Plane>> {
        self.rows(t, z, rows).map(Some)
    }
}
impl CloudReader {
    fn rows(&self, t: usize, z: usize, rows: Range<usize>) -> Result<Plane> {
        ensure!(
            !rows.is_empty() && rows.end <= ROWS.end,
            "ERA5 の緯度範囲が不正です"
        );
        let session = &self.cache;
        ensure!(
            t < session.times && z < session.levels,
            "時刻または層が範囲外です"
        );
        let time = session.first_time + t;
        let id = session.generation();
        // 他の変数と次の時刻の取得を止めないように、受信前にロックを離す。
        let mut queue = session.queue.lock().unwrap();
        if queue.local_only {
            drop(queue);
            let transfer = session.transfer(id, time).local();
            let layout = session.layout(transfer, self.field, time)?;
            let url = object_url(&session.base, self.field, time);
            return Ok(Arc::new(blosc::read_level(
                &url, &layout, z, rows, &transfer,
            )?));
        }
        let pending = queue.take(id, (self.field, time, z, rows.clone()));
        drop(queue);
        if let Some(result) = pending {
            return result.recv().context("ERA5 の先読みが中断されました")?;
        }
        session.load(id, self.field, time, z, rows)
    }
}

impl Session {
    fn transfer(&self, id: u64, time: usize) -> http::Transfer<'_> {
        http::Transfer::at(
            if time > self.last_final {
                &self.provisional
            } else {
                &self.input
            },
            id,
        )
    }
    fn parse_header(
        &self,
        field: FieldName,
        time: usize,
        head: &[u8],
    ) -> Result<Arc<blosc::Layout>> {
        let layout = Arc::new(blosc::Layout::from_header(head, PLANE_BYTES * self.levels)?);
        self.layouts
            .lock()
            .unwrap()
            .put((field, time), layout.clone());
        Ok(layout)
    }
    fn layout(
        &self,
        transfer: http::Transfer<'_>,
        field: FieldName,
        time: usize,
    ) -> Result<Arc<blosc::Layout>> {
        if let Some(layout) = self.layouts.lock().unwrap().get(&(field, time)) {
            return Ok(layout);
        }
        let url = object_url(&self.base, field, time);
        let head = transfer.get_range(&url, 0, blosc::HEADER_BYTES - 1, blosc::MAX_RANGE)?;
        self.parse_header(field, time, &head)
    }

    fn has_layout(&self, field: FieldName, time: usize) -> bool {
        self.layouts
            .lock()
            .unwrap()
            .map
            .contains_key(&(field, time))
    }

    fn load(
        &self,
        id: u64,
        field: FieldName,
        time: usize,
        z: usize,
        rows: Range<usize>,
    ) -> Result<Plane> {
        let transfer = self.transfer(id, time);
        let object = object_url(&self.base, field, time);
        let (header, urgent) = {
            let mut q = self.queue.lock().unwrap();
            ensure!(self.generation() == id, "中止しました");
            q.retain_generation(id);
            (
                q.headers.remove(&(field, time)),
                q.direct == Some((time, z)),
            )
        };
        let layout = if let Some(header) = header {
            header
                .recv()
                .context("ERA5 の位置表の取得が中断されました")??
        } else if urgent
            && rows == ROWS
            && self.base == BASE_URL
            && z + 1 == self.levels
            && time <= self.last_final
            && transfer.tail_enabled()
            && let Some(count) = tail_bytes(field)
            && !self.has_layout(field, time)
        {
            if let Some(head) = transfer.on_disk(&object, 0, blosc::HEADER_BYTES as usize) {
                self.parse_header(field, time, &head)?
            } else {
                // 1000 hPa は圧縮オブジェクトの末尾。先頭の位置表と並行して読む。
                // 表のオフセットだけで切り出しを決め、総長が異なる場合は混ぜない。
                let (layout, tail) = std::thread::scope(|scope| -> Result<_> {
                    let head = scope.spawn(|| self.layout(transfer, field, time));
                    let tail = transfer.suffix(&object, count);
                    Ok((
                        head.join()
                            .map_err(|_| anyhow::anyhow!("ERA5 の位置表を取得できません"))??,
                        tail?,
                    ))
                })?;
                if let Some((total, tail)) = tail {
                    let packed = layout.packed_range(level_bytes(z, ROWS))?;
                    let bytes = last_layer(packed, total, &tail, |start, end| {
                        transfer.get_range(&object, start, end, blosc::MAX_RANGE)
                    })?;
                    let values = blosc::decode_level(&bytes, &layout, level_bytes(z, ROWS))?;
                    transfer.save_range(&object, packed.0, &bytes)?;
                    return Ok(Arc::new(values));
                }
                layout
            }
        } else {
            self.layout(transfer, field, time)?
        };
        Ok(Arc::new(blosc::read_level(
            &object, &layout, z, rows, &transfer,
        )?))
    }
}

// packed は位置表上の半開区間。足りない場合だけ HTTP の両端を含む区間を要求する。
fn last_layer(
    (from, to): (usize, usize),
    total: u64,
    tail: &[u8],
    fetch: impl FnOnce(u64, u64) -> Result<Vec<u8>>,
) -> Result<std::borrow::Cow<'_, [u8]>> {
    ensure!(
        to as u64 == total && !tail.is_empty() && tail.len() <= to,
        "ERA5 の位置表と圧縮データの総長が一致しません"
    );
    let start = to - tail.len();
    if start <= from {
        return Ok(std::borrow::Cow::Borrowed(&tail[from - start..]));
    }
    let mut data = fetch(from as u64, (start - 1) as u64)?;
    ensure!(data.len() == start - from, "ERA5 の追加入力が不完全です");
    data.extend_from_slice(tail);
    Ok(std::borrow::Cow::Owned(data))
}

// 確定値で圧縮長の変動が小さい場のみ。同じ層でも先読みは正確な範囲を待つ。
fn tail_bytes(field: FieldName) -> Option<usize> {
    match field.short() {
        "q" => Some(3 * 1024 * 1024),
        "u" | "v" => Some(3400 * 1024),
        "t" => Some(2400 * 1024),
        _ => None,
    }
}

fn object_url(base: &str, field: FieldName, time: usize) -> String {
    format!(
        "{}/{}/{}.0.0.0",
        base.trim_end_matches('/'),
        field.array(),
        time
    )
}

/// Construct a `Source` from the dataset metadata and one selected time range.
fn make_source(
    field: FieldName,
    attrs: zarr::FieldAttrs,
    period: TimeAxis,
    coordinates: &zarr::Coordinates,
    cache: Arc<Session>,
) -> Result<Source> {
    let meta = Meta {
        name: field.short().into(),
        long_name: attrs.long_name,
        standard_name: attrs.standard_name,
        units: attrs.units,
        lon: coordinates.lon.clone(),
        lat: coordinates.lat.clone(),
        levels: coordinates.levels.clone(),
        z_unit: "hPa".into(),
        z_down: true,
        times: period,
        calendar: Calendar::Gregorian,
        cyclic: true,
        ..Meta::default()
    };
    Ok(Source {
        meta,
        paths: vec![],
        reader: Box::new(CloudReader { field, cache }),
    })
}

impl Period {
    fn dates(self, first: Stamp, last_final: Stamp, latest: Stamp) -> Result<(Stamp, Stamp)> {
        let (start, end) = match self {
            Period::Recent => {
                let start = last_final
                    .add_seconds(-((DEFAULT_HOURS - 1) as i64) * 3600, Calendar::Gregorian)?;
                (first.max(start), last_final)
            }
            Period::Final => (first, last_final),
            Period::All => (first, latest),
            Period::Dates(a, b) => (a, b),
        };
        ensure!(start <= end, "ERA5 の始端が終端より後です");
        ensure!(
            start >= first && end <= latest,
            "ERA5 の収録期間外です。{first} 〜 {latest}"
        );
        ensure!(
            [start, end].iter().all(|t| t.minute == 0 && t.second == 0),
            "ERA5 の時刻は1時間単位で指定してください"
        );
        Ok((start, end))
    }
}

impl zarr::Dataset {
    fn period(&self, period: Period) -> Result<Vec<Stamp>> {
        let (start, end) = period.dates(self.valid_start, self.valid_stop, self.latest)?;
        let count = self.index(&end)? - self.index(&start)? + 1;
        // 年月日の変換は日付が変わるときだけ実行する。
        let mut stamps = Vec::with_capacity(count);
        let mut t = start;
        while stamps.len() < count {
            let n = (24 - t.hour).min((count - stamps.len()).min(24) as u8);
            stamps.extend((t.hour..t.hour + n).map(|hour| Stamp { hour, ..t }));
            if stamps.len() < count {
                t = t.add_seconds(i64::from(n) * 3600, Calendar::Gregorian)?;
            }
        }
        Ok(stamps)
    }

    fn source(
        &self,
        field: FieldName,
        period: &TimeAxis,
        coordinates: &zarr::Coordinates,
        cache: Arc<Session>,
    ) -> Result<Source> {
        let attrs = self.field_attrs(field)?;
        let mut source = make_source(field, attrs, period.clone(), coordinates, cache)?;
        if period.last().is_some_and(|&t| t > self.valid_stop) {
            source.meta.provisional_after = Some(self.valid_stop);
        }
        Ok(source)
    }

    fn index(&self, time: &Stamp) -> Result<usize> {
        let epoch = Stamp::parse("1900-01-01 00:00Z", Calendar::Gregorian)?;
        let seconds = time.seconds(Calendar::Gregorian) - epoch.seconds(Calendar::Gregorian);
        ensure!(
            seconds >= 0 && seconds % 3600 == 0,
            "ERA5 の時刻座標が1時間単位ではありません"
        );
        let index = usize::try_from(seconds / 3600)?;
        ensure!(index < self.time_len, "ERA5 の時刻座標範囲外です");
        Ok(index)
    }
}

#[cfg(test)]
mod tests;
