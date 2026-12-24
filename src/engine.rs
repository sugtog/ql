//! 読み取りと色範囲の計算はデータのある側で行う。計算と表示は別スレッド。
mod levels;
mod reuse;
pub(crate) use reuse::{can_rebuild, rebuild, same_values};
mod retained;
use crate::climate::Climate;
pub use crate::store::point::{point_worker, point_workers};
use crate::{
    analysis::Analysis,
    catalog::{self, Catalog},
    resample::{self, Resample},
    store::{Stats, Store},
    time::Stamp,
    view::{Axis, Description, Dimension, Frame, Layer, Operation, Pick, View, opened},
};
use anyhow::{Context, Result, ensure};
use std::{ops::Range, path::PathBuf};

#[derive(Clone, Default)]
pub(crate) struct ReadOptions {
    pub cache: Option<PathBuf>,
    /// 速報値は配信元に更新があるとブロックの配置も変わり得る。
    pub cache_epoch: Option<u64>,
    pub ahead: crate::cloud::Ahead,
    // サービス側で別の要求に切り替わったら、通信中の Range GET も止める。
    pub generation: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
}

pub struct Engine {
    pub info: Description,
    pub stores: Vec<Store>,
    /// 各変数固有のセル面積。表示側へ送らず、水平面を読む間も独立に参照する。
    areas: Vec<Vec<f64>>,
    cached_layers: (Vec<usize>, usize),
    // 変数・軸の組み合わせを変更したときだけ、全時刻座標と区間を照合する。
    checked_axes: Option<(Vec<usize>, Option<[usize; 2]>)>,
    pub periods: Vec<Range<usize>>,
    full: Vec<Range<usize>>,
    limited: Option<(Vec<usize>, [usize; 2])>,
    args: Vec<String>,
    aligned: Vec<usize>,
    resampled: Option<Sampling>,
    input: ReadOptions,
    climate: Climate,
    archive: Option<Option<Vec<Store>>>,
    ranges: Vec<(View, Bounds)>,
    cloud_levels: levels::CloudLevels,
    retained: retained::Retained,
}

#[derive(PartialEq)]
struct Sampling {
    ids: Vec<usize>,
    spec: Resample,
    input: Option<[Stamp; 2]>,
    // 登録データの既定表示期間も、気候値を計算する期間とは独立。
    subset: bool,
}

impl Sampling {
    fn wrap(&self, c: &mut Catalog, options: &ReadOptions, reference: bool) -> Result<()> {
        c.fields = std::mem::take(&mut c.fields)
            .into_iter()
            .zip(&mut c.periods)
            .enumerate()
            .map(|(id, (source, period))| {
                if !self.ids.contains(&id) {
                    return Ok(source);
                }
                let input = if reference {
                    *period = 0..source.meta.nt();
                    None
                } else {
                    self.input
                };
                resample::wrap(source, period, self.spec, input, options.generation.clone())
            })
            .collect::<Result<_>>()?;
        Ok(())
    }
}

// 元ファイルの統計索引には時間間隔が含まれない。集計後の面はメモリ内だけで再利用する。
fn stats_cache(id: usize, sampling: Option<&Sampling>, input: &ReadOptions) -> Option<PathBuf> {
    if sampling.is_some_and(|s| s.ids.contains(&id)) {
        None
    } else {
        input.cache.clone()
    }
}
/// 大きな計算を中止できる単位。コールバックで進捗と世代を確認する。
pub type Check<'a> = dyn FnMut(usize, usize) -> Result<()> + 'a;

pub(crate) fn hostname() -> Result<String> {
    let mut name = [0_u8; 256];
    // SAFETY: gethostname は渡したバッファの長さを上限に書き込む。
    if unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let end = name.iter().position(|&x| x == 0).unwrap_or(name.len());
    let name = String::from_utf8_lossy(&name[..end]);
    Ok(name.strip_suffix(".local").unwrap_or(&name).into())
}

impl Engine {
    pub fn open(args: &[String], remote: bool, cache: Option<PathBuf>) -> Result<Self> {
        Self::open_checked(
            args,
            remote,
            ReadOptions {
                cache,
                ..Default::default()
            },
            &|| Ok(()),
        )
    }
    pub(crate) fn open_checked(
        args: &[String],
        remote: bool,
        input: ReadOptions,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<Self> {
        Self::build(args, remote, input, None, check)
    }

    /// 新しい入力が確定するまで、使用中の先読み先を変更しない。
    pub(crate) fn activate(&mut self, ahead: &crate::cloud::Ahead) {
        ahead.adopt(&self.input.ahead);
        self.input.ahead = ahead.clone();
    }

    /// 変数を重ねるたびに背景の緯度帯や断面を取り直さない。
    /// check_extension で変数順と座標を確認し、読み取り元は新しいセッションを使う。
    pub(crate) fn reuse_cloud_planes(&mut self, previous: &mut Self) {
        if self.resampled == previous.resampled && self.input.ahead.extends(&previous.input.ahead) {
            for (new, old) in self.stores.iter_mut().zip(&mut previous.stores) {
                new.take_planes(old);
            }
        }
    }

    /// 既存の図・履歴が指す変数番号と軸、追加した変数がすべて有効か確認する。
    pub(crate) fn check_extension(&self, old: &Description) -> Result<()> {
        let next = &self.info;
        ensure!(
            next.fields.len() > old.fields.len(),
            "追加できる変数がありません。\n{}",
            next.warnings.join("\n")
        );
        ensure!(
            next.sources.starts_with(&old.sources)
                && old.fields.iter().zip(&next.fields).all(|(a, b)| {
                    a.name == b.name && a.units == b.units && catalog::compatible(a, b)
                }),
            "追加前の変数と座標を保持できません。元の入力を確認してください"
        );
        if self.args[0] == "-d"
            && let catalog::Inventory::Dataset { vars, .. } = &next.inventory
        {
            for key in self.args[1].split(',') {
                let name = vars.iter().find(|(k, _)| k == key).map_or(key, |(_, n)| n);
                ensure!(
                    next.fields.iter().any(|m| m.name == name),
                    "変数 {name} が見つかりません。\n{}",
                    next.warnings.join("\n")
                );
            }
        }
        Ok(())
    }

    fn build(
        args: &[String],
        remote: bool,
        input: ReadOptions,
        view: Option<&View>,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<Self> {
        let (mut c, inventory) = catalog::open_checked(args, check, &input)?;
        let ids = view.map(View::coordinates).unwrap_or_default();
        ensure!(
            ids.iter().all(|&id| id < c.fields.len()),
            "変数が見つかりません"
        );
        // 時刻をまとめた後では、元の標本が異なる系列も同じ軸に見える。
        // 画面側と同じ順に、先に重ね描きの共通時刻・共通層を確定する。
        let mut aligned = vec![];
        if ids.len() > 1
            && ids[1..].iter().any(|&i| {
                !catalog::compatible(&c.fields[ids[0]].meta, &c.fields[i].meta)
                    || c.periods[ids[0]] != c.periods[i]
            })
        {
            if let Some(v) = view {
                c.match_grid(&v.shared)?;
            }
            catalog::align_catalog(&mut c, &ids)?;
            aligned = ids.clone();
        }
        let resampled = view.and_then(|v| {
            v.resample.map(|spec| Sampling {
                subset: v.resample_input.is_some()
                    || ids
                        .iter()
                        .any(|&i| c.periods[i].len() != c.fields[i].meta.nt()),
                ids,
                spec,
                input: v.resample_input,
            })
        });
        if let Some(sampling) = &resampled {
            sampling.wrap(&mut c, &input, false)?;
        }
        let Catalog {
            mut fields,
            periods,
            warnings,
        } = c;
        let areas = fields
            .iter_mut()
            .map(|s| std::mem::take(&mut s.meta.area))
            .collect();
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut revision = DefaultHasher::new();
        let mut seen = std::collections::HashSet::new();
        for path in fields.iter().flat_map(|f| &f.paths) {
            if seen.insert(path) {
                check()?;
                path.hash(&mut revision);
                crate::store::signature(path)?.hash(&mut revision);
            }
        }
        let info = Description {
            inventory,
            revision: revision.finish(),
            fields: fields
                .iter()
                .zip(&periods)
                .map(|(s, p)| opened(&s.meta, p.clone()))
                .collect(),
            sources: fields
                .iter()
                .map(|s| {
                    if s.paths.is_empty() && crate::cloud::requested(args) {
                        return crate::cloud::display_source();
                    }
                    let mut path = s
                        .paths
                        .first()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    if s.paths.len() > 1 {
                        path.push_str(&format!("  (+{})", s.paths.len() - 1))
                    }
                    path
                })
                .collect(),
            cwd: std::env::current_dir()?,
            host: if remote { hostname()? } else { String::new() },
            registered: catalog::registered().unwrap_or_default(),
            warnings,
            remote,
        };
        let stores = fields
            .into_iter()
            .enumerate()
            .map(|(i, s)| Store::new(s, stats_cache(i, resampled.as_ref(), &input)))
            .collect();
        Ok(Self {
            info,
            stores,
            areas,
            cached_layers: Default::default(),
            checked_axes: None,
            full: periods.clone(),
            periods,
            limited: None,
            args: args.to_owned(),
            input,
            aligned,
            resampled,
            climate: Climate::default(),
            archive: None,
            ranges: vec![],
            cloud_levels: Default::default(),
            retained: Default::default(),
        })
    }

    // 各変数の元の期間は、重ね描きをやめたときに復元する。
    pub(crate) fn prepare(&mut self, v: &View) -> Result<()> {
        let ids = v.coordinates();
        ensure!(
            ids.iter().all(|&i| i < self.info.fields.len())
                && v.layers().iter().all(|id| ids.contains(id))
                && v.analysis.partner().is_none_or(|id| ids.contains(&id)),
            "変数が見つかりません"
        );
        let limited = v.time_limits.map(|ab| (ids.clone(), ab));
        let same_sampling = self.resampled.as_ref().map(|s| (&s.ids, s.spec, s.input))
            == v.resample.map(|s| (&ids, s, v.resample_input));
        let same_axes = same_sampling
            && self.limited == limited
            && self
                .checked_axes
                .as_ref()
                .is_some_and(|(prev, wind)| *prev == ids && *wind == v.wind);
        if !same_axes {
            self.checked_axes = None;
        }
        if self.limited != limited && self.limited.is_some() {
            self.periods.clone_from(&self.full);
            for (i, s) in self.stores.iter().enumerate() {
                self.info.fields[i] = opened(&s.meta, self.full[i].clone());
            }
            self.limited = None;
            self.cloud_levels = Default::default();
        }
        if !same_sampling
            || self.aligned != ids && !self.aligned.is_empty()
            || !same_axes
                && ids.len() > 1
                && ids.iter().any(|&i| {
                    i != v.var
                        && !catalog::compatible(&self.info.fields[v.var], &self.info.fields[i])
                })
        {
            self.flush()?;
            let mut next = Self::build(
                &self.args,
                self.info.remote,
                ReadOptions {
                    ahead: Default::default(),
                    ..self.input.clone()
                },
                Some(v),
                &|| Ok(()),
            )?;
            next.activate(&self.input.ahead);
            *self = next;
        }
        if self.limited != limited
            && let Some((ids, [a, b])) = &limited
        {
            self.info.limit(v)?;
            for &i in ids {
                let first = self.full[i].start;
                self.periods[i] = first + a..first + b + 1;
            }
            self.limited = limited;
            self.cloud_levels = Default::default();
        }
        self.validate(v, same_axes)?;
        if !same_axes {
            self.checked_axes = Some((ids, v.wind));
        }
        // 表示していない変数の分まで予算を均等に割ると、全時刻の集計直後に
        // 最初の面を追い出す。風の両成分も表示側と同じ配列を共有できる。
        let layers = input_layers(v);
        // 通常の地図で先読みした面は表示側からも参照できる。読み込み側では
        // カーソル照会や近傍への移動に使う分だけを残す。集計時は広く確保する。
        let mut total =
            if plain_map(v) && v.op == Operation::Raw && !v.filters.active() && self.quick_scale(v)
            {
                48
            } else if layers.len() > 1 {
                320
            } else {
                192
            } * 1024
                * 1024;
        // 隣接コマでも使う時間フィルターの窓を、収まる場合だけ残す。
        if crate::cloud::requested(&self.args)
            && plain_map(v)
            && v.op == Operation::Raw
            && let Some(filter) = &v.filters.time
        {
            let radius = crate::filter::time::hourly_radius(filter);
            let window = self.info.fields[v.var]
                .nt()
                .min(radius.saturating_mul(2).saturating_add(1));
            let bytes = window.saturating_mul(layers.len() * crate::cloud::PLANE_BYTES);
            if bytes <= crate::runtime::time_cache_limit() {
                total = total.max(bytes);
            }
        }
        if self.cached_layers.0 != layers || self.cached_layers.1 != total {
            for (id, store) in self.stores.iter_mut().enumerate() {
                store.set_budget(if layers.contains(&id) {
                    total / layers.len()
                } else {
                    0
                });
            }
            self.cached_layers = (layers, total);
        }
        if v.op != Operation::Raw && self.archive.is_none() {
            // 共通時刻に絞った表示用 Reader には、ほかの変数だけが欠けた日がない。
            // 気候値は変数ごとの全時刻で作り、風の2成分だけは Cycle で再び交差を取る。
            let mut reference = catalog::open_reference(&self.args)?;
            if reference.is_none()
                && (!self.aligned.is_empty() || self.resampled.as_ref().is_some_and(|s| s.subset))
            {
                // 表示用の先読み先は参照用の Reader で上書きしない。
                let options = ReadOptions {
                    ahead: Default::default(),
                    ..self.input.clone()
                };
                reference = Some(catalog::open_checked(&self.args, &|| Ok(()), &options)?.0);
            }
            self.archive = Some(if let Some(mut cat) = reference {
                cat.match_grid(&v.shared)?;
                if let Some(sampling) = &self.resampled {
                    sampling.wrap(&mut cat, &self.input, true)?;
                }
                let n = cat.fields.len();
                let stores = cat
                    .climate_fields(&self.info.fields)?
                    .into_iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let mut store =
                            Store::new(s, stats_cache(i, self.resampled.as_ref(), &self.input));
                        store.set_budget(96 * 1024 * 1024 / n);
                        store
                    })
                    .collect();
                Some(stores)
            } else {
                None
            });
        }
        Ok(())
    }
    pub fn dims(&self, v: &View) -> [Dimension; 2] {
        Self::dimensions(v, &self.info.fields[v.var])
    }
    fn dimensions(v: &View, m: &crate::model::Meta) -> [Dimension; 2] {
        v.axes.map(|a| Dimension {
            axis: a,
            // 折れ線では1行に全時刻を保持し、縦座標は作図時に物理量から求める。
            values: if v.series && a == Axis::Z {
                vec![m.levels.get(v.z).copied().unwrap_or(0.)]
            } else {
                a.coords(m)
            },
            cyclic: a == Axis::Lon && m.cyclic,
            bounds: match a {
                Axis::Lon => m.bounds_lon.clone(),
                Axis::Lat => m.bounds_lat.clone(),
                Axis::Z if v.series => vec![],
                Axis::Z => m.bounds_z.clone(),
                Axis::Time => m.bounds_time.clone(),
            },
        })
    }
    /// 隣の層を先読みしても、表示中の層は空き容量を超えて追い出さない。
    pub(crate) fn prefetch(
        &mut self,
        v: &View,
        plot: Option<crate::render::Size>,
        check: &mut Check<'_>,
    ) -> Result<Frame> {
        for store in &mut self.stores {
            store.set_prefetch(true);
        }
        self.retained.prefetch = true;
        let result = self.frame_for(v, plot, check);
        self.retained.prefetch = false;
        for store in &mut self.stores {
            store.set_prefetch(false);
        }
        result
    }
    pub(crate) fn prefetch_cached(
        &mut self,
        v: &View,
        plot: Option<crate::render::Size>,
        check: &mut Check<'_>,
    ) -> Result<Frame> {
        // 先読みから新しい統計・期間・変数の準備を始めない。
        let key = stats_key(v);
        ensure!(
            crate::cloud::requested(&self.args)
                && !v.filters.active()
                && self
                    .info
                    .fields
                    .get(v.var)
                    .is_some_and(|m| crate::stream::eligible(v, m))
                && self.ranges.iter().any(|(k, _)| k == &key),
            "描画条件を準備していません"
        );
        self.prefetch(v, plot, check)
    }

    pub fn frame(&mut self, v: &View, check: &mut Check<'_>) -> Result<Frame> {
        self.frame_for(v, None, check)
    }
    fn wind_band(&self, v: &View) -> Option<(Range<usize>, [usize; 2])> {
        let pair = v.wind?;
        if crate::cloud::requested(&self.args)
            && crate::stream::eligible(v, self.info.fields.get(v.var)?)
        {
            return Some((self.input.ahead.wind_rows(v)?, pair));
        }
        None
    }
    pub(crate) fn uses_partial_display(&self, v: &View) -> bool {
        let regional = self
            .info
            .fields
            .get(v.var)
            .is_some_and(|m| regional_rows(v, m).is_some());
        let wind =
            self.ranges.iter().any(|(key, _)| key == &stats_key(v)) && self.wind_band(v).is_some();
        crate::cloud::requested(&self.args) && (regional || wind)
    }
    fn region_layers(
        &mut self,
        v: &View,
        (rows, vars): &(Range<usize>, [usize; 2]),
    ) -> Result<Vec<Layer>> {
        raw_layers_in_band(
            &mut self.stores,
            &self.periods,
            &v.layers(),
            v.t,
            v.z,
            true,
            Some((rows, vars)),
        )
    }
    pub(crate) fn probe(
        &mut self,
        v: &View,
        point: [usize; 2],
        check: &mut Check<'_>,
    ) -> Result<crate::stream::Tile> {
        use crate::stream::Tile;
        if let Some(filter) = &v.filters.time
            && v.filters.space == Default::default()
            && crate::cloud::requested(&self.args)
            && plain_map(v)
            && v.op == Operation::Raw
        {
            self.prepare(v)?;
            let m = &self.info.fields[v.var];
            if crate::stream::eligible(v, m) && self.retains_time_window(v) {
                return Tile::filtered(v, point, [m.nx(), m.ny()], |indices| {
                    let mut frame = Frame {
                        view: v.clone(),
                        layers: self.filtered_map(v, filter, check, |_| Some(indices))?,
                        ..Default::default()
                    };
                    crate::units::apply(&self.info.fields, &mut frame)?;
                    Ok(frame.layers)
                });
            }
        }
        if crate::cloud::requested(&self.args)
            && let Some(m) = self.info.fields.get(v.var)
            && let Some(rows) = regional_rows(v, m)
            && rows.contains(&point[usize::from(v.axes[1] == Axis::Lat)])
        {
            self.prepare(v)?;
            check(0, 1)?;
            let mut frame = Frame {
                view: v.clone(),
                dims: self.dims(v),
                layers: self.values(v, check)?,
                ..Default::default()
            };
            crate::units::apply(&self.info.fields, &mut frame)?;
            return Tile::new(&frame, point);
        }
        if let Some(band) = self.wind_band(v)
            && band.0.contains(&point[1])
        {
            self.prepare(v)?;
            check(0, 1)?;
            let mut frame = Frame {
                view: v.clone(),
                dims: self.dims(v),
                layers: self.region_layers(v, &band)?,
                ..Default::default()
            };
            crate::units::apply(&self.info.fields, &mut frame)?;
            return Tile::from_rows(&frame, point, band.0);
        }
        Tile::new(&self.frame(v, check)?, point)
    }
    pub(crate) fn frame_for(
        &mut self,
        v: &View,
        plot: Option<crate::render::Size>,
        check: &mut Check<'_>,
    ) -> Result<Frame> {
        let mut frame = self.frame_source(v, plot, check)?;
        crate::units::apply(&self.info.fields, &mut frame)?;
        crate::preset::apply_scale(&mut frame)?;
        Ok(frame)
    }

    pub(crate) fn frame_source(
        &mut self,
        v: &View,
        plot: Option<crate::render::Size>,
        check: &mut Check<'_>,
    ) -> Result<Frame> {
        self.prepare(v)?;
        crate::units::validate(&self.info.fields[v.var], v)?;
        check(0, 1)?;
        let mut frame = Frame {
            view: v.clone(),
            dims: self.dims(v),
            ..Default::default()
        };
        let dims = &frame.dims;
        let key = stats_key(v);
        let cached = self
            .ranges
            .iter()
            .find(|(k, _)| k == &key)
            .map(|(_, b)| b.clone());
        // 基準の色範囲・風速を確定済みの表示専用地図では、既存の風専用
        // ストリップを使う。主変数の地域面は `values` 側で形状を保つ。
        let strip = plot
            .filter(|_| cached.is_some() && !regional_display(v))
            .and_then(|size| self.wind_band(v).map(|band| (size, band)));
        let layers = if let Some(size) = plot
            && cached.is_some()
            && let Some(pair) = v.wind
            && let Some(filter) = &v.filters.time
            && v.filters.space == Default::default()
            && crate::stream::eligible(v, &self.info.fields[v.var])
            && self.fitting_time_radius(v).is_some()
        {
            // 時間処理と点の抽出は交換できる。基準風速の決定と保存には全点を使う。
            let display = crate::stream::Display::for_map(&frame, size)?;
            let layers = self.filtered_map(v, filter, check, |id| {
                pair.contains(&id).then_some(display.wind.as_slice())
            })?;
            frame.display = Some(display);
            layers
        } else if let Some((_, band)) = &strip {
            self.region_layers(v, band)?
        } else {
            // 保存・照会は全球面を要求する。描画だけは、条件を満たす
            // ARCO の地図・断面で緯度帯の外側を NaN にした全面配列を使える。
            self.frame_values(v, check, plot.is_some())?
        };
        let bounds = if let Some(b) = cached {
            b
        } else {
            let b = if self.quick_scale(v) {
                self.sample_range(v, dims, &layers, check)?
            } else {
                let b = self.scan(v, dims, &layers, check)?;
                self.flush()?;
                b
            };
            self.remember_bounds(key, b.clone());
            b
        };
        frame.layers = layers;
        bounds.apply(&mut frame);
        if let Some((size, (rows, _))) = strip {
            crate::stream::sample_wind(&mut frame, size, rows.start)?;
        }
        Ok(frame)
    }

    pub(crate) fn remember_bounds(&mut self, key: View, b: Bounds) {
        // 最初の時刻が全欠測なら、初めて有効な面に来るまで確定しない。
        if (!b.sampled || b.stats.iter().all(|s| s.count > 0))
            && !self.ranges.iter().any(|(k, _)| *k == key)
        {
            if self.ranges.len() >= 256 {
                self.ranges.remove(0);
            }
            self.ranges.push((key, b));
        }
    }
    fn fitting_time_radius(&self, v: &View) -> Option<usize> {
        let filter = v.filters.time.as_ref()?;
        if !plain_map(v)
            || v.op != Operation::Raw
            || !self.quick_scale(v)
            || !crate::cloud::requested(&self.args)
        {
            return None;
        }
        let r = crate::filter::time::hourly_radius(filter);
        let nt = self.info.fields[v.var].nt();
        let max_steps = nt.min(r.saturating_mul(2).saturating_add(1));
        let (ids, total) = &self.cached_layers;
        (max_steps.saturating_mul(ids.len() * crate::cloud::PLANE_BYTES) <= *total).then_some(r)
    }

    // 次のコマで重複分を再取得しないと保証できる場合だけ、表示側に知らせる。
    pub(crate) fn retains_time_window(&self, v: &View) -> bool {
        let Some(r) = self.fitting_time_radius(v) else {
            return false;
        };
        let nt = self.info.fields[v.var].nt();
        self.cached_layers.0.iter().all(|&id| {
            let offset = self.periods[id].start;
            let start = offset + v.t.saturating_sub(r);
            let end = offset + nt.min(v.t.saturating_add(1).saturating_add(r));
            self.stores[id].has_window(start..end, v.z)
        })
    }

    fn filtered_map<'a>(
        &mut self,
        v: &View,
        filter: &crate::filter::TimeFilter,
        check: &mut Check<'_>,
        points: impl Fn(usize) -> Option<&'a [u32]>,
    ) -> Result<Vec<Layer>> {
        let cloud = crate::cloud::requested(&self.args);
        let ids = v.layers();
        let fields = &self.info.fields;
        // リサンプリング後は ARCO の毎時値に固定せず、表示中の時間軸を検査する。
        let window = crate::filter::time::Window::new(
            filter,
            &fields[v.var],
            v.t,
            cloud && v.resample.is_none(),
        )?;
        let keep = window.fits(self.cached_layers.1 / ids.len());
        if keep {
            // 先に重なる面を保護する。ARCO に足りない時刻だけ、変数間で取得を並行する。
            let times = window.times();
            let mut missing = vec![false; times.len()];
            for &id in &ids {
                self.stores[id].keep_window(
                    self.periods[id].start + times.start,
                    v.z,
                    &mut missing,
                );
            }
            if cloud && ids.len() > 1 {
                let count = times.len();
                for (i, (t, need)) in times.zip(missing).enumerate() {
                    if need {
                        check(i, count)?;
                        raw_layers(&mut self.stores, &self.periods, &ids, t, v.z, true)?;
                    }
                }
            }
        }
        ids.into_iter()
            .map(|id| {
                let read = |s| {
                    let t = self.periods[id].start + s;
                    if cloud {
                        self.stores[id].read_for_display(t, v.z)
                    } else {
                        self.stores[id].read(t, v.z)
                    }
                };
                let values = if let Some(indices) = points(id) {
                    debug_assert_eq!(v.filters.space, Default::default());
                    window.apply_at(read, check, keep, Some(indices))?
                } else {
                    let all = window.apply(read, check, keep)?;
                    v.filters.apply_space(&all, &fields[id], v.t, check)?
                };
                Ok(Layer {
                    var: id,
                    values,
                    ..Default::default()
                })
            })
            .collect()
    }
    fn values(&mut self, v: &View, check: &mut Check<'_>) -> Result<Vec<Layer>> {
        // 統計走査用の別時刻・別層で表示中の断面を追い出さない。
        self.values_mode(v, check, true, false)
    }
    fn values_mode(
        &mut self,
        v: &View,
        check: &mut Check<'_>,
        partial_plot: bool,
        retain: bool,
    ) -> Result<Vec<Layer>> {
        if let Some(layers) = self.retained.get(v, &self.info.fields[v.var]) {
            return Ok(layers);
        }
        let layers = if let Some(filter) = &v.filters.time
            && v.filter_after_slice()
        {
            // 領域平均では欠測により有効範囲が変わるので、先にフィルターをかける。
            let mut raw = v.clone();
            raw.filters.time = None;
            let mut layers = self.values_mode(&raw, check, false, retain)?;
            for layer in &mut layers {
                crate::filter::time::section(
                    filter,
                    &self.info.fields[layer.var],
                    v.axes[0] == Axis::Time,
                    std::sync::Arc::make_mut(&mut layer.values).as_mut_slice(),
                    check,
                )?;
            }
            layers
        } else {
            self.compute_values(v, check, partial_plot)?
        };
        if retain {
            self.retained.put(v, &layers);
        }
        Ok(layers)
    }
    fn compute_values(
        &mut self,
        v: &View,
        check: &mut Check<'_>,
        partial_plot: bool,
    ) -> Result<Vec<Layer>> {
        let direct = horizontal(v);
        if direct
            && !v.analysis.derived()
            && v.op == Operation::Raw
            && let Some(filter) = &v.filters.time
        {
            return self.filtered_map(v, filter, check, |_| None);
        }
        let fields = &self.info.fields;
        let m = &fields[v.var];
        let stores = &mut self.stores;
        let climate = &mut self.climate;
        let periods = &self.periods;
        let archive = &mut self.archive;
        // 収束・発散・回転は共通の標本から求めた風の2成分を使い、結果だけを表示する。
        let vector = v.analysis.partner().map(|id| View {
            wind: Some([v.var, id]),
            analysis: Analysis::None,
            ..v.clone()
        });
        let input = vector.as_ref().unwrap_or(v);
        let ids = input.layers();
        // 時系列・時間断面は、各時刻から表示に必要な値だけを残す。
        if v.varies(Axis::Time)
            && v.op == Operation::Raw
            && !v.analysis.derived()
            && !v.filters.active()
            && v.resample.is_none()
            && ids.len() == 1
        {
            let times = periods[v.var].clone();
            if v.series
                && let [Pick::Point(x), Pick::Point(y), Pick::Point(z)] =
                    [Axis::Lon, Axis::Lat, Axis::Z].map(|a| v.pick(a))
            {
                if let Some(values) = stores[v.var].point_series(times, [x, y, z], check)? {
                    return Ok(vec![Layer {
                        var: v.var,
                        values,
                        ..Default::default()
                    }]);
                }
            } else if let Some(layer) =
                stores[v.var].time_section(v, m, &self.areas[v.var], times, check)?
            {
                return Ok(vec![layer]);
            }
        }
        let cloud = crate::cloud::requested(&self.args);
        let rows = if cloud
            && v.resample.is_none()
            && !v.analysis.derived()
            && v.op == Operation::Raw
            && !v.filters.active()
        {
            let fixed = (!v.varies(Axis::Lat)).then(|| {
                let lat = v.pick(Axis::Lat);
                lat.first()..lat.last() + 1
            });
            fixed
                .filter(|r| r.len() < m.ny())
                .or_else(|| partial_plot.then(|| regional_rows(v, m)).flatten())
        } else {
            None
        };
        // 進捗は選んだ時刻と層の組み合わせで数える。アーカイブ内の通し番号は使わない。
        let count = v.plane_count(m);
        // 時間平均・積分で必要な次の面だけを、加算順を変えずに先読みする。
        let mut sequence = if ids.len() == 1
            && !cloud
            && v.resample.is_none()
            && v.op == Operation::Raw
            && !v.filters.active()
            && (!v.analysis.derived()
                || matches!(
                    v.analysis,
                    Analysis::Integral {
                        axis: Axis::Time,
                        ..
                    }
                ))
            && !v.varies(Axis::Time)
            && let Pick::Mean(a, b) = v.pick(Axis::Time)
        {
            let start = periods[v.var].start;
            crate::store::sequence::Sequence::new(start + a..start + b + 1, m.nx() * m.ny())
        } else {
            None
        };
        let mut read_input = |t: usize, z: usize, done: usize| {
            check(done, count)?;
            if let Some(seq) = &mut sequence {
                let values =
                    seq.read(&mut stores[v.var], periods[v.var].start + t, z, &mut || {
                        check(done, count)
                    })?;
                return Ok(vec![Layer {
                    var: v.var,
                    values,
                    ..Default::default()
                }]);
            }
            if v.op == Operation::Raw && !v.filters.active() {
                raw_layers_in_band(
                    stores,
                    periods,
                    &ids,
                    t,
                    z,
                    cloud,
                    rows.as_ref().map(|r| (r, ids.as_slice())),
                )
            } else if v.op == Operation::Raw {
                ids.iter()
                    .map(|&id| {
                        let plane = |s| stores[id].read(periods[id].start + s, z);
                        let values = v.filters.apply(plane, &fields[id], t, check)?;
                        Ok(Layer {
                            var: id,
                            values,
                            ..Default::default()
                        })
                    })
                    .collect::<Result<Vec<_>>>()
            } else {
                let when = *m.times.get(t).context("気候値には時刻軸が必要です")?;
                let (data, mut observed) = match archive.as_mut().and_then(Option::as_deref_mut) {
                    Some(reference) => (reference, v.resample.map(|_| stores.as_mut_slice())),
                    None => (stores.as_mut_slice(), None),
                };
                // 断面や平均では、各面に含まれる年数で全体のカウンターを戻さない。
                let check = &mut |i, n| {
                    if count > 1 {
                        check(done, count)
                    } else {
                        check(i, n)
                    }
                };
                let mut layers = climate.evaluate_with_observations(
                    data,
                    observed.as_deref_mut(),
                    input,
                    when,
                    z,
                    check,
                )?;
                if v.filters.active() {
                    // 各時刻の気候値・偏差を先に計算し、欠測を保持したまま
                    // 元の水平面でフィルターをかける。年数は対象時刻の有効年数。
                    let progress = std::cell::RefCell::new(&mut *check);
                    for layer in &mut layers {
                        let mut update = |i, n| progress.borrow_mut()(i, n);
                        let plane = |s: usize| {
                            if s == t {
                                return Ok(layer.values.clone());
                            }
                            let mut values = climate.evaluate_with_observations(
                                data,
                                observed.as_deref_mut(),
                                input,
                                m.times[s],
                                z,
                                &mut **progress.borrow_mut(),
                            )?;
                            let at = values
                                .iter()
                                .position(|l| l.var == layer.var)
                                .context("気候値の変数が見つかりません")?;
                            Ok(values.swap_remove(at).values)
                        };
                        layer.values =
                            v.filters.apply(plane, &fields[layer.var], t, &mut update)?;
                    }
                }
                Ok(layers)
            }
        };
        let mut done = 0;
        let mut read = |t, z| {
            let current = done;
            done += 1;
            // 断面や領域平均に切り出す前に元の格子で微分する。隣接面は進捗に重複計上しない。
            if v.analysis.derived() && !matches!(v.analysis, Analysis::Integral { .. }) {
                crate::analysis::differentiate(v, fields, t, z, &mut |t, z| {
                    read_input(t, z, current)
                })
            } else {
                read_input(t, z, current)
            }
        };
        if direct && rows.is_none() {
            read(v.t, v.z)
        } else if let Some(rows) = &rows {
            crate::reduce::slice_rows(v, fields, &self.areas, rows.clone(), &mut read)
        } else {
            crate::reduce::slice(v, fields, &self.areas, &mut read)
        }
    }

    // 領域の調整には現在の面を使う。小さな入力を全域で開くときは従来どおり全時刻を集計する。
    fn quick_scale(&self, v: &View) -> bool {
        quick_scale(v, &self.info.fields[v.var])
    }

    fn sample_range(
        &mut self,
        v: &View,
        dims: &[Dimension; 2],
        current: &[Layer],
        check: &mut Check<'_>,
    ) -> Result<Bounds> {
        let mut bounds = Bounds {
            stats: vec![Stats::default(); current.len()],
            samples: vec![Vec::new(); current.len()],
            sampled: true,
            ..Default::default()
        };
        let shift = crate::units::wind_shift(&self.info.fields, v)?;
        let region = v
            .range_region
            .map(|r| dims.each_ref().map(|d| contributing_indices(d, r)));
        // 全域を同じ条件で開き直した場合は、従来どおり先頭の実値を基準にする。
        if region.is_none()
            && v.range_at.is_none()
            && v.t > 0
            && v.op == Operation::Raw
            && plain_map(v)
            && !v.filters.active()
        {
            let mut first = v.clone();
            crate::commands::at(&mut first, &self.info.fields[v.var], Axis::Time, 0)?;
            bounds.add(&first, dims, &self.values(&first, check)?, None, shift);
        }
        if bounds.stats.iter().any(|s| s.count == 0) {
            bounds.add(v, dims, current, region.as_ref(), shift);
        }
        bounds.finish_estimate(&self.info.fields, v, current);
        Ok(bounds)
    }

    fn scan(
        &mut self,
        v: &View,
        dims: &[Dimension; 2],
        current: &[Layer],
        check: &mut Check<'_>,
    ) -> Result<Bounds> {
        let mut bounds = Bounds {
            stats: vec![Stats::default(); current.len()],
            ..Default::default()
        };
        let m = &self.info.fields[v.var];
        let shift = crate::units::wind_shift(&self.info.fields, v)?;
        let at = |axis| {
            if v.axes.contains(&axis)
                || matches!(v.analysis, Analysis::Integral { axis: a, .. } if a == axis)
            {
                1
            } else {
                crate::commands::positions(v, m, axis).max(1)
            }
        };
        let nt = at(Axis::Time);
        let levels = if v.all_levels
            && !v.axes.contains(&Axis::Z)
            && !matches!(v.analysis, Analysis::Integral { axis: Axis::Z, .. })
        {
            0..at(Axis::Z)
        } else {
            v.z..v.z + 1
        };
        let count = nt * levels.len();
        let automatic = !v.exact_range && !v.all_levels;
        let cloud = crate::cloud::requested(&self.args);
        // リサンプリングの切替時に Store と層別統計を作り直すため、
        // 集計済みの水平面も同じ条件での range exact に再利用できる。
        let fast = (!automatic || !cloud)
            && horizontal(v)
            && !v.analysis.derived()
            && v.op == Operation::Raw
            && !v.filters.active()
            && v.range_region.is_none();
        if fast && cloud {
            return self.cloud_bounds(v, dims, levels, current, check);
        }
        if fast && !automatic && v.wind.is_none() {
            return self.scalar_bounds(current, nt, levels, check);
        }
        if automatic {
            if fast {
                // 短い時系列は時刻ごとの外れ値だけを除き、時刻間の変動幅を保つ。
                bounds.color_stats = vec![Stats::default(); current.len()];
            } else {
                bounds.samples = vec![Vec::new(); current.len()];
            }
        }
        let region = v
            .range_region
            .map(|r| dims.each_ref().map(|d| contributing_indices(d, r)));
        let order = if v.op == Operation::Raw {
            (0..nt).collect::<Vec<_>>()
        } else {
            crate::climate::scan_order(v, m, nt)
        };
        let mut done = 0;
        for z in levels {
            let mut point = v.clone();
            if z != v.z {
                crate::commands::at(&mut point, &self.info.fields[v.var], Axis::Z, z)?
            }
            for &t in &order {
                check(done, count)?;
                done += 1;
                if fast {
                    if let Some(pair) = v.wind {
                        // 風速には同じ点の u,v が必要。色の統計がある変数は読み直さない。
                        if t == v.t && z == v.z {
                            bounds.add_wind(v, dims, current, shift);
                        } else {
                            let mut ids = pair.to_vec();
                            for layer in current {
                                let id = layer.var;
                                if !pair.contains(&id)
                                    && self.stores[id]
                                        .cached_stats(self.periods[id].start + t, z)?
                                        .is_none()
                                {
                                    ids.push(id);
                                }
                            }
                            let data =
                                raw_layers(&mut self.stores, &self.periods, &ids, t, z, false)?;
                            bounds.add_wind(v, dims, &data, shift);
                        }
                    }
                    for (i, layer) in current.iter().enumerate() {
                        let id = layer.var;
                        let at = self.periods[id].start + t;
                        if automatic {
                            let (stats, color) =
                                self.stores[id].color_stats(at, z, Bounds::plane_color)?;
                            bounds.stats[i].merge(stats);
                            bounds.color_stats[i].merge(color);
                        } else {
                            bounds.stats[i].merge(self.stores[id].stats(at, z)?);
                        }
                    }
                    continue;
                }
                if nt > 1 {
                    crate::commands::at(&mut point, &self.info.fields[v.var], Axis::Time, t)?
                }
                if (nt == 1 || t == v.t) && z == v.z {
                    bounds.add(v, dims, current, region.as_ref(), shift);
                } else {
                    let values = self.values(&point, &mut |_, _| check(done - 1, count))?;
                    bounds.add(v, dims, &values, region.as_ref(), shift);
                }
            }
        }
        if automatic && !fast {
            bounds.robustify(v);
        }
        Ok(bounds)
    }
    fn validate(&self, v: &View, same_axes: bool) -> Result<()> {
        let fields = &self.info.fields;
        let m = fields.get(v.var).context("変数が選択されていません")?;
        ensure!(v.z < m.nz() && v.t < m.nt(), "時刻または層が範囲外です");
        if v.analysis.derived() {
            ensure!(
                v.wind.is_none() && v.overlay.is_none() && v.mode != crate::view::Mode::Wind,
                "解析結果の表示中は重ね描きできません。先に解析を解除してください"
            );
        }
        if let Some(id) = v.analysis.partner() {
            ensure!(
                fields
                    .get(id)
                    .is_some_and(|other| catalog::wind_pair(m, other)),
                "対応する東西風と南北風を選んでください"
            );
        }
        if let Analysis::Integral { axis, .. } = v.analysis {
            ensure!(
                !v.varies(axis) && matches!(v.pick(axis), Pick::Mean(..)),
                "積分する軸と範囲を指定してください"
            );
        }
        for i in v.layers() {
            let field = fields.get(i).context("変数が見つかりません")?;
            ensure!(
                same_axes || i == v.var || catalog::compatible(m, field),
                "重ねる変数の格子・軸が一致しません"
            );
        }
        if let Some([u, w]) = v.wind {
            let pair = fields
                .get(u)
                .zip(fields.get(w))
                .is_some_and(|(a, b)| v.wind_pair(a, b));
            ensure!(pair, "対応する水平風または鉛直風の組を選んでください")
        }
        ensure!(v.axes[0] != v.axes[1], "異なる2軸を選んでください");
        if v.series {
            ensure!(
                v.axes == [Axis::Time, Axis::Z] && !m.times.is_empty(),
                "時系列には時刻軸が必要です"
            );
        }
        for a in Axis::ALL {
            let n = match a {
                Axis::Time => m.nt(),
                Axis::Z => m.nz(),
                Axis::Lon => m.nx(),
                Axis::Lat => m.ny(),
            };
            let p = v.pick(a);
            ensure!(
                p.first() < n && p.last() < n,
                "{} の指定が範囲外です",
                a.name()
            );
        }
        Ok(())
    }
    pub fn clear_stats(&mut self) {
        self.retained = Default::default();
        for s in &mut self.stores {
            s.clear_stats()
        }
        self.ranges.clear();
        self.cloud_levels = Default::default();
        self.climate.clear();
        if let Some(Some(archive)) = &mut self.archive {
            for s in archive {
                s.clear_stats()
            }
        }
    }
    pub fn flush(&mut self) -> Result<()> {
        for s in &mut self.stores {
            s.flush()?
        }
        if let Some(Some(archive)) = &mut self.archive {
            for s in archive {
                s.flush()?
            }
        }
        Ok(())
    }
}

fn raw_layers(
    stores: &mut [Store],
    periods: &[Range<usize>],
    ids: &[usize],
    t: usize,
    z: usize,
    cloud: bool,
) -> Result<Vec<Layer>> {
    raw_layers_in_band(stores, periods, ids, t, z, cloud, None)
}
fn raw_layers_in_band(
    stores: &mut [Store],
    periods: &[Range<usize>],
    ids: &[usize],
    t: usize,
    z: usize,
    cloud: bool,
    band: Option<(&Range<usize>, &[usize])>,
) -> Result<Vec<Layer>> {
    let read = |id: usize, store: &mut Store| {
        let at = periods[id].start + t;
        if let Some((rows, vars)) = band
            && vars.contains(&id)
        {
            store.rows(at, z, rows.clone())
        } else if cloud {
            store.read_for_display(at, z)
        } else {
            store.read(at, z)
        }
    };
    if cloud && ids.len() > 1 {
        // 独立した HTTP 取得を重ねる。NetCDF/HDF5 の読み出しは直列に保つ。
        std::thread::scope(|scope| {
            let mut jobs = stores
                .iter_mut()
                .enumerate()
                .filter(|(id, _)| ids.contains(id))
                .map(|(id, store)| (id, scope.spawn(move || read(id, store))))
                .collect::<Vec<_>>();
            ids.iter()
                .map(|&id| {
                    let i = jobs
                        .iter()
                        .position(|(var, _)| *var == id)
                        .context("ERA5 変数がありません")?;
                    let values = jobs
                        .swap_remove(i)
                        .1
                        .join()
                        .map_err(|_| anyhow::anyhow!("ERA5 の取得が停止しました"))??;
                    Ok(Layer {
                        var: id,
                        values,
                        ..Default::default()
                    })
                })
                .collect()
        })
    } else {
        ids.iter()
            .map(|&id| {
                Ok(Layer {
                    var: id,
                    values: read(id, &mut stores[id])?,
                    ..Default::default()
                })
            })
            .collect()
    }
}

fn quick_scale(v: &View, m: &crate::model::Meta) -> bool {
    !v.exact_range
            && !v.all_levels
            && !v.varies(Axis::Time)
            && m.nt() > 1
            // 少数の集計区間でも、元の時刻列は長いことがある。
            && (v.resample.is_some()
                || v.range_region.is_some()
                || v.filters.active()
                || m.nt() > 12
                || m.nt()
                    .saturating_mul(m.nx())
                    .saturating_mul(m.ny())
                    .saturating_mul(input_layers(v).len())
                    > 512 * 1024)
}

fn horizontal(v: &View) -> bool {
    v.map() && !v.picks.iter().any(|p| matches!(p, Some(Pick::Mean(..))))
}

/// 元の面をそのまま使える地図。解析結果に入力値の統計や部分読みを流用しない。
fn plain_map(v: &View) -> bool {
    horizontal(v) && !v.analysis.derived() && v.resample.is_none()
}

fn input_layers(v: &View) -> Vec<usize> {
    let mut ids = v.layers();
    ids.extend(v.analysis.partner());
    ids
}

/// 表示用の ARCO 地図・緯度断面だけを、補間に必要な周囲の緯度行まで読む。
/// `reduce::slice_rows` が全球形状の面を作り、帯の外側は NaN のまま残す。
fn regional_rows(v: &View, m: &crate::model::Meta) -> Option<Range<usize>> {
    if !regional_display(v) || m.lat.len() <= 4 {
        return None;
    }
    let south = v.region[2].min(v.region[3]);
    let north = v.region[2].max(v.region[3]);
    let first = m.lat.partition_point(|&y| y < south).saturating_sub(2);
    let end = m
        .lat
        .partition_point(|&y| y <= north)
        .saturating_add(2)
        .min(m.lat.len());
    (first < end && end - first < m.lat.len()).then_some(first..end)
}

/// 選択した緯度帯だけで描画・色分けが完結する場合に限る。
/// 別の地域を基準に配色するときや全期間の集計時は、領域外も必要になる。
pub(crate) fn regional_display(v: &View) -> bool {
    let latitude_axis = if v.map() {
        horizontal(v) && v.projection == crate::projection::Projection::PlateCarree
    } else {
        !v.series && v.varies(Axis::Lat)
    };
    latitude_axis
        && v.resample.is_none()
        && !v.analysis.derived()
        && v.op == Operation::Raw
        && !v.filters.active()
        && !v.exact_range
        && !v.all_levels
        && v.range_region == Some(v.region)
        && (v.region[2] > -90. || v.region[3] < 90.)
}

/// 色と風の統計に影響する表示条件だけを残す。移動平均の長さは保持する。
pub(crate) fn stats_key(v: &View) -> View {
    let mut k = View {
        var: v.var,
        axes: v.axes,
        shared: v.shared.clone(),
        time_limits: v.time_limits,
        series: v.series,
        picks: v.picks,
        wind: v.wind,
        overlay: v.overlay,
        op: v.op,
        range_region: v.range_region,
        range_at: if v.exact_range || v.all_levels {
            None
        } else {
            v.range_at
        },
        all_levels: v.all_levels,
        exact_range: v.exact_range,
        filters: v.filters.clone(),
        analysis: v.analysis,
        resample: v.resample,
        resample_input: v.resample_input,
        ..Default::default()
    };
    if v.op != Operation::Raw {
        k.baseline = v.baseline;
        k.smooth = v.smooth;
    }
    if v.wind.is_some() {
        // 集計領域を固定したまま表示だけを動かしたときは、風速も再集計しない。
        if v.range_region.is_none() && (v.exact_range || v.all_levels) {
            k.region = v.region;
        }
        if v.transform.offset != 0. && v.wind.is_some_and(|pair| pair.contains(&v.var)) {
            k.transform = v.transform.clone();
        }
    }
    if !v.all_levels && !v.varies(Axis::Z) {
        k.z = v.z
    }
    for a in [Axis::Time, Axis::Z] {
        if (a == Axis::Time || v.all_levels)
            && let Pick::Mean(x, y) = v.pick(a)
        {
            k.picks[a as usize] = Some(Pick::Mean(0, y - x));
        }
    }
    k
}

/// 格子セルの塗りと、等値線の補間のどちらかに必要な標本を選ぶ。
/// 表示法を変えても色を保つため、同じ範囲を全時刻の集計に使う。
pub(crate) fn contributing_indices(d: &Dimension, region: [f64; 4]) -> Vec<usize> {
    let values = &d.values;
    let (lo, hi) = match d.axis {
        Axis::Lon => (region[0], region[1]),
        Axis::Lat => (region[2], region[3]),
        _ => return (0..values.len()).collect(),
    };
    let last = values.len() - 1;
    let mut indices = vec![];
    for (i, [mut a, mut b]) in crate::render::geometry::bounds(d).into_iter().enumerate() {
        if i > 0 {
            a = a.min(values[i - 1]);
        } else if d.cyclic {
            a = a.min(values[last] - 360.);
        }
        if i < last {
            b = b.max(values[i + 1]);
        } else if d.cyclic {
            b = b.max(values[0] + 360.);
        }
        let visible = if d.axis == Axis::Lon {
            let start = (a - lo).rem_euclid(360.);
            start < hi - lo || start + (b - a) > 360.
        } else {
            a < hi && b > lo
        };
        if visible {
            indices.push(i)
        }
    }
    indices
}

#[derive(Clone, Default, Debug, serde::Serialize, serde::Deserialize)]
pub struct Bounds {
    stats: Vec<Stats>,
    /// 色階級用の頑健な範囲。stats は実データの標本範囲として保持する。
    color_stats: Vec<Stats>,
    /// 初回表示の範囲だけで使う有限値の決定的な標本。全走査の統計には保持しない。
    samples: Vec<Vec<f64>>,
    sampled: bool,
    max: f64,
    sum: f64,
    count: u64,
    vertical_max: [f64; 2],
    vertical_sum: [f64; 2],
    vertical_count: [u64; 2],
}
impl Bounds {
    const SAMPLE_LIMIT: usize = 8192;

    fn apply(&self, frame: &mut Frame) {
        for (i, (layer, s)) in frame.layers.iter_mut().zip(&self.stats).enumerate() {
            layer.sampled = self.sampled;
            layer.trimmed = false;
            layer.min = s.min;
            layer.max = s.max;
            if let Some(color) = self.color_stats.get(i)
                && (self.sampled || color.min != s.min || color.max != s.max)
            {
                layer.trimmed = color.min > s.min || color.max < s.max;
                layer.color_min = Some(color.min);
                layer.color_max = Some(color.max);
            } else {
                layer.color_min = None;
                layer.color_max = None;
            }
        }
        frame.wind_max = self.max.sqrt();
        frame.wind_rms = (self.sum / self.count.max(1) as f64).sqrt();
        frame.vertical_max = self.vertical_max;
        frame.vertical_rms =
            [0, 1].map(|i| (self.vertical_sum[i] / self.vertical_count[i].max(1) as f64).sqrt());
    }

    fn finish_estimate(&mut self, fields: &[crate::model::Meta], v: &View, current: &[Layer]) {
        self.robustify(v);
        // 極値の時刻変化に余裕を持たせる。正のみの場に負の階級を作らない。
        for ((s, observed), layer) in self.color_stats.iter_mut().zip(&self.stats).zip(current) {
            // 発散型は基準面の極値を外向きに丸める。さらに余白を足すと両端の色が空く。
            if crate::color::diverging(&fields[layer.var], v) {
                continue;
            }
            // 外れ値を既に延長色に送った場合は、分布に合わせた範囲を保つ。
            if s.count > 0 && s.min == observed.min && s.max == observed.max {
                let pad = (s.max - s.min) * 0.12;
                s.min = if s.min >= 0. {
                    (s.min - pad).max(0.)
                } else {
                    s.min - pad
                };
                s.max = if s.max <= 0. {
                    (s.max + pad).min(0.)
                } else {
                    s.max + pad
                };
            }
        }
        self.max *= 1.15_f64.powi(2);
    }

    /// 外れ値があっても色階級を中心の分布に割り当てる。
    /// 元データの極値・表示値・演算結果は変更しない。
    fn robustify(&mut self, v: &View) {
        self.color_stats.clone_from(&self.stats);
        for (stats, mut values) in self
            .color_stats
            .iter_mut()
            .zip(std::mem::take(&mut self.samples))
        {
            Self::trim(stats, &mut values, v.filters.active());
        }
    }

    fn plane_color(plane: &[f32], mut stats: Stats) -> Stats {
        let mut values = Vec::new();
        Self::sample_plane(&mut values, plane, plane.len(), None);
        Self::trim(&mut stats, &mut values, false);
        stats
    }

    fn trim(stats: &mut Stats, values: &mut [f64], filtered: bool) {
        if values.len() < 64 {
            return;
        }
        values.sort_unstable_by(f64::total_cmp);
        // 2–98 %点を目安とする。専用階級のある降水強度などは描画時の固定境界が優先。
        let cut = values.len() / 50;
        let (lo, hi) = (values[cut], values[values.len() - 1 - cut]);
        // 通常の分布やゼロが支配的な場の階級はそのまま。長い裾だけを延長色に送る。
        let span = hi - lo;
        if span > 0. {
            // フィルター後の短いピークは残す。裾の判定には同じ分位点を使い、
            // 色範囲から除く候補は両端合わせて標本の 0.1%（少数なら各1点）まで。
            let tail = if filtered {
                (values.len() / 2000).max(1)
            } else {
                cut
            };
            if lo - stats.min > 0.5 * span {
                stats.min = values[tail];
            }
            if stats.max - hi > 0.5 * span {
                stats.max = values[values.len() - 1 - tail];
            }
        }
    }

    /// 格子全体に標本を配分する。地域の全格子点の添字配列は作らない。
    fn sample_plane(
        target: &mut Vec<f64>,
        values: &[f32],
        nx: usize,
        region: Option<&[Vec<usize>; 2]>,
    ) {
        let n = region.map_or(values.len(), |[cols, rows]| cols.len() * rows.len());
        let count = n.min(Self::SAMPLE_LIMIT);
        target.reserve(count);
        for k in 0..count {
            let start = k * n / count;
            let width = (k + 1) * n / count - start;
            // 標本間隔が経度数の約数でも同じ経度列だけを拾わない。
            let at = start + k.wrapping_mul(0x9e3779b9) % width;
            let i = region.map_or(at, |[cols, rows]| {
                rows[at / cols.len()] * nx + cols[at % cols.len()]
            });
            let value = values[i];
            if value.is_finite() {
                target.push(f64::from(value))
            }
        }
    }

    fn add(
        &mut self,
        v: &View,
        dims: &[Dimension; 2],
        layers: &[Layer],
        region: Option<&[Vec<usize>; 2]>,
        shift: Option<crate::units::Conversion>,
    ) {
        let nx = dims[0].values.len();
        // 大きな地図は風速と各成分の極値を同時に集計し、風速の総和の順序は保つ。
        if region.is_none()
            && v.wind.is_some()
            && layers.first().is_some_and(|l| l.values.len() >= 128 * 1024)
        {
            use rayon::prelude::*;
            let mut stats = std::mem::take(&mut self.stats);
            rayon::join(
                || self.add_wind(v, dims, layers, shift),
                || {
                    stats
                        .par_iter_mut()
                        .zip(layers)
                        .for_each(|(s, l)| s.merge(Stats::plane(&l.values)))
                },
            );
            self.stats = stats;
            if !self.samples.is_empty() {
                for (sample, layer) in self.samples.iter_mut().zip(layers) {
                    Self::sample_plane(sample, &layer.values, nx, None);
                }
            }
            return;
        }
        for (i, (layer, stats)) in layers.iter().zip(&mut self.stats).enumerate() {
            if let Some([cols, rows]) = region {
                for &j in rows {
                    for &i in cols {
                        stats.add(layer.values[j * nx + i].into())
                    }
                }
            } else {
                stats.merge(Stats::plane(&layer.values));
            }
            if !self.samples.is_empty() {
                Self::sample_plane(&mut self.samples[i], &layer.values, nx, region);
            }
        }
        self.add_wind(v, dims, layers, shift);
    }
    fn add_wind(
        &mut self,
        v: &View,
        dims: &[Dimension; 2],
        layers: &[Layer],
        shift: Option<crate::units::Conversion>,
    ) {
        let nx = dims[0].values.len();
        let inside = |i: usize, r: [f64; 4]| {
            dims.iter()
                .zip([i % nx, i / nx])
                .all(|(d, p)| match d.axis {
                    Axis::Lat => (r[2]..=r[3]).contains(&d.values[p]),
                    Axis::Lon => (d.values[p] - r[0]).rem_euclid(360.) <= r[1] - r[0],
                    _ => true,
                })
        };
        if let Some(pair) = v.wind {
            let [u, w] = pair.map(|var| {
                layers
                    .iter()
                    .find(|l| l.var == var)
                    .unwrap()
                    .values
                    .as_slice()
            });
            let wind_region = v
                .range_region
                .or_else(|| (v.exact_range || v.all_levels).then_some(v.region))
                .filter(|r| *r != crate::view::WORLD);
            for (i, (&x, &y)) in u.iter().zip(w).enumerate() {
                if x.is_finite() && y.is_finite() && wind_region.is_none_or(|r| inside(i, r)) {
                    let (x, y) = if v.vertical_section() {
                        // 断面では主変数の成分だけをシフトする。w/omega を
                        // 選んだときに水平 u/v へ加算値を流さない。
                        if v.var == pair[1] {
                            (x, shift.map_or(y, |c| c.value(y)))
                        } else {
                            (shift.map_or(x, |c| c.value(x)), y)
                        }
                    } else {
                        shift.map_or((x, y), |c| (c.value(x), c.value(y)))
                    };
                    if v.vertical_section() {
                        for (slot, value) in [x, y].into_iter().enumerate() {
                            let value = f64::from(value).abs();
                            self.vertical_max[slot] = self.vertical_max[slot].max(value);
                            self.vertical_sum[slot] += value * value;
                            self.vertical_count[slot] += 1;
                        }
                    } else {
                        let squared = f64::from(x).powi(2) + f64::from(y).powi(2);
                        self.max = self.max.max(squared);
                        self.sum += squared;
                        self.count += 1;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn regional_map_rows_have_halo_and_distinct_range_keys() -> Result<()> {
    let meta = crate::model::Meta {
        lat: (0..721).map(|i| -90. + i as f64 * 0.25).collect(),
        ..Default::default()
    };
    let view = View {
        region: [120., 160., 20., 50.],
        range_region: Some([120., 160., 20., 50.]),
        ..View::default()
    };
    assert_eq!(regional_rows(&view, &meta), Some(438..563));
    let mut section = view.clone();
    for axes in [
        [Axis::Lat, Axis::Z],
        [Axis::Z, Axis::Lat],
        [Axis::Lat, Axis::Time],
    ] {
        section.axes = axes;
        assert_eq!(regional_rows(&section, &meta), Some(438..563));
    }
    section.range_region = None;
    assert_eq!(regional_rows(&section, &meta), None);
    section.range_region = Some(section.region);
    section.exact_range = true;
    assert_eq!(regional_rows(&section, &meta), None);
    assert_ne!(
        stats_key(&view),
        stats_key(&View {
            region: [120., 160., 10., 50.],
            range_region: Some([120., 160., 10., 50.]),
            ..view.clone()
        })
    );
    assert!(
        regional_rows(
            &View {
                region: crate::view::WORLD,
                range_region: None,
                ..view.clone()
            },
            &meta
        )
        .is_none()
    );
    let mut mean = view.clone();
    mean.picks[Axis::Time as usize] = Some(Pick::Mean(0, 1));
    assert!(!regional_display(&mean));
    Ok(())
}

#[cfg(test)]
#[test]
fn regional_map_rows_keep_global_shape_and_nan_outside() -> Result<()> {
    use crate::{model::Meta, reduce, view::Layer};
    use std::sync::Arc;
    let meta = Meta {
        lon: (0..4).map(f64::from).collect(),
        lat: (-2..=2).map(f64::from).collect(),
        levels: vec![1000.],
        ..Default::default()
    };
    let view = View::default();
    let layers = reduce::slice_rows(&view, &[meta], &[vec![]], 1..4, &mut |_, _| {
        Ok(vec![Layer {
            var: 0,
            values: Arc::new((10..22).map(|x| x as f32).collect()),
            ..Default::default()
        }])
    })?;
    assert_eq!(layers[0].values.len(), 20);
    assert!(layers[0].values[..4].iter().all(|x| x.is_nan()));
    assert_eq!(
        &layers[0].values[4..16],
        &(10..22).map(|x| x as f32).collect::<Vec<_>>()
    );
    assert!(layers[0].values[16..].iter().all(|x| x.is_nan()));
    Ok(())
}

#[cfg(test)]
#[test]
fn regional_display_reads_rows_but_save_and_world_read_full() -> Result<()> {
    use crate::model::{Plane, Reader, Source};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct CountingReader {
        nx: usize,
        ny: usize,
        full: Arc<AtomicUsize>,
        partial: Arc<AtomicUsize>,
    }
    impl CountingReader {
        fn values(&self, t: usize, rows: Range<usize>) -> Plane {
            Arc::new(
                (rows.start..rows.end)
                    .flat_map(|y| (0..self.nx).map(move |x| (t * 100_000 + y * self.nx + x) as f32))
                    .collect(),
            )
        }
    }
    impl Reader for CountingReader {
        fn read(&mut self, t: usize, _z: usize) -> Result<Plane> {
            self.full.fetch_add(1, Ordering::Relaxed);
            Ok(self.values(t, 0..self.ny))
        }
        fn read_rows(&mut self, t: usize, _z: usize, rows: Range<usize>) -> Result<Option<Plane>> {
            self.partial.fetch_add(1, Ordering::Relaxed);
            Ok(Some(self.values(t, rows)))
        }
    }

    let dir = tempfile::tempdir()?;
    let ctl = dir.path().join("regional.ctl");
    std::fs::write(
        &ctl,
        "dset ^regional.dat\nundef -999\noptions little_endian\nxdef 256 linear 0 1.40625\nydef 256 linear -90 0.703125\nzdef 1 levels 1000\ntdef 13 linear 00z1jan2020 6hr\nvars 1\nq 1 99 Specific humidity [kg/kg]\nendvars\n",
    )?;
    let data = std::fs::File::create(dir.path().join("regional.dat"))?;
    data.set_len((256 * 256 * 13 * size_of::<f32>()) as u64)?;
    let mut engine = Engine::open(&[ctl.display().to_string()], false, None)?;
    let full = Arc::new(AtomicUsize::new(0));
    let partial = Arc::new(AtomicUsize::new(0));
    let meta = engine.info.fields[0].clone();
    engine.stores[0] = Store::new(
        Source {
            meta: meta.clone(),
            paths: vec![],
            reader: Box::new(CountingReader {
                nx: meta.nx(),
                ny: meta.ny(),
                full: full.clone(),
                partial: partial.clone(),
            }),
        },
        None,
    );
    engine.args = vec!["-g".into(), "era5".into(), "q".into(), "all".into()];
    let view = View {
        region: [120., 160., 20., 50.],
        range_region: Some([120., 160., 20., 50.]),
        ..View::default()
    };
    let size = crate::render::Size::screen(1100, 700, 1.);
    let mut check = |_, _| Ok(());
    assert!(engine.uses_partial_display(&view));
    let regional = engine.frame_for(&view, Some(size), &mut check)?;
    let rows = regional_rows(&view, &meta).unwrap();
    assert_eq!(regional.layer(0).values.len(), meta.nx() * meta.ny());
    assert!(
        regional.layer(0).values[..rows.start * meta.nx()]
            .iter()
            .all(|x| x.is_nan())
    );
    assert!(
        regional.layer(0).values[rows.start * meta.nx()..rows.end * meta.nx()]
            .iter()
            .all(|x| x.is_finite())
    );
    assert_eq!(partial.load(Ordering::Relaxed), 1);
    assert_eq!(full.load(Ordering::Relaxed), 0);
    engine.frame_for(&view, Some(size), &mut check)?;
    assert_eq!(partial.load(Ordering::Relaxed), 1);
    // 断面を転置しても同じ帯を再利用し、後続の領域拡張で取り直す。
    let section = View {
        axes: [Axis::Lat, Axis::Z],
        ..view.clone()
    };
    for axes in [section.axes, [Axis::Z, Axis::Lat]] {
        let sec = View {
            axes,
            ..section.clone()
        };
        assert!(engine.uses_partial_display(&sec));
        let frame = engine.frame_for(&sec, Some(size), &mut check)?;
        let data = &frame.layer(0).values;
        assert_eq!(meta.nz(), 1);
        assert_eq!(data.len(), meta.ny());
        assert!(
            data.iter()
                .enumerate()
                .all(|(j, x)| x.is_finite() == rows.contains(&j))
        );
    }
    assert_eq!(partial.load(Ordering::Relaxed), 1);
    assert_eq!(full.load(Ordering::Relaxed), 0);

    let shifted = View {
        region: [180., 220., 20., 50.],
        range_region: Some([180., 220., 20., 50.]),
        ..view.clone()
    };
    engine.frame_for(&shifted, Some(size), &mut check)?;
    assert_eq!(partial.load(Ordering::Relaxed), 1);
    let point = [10, 180];
    let tile = engine.probe(&view, point, &mut check)?;
    assert!(tile.value(point, 0).is_some_and(f32::is_finite));
    assert_eq!(full.load(Ordering::Relaxed), 0);

    let wider = View {
        region: [120., 160., 10., 50.],
        range_region: Some([120., 160., 10., 50.]),
        ..view.clone()
    };
    engine.frame_for(&wider, Some(size), &mut check)?;
    assert_eq!(partial.load(Ordering::Relaxed), 2);
    assert_eq!(full.load(Ordering::Relaxed), 0);

    let world = View {
        region: crate::view::WORLD,
        range_region: None,
        ..view.clone()
    };
    assert!(!engine.uses_partial_display(&world));
    let global = engine.frame_for(&world, Some(size), &mut check)?;
    assert!(global.layer(0).values.iter().all(|x| x.is_finite()));
    assert_eq!(full.load(Ordering::Relaxed), 1);

    for full_view in [&view, &section] {
        let saved = engine.frame(full_view, &mut check)?;
        assert!(saved.layer(0).values.iter().all(|x| x.is_finite()));
    }
    let outside = [10, 10];
    let tile = engine.probe(&view, outside, &mut check)?;
    assert!(tile.value(outside, 0).is_some_and(f32::is_finite));
    assert_eq!(full.load(Ordering::Relaxed), 1);
    Ok(())
}

#[cfg(test)]
#[test]
fn idle_level_prefetch_preserves_the_active_planes() -> Result<()> {
    let mut engine = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let mut v = View::default();
    engine.prepare(&v)?;
    let m = &engine.info.fields[0];
    let bytes = m.nx() * m.ny() * m.nt() * size_of::<f32>();
    engine.stores[0].set_budget(bytes);
    let mut check = |_, _| Ok(());
    engine.frame(&v, &mut check)?;
    v.z = 1;
    engine.prefetch(&v, None, &mut check)?;
    let reads = engine.stores[0].reads();
    v.z = 0;
    for t in 0..engine.info.fields[0].nt() {
        v.t = t;
        engine.frame(&v, &mut check)?;
    }
    assert_eq!(engine.stores[0].reads(), reads);
    v.z = 1;
    engine.frame(&v, &mut check)?;
    engine.frame(&v, &mut check)?;
    assert_eq!(engine.stores[0].reads(), reads + 1);
    Ok(())
}

#[cfg(test)]
#[test]
fn non_raw_region_range_stays_lazy() -> Result<()> {
    let engine = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let mut v = View {
        op: Operation::Climate,
        range_region: Some([130., 150., -10., 10.]),
        ..Default::default()
    };
    v.filters
        .apply_command(&["time", "lanczos", "lowpass", "6h"])?;
    assert!(engine.quick_scale(&v));
    Ok(())
}

#[cfg(test)]
#[test]
fn raw_region_range_stays_lazy() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ctl = dir.path().join("raw-region.ctl");
    std::fs::write(
        &ctl,
        "dset ^raw-region.dat\nundef -999\noptions little_endian\nxdef 16 linear 0 1\nydef 16 linear 0 1\nzdef 1 levels 1000\ntdef 13 linear 00z1jan2020 6hr\nvars 1\nq 1 99 Specific humidity [g/kg]\nendvars\n",
    )?;
    let values = (0..13 * 16 * 16)
        .map(|i| (i % 17) as f32)
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
    std::fs::write(dir.path().join("raw-region.dat"), values)?;
    let mut engine = Engine::open(&[ctl.display().to_string()], false, None)?;
    let view = View {
        range_region: Some([2., 8., 2., 8.]),
        ..Default::default()
    };
    let frame = engine.frame(&view, &mut |_, _| Ok(()))?;
    assert!(frame.layer(0).sampled);
    assert_eq!(engine.stores[0].reads(), 1);
    Ok(())
}

#[cfg(test)]
#[test]
fn fixed_wind_range_does_not_rescan_when_only_the_viewport_moves() {
    let region = [110., 170., 10., 65.];
    let mut v = View {
        wind: Some([1, 2]),
        region,
        range_region: Some(region),
        ..Default::default()
    };
    for (exact, all) in [(false, false), (true, false), (false, true)] {
        v.exact_range = exact;
        v.all_levels = all;
        v.region = region;
        let key = stats_key(&v);
        v.region = crate::view::WORLD;
        assert_eq!(stats_key(&v), key);
        v.range_region = None;
        assert_ne!(stats_key(&v), key);
        v.range_region = Some(region);
    }
}

#[cfg(test)]
#[test]
fn region_scaling_reads_the_displayed_plane_even_for_short_inputs() -> Result<()> {
    let mut engine = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let region = [175., 185., 61., 68.];
    let v = View {
        region,
        range_region: Some(region),
        t: 5,
        ..Default::default()
    };
    let f = engine.frame(&v, &mut |_, _| Ok(()))?;
    assert_eq!(
        engine.stores[0].reads(),
        1,
        "one selected time and one level"
    );
    let mut expected = Stats::default();
    for y in 26..=28 {
        for x in 31..=33 {
            expected.add(f.layer(0).values[y * 64 + x].into());
        }
    }
    let layer = f.layer(0);
    assert_eq!([layer.min, layer.max], [expected.min, expected.max]);
    assert_eq!(engine.stores[0].reads(), 1);
    Ok(())
}

#[cfg(test)]
#[test]
fn sampled_anomaly_keeps_eleven_bands_as_time_advances() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ctl = dir.path().join("anom.ctl");
    std::fs::write(
        &ctl,
        "dset ^anom.dat\nundef -999\noptions little_endian\nxdef 2 linear 0 1\nydef 2 linear 0 1\nzdef 1 levels 850\ntdef 13 linear 00z1jan2020 1dy\nvars 1\nt_anom 1 99 Temperature anomaly [K]\nendvars\n",
    )?;
    // 初日の極値は ERA5 の 2000-02-29、850 hPa 気温偏差に合わせる。
    let values: Vec<_> = (0..13)
        .flat_map(|t| [-14.46_f32, -1., 1., 14.13 + t as f32])
        .flat_map(f32::to_le_bytes)
        .collect();
    std::fs::write(dir.path().join("anom.dat"), values)?;
    let mut engine = Engine::open(&[ctl.display().to_string()], false, None)?;
    for t in [0, 1, 0] {
        let frame = engine.frame(
            &View {
                t,
                ..View::default()
            },
            &mut |_, _| Ok(()),
        )?;
        let s = crate::render::scale(&frame, &engine.info.fields, 0)?;
        assert_eq!(
            s.levels,
            [
                -15., -12.5, -10., -7.5, -5., -2.5, 2.5, 5., 7.5, 10., 12.5, 15.
            ]
        );
        assert_eq!(s.extend, [false, t == 1]);
        assert!(s.lines.contains(&0.));
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn filtered_range_keeps_the_signal_and_limits_isolated_extremes() -> Result<()> {
    let mut v = View::default();
    v.filters
        .apply_command(&["time", "lanczos", "bandpass", "20d", "100d"])?;
    // 頻度の低い正負のピークと孤立した外れ値を含むフィルター後の断面。
    let mut values = [-1.4_f32, 1.4].repeat(4000);
    values.extend([-3.2, 3.2].repeat(95));
    values.extend([-100., 100.]);
    let layer = Layer {
        values: values.into(),
        ..Layer::default()
    };
    let fields = [crate::model::Meta::default()];
    let mut b = Bounds {
        stats: vec![Stats::plane(&layer.values)],
        samples: vec![layer.values.iter().copied().map(f64::from).collect()],
        ..Bounds::default()
    };
    b.finish_estimate(&fields, &v, std::slice::from_ref(&layer));
    let mut f = Frame {
        view: v,
        layers: vec![layer],
        ..Frame::default()
    };
    b.apply(&mut f);
    let scale = crate::render::scale(&f, &fields, 0)?;
    assert_eq!(scale.outside_counts(&f.layer(0).values), [1, 1]);
    assert_eq!(
        scale.levels,
        [
            -3.5, -3., -2.5, -2., -1.5, -1., -0.5, 0.5, 1., 1.5, 2., 2.5, 3., 3.5
        ]
    );
    assert_eq!((f.layer(0).min, f.layer(0).max), (-100., 100.));
    Ok(())
}

#[cfg(test)]
#[test]
fn sampled_range_ignores_a_single_grid_outlier() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ctl = dir.path().join("outlier.ctl");
    std::fs::write(
        &ctl,
        "dset ^outlier.dat\nundef -999\noptions little_endian\nxdef 16 linear 0 1\nydef 16 linear 0 1\nzdef 1 levels 1000\ntdef 13 linear 00z1jan2020 6hr\nvars 1\nq 1 99 Specific humidity [g/kg]\nendvars\n",
    )?;
    let mut bytes = Vec::new();
    for t in 0..13 {
        for i in 0..256 {
            let value = if t == 0 && i == 255 {
                10_000.
            } else {
                1. + (i % 7) as f32
            };
            bytes.extend(value.to_le_bytes());
        }
    }
    std::fs::write(dir.path().join("outlier.dat"), bytes)?;
    let mut engine = Engine::open(&[ctl.display().to_string()], false, None)?;
    let frame = engine.frame(&View::default(), &mut |_, _| Ok(()))?;
    assert!(frame.layer(0).sampled);
    assert_eq!(frame.layer(0).max, 10_000.);
    assert!(frame.layer(0).color_max.is_some_and(|x| x < 100.));
    Ok(())
}

#[cfg(test)]
#[test]
fn short_input_reuses_robust_ranges_and_keeps_temporal_variation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ctl = dir.path().join("short.ctl");
    std::fs::write(
        &ctl,
        "dset ^short.dat\nundef -999\noptions little_endian\nxdef 16 linear 0 1\nydef 16 linear 0 1\nzdef 1 levels 1000\ntdef 3 linear 00z1jan2020 6hr\nvars 1\nq 1 99 Specific humidity [g/kg]\nendvars\n",
    )?;
    let mut bytes = Vec::new();
    for t in 0..3 {
        for i in 0..256 {
            let value = if t == 1 && i == 55 {
                10_000.
            } else {
                (t * 10 + i % 7) as f32
            };
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    std::fs::write(ctl.with_extension("dat"), bytes)?;
    for reads in [3, 1] {
        let mut engine = Engine::open(
            &[ctl.display().to_string()],
            false,
            Some(dir.path().join("stats")),
        )?;
        let frame = engine.frame(&View::default(), &mut |_, _| Ok(()))?;
        let q = frame.layer(0);
        assert_eq!((q.min, q.max), (0., 10_000.));
        assert_eq!(q.color_max, Some(26.));
        assert_eq!(engine.stores[0].reads(), reads);
        let exact = engine.frame(
            &View {
                exact_range: true,
                ..Default::default()
            },
            &mut |_, _| Ok(()),
        )?;
        assert!(exact.layer(0).color_max.is_none());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn sampled_rain_range_keeps_rare_nonzero_values() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ctl = dir.path().join("rain.ctl");
    std::fs::write(
        &ctl,
        "dset ^rain.dat\nundef -999\noptions little_endian\nxdef 16 linear 0 1\nydef 16 linear 0 1\nzdef 1 levels 1000\ntdef 13 linear 00z1jan2020 6hr\nvars 1\npr 1 99 Precipitation [mm/h]\nendvars\n",
    )?;
    let mut bytes = Vec::new();
    for t in 0..13 {
        for i in 0..256 {
            let value: f32 = if t == 0 && i == 255 { 10_000. } else { 0. };
            bytes.extend(value.to_le_bytes());
        }
    }
    std::fs::write(dir.path().join("rain.dat"), bytes)?;
    let mut engine = Engine::open(&[ctl.display().to_string()], false, None)?;
    let frame = engine.frame(&View::default(), &mut |_, _| Ok(()))?;
    assert!(frame.layer(0).sampled);
    assert!(frame.layer(0).color_max.is_some_and(|x| x > 1_000.));
    Ok(())
}

#[cfg(test)]
#[test]
fn rescaling_covers_values_interpolated_at_the_crop_edges() -> Result<()> {
    use crate::view::Mode;
    let mut engine = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let region = [175., 185., 61., 68.];
    let mut v = View {
        region,
        range_region: Some(region),
        exact_range: true,
        ..Default::default()
    };
    // 領域内の中心は1点だけ。その8近傍も塗りと等値線に寄与する。
    let mut expected = Stats::default();
    for t in 0..8 {
        let values = engine.stores[0].read(t, 0)?;
        for y in 26..=28 {
            for x in 31..=33 {
                expected.add(values[y * 64 + x].into());
            }
        }
    }
    for mode in [Mode::Fill, Mode::Mesh, Mode::Lines] {
        v.mode = mode;
        let f = engine.frame(&v, &mut |_, _| Ok(()))?;
        let s = f.layer(0);
        assert_eq!([s.min, s.max], [expected.min, expected.max]);
    }
    let lon = &engine.dims(&v)[0];
    assert_eq!(contributing_indices(lon, [355., 365., 0., 0.]), [0, 1, 63]);
    assert_eq!(contributing_indices(lon, [0., 5.625, 0., 0.]), [0, 1]);
    Ok(())
}

#[cfg(test)]
#[test]
fn filtered_display_and_probe_match_full_wind() -> Result<()> {
    use crate::{render::Size, stream};
    let dir = tempfile::tempdir()?;
    let ctl = dir.path().join("wind.ctl");
    std::fs::write(
        &ctl,
        "dset ^wind.dat
undef -999
options little_endian
xdef 192 linear 0 1.875
ydef 97 linear -90 1.875
zdef 1 levels 1000
tdef 8 linear 00z1jan2020 1hr
vars 3
q 1 99 Specific humidity [kg/kg]
u 1 99 Eastward wind [m/s]
v 1 99 Northward wind [m/s]
endvars
",
    )?;
    let n = 192 * 97;
    let bytes: Vec<_> = (0..8 * 3 * n)
        .flat_map(|i| ((i % 1237) as f32 / 987.).to_le_bytes())
        .collect();
    std::fs::write(dir.path().join("wind.dat"), bytes)?;
    let mut e = Engine::open(&[ctl.display().to_string()], false, None)?;
    // 実通信なしで、同じ1時間間隔の入力にクラウド用の保持条件を適用。
    e.args = vec!["-g".into(), "era5".into(), "q,u,v".into(), "all".into()];
    let mut v = View {
        wind: Some([1, 2]),
        t: 3,
        ..View::default()
    };
    v.filters
        .apply_command(&["time", "lanczos", "lowpass", "6h"])?;
    let size = Size::screen(1100, 700, 1.);
    let mut check = |_, _| Ok(());
    assert!(e.frame_for(&v, Some(size), &mut check)?.display.is_none());
    v.t += 1;
    let display = e.frame_for(&v, Some(size), &mut check)?;
    let wind = &display.display.as_ref().unwrap().wind;
    assert!(!wind.is_empty() && wind.len() < n);
    let i = (0..n).find(|&i| !wind.contains(&(i as u32))).unwrap();
    let pt = [i % 192, i / 192];
    assert!(e.retains_time_window(&v));
    let probe = e.probe(&v, pt, &mut check)?;
    let mut full = e.frame(&v, &mut check)?;
    for (j, layer) in full.layers.iter().enumerate() {
        assert_eq!(layer.values.len(), n);
        assert_eq!(probe.value(pt, j), Some(layer.values[i]));
    }
    stream::sample_wind(&mut full, size, 0)?;
    assert_eq!(wind, &full.display.unwrap().wind);
    for (expected, actual) in full.layers.iter().zip(display.layers) {
        assert_eq!(expected.values, actual.values);
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn resampling_switches_readers_time_axis_and_cached_ranges() -> Result<()> {
    use resample::Method;
    let mut e = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let mut reference = Engine::open(&["tests/data/temp_day.nc".into()], false, None)?;
    let mut check = |_, _| Ok(());
    let raw = View {
        t: 1,
        ..View::default()
    };
    let original = e.frame(&raw, &mut check)?;
    let mut v = View {
        resample: Some(Resample {
            interval: "1d".parse()?,
            method: Method::Mean,
        }),
        ..raw.clone()
    };
    let daily = e.frame(&v, &mut check)?;
    assert_eq!(e.info.fields[0].times, reference.info.fields[0].times);
    assert_eq!(
        daily.layer(0).values,
        reference.frame(&raw, &mut check)?.layer(0).values
    );
    assert_eq!(e.stores[0].reads(), 1, "初回表示でほかの日は集計しない");
    assert_ne!(stats_key(&v), stats_key(&raw));
    // 集計後の時間フィルターも、最初から日別で開いた入力と同じになる。
    let mut filtered = v.clone();
    filtered
        .filters
        .apply_command(&["time", "lanczos", "lowpass", "4d"])?;
    let applied = e.frame(&filtered, &mut check)?;
    filtered.resample = None;
    assert_eq!(
        applied.layer(0).values,
        reference.frame(&filtered, &mut check)?.layer(0).values
    );
    v.t = 0;
    v.time_limits = Some([1, 1]);
    assert_eq!(
        e.frame(&v, &mut check)?.layer(0).values,
        daily.layer(0).values
    );
    v.resample.as_mut().unwrap().method = Method::Sum;
    let summed = e.frame(&v, &mut check)?;
    assert!(
        summed
            .layer(0)
            .values
            .iter()
            .zip(daily.layer(0).values.iter())
            .all(|(s, m)| *s == 4. * *m)
    );
    assert_ne!(summed.layer(0).max, daily.layer(0).max);
    let restored = e.frame(&raw, &mut check)?;
    assert_eq!(e.info.fields[0].nt(), 8);
    assert_eq!(restored.layer(0).values, original.layer(0).values);
    assert_eq!(restored.layer(0).max, original.layer(0).max);
    Ok(())
}

#[cfg(test)]
#[test]
fn resampling_follows_the_selected_variables_and_overlays() -> Result<()> {
    let mut e = Engine::open(&["src/nc/coords.nc".into()], false, None)?;
    let mut v = View {
        resample: Some(Resample {
            interval: "1h".parse()?,
            method: resample::Method::Sum,
        }),
        ..Default::default()
    };
    // 各変数とも元の30分値はすべて1。重ねるたびに既存の1時間値を再度足さない。
    for (var, overlay, lengths) in [
        (0, None, [24, 48]),
        (1, None, [48, 24]),
        (1, Some(0), [24, 24]),
        (1, None, [48, 24]),
    ] {
        v.var = var;
        v.overlay = overlay;
        let f = e.frame(&v, &mut |_, _| Ok(()))?;
        assert_eq!([e.info.fields[0].nt(), e.info.fields[1].nt()], lengths);
        assert_eq!(f.layers.len(), v.layers().len());
        assert!(f.layers.iter().all(|l| l.values.iter().all(|&x| x == 2.)));
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn partial_day_anomaly_uses_partial_observation_and_full_climatology() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ctl = dir.path().join("daily.ctl");
    std::fs::write(
        &ctl,
        "dset ^daily.dat\nundef -999\noptions little_endian\nxdef 2 linear 0 1\nydef 2 linear 0 1\nzdef 1 levels 1000\ntdef 1464 linear 00z1jan2019 6hr\nvars 1\nx 1 99 Sample\nendvars\n",
    )?;
    let values = (0..1464)
        .flat_map(|t| {
            let value = (t % 4 + 10 * usize::from(t >= 1460)) as f32;
            [value; 4].into_iter().flat_map(f32::to_le_bytes)
        })
        .collect::<Vec<_>>();
    std::fs::write(dir.path().join("daily.dat"), values)?;
    let mut e = Engine::open(&[ctl.display().to_string()], false, None)?;
    let times = e.info.fields[0].times.clone();
    let mut v = View {
        resample: Some(Resample {
            interval: "1d".parse()?,
            method: resample::Method::Mean,
        }),
        resample_input: Some([times[1461], times[1463]]),
        baseline: [2019, 2020],
        ..View::default()
    };
    let mut check = |_, _| Ok(());
    // 2020年1月1日は06・12・18 UTCだけを選択。平年値には両年の4時刻を使う。
    assert_eq!(e.frame(&v, &mut check)?.layer(0).values[0], 12.);
    v.op = Operation::Climate;
    assert_eq!(e.frame(&v, &mut check)?.layer(0).values[0], 6.5);
    v.op = Operation::Anomaly;
    assert_eq!(e.frame(&v, &mut check)?.layer(0).values[0], 5.5);
    v.resample_input = Some([times[1460], times[1463]]);
    assert_eq!(e.frame(&v, &mut check)?.layer(0).values[0], 5.);
    Ok(())
}

#[cfg(test)]
#[test]
fn lazy_range_is_stable_and_exact_is_a_separate_scan() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ctl = dir.path().join("fields.ctl");
    std::fs::write(
        &ctl,
        "dset ^fields.dat
undef -999
options little_endian
xdef 2 linear 130 1
ydef 2 linear 30 1
zdef 2 levels 1000 850
tdef 13 linear 00z1jan2020 6hr
vars 1
x 2 99 Sample
endvars
",
    )?;
    let bytes: Vec<_> = (0..13)
        .flat_map(|t| {
            (0..2).flat_map(move |z| {
                (0..4).flat_map(move |i| ((1000 * z + 10 * t + i) as f32).to_le_bytes())
            })
        })
        .collect();
    std::fs::write(dir.path().join("fields.dat"), bytes)?;
    let mut e = Engine::open(&[ctl.display().to_string()], false, None)?;
    let mut v = View::default();
    let mut check = |_, _| Ok(());
    let frame = e.frame(&v, &mut check)?;
    let first = frame.layer(0);
    assert!(first.sampled && first.max < 10.);
    assert_eq!(e.stores[0].reads(), 1);
    v.t = 12;
    let frame = e.frame(&v, &mut check)?;
    let last = frame.layer(0);
    assert_eq!([last.min, last.max], [first.min, first.max]);
    assert!(last.values.iter().all(|&value| f64::from(value) > last.max));
    assert_eq!(e.stores[0].reads(), 2);
    v.exact_range = true;
    let f = e.frame(&v, &mut check)?;
    let all = f.layer(0);
    assert!(!all.sampled);
    assert_eq!([all.min, all.max], [0., 123.]);
    assert_eq!(e.stores[0].reads(), 13);
    // 期間を切り替えても、承認して集計した範囲での再走査は不要。
    v.t = 0;
    v.time_limits = Some([3, 6]);
    let short = e.frame(&v, &mut check)?;
    assert_eq!([short.layer(0).min, short.layer(0).max], [30., 63.]);
    v.time_limits = None;
    let restored = e.frame(&v, &mut check)?;
    assert_eq!([restored.layer(0).min, restored.layer(0).max], [0., 123.]);
    assert_eq!(e.ranges.len(), 3);
    v.z = 1;
    let f = e.frame(&v, &mut check)?;
    assert_eq!([f.layer(0).min, f.layer(0).max], [1000., 1123.]);

    // 13 番目の時刻の断面でも、読み取るのは 2 層だけ。
    v.axes = [Axis::Lon, Axis::Z];
    v.t = 12;
    let mut progress = Vec::new();
    e.values(&v, &mut |i, n| {
        progress.push((i, n));
        Ok(())
    })?;
    assert_eq!(progress, [(0, 2), (1, 2)]);
    Ok(())
}

#[cfg(test)]
#[test]
fn derivatives_use_their_own_range_and_probe_values() -> Result<()> {
    let mut engine = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let mut check = |_, _| Ok(());
    let mut v = View {
        exact_range: true,
        t: 1,
        ..View::default()
    };
    let raw = engine.frame(&v, &mut check)?;
    let pt = [3, 11];
    let i = pt[1] * raw.nx() + pt[0];
    let m = &engine.info.fields[0];
    let dx = 6_371_000.
        * m.lat[pt[1]].to_radians().cos()
        * (m.lon[pt[0] + 1] - m.lon[pt[0] - 1]).to_radians();
    let t = &raw.layer(0).values;
    let expected = (t[i + 1] - t[i - 1]) as f64 / dx;
    v.analysis = Analysis::Gradient(Axis::Lon);
    let f = engine.frame(&v, &mut check)?;
    let layer = f.layer(0);
    assert!((f64::from(layer.values[i]) - expected).abs() < 1e-10);
    assert!(layer.min < 0. && layer.max > 0. && layer.max < 0.01);
    let tile = engine.probe(&v, pt, &mut check)?;
    assert_eq!(tile.value(pt, 0), Some(layer.values[i]));
    assert_eq!(
        engine.frame(&raw.view, &mut check)?.layer(0).min,
        raw.layer(0).min
    );
    Ok(())
}

#[cfg(test)]
#[test]
fn wind_derivative_reads_both_components_but_returns_one_field() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ctl = dir.path().join("wind.ctl");
    std::fs::write(
        &ctl,
        "dset ^wind.dat\nundef -999\noptions little_endian\nxdef 3 linear 0 1\nydef 3 linear -1 1\nzdef 1 levels 1000\ntdef 2 linear 00z1jan2020 6hr\nvars 2\nu 1 99 Eastward wind [m/s]\nv 1 99 Northward wind [m/s]\nendvars\n",
    )?;
    let mut data = Vec::new();
    for gain in [1_f32, 2.] {
        // 赤道の中心で ∂u/∂λ = 1、∂v/∂φ = 2（度あたり）。次の時刻は2倍。
        for i in 0..18 {
            let value = if i < 9 { i % 3 } else { 2 * (i / 3 - 3) };
            data.extend((value as f32 * gain).to_le_bytes());
        }
    }
    std::fs::write(dir.path().join("wind.dat"), data)?;
    let mut engine = Engine::open(&[ctl.display().to_string()], false, None)?;
    let expected = 3. / (6_371_000. * 1_f64.to_radians());
    for (analysis, sign) in [
        (Analysis::Divergence(1), 1.),
        (Analysis::Convergence(1), -1.),
    ] {
        let v = View {
            analysis,
            ..View::default()
        };
        let frame = engine.frame(&v, &mut |_, _| Ok(()))?;
        assert_eq!(frame.layers.len(), 1);
        let field = frame.layer(0);
        assert!((f64::from(field.values[4]) - sign * expected).abs() < 1e-10);
        assert!(field.min * sign >= 0. && field.max * sign >= 0.);
        assert!(field.max.abs().max(field.min.abs()) >= 1.99 * expected);
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn exact_wind_reuses_scalar_statistics_without_the_raw_planes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ctl = dir.path().join("wind.ctl");
    std::fs::write(
        &ctl,
        "dset ^wind.dat
undef -999
options little_endian
xdef 2 linear 130 1
ydef 2 linear 30 1
zdef 1 levels 1000
tdef 4 linear 00z1jan2020 6hr
vars 3
q 1 99 Specific humidity [g/kg]
u 1 99 Eastward wind [m/s]
v 1 99 Northward wind [m/s]
endvars
",
    )?;
    let mut data = Vec::new();
    for t in 1..=4 {
        for value in [t as f32, 3. * t as f32, 4. * t as f32] {
            for _ in 0..4 {
                data.extend(value.to_le_bytes());
            }
        }
    }
    std::fs::write(dir.path().join("wind.dat"), data)?;
    let mut engine = Engine::open(&[ctl.display().to_string()], false, None)?;
    let id = |x| engine.info.fields.iter().position(|m| m.name == x).unwrap();
    let q = id("q");
    let wind = [id("u"), id("v")];
    let mut view = View {
        var: q,
        exact_range: true,
        ..View::default()
    };
    let mut check = |_, _| Ok(());
    let scalar = engine.frame(&view, &mut check)?;
    // 全時刻の統計は既知。生の面がメモリに残らないアーカイブを再現する。
    engine.stores[q].set_budget(0);
    let reads = engine.stores[q].reads();
    view.wind = Some(wind);
    let over = engine.frame(&view, &mut check)?;
    assert_eq!(over.layer(q).min, scalar.layer(q).min);
    assert_eq!(over.layer(q).max, scalar.layer(q).max);
    assert_eq!(over.wind_max, 20.);
    assert!((over.wind_rms - 187.5_f64.sqrt()).abs() < 1e-9);
    assert_eq!(
        engine.stores[q].reads() - reads,
        1,
        "only the visible q plane is needed"
    );
    for component in wind {
        assert_eq!(engine.stores[component].reads(), 4);
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn vertical_section_accepts_horizontal_and_omega_layers() -> Result<()> {
    use crate::view::{Axis, Mode};
    let dir = tempfile::tempdir()?;
    let ctl = dir.path().join("vertical.ctl");
    std::fs::write(
        &ctl,
        "dset ^vertical.dat
undef -999
options little_endian
xdef 2 linear 130 1
ydef 2 linear 30 1
zdef 2 levels 1000 850
tdef 1 linear 00z1jan2020 6hr
vars 2
u 2 99 Eastward wind [m/s]
w 2 99 Vertical velocity [Pa s-1]
endvars
",
    )?;
    let mut data = Vec::new();
    for value in [10_f32, -1_f32, 5_f32, -0.5_f32] {
        for _ in 0..4 {
            data.extend(value.to_le_bytes());
        }
    }
    std::fs::write(dir.path().join("vertical.dat"), data)?;
    let mut engine = Engine::open(&[ctl.display().to_string()], false, None)?;
    let mut view = View {
        var: 0,
        axes: [Axis::Lon, Axis::Z],
        mode: Mode::Wind,
        wind: Some([0, 1]),
        ..View::default()
    };
    let frame = engine.frame(&view, &mut |_, _| Ok(()))?;
    assert_eq!(frame.dims.clone().map(|d| d.axis), [Axis::Lon, Axis::Z]);
    assert_eq!(frame.layer(0).values.len(), 4);
    assert_eq!(frame.layer(1).values.len(), 4);
    assert_eq!(frame.vertical_max, [10., 5.]);
    assert!((frame.vertical_rms[0] - 50.5_f64.sqrt()).abs() < 1e-12);
    assert!((frame.vertical_rms[1] - 12.625_f64.sqrt()).abs() < 1e-12);
    // Keep the same pair valid after a transposition, as the renderer uses it
    // to rotate the L-shaped vectors.
    view.axes = [Axis::Z, Axis::Lon];
    let transposed = engine.frame(&view, &mut |_, _| Ok(()))?;
    assert_eq!(transposed.dims.map(|d| d.axis), [Axis::Z, Axis::Lon]);

    // An affine adjustment is included for the horizontal component only;
    // the vertical component keeps its own physical unit and statistics.
    view.axes = [Axis::Lon, Axis::Z];
    view.transform.offset = 1.;
    let shifted = engine.frame(&view, &mut |_, _| Ok(()))?;
    assert_eq!(shifted.vertical_max, [11., 5.]);
    assert!((shifted.vertical_rms[0] - (60.5_f64).sqrt()).abs() < 1e-12);
    assert_eq!(shifted.layer(0).values[0], 11.);
    assert_eq!(shifted.layer(1).values[0], 5.);

    // Selecting the vertical component applies the same affine adjustment to
    // w/omega and to the second vertical statistic slot, not to u.
    view.var = 1;
    view.transform.offset = 2.;
    let vertical_shifted = engine.frame(&view, &mut |_, _| Ok(()))?;
    assert_eq!(vertical_shifted.vertical_max, [10., 7.]);
    assert!((vertical_shifted.vertical_rms[1] - 25.625_f64.sqrt()).abs() < 1e-12);
    assert_eq!(vertical_shifted.layer(0).values[0], 10.);
    assert_eq!(vertical_shifted.layer(1).values[0], 7.);

    // Cloud-backed sessions use the ordinary full-frame path for a section;
    // this must not require the map-only stream eligibility predicate.
    view.var = 0;
    view.transform.offset = 1.;
    engine.args = vec!["-g".into(), "era5".into(), "u,w".into(), "all".into()];
    let cloud = engine.frame(&view, &mut |_, _| Ok(()))?;
    assert_eq!(cloud.dims.clone().map(|d| d.axis), [Axis::Lon, Axis::Z]);
    assert_eq!(cloud.layer(1).values[0], 5.);
    Ok(())
}
