//! 表示と接続先での保存で、単位変換前の断面・解析結果を共有する。
use super::*;
use crate::model::Meta;

#[derive(Default)]
pub(super) struct Retained {
    pub(super) prefetch: bool,
    entries: Vec<(View, Vec<Layer>, usize)>,
}

impl Retained {
    pub(super) fn get(&mut self, v: &View, m: &Meta) -> Option<Vec<Layer>> {
        let Some(i) = self
            .entries
            .iter()
            .position(|(key, ..)| same_values(key, v))
        else {
            return self.extract(v, m);
        };
        self.entries[i..].rotate_left(1);
        Some(self.entries.last()?.1.clone())
    }

    fn extract(&self, v: &View, m: &Meta) -> Option<Vec<Layer>> {
        self.entries.iter().rev().find_map(|(source, layers, _)| {
            let extract = reuse::Extract::between(source, v)?;
            let nx = match source.axes[0] {
                Axis::Lon => m.nx(),
                Axis::Lat => m.ny(),
                Axis::Z => m.nz(),
                Axis::Time => m.nt(),
            };
            Some(extract.layers(layers, nx))
        })
    }

    pub(super) fn put(&mut self, v: &View, layers: &[Layer]) {
        // 通常の水平面は Store にある。断面はフィルター前後の2件まで残す。
        if plain_map(v) && v.op == Operation::Raw && !v.filters.active() {
            return;
        }
        let bytes = layers
            .iter()
            .map(|l| {
                l.values.capacity() * size_of::<f32>()
                    + l.counts.as_ref().map_or(0, |x| x.len() * size_of::<u16>())
                    + l.samples.as_ref().map_or(0, |x| x.len() * size_of::<u32>())
                    + l.reference_years.len() * size_of::<i32>()
            })
            .sum::<usize>();
        let limit = (192 * 1024 * 1024).min(crate::runtime::time_cache_limit());
        if bytes > limit {
            return;
        }
        if self.entries.len() == 2 {
            self.entries.remove(0);
        }
        if self
            .entries
            .first()
            .is_some_and(|(_, _, n)| n + bytes > limit)
        {
            self.entries.clear();
        }
        self.entries.push((v.clone(), layers.to_vec(), bytes));
    }
}

impl Engine {
    pub(super) fn frame_values(
        &mut self,
        v: &View,
        check: &mut Check<'_>,
        partial_plot: bool,
    ) -> Result<Vec<Layer>> {
        // ARCO では全域と同じ配列長でも、表示域外を仮の欠測で埋めた断面がある。
        let partial = partial_plot
            && crate::cloud::requested(&self.args)
            && regional_rows(v, &self.info.fields[v.var]).is_some();
        self.values_mode(v, check, partial_plot, !partial && !self.retained.prefetch)
    }
}

#[test]
fn point_series_matches_a_fresh_read_in_both_axis_orders() -> Result<()> {
    let args = ["tests/data/temp_6h.nc".into()];
    let mut fresh = Engine::open(&args, false, None)?;
    let mut check = |_, _| Ok(());
    for axes in [Axis::Lon, Axis::Lat, Axis::Z]
        .into_iter()
        .flat_map(|a| [[a, Axis::Time], [Axis::Time, a]])
    {
        let mut engine = Engine::open(&args, true, None)?;
        let mut section = View {
            axes,
            ..View::default()
        };
        let fixed = if section.varies(Axis::Lat) {
            Axis::Lon
        } else {
            Axis::Lat
        };
        section.picks[fixed as usize] = Some(Pick::Mean(2, 4));
        let frame = engine.frame(&section, &mut check)?;
        engine.stores[0].set_budget(0);
        let at = axes.map(|a| usize::from(a != Axis::Time));
        let v = crate::series::from_cells(&frame, &engine.info.fields[0], at, at)?;
        let before = engine.stores[0].reads();
        section.axes.swap(0, 1);
        let transposed = engine.frame(&section, &mut check)?;
        let expected = fresh.frame(&section, &mut check)?;
        assert_eq!(transposed.layer(0).values, expected.layer(0).values);
        assert_eq!(transposed.layer(0).samples, expected.layer(0).samples);
        let line = engine.frame(&v, &mut check)?;
        assert_eq!(before, engine.stores[0].reads());
        fresh.clear_stats();
        let expected = fresh.frame(&v, &mut check)?;
        assert_eq!(line.layer(0).values, expected.layer(0).values);
        assert_eq!(line.layer(0).samples, expected.layer(0).samples);
        let mut other = v;
        other.picks[fixed as usize] = Some(Pick::Point(2));
        assert!(
            engine
                .retained
                .extract(&other, &engine.info.fields[0])
                .is_none()
        );
    }
    Ok(())
}

#[test]
fn native_section_survives_filter_units_and_prefetch_until_refresh() -> Result<()> {
    use std::sync::Arc;
    let mut engine = Engine::open(&["tests/data/temp_6h.nc".into()], true, None)?;
    let mut v = View {
        axes: [Axis::Lon, Axis::Time],
        ..View::default()
    };
    v.transform.unit = Some("native".into());
    let mut check = |_, _| Ok(());
    let first = engine.frame(&v, &mut check)?;
    let native = &first.layer(0).values;
    let reads = engine.stores[0].reads();
    let mut filtered = v.clone();
    filtered
        .filters
        .apply_command(&["time", "lanczos", "lowpass", "4d"])?;
    let processed = engine.frame(&filtered, &mut check)?;
    assert_eq!(reads, engine.stores[0].reads());
    assert!(!Arc::ptr_eq(native, &processed.layer(0).values));
    let mut next = v.clone();
    next.z = 1;
    engine.prefetch(&next, None, &mut check)?;
    v.mode = crate::view::Mode::Mesh;
    v.transform.factor = 2.;
    let doubled = engine.frame(&v, &mut check)?;
    for (&x, &y) in native.iter().zip(doubled.layer(0).values.iter()) {
        assert!(y == 2. * x || x.is_nan() && y.is_nan());
    }
    v.transform.factor = 1.;
    let saved = engine.frame(&v, &mut check)?;
    assert!(Arc::ptr_eq(native, &saved.layer(0).values));
    engine.clear_stats();
    let refreshed = engine.frame(&v, &mut check)?;
    assert!(!Arc::ptr_eq(native, &refreshed.layer(0).values));
    Ok(())
}
