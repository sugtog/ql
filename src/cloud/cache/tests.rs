use super::*;

fn trim(dir: &Path, budget: u64, limit: usize) {
    cache_state(dir, None).update(dir, |state, _| state.trim(budget, limit));
}

#[test]
fn range_cache_checks_integrity_expiry_and_budget() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().join("arco-v1");
    let url = format!("{}/temperature/1.0.0.0", super::super::BASE_URL);
    let entry = |start| Entry {
        path: dir.join(format!("arco-{start}.qlc")),
        range_len: None,
        cache: cache_state(&dir, None),
    };
    assert!(Entry::new(Some(temp.path()), "https://example.org/era5", None).is_none());
    if let Some(a) = Entry::new(Some(temp.path()), &url, Some((0, 4))) {
        assert_ne!(
            a.path,
            Entry::new(Some(temp.path()), &url, Some((5, 9)))
                .unwrap()
                .path
        );
    }
    let a = entry(0);
    let data = vec![8, 1, 6, 0];
    a.save(&data);
    assert_eq!(a.payload_len(4, false), Some(4));
    assert_eq!(a.read(4, false), Some(data.clone()));
    assert_eq!(a.read(3, false), None);
    fs::write(&a.path, [1, 2, 3, 4, 5, 6, 7, 8])?;
    let old = SystemTime::now() - Duration::from_secs(86400);
    fs::File::options()
        .write(true)
        .open(&a.path)?
        .set_times(fs::FileTimes::new().set_accessed(old))?;
    let accessed = fs::metadata(&a.path)?.accessed()?;
    assert_eq!(a.read(4, false), None);
    assert_eq!(fs::metadata(&a.path)?.accessed()?, accessed);
    a.save(&data);
    let age = SystemTime::now() - Duration::from_secs(601);
    fs::File::options()
        .write(true)
        .open(&a.path)?
        .set_modified(age)?;
    assert_eq!(a.payload_len(4, false), None);
    assert_eq!(a.read(4, false), None);
    assert_eq!(a.read(4, true), Some(data.clone()));
    fs::write(&a.path, [1, 2, 3, 4, 5, 6, 7, 8])?;
    assert_eq!(a.read(4, true), None);
    entry(10).save(&data);
    let foreign = dir.join("arco-other-session.qlc");
    fs::write(&foreign, b"session2")?;
    cache_state(&dir, None).update(&dir, |state, _| assert!(state.files.contains_key(&foreign)));
    let keep = dir.join("other");
    fs::write(&keep, b"untouched")?;
    trim(&dir, 8, 1);
    assert_eq!(
        fs::read_dir(&dir)?
            .flatten()
            .filter(|entry| file_info(&entry.path()).is_some())
            .count(),
        1
    );
    assert_eq!(fs::read(keep)?, b"untouched");
    Ok(())
}

#[test]
fn epoch_suffix_keeps_regular_keys_unchanged() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let url = format!("{}/temperature/1.0.0.0", super::super::BASE_URL);
    let entry = Entry::new(Some(dir.path()), &url, Some((0, 4))).unwrap();
    let path = entry.path.clone();
    assert_eq!(entry.epoch(None).path, path);
    assert!(
        Entry::new(Some(dir.path()), &url, Some((0, 4)))
            .unwrap()
            .epoch(Some(42))
            .path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with("-e42.qlc")
    );
    Ok(())
}

#[test]
fn cache_budget_accepts_positive_mib_only() {
    assert_eq!(positive_mib(Some(OsStr::new("1"))), Some(1));
    assert_eq!(positive_mib(Some(OsStr::new(" 2 "))), Some(2));
    for invalid in ["0", "bad", "18446744073709551615"] {
        assert_eq!(positive_mib(Some(OsStr::new(invalid))), None);
    }
}

#[test]
fn tables_and_coordinates_share_one_lru() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let file = |name: &str| dir.path().join(format!("arco-{name}.qlc"));
    let anchors = [".zmetadata", "longitude_0", "latitude_0", "level_0"];
    let write = |key: &str, age: u64| -> std::io::Result<()> {
        let mut f = fs::File::create(file(key))?;
        f.write_all(&[0; 8])?;
        let t = UNIX_EPOCH + Duration::from_secs(age);
        f.set_times(fs::FileTimes::new().set_modified(t).set_accessed(t))
    };
    for name in anchors {
        write(name, 42)?;
    }
    for t in 1..=20 {
        write(&format!("temperature_{t}.0.0.0-0-4095-e42"), t * 2)?;
    }
    let body = "temperature_20.0.0.0-4096-8191-e42";
    write(body, 41)?;
    trim(dir.path(), 1024, 6);
    assert!(file(body).exists());
    assert!(file("temperature_20.0.0.0-0-4095-e42").exists());
    assert!(anchors.iter().all(|key| file(key).exists()));
    assert_eq!(fs::read_dir(dir.path())?.count(), 6);
    Ok(())
}

#[test]
fn concurrent_saves_trim_from_one_inventory() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut tasks = Vec::new();
    for i in 0..12_u8 {
        let root = dir.path().to_owned();
        tasks.push(std::thread::spawn(move || {
            let entry = Entry {
                path: root.join(format!("arco-{i}.qlc")),
                range_len: None,
                cache: cache_state(&root, None),
            };
            let data = vec![i; 16];
            entry.save(&data);
        }));
    }
    for task in tasks {
        task.join().unwrap();
    }
    trim(dir.path(), 80, 4);
    let files: Vec<_> = fs::read_dir(dir.path())?
        .flatten()
        .filter_map(|entry| file_info(&entry.path()).map(|_| entry.path()))
        .collect();
    assert!(files.len() <= 4);
    let bytes: u64 = files
        .iter()
        .map(|path| fs::metadata(path).unwrap().len())
        .sum();
    assert!(bytes <= 80);
    Ok(())
}

#[test]
fn hits_refresh_lru_without_extending_ttl_or_touching_probes() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().join("arco-v1");
    let url = format!("{}/temperature/1.0.0.0", super::super::BASE_URL);
    let entry = |start| Entry::new(Some(temp.path()), &url, Some((start, start + 3))).unwrap();
    let a = entry(0);
    let b = entry(4);
    let data = [1, 2, 3, 4];
    let now = SystemTime::now();
    for (e, age) in [(&a, 20 * 86_400), (&b, 10 * 86_400)] {
        e.save(&data);
        let time = now - Duration::from_secs(age);
        fs::File::options()
            .write(true)
            .open(&e.path)?
            .set_times(fs::FileTimes::new().set_modified(time).set_accessed(time))?;
    }
    let created = fs::metadata(&a.path)?.modified()?;
    let probed = fs::metadata(&b.path)?.accessed()?;
    assert_eq!(a.read(4, false).as_deref(), Some(&data[..]));
    assert_eq!(b.payload_len(4, false), Some(4));
    assert_eq!(created, fs::metadata(&a.path)?.modified()?);
    assert_eq!(probed, fs::metadata(&b.path)?.accessed()?);
    // 別のプロセスからも同じ順序になる。
    let mut other = CacheState::default();
    assert!(other.rebuild(&dir));
    other.trim(8, 1);
    assert!(a.path.is_file());
    assert!(!b.path.is_file());
    let expired = now - Duration::from_secs(30 * 86_400 + 1);
    fs::File::options()
        .write(true)
        .open(&a.path)?
        .set_modified(expired)?;
    assert!(a.read(4, false).is_none());
    assert_eq!(a.read(4, true).as_deref(), Some(&data[..]));
    Ok(())
}

#[test]
fn applying_limits_is_lazy_until_the_first_write_and_off_keeps_files() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = Some(temp.path());
    let dir = temp.path().join("arco-v1");
    set_limit_mib(root, 2);
    set_limit_mib(root, 2);
    assert!(!dir.exists());
    let url = format!("{}/temperature/1.0.0.0", super::super::BASE_URL);
    let entry = |a, b| Entry::new(root, &url, Some((a, b))).unwrap();
    let data = vec![42; 700000];
    let a = entry(0, 699999);
    let b = entry(700000, 1399999);
    a.save(&data);
    b.save(&data);
    assert!(a.path.exists() && b.path.exists());
    set_limit_mib(root, 0);
    assert!(Entry::new(root, &url, None).is_none());
    assert!(a.read(data.len(), false).is_none());
    assert!(a.path.exists() && b.path.exists());
    set_limit_mib(root, 1);
    assert!(!a.path.exists() && b.path.exists());
    let large = entry(0, MIB - 1);
    large.save(&vec![99; MIB as usize]);
    assert!(!large.path.exists() && b.path.exists());
    Ok(())
}

#[test]
fn disk_pressure_reduces_the_budget_and_limits_temp_files() {
    let limit = 2048 * MIB;
    assert_eq!(budgets(limit, 4096 * MIB, 0), (limit, limit));
    assert_eq!(budgets(limit, 512 * MIB, limit), (1536 * MIB, 496 * MIB));
    assert_eq!(budgets(limit, 8 * MIB, 1016 * MIB), (512 * MIB, 0));
    assert_eq!(budgets(limit, 0, limit), (1024 * MIB, 0));
    assert_eq!(budgets(limit, 0, 0), (0, 0));
}

#[test]
fn low_space_trims_immediately_and_recovers_without_changing_the_setting() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut state = CacheState::default();
    let write = |i, n, state: &mut CacheState| -> std::io::Result<()> {
        let path = temp.path().join(format!("arco-{i}.qlc"));
        fs::File::create(&path)?.set_len(n)?;
        state.record(&path);
        Ok(())
    };
    for i in 0..4 {
        write(i, MIB / 4, &mut state)?;
    }
    state.with_budget(MIB, Some(0), |_, writable| assert_eq!(writable, 0));
    assert_eq!(state.bytes, MIB / 2);
    assert_eq!(state.files.len(), 2);
    state.with_budget(MIB, Some(3 * 1024 * MIB), |state, writable| {
        assert_eq!(writable, MIB);
        write(4, MIB / 2, state).unwrap();
    });
    assert_eq!(state.bytes, MIB);
    assert_eq!(state.files.len(), 3);
    Ok(())
}

#[test]
fn interleaved_writers_recheck_hits_and_share_bounded_changes() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().join("arco-v1");
    let log = dir.with_extension("changes");
    let new_writer = || {
        Arc::new(Cache {
            limit: AtomicU64::new(16),
            state: Mutex::default(),
        })
    };
    let left = new_writer();
    let right = new_writer();
    let file = |i| dir.join(format!("arco-{i:03}.qlc"));
    let entry = |i, cache: &Arc<Cache>| Entry {
        path: file(i),
        cache: cache.clone(),
        range_len: Some(4),
    };
    let data = [9; 4];
    entry(0, &left).save(&data);
    entry(1, &right).save(&data);
    assert_eq!(entry(0, &left).read(4, false).as_deref(), Some(&data[..]));
    entry(2, &right).save(&data);
    assert!(file(0).exists() && !file(1).exists() && file(2).exists());
    assert!(!log.exists());
    for i in 3..40 {
        let cache = if i % 2 == 1 { &left } else { &right };
        entry(i, cache).save(&data);
        assert_eq!(fs::read_dir(&dir)?.count(), 2);
        assert!(file(i - 1).exists() && file(i).exists());
        assert_eq!(cache.state.lock().unwrap().bytes, 16);
    }
    let mut history: Vec<serde_json::Value> = serde_json::from_slice(&fs::read(&log)?)?;
    assert_eq!(history.len(), 24);
    history.insert(0, history[0].clone());
    fs::write(log, serde_json::to_vec(&history)?)?;
    entry(40, &right).save(&data);
    assert_eq!(fs::read_dir(&dir)?.count(), 2);
    assert!(file(39).exists() && file(40).exists());
    let history: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(dir.with_extension("changes"))?)?;
    assert_eq!(history.len(), 1);
    Ok(())
}
