use super::*;
use crate::time::Stamp;
use std::fs;
use std::path::Path;
use tempfile::tempdir;

#[test]
fn plane_stats_ignore_nonfinite_values_and_include_the_tail() {
    let mut data = [f32::NAN; 67];
    data[3] = f32::NEG_INFINITY;
    data[5] = f32::INFINITY;
    data[16] = -0.0;
    data[20] = 2.75;
    data[31] = f32::MIN;
    data[32] = 0.0;
    data[66] = f32::MAX;
    let mut expected = Stats::default();
    for i in 0..=data.len() {
        assert_eq!(Stats::plane(&data[..i]), expected);
        if let Some(&x) = data.get(i) {
            expected.add(f64::from(x));
        }
    }
}

struct Samples {
    parts: Vec<PathBuf>,
    start: usize,
}
impl Reader for Samples {
    fn read(&mut self, t: usize, z: usize) -> Result<Plane> {
        let offset = ((self.start + t) * 10 + z) as f32;
        Ok(vec![offset, f32::NAN, offset + 2., f32::INFINITY].into())
    }
    fn read_rows(
        &mut self,
        t: usize,
        z: usize,
        r: std::ops::Range<usize>,
    ) -> Result<Option<Plane>> {
        Ok(Some(
            self.read(t, z)?[2 * r.start..2 * r.end].to_vec().into(),
        ))
    }
    fn source_part(&self, t: usize, _: usize) -> Option<&[PathBuf]> {
        self.parts.get(t..t + 1)
    }
}

fn open(dir: &Path, parts: &[&Path], start: usize) -> Store {
    let nt = if parts.is_empty() { 3 } else { parts.len() };
    let paths = parts.iter().map(|p| p.to_path_buf()).collect::<Vec<_>>();
    let source = Source {
        meta: Meta {
            name: "t".into(),
            lon: vec![0., 1.],
            lat: vec![0., 1.],
            levels: vec![1000., 850.],
            times: (start..start + nt)
                .map(|n| {
                    Stamp::default()
                        .add_seconds(n as i64 * 86400, Default::default())
                        .unwrap()
                })
                .collect::<Vec<_>>()
                .into(),
            ..Meta::default()
        },
        reader: Box::new(Samples {
            parts: paths.clone(),
            start,
        }),
        paths,
    };
    Store::new(source, Some(dir.join("cache")))
}

#[test]
fn narrower_rows_reuse_only_a_covering_band_at_the_same_time_and_level() -> Result<()> {
    struct Bands;
    impl Reader for Bands {
        fn read(&mut self, _: usize, _: usize) -> Result<Plane> {
            Ok(vec![-9., 1., 2., 3., 4., f32::NAN, 6., 7., 8., 9.].into())
        }
        fn read_rows(
            &mut self,
            t: usize,
            z: usize,
            r: std::ops::Range<usize>,
        ) -> Result<Option<Plane>> {
            Ok(Some(
                self.read(t, z)?[2 * r.start..2 * r.end].to_vec().into(),
            ))
        }
    }
    let dir = tempdir()?;
    let mut store = open(dir.path(), &[], 0);
    store.meta.lat = vec![0., 1., 2., 3., 4.];
    store.reader = Box::new(Bands);
    store.rows(0, 0, 1..4)?;
    let middle = store.rows(0, 0, 2..3)?;
    assert_eq!(middle[0], 4.);
    assert!(middle[1].is_nan());
    assert_eq!(store.rows(0, 0, 3..4)?.as_slice(), &[6., 7.]);
    assert_eq!(store.reads(), 1);
    store.rows(1, 0, 2..3)?;
    store.rows(0, 1, 2..3)?;
    store.rows(0, 0, 3..5)?;
    assert_eq!(store.reads(), 4);
    assert!(store.cached_stats(0, 0)?.is_none());
    let s = store.stats(0, 0)?;
    assert_eq!((s.min, s.max, s.count, store.reads()), (-9., 9., 9, 5));
    Ok(())
}

#[test]
fn cached_rows_are_never_a_whole_plane_or_a_statistic() -> Result<()> {
    let dir = tempdir()?;
    let mut store = open(dir.path(), &[], 0);
    store.set_budget(4 * size_of::<f32>());
    assert_eq!(store.rows(0, 0, 1..2)?[0], 2.);
    assert_eq!(store.rows(0, 0, 0..1)?[0], 0.);
    assert_eq!(store.rows(0, 0, 1..2)?[0], 2.);
    assert_eq!(store.reads(), 2);
    assert!(store.cached_stats(0, 0)?.is_none());
    let s = store.stats(0, 0)?;
    assert_eq!((s.min, s.max, s.count), (0., 2., 2));
    assert_eq!(store.rows(0, 0, 1..2)?[0], 2.);
    assert_eq!(store.reads(), 3);
    store.set_budget(0);
    store.rows(0, 0, 0..1)?;
    store.rows(0, 0, 0..1)?;
    assert_eq!(store.reads(), 5);
    Ok(())
}

#[test]
fn exact_stats_survive_lru_eviction() -> Result<()> {
    let dir = tempdir()?;
    let mut store = open(dir.path(), &[], 0);
    store.set_budget(2 * 4 * size_of::<f32>());
    store.read(0, 0)?;
    store.read(1, 0)?;
    store.read(0, 0)?;
    store.read(2, 0)?;
    store.read(0, 0)?;
    assert_eq!(store.reads(), 3);
    let mut total = Stats::default();
    for t in 0..3 {
        total.merge(store.stats(t, 0)?);
    }
    assert_eq!((total.min, total.max, total.count), (0., 22., 6));
    assert_eq!(store.reads(), 3);
    store.read(1, 0)?;
    assert_eq!(store.reads(), 4);
    store.set_budget(0);
    store.read(1, 0)?;
    store.read(1, 0)?;
    assert_eq!(store.reads(), 6);
    assert!(store.read(3, 0).is_err());
    assert!(store.stats(0, 2).is_err());
    store.flush()?;
    assert!(!dir.path().join("cache").exists());
    Ok(())
}

#[test]
fn extending_and_changing_archives() -> Result<()> {
    let dir = tempdir()?;
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    fs::write(&a, "a")?;
    fs::write(&b, "b")?;
    let mut month = open(dir.path(), &[&b], 1);
    month.read(0, 0)?;
    month.flush()?;
    let mut both = open(dir.path(), &[&a, &b], 0);
    assert_eq!(both.stats(1, 0)?.max, 12.);
    assert_eq!(both.reads(), 0);
    both.stats(0, 0)?;
    both.stats(1, 1)?;
    assert_eq!(both.reads(), 2);
    both.flush()?;
    fs::write(&b, "b-2")?;
    let mut revisited = open(dir.path(), &[&a, &b], 0);
    revisited.stats(0, 0)?;
    assert_eq!(revisited.reads(), 0);
    revisited.stats(1, 0)?;
    assert_eq!(revisited.reads(), 1);
    fs::write(&b, "b-3")?;
    assert!(revisited.flush().is_err());
    Ok(())
}

#[test]
fn concurrent_writers_corruption_and_reset() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("input");
    fs::write(&path, "a")?;
    let reopen = || open(dir.path(), &[&path], 0);
    let mut first = reopen();
    let mut second = reopen();
    first.stats(0, 0)?;
    second.stats(0, 1)?;
    std::thread::scope(|s| -> Result<()> {
        let a = s.spawn(move || first.flush());
        let b = s.spawn(move || second.flush());
        a.join().unwrap()?;
        b.join().unwrap()
    })?;
    let mut found = reopen();
    found.stats(0, 0)?;
    found.stats(0, 1)?;
    assert_eq!(found.reads(), 0);
    found.clear_stats();
    found.stats(0, 1)?;
    assert_eq!(found.reads(), 1);
    found.flush()?;
    let mut rebuilt = reopen();
    rebuilt.stats(0, 1)?;
    assert_eq!(rebuilt.reads(), 0);
    rebuilt.stats(0, 0)?;
    assert_eq!(rebuilt.reads(), 1);
    let db = fs::read_dir(dir.path().join("cache"))?
        .filter_map(|f| f.ok().map(|e| e.path()))
        .find(|p| p.extension().is_some_and(|s| s == "stats"))
        .unwrap();
    let mut bad = fs::read(&db)?;
    *bad.last_mut().unwrap() ^= 0x01;
    fs::write(db, bad)?;
    let mut damaged = reopen();
    damaged.stats(0, 1)?;
    assert_eq!(damaged.reads(), 1);
    Ok(())
}

#[test]
fn rebuilding_invalidates_another_sessions_pending_writes() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("input");
    fs::write(&path, "a")?;
    let reopen = || open(dir.path(), &[&path], 0);
    let mut older = reopen();
    older.stats(0, 0)?;
    let mut newer = reopen();
    newer.clear_stats();
    newer.stats(0, 1)?;
    newer.flush()?;
    assert!(older.flush().is_err());
    let mut current = reopen();
    current.stats(0, 1)?;
    assert_eq!(current.reads(), 0);
    current.stats(0, 0)?;
    assert_eq!(current.reads(), 1);
    Ok(())
}

#[test]
fn unusable_cache_keeps_memory_stats_and_checks_input() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("input");
    fs::write(&path, "a")?;
    fs::write(dir.path().join("cache"), "directory unavailable")?;
    let mut s = open(dir.path(), &[&path], 0);
    let before = s.stats(0, 0)?;
    s.flush()?;
    assert!(s.cache_warning().is_some());
    assert_eq!(s.stats(0, 0)?, before);
    assert_eq!(s.reads(), 1);
    s.stats(0, 1)?;
    fs::write(&path, "changed")?;
    assert!(s.flush().is_err());
    Ok(())
}

#[test]
fn packed_rewrite_with_same_size_and_mtime() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("packed.nc");
    let mut bytes = include_bytes!("../nc/packed.nc").to_vec();
    fs::write(&path, &bytes)?;
    let old = path.metadata()?.modified()?;
    let scan = || -> Result<(Stats, usize)> {
        let src = crate::nc::open(&path)?.remove(0);
        let mut s = Store::new(crate::grid::normalize(src)?, Some(dir.path().join("cache")));
        let summary = s.stats(0, 0)?;
        s.flush()?;
        Ok((summary, s.reads()))
    };
    let (first, reads) = scan()?;
    assert_eq!(
        (first.min, first.max, first.count, reads),
        (250., 255., 4, 1)
    );
    assert_eq!(scan()?, (first, 0));

    // この classic ファイルで唯一の 0.25 は倍精度の scale_factor。
    let pos = bytes
        .windows(8)
        .position(|a| a == 0.25f64.to_be_bytes())
        .unwrap();
    bytes[pos..pos + 8].copy_from_slice(&0.75f64.to_be_bytes());
    fs::write(&path, &bytes)?;
    fs::OpenOptions::new()
        .write(true)
        .open(&path)?
        .set_modified(old)?;
    let (updated, reads) = scan()?;
    assert_eq!(
        (updated.min, updated.max, updated.count, reads),
        (250., 265., 4, 1)
    );
    Ok(())
}

#[test]
fn quick_cloud_frame_defers_stats_without_reloading() -> Result<()> {
    let dir = tempdir()?;
    let mut store = open(dir.path(), &[], 0);
    store.read_for_display(0, 0)?;
    assert_eq!(store.cached_stats(0, 0)?, None);
    let stats = store.stats(0, 0)?;
    assert_eq!((stats.min, stats.max, stats.count), (0., 2., 2));
    assert_eq!(store.reads(), 1);
    assert_eq!(store.cached_stats(0, 0)?, Some(stats));
    Ok(())
}

#[test]
fn reverse_window_loads_only_the_missing_plane() -> Result<()> {
    let dir = tempdir()?;
    let mut store = open(dir.path(), &[], 0);
    store.set_budget(2 * 4 * size_of::<f32>());
    for t in 1..=2 {
        store.read_for_display(t, 0)?;
    }
    let mut missing = [false; 2];
    store.keep_window(0, 0, &mut missing);
    assert_eq!(missing, [true, false]);
    for t in 0..=1 {
        store.read_for_display(t, 0)?;
    }
    assert_eq!(store.reads(), 3);
    Ok(())
}
