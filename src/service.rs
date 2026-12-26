//! 読み取り中も端末は編集可能。古い要求の計算は次の面を読む前に止める。
use crate::{
    app::shell::Running,
    channel::{self, Client, Directory, Reply, Request, Server},
    config,
    editor::History,
    engine::Engine,
    export, tty,
    view::{Description, Frame, View},
};
use anyhow::{Context, Result, ensure};
use crossbeam_channel::{RecvTimeoutError, Sender};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

pub fn local(args: Vec<String>) -> Client {
    let (mut client, server) = channel::pair();
    let tx = server.tx.clone();
    let reader = thread::spawn(move || {
        if let Err(e) = serve(server, Some(args), false, false) {
            let _ = tx.send(Reply::End(format!("{e:#}")));
        }
    });
    client.attach_reader(reader);
    client
}

struct Plot {
    id: u64,
    info: Arc<Description>,
    frame: Frame,
    size: crate::render::Size,
    warm: bool,
}

// 次の NetCDF 面の読み取りと表示用データの作成を重ねる。
// 順番を守るため作成側は1つにし、読み出し済みの待機は1枚に限る。
fn encoder(latest: Arc<AtomicU64>, reply: Sender<Reply>, remote: bool) -> Sender<Plot> {
    let (tx, queue) = crossbeam_channel::bounded::<Plot>(1);
    thread::spawn(move || {
        crate::runtime::interactive(false);
        for Plot {
            id,
            info,
            frame,
            size,
            warm,
        } in queue
        {
            if latest.load(Ordering::Acquire) != id {
                continue;
            }
            let packet = crate::stream::Packet::encode(&frame, &info.fields, size);
            let message = match packet {
                Ok(Some(p)) => Reply::Plot(id, Box::new(p), warm),
                _ => Reply::Frame(id, Arc::new(frame), warm),
            };
            if latest.load(Ordering::Acquire) == id {
                // 手元の先読みでも同じ可逆な表示用データを使い、全球3面を保持しない。
                let message = if remote {
                    message
                } else {
                    channel::Message::unpack(message)
                };
                if reply.send(message).is_err() {
                    break;
                }
                if !remote {
                    crate::app::wake();
                }
            }
        }
    });
    tx
}

fn directory(path: &str, remote: bool) -> Result<Directory> {
    // 起点はデータを開いたプロセスの作業ディレクトリ。リンク名はそのまま残す。
    let mut path = std::path::absolute(path)?;
    // 手入力の ../ はリンクの参照先で解決し、次に一覧から親へ戻る位置を正す。
    if path
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        path = path.canonicalize()?;
    }
    let path = path
        .to_str()
        .filter(|p| !p.chars().any(char::is_control))
        .context("表示できない文字がパスに含まれています")?;
    let mut entries = Vec::new();
    let mut bytes = 0;
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.chars().any(char::is_control) {
            continue;
        }
        let mut kind = entry.file_type()?;
        if kind.is_symlink() {
            let Ok(target) = entry.path().metadata() else {
                continue;
            };
            kind = target.file_type();
        }
        if kind.is_dir() || kind.is_file() {
            // フルパスは1回だけ送る。各項目は文字列長8バイト、名前、種別1バイト。
            bytes += name.len() + 9;
            ensure!(bytes <= 16 * 1024 * 1024, "ディレクトリの項目が多すぎます");
            entries.push((name, kind.is_dir()));
        }
    }
    entries.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(Directory {
        host: if remote {
            crate::engine::hostname()?
        } else {
            String::new()
        },
        path: path.to_owned(),
        entries,
    })
}

// 共有ファイルシステムの応答待ちでもキー入力と図の取得を止めない。
// 最初に一覧を開いたときだけ1スレッドを作り、待機中の要求は最新の1件に絞る。
fn directory_reader(reply: Sender<Reply>, remote: bool) -> impl Fn(u64, String) {
    let (send, pending) = crossbeam_channel::bounded::<(u64, String)>(1);
    let jobs = pending.clone();
    thread::spawn(move || {
        while let Ok((id, path)) = jobs.recv() {
            let result = directory(&path, remote).map_err(|e| format!("{e:#}"));
            if !jobs.is_empty() {
                continue;
            }
            if reply.send(Reply::Directory(id, result)).is_err() {
                break;
            }
            if !remote {
                crate::app::wake();
            }
        }
    });
    move |id, path| {
        let _ = pending.try_recv();
        let _ = send.try_send((id, path));
    }
}

#[test]
fn list_from_working_directory_and_follow_links() -> Result<()> {
    use std::{fs, os::unix::fs::symlink};
    let here = directory(".", false)?;
    assert_eq!(std::path::Path::new(&here.path), std::env::current_dir()?);
    assert!(here.host.is_empty());
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path();
    fs::create_dir(dir.join("z"))?;
    fs::write(dir.join(".hidden"), [])?;
    fs::write(dir.join("a b.nc"), [])?;
    fs::write(dir.join("bad\nname"), [])?;
    symlink("z", dir.join("x"))?;
    symlink("a b.nc", dir.join("file"))?;
    symlink("absent", dir.join("broken"))?;
    let parent = directory(dir.join("x/..").to_str().unwrap(), false)?;
    assert_eq!(std::path::Path::new(&parent.path), dir.canonicalize()?);
    let (tx, rx) = crossbeam_channel::unbounded();
    let list = directory_reader(tx, true);
    list(7, dir.to_str().unwrap().into());
    let Reply::Directory(7, Ok(item)) = rx.recv_timeout(Duration::from_secs(2))? else {
        anyhow::bail!("一覧を受信できません")
    };
    assert_eq!(item.host, crate::engine::hostname()?);
    assert_eq!(
        item.entries,
        [
            ("x".into(), true),
            ("z".into(), true),
            (".hidden".into(), false),
            ("a b.nc".into(), false),
            ("file".into(), false)
        ]
    );
    Ok(())
}

pub fn serve(server: Server, args: Option<Vec<String>>, remote: bool, login: bool) -> Result<()> {
    let Server {
        tx, rx, generation, ..
    } = server;
    let arguments = if let Some(a) = args {
        a
    } else {
        match rx.recv()? {
            Request::Start(a) => a,
            Request::Disconnected(reason) => anyhow::bail!("{reason}"),
            _ => anyhow::bail!("起動情報がありません"),
        }
    };
    crate::catalog::validate(&arguments)?;
    let mut history = if login {
        load_history(&tx)
    } else {
        History::default()
    };
    let mut term = if login && tty::interactive() {
        let reply = tx.clone();
        Some(tty::Terminal::start(move |k| {
            let _ = reply.send(Reply::Key(k));
        })?)
    } else {
        None
    };
    let mut english = false;
    let (jobs, queue) = crossbeam_channel::unbounded::<Request>();
    // 送信待ちの先読みを打ち切り、次の表示に必要な I/O をすぐに始める。
    let (change, changed) = crossbeam_channel::bounded(1);
    let advance = |id| {
        generation.store(id, Ordering::Release);
        let _ = change.try_send(());
    };
    let ahead = crate::cloud::Ahead::default();
    let attached = ahead.clone();
    let latest = generation.clone();
    let reply = tx.clone();
    let policy = || {
        crate::cloud::CachePolicy::load(|message| {
            let _ = tx.send(Reply::Notice(message));
        })
    };
    let mut cache = policy();
    let work = thread::spawn(move || {
        crate::runtime::interactive(false);
        let result = || -> Result<()> {
            let open = |args: &[String], id| {
                let input = crate::engine::ReadOptions {
                    cache: config::cache_dir(),
                    generation: Some(latest.clone()),
                    ..Default::default()
                };
                Engine::open_checked(args, remote, input, &|| {
                    ensure!(latest.load(Ordering::Acquire) == id, "中止しました");
                    Ok(())
                })
            };
            let mut args = arguments;
            let mut engine = open(&args, 0)?;
            engine.activate(&attached);
            let mut info = Arc::new(engine.info.clone());
            reply.send(Reply::Ready(info.clone(), cache))?;
            let mut plots = None;
            // 転送した図の直近の数値を共有する。カーソルがタイルをまたぐたびに
            // 時間フィルターを再計算したり、外部ストアへ要求したりしない。
            let mut last_plot: Option<Frame> = None;
            let mut warned = false;
            for req in queue {
                if latest.load(Ordering::Acquire) == u64::MAX {
                    break;
                }
                let mut plot = None;
                let cached_only = matches!(req, Request::Cached(..));
                let extending = matches!(req, Request::Extend(..));
                let (id, view, pre) = match req {
                    Request::Cached(i, v, size) => {
                        plot = Some(size);
                        (i, v, true)
                    }
                    Request::Plot(i, v, size, warm) => {
                        plot = Some(size);
                        (i, v, warm)
                    }
                    Request::Probe(i, v, point) => {
                        let mut current = |_, _| {
                            ensure!(latest.load(Ordering::Acquire) == i, "中止しました");
                            Ok(())
                        };
                        if latest.load(Ordering::Acquire) == i {
                            let tile = if let Some(f) = last_plot.as_ref().filter(|f| {
                                crate::engine::same_values(&f.view, &v)
                                    && f.view.transform == v.transform
                            }) {
                                crate::stream::Tile::new(f, point).map(|mut tile| {
                                    tile.view = v.clone();
                                    tile
                                })
                            } else if crate::cloud::requested(&args) {
                                attached.cached(|| engine.probe(&v, point, &mut current))
                            } else {
                                engine.probe(&v, point, &mut current)
                            };
                            reply.send(Reply::Probe(i, tile.ok().map(Box::new)))?;
                        }
                        continue;
                    }
                    Request::Choices(i, name) => {
                        if latest.load(Ordering::Acquire) == i {
                            let choices = crate::catalog::registered_vars(&name);
                            reply.send(match choices {
                                Ok(vars) => Reply::Choices(i, name, vars),
                                Err(e) => Reply::Error(i, format!("{e:#}")),
                            })?;
                        }
                        continue;
                    }
                    Request::Open(i, inputs) | Request::Extend(i, inputs) => {
                        let attempt = (|| -> Result<_> {
                            let next_args = if extending {
                                crate::catalog::extend(&args, &inputs)?
                            } else {
                                inputs
                            };
                            engine.flush()?;
                            let next = open(&next_args, i)?;
                            if extending {
                                next.check_extension(&info)?;
                            }
                            Ok((next_args, next))
                        })();
                        if latest.load(Ordering::Acquire) != i {
                            reply.send(Reply::Error(i, "中止しました".into()))?;
                        } else if let Ok((next_args, mut next)) = attempt {
                            if extending {
                                next.reuse_cloud_planes(&mut engine);
                            }
                            next.activate(&attached);
                            args = next_args;
                            engine = next;
                            last_plot = None;
                            warned = false;
                            info = Arc::new(engine.info.clone());
                            reply.send(Reply::Opened(i, info.clone()))?;
                        } else if let Err(e) = attempt {
                            reply.send(Reply::Error(i, format!("{e:#}")))?;
                        }
                        continue;
                    }
                    Request::Precompute(i, v) => {
                        let result = precompute(&mut engine, &v, i, &latest, &reply);
                        reply.send(
                            result
                                .map(|()| Reply::Prepared(i))
                                .unwrap_or_else(|e| Reply::Error(i, format!("{e:#}"))),
                        )?;
                        continue;
                    }
                    Request::Scale(key, bounds) => {
                        engine.remember_bounds(key, *bounds);
                        continue;
                    }
                    Request::Fetch(i, v) => (i, v, false),
                    Request::Warm(i, v) => (i, v, true),
                    Request::Reproduce(i, v, key) => {
                        if latest.load(Ordering::Acquire) != i {
                            continue;
                        }
                        let next = (|| -> Result<Engine> {
                            engine.flush()?;
                            let fresh = open(&args, i)?;
                            ensure!(
                                crate::preset::input_key(&fresh.info)? == key,
                                "{}",
                                crate::preset::UPDATED
                            );
                            Ok(fresh)
                        })();
                        match next {
                            Ok(mut fresh) => {
                                fresh.activate(&attached);
                                engine = fresh;
                                last_plot = None;
                            }
                            Err(e) => {
                                reply.send(Reply::Error(i, format!("{e:#}")))?;
                                continue;
                            }
                        }
                        (i, v, false)
                    }
                    Request::Refresh(i, v) => {
                        last_plot = None;
                        engine.clear_stats();
                        (i, v, false)
                    }
                    Request::Save(i, v, s) => {
                        if latest.load(Ordering::Acquire) != i {
                            continue;
                        }
                        let result = save(&mut engine, i, &v, &s, &reply, &latest);
                        reply.send(result.unwrap_or_else(|e| Reply::Error(i, format!("{e:#}"))))?;
                        continue;
                    }
                    _ => continue,
                };
                if latest.load(Ordering::Acquire) != id {
                    continue;
                }
                let mut last = Instant::now();
                let mut reported = false;
                let mut check = |i: usize, n: usize| -> Result<()> {
                    ensure!(latest.load(Ordering::Acquire) == id, "中止しました");
                    if !pre && last.elapsed() > Duration::from_millis(180) {
                        reply.send(Reply::Progress(id, i, n))?;
                        reported = true;
                        last = Instant::now();
                    }
                    Ok(())
                };
                let source = !pre
                    && plot.is_none()
                    && view.layers().iter().any(|&i| {
                        info.fields
                            .get(i)
                            .is_some_and(|m| !crate::units::native(m, &view, i))
                    });
                let frame = if source {
                    engine.frame_source(&view, None, &mut check)
                } else if cached_only {
                    attached.cached(|| engine.prefetch_cached(&view, plot, &mut check))
                } else if pre {
                    engine.prefetch(&view, plot, &mut check)
                } else {
                    engine.frame_for(&view, plot, &mut check)
                };
                if latest.load(Ordering::Acquire) != id {
                    continue;
                }
                match frame {
                    Ok(f) => {
                        // 最後の読取件数を、圧縮・転送中の進捗として残さない。
                        if remote && reported {
                            reply.send(Reply::Transferring(id))?;
                        }
                        if !pre {
                            last_plot = (plot.is_some()
                                && f.display.is_none()
                                && crate::cloud::requested(&args)
                                && !engine.uses_partial_display(&view))
                            .then(|| f.clone());
                        }
                        if !pre && engine.retains_time_window(&view) {
                            reply.send(Reply::Retained(id, Box::new(view)))?;
                        }
                        // 手元で直ちに描く地域図は実値をそのまま渡す。階級への
                        // 符号化は SSH 転送・先読み等で使う。
                        if let Some(size) = plot
                            .filter(|_| remote || pre || !crate::engine::regional_display(&f.view))
                        {
                            let tx = plots.get_or_insert_with(|| {
                                encoder(latest.clone(), reply.clone(), remote)
                            });
                            let job = Plot {
                                id,
                                info: info.clone(),
                                frame: f,
                                size,
                                warm: pre,
                            };
                            while latest.load(Ordering::Acquire) == id {
                                crossbeam_channel::select_biased! {
                                    recv(changed) -> update => if update.is_err() { break; },
                                    send(tx,job) -> sent => {
                                        sent.map_err(|_| anyhow::anyhow!("表示用データの作成が停止しました"))?;
                                        break;
                                    }
                                }
                            }
                        } else {
                            let message = if source {
                                Reply::Source(id, Arc::new(f))
                            } else {
                                Reply::Frame(id, Arc::new(f), pre)
                            };
                            reply.send(message)?;
                        }
                    }
                    Err(_) if cached_only => reply.send(Reply::NotCached(id, Box::new(view)))?,
                    Err(e) if !pre => reply.send(Reply::Error(id, format!("{e:#}")))?,
                    // SSH・公開データでは、取得中の先読みを本要求として待つ場合がある。
                    Err(_) => reply.send(Reply::WarmFailed(id, Box::new(view)))?,
                }
                if !remote {
                    crate::app::wake();
                }
                if !warned && let Some(text) = engine.stores.iter().find_map(|s| s.cache_warning())
                {
                    warned = true;
                    reply.send(Reply::Notice(text.to_string()))?;
                }
            }
            engine.flush()
        }();
        if latest.load(Ordering::Acquire) == u64::MAX && result.is_err() {
            return Ok(());
        }
        if let Err(e) = &result {
            let _ = reply.send(Reply::End(format!("{e:#}")));
        }
        result
    });
    let mut disconnected = None;
    // 端末の入出力エラーでも読み取り中のスレッドを残さない。
    let dispatch = (|| -> Result<()> {
        // シェルの入出力は格子の読み取りと独立。実行中だけ終了を確認する。
        let mut shell: Option<(u64, Running)> = None;
        let mut list = None;
        loop {
            let req = if let Some((id, command)) = &mut shell {
                if let Some(result) = command.poll() {
                    tx.send(Reply::Shell(*id, result.map_err(|e| format!("{e:#}"))))?;
                    if !remote {
                        crate::app::wake();
                    }
                    shell = None;
                    continue;
                }
                match rx.recv_timeout(Duration::from_millis(20)) {
                    Ok(req) => req,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            } else {
                let Ok(req) = rx.recv() else { break };
                req
            };
            // 他の窓で変えた設定は、設定画面や入力元を開くときに再確認する。
            // 通常の時刻送り・再生では設定ファイルにアクセスしない。
            if matches!(
                req,
                Request::CacheLimit(None) | Request::Open(..) | Request::Extend(..)
            ) {
                let next = policy();
                if cache != next {
                    cache = next;
                    tx.send(Reply::CacheStatus(cache))?;
                    if !remote {
                        crate::app::wake();
                    }
                }
                if matches!(req, Request::CacheLimit(None)) {
                    continue;
                }
            }
            match req {
                Request::Disconnected(reason) => {
                    disconnected = Some(reason);
                    break;
                }
                Request::Exit => break,
                Request::Language(en) => english = en,
                Request::CacheLimit(Some(mib)) => {
                    tx.send(match crate::cloud::CachePolicy::save(mib) {
                        Ok(policy) => {
                            cache = policy;
                            Reply::CacheChanged(policy)
                        }
                        Err(e) => Reply::Notice(format!("{e:#}")),
                    })?;
                    if !remote {
                        crate::app::wake();
                    }
                }
                Request::Prompt(p) => {
                    if let Some(t) = &mut term {
                        t.draw(&p)?
                    }
                }
                Request::Remember(s, base) if login => {
                    if let Err(e) = history.push(&s, base) {
                        tx.send(Reply::Notice(e.to_string()))?
                    }
                }
                Request::Recall(depth, base) if login => {
                    tx.send(Reply::History(history.get(depth, base)))?
                }
                // SSH はログイン後の起動でも vl HOST:path でも、接続先で実行する。
                Request::Shell(id, command, window) => {
                    if shell.is_some() {
                        let msg = if english {
                            "A shell command is already running"
                        } else {
                            "シェルコマンドを実行中です"
                        };
                        tx.send(Reply::Shell(id, Err(msg.into())))?;
                        continue;
                    }
                    match Running::start(&command, window) {
                        Ok(job) => shell = Some((id, job)),
                        Err(e) => tx.send(Reply::Shell(id, Err(format!("{e:#}"))))?,
                    }
                }
                Request::StopShell(id) if shell.as_ref().is_some_and(|(n, _)| *n == id) => {
                    shell = None;
                }
                Request::ListDir(id, path) => {
                    let read = list.get_or_insert_with(|| directory_reader(tx.clone(), remote));
                    read(id, path);
                }
                Request::Cancel(id) => advance(id),
                Request::Fetch(id, ref v) | Request::Plot(id, ref v, _, false) => {
                    advance(id);
                    ahead.schedule(id, v, true, false);
                    jobs.send(req)?;
                }
                Request::Reproduce(id, ..)
                | Request::Refresh(id, _)
                | Request::Save(id, ..)
                | Request::Precompute(id, _)
                | Request::Choices(id, _)
                | Request::Open(id, _)
                | Request::Extend(id, _) => {
                    advance(id);
                    jobs.send(req)?;
                }
                Request::Warm(id, ref v) | Request::Plot(id, ref v, _, true) => {
                    ahead.schedule(id, v, false, matches!(req, Request::Plot(..)));
                    jobs.send(req)?
                }
                Request::Cached(id, v, _) if !ahead.has_payload(id, &v) => {
                    tx.send(Reply::NotCached(id, Box::new(v)))?;
                }
                Request::Cached(..) | Request::Probe(..) | Request::Scale(..) => jobs.send(req)?,
                _ => {}
            }
        }
        Ok(())
    })();
    advance(u64::MAX);
    drop(term);
    drop(jobs);
    let result = work
        .join()
        .map_err(|_| anyhow::anyhow!("読み取りが異常終了しました"))?;
    dispatch?;
    // SSH ログイン後に起動した端末にも原因と失敗終了を返す。
    if login && let Err(e) = result {
        let msg = format!("{e:#}");
        return Err(StartupError(if english {
            crate::i18n::translated(&msg)
        } else {
            msg
        })
        .into());
    }
    if let Some(msg) = disconnected {
        return Err(StartupError(if english {
            crate::i18n::translated(&msg)
        } else {
            msg
        })
        .into());
    }
    Ok(())
}

#[derive(Debug)]
pub struct StartupError(String);
impl std::fmt::Display for StartupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for StartupError {}

fn precompute(
    engine: &mut Engine,
    v: &View,
    id: u64,
    latest: &AtomicU64,
    tx: &Sender<Reply>,
) -> Result<()> {
    let mut last = Instant::now();
    engine.precompute(v, &mut |done, n| {
        ensure!(latest.load(Ordering::Acquire) == id, "中止しました");
        if last.elapsed() > Duration::from_millis(180) {
            tx.send(Reply::Progress(id, done, n))?;
            last = Instant::now();
        }
        Ok(())
    })
}
fn save(
    engine: &mut Engine,
    id: u64,
    v: &View,
    spec: &export::Save,
    tx: &Sender<Reply>,
    latest: &AtomicU64,
) -> Result<Reply> {
    if let Some(other) = export::alternative(spec)? {
        return Ok(Reply::Exists(id, other));
    }
    let current = || {
        ensure!(id == latest.load(Ordering::Acquire), "保存を中止しました");
        Ok(())
    };
    let mut check = |_: usize, _: usize| current();
    engine.prepare(v)?;
    if let Some(batch) = spec.batch {
        let fields = engine.info.fields.clone();
        export::batch_checked(
            spec,
            v,
            &fields,
            |i| {
                let view = batch.view(v, &fields[v.var], i)?;
                tx.send(Reply::Progress(id, i, batch.count()))?;
                Ok(Arc::new(engine.frame(&view, &mut check)?))
            },
            &current,
        )?;
    } else if spec.format.movie() {
        ensure!(
            !v.varies(crate::view::Axis::Time),
            "時刻軸を含む図は動画にできません"
        );
        let fields = engine.info.fields.clone();
        crate::movie::write_checked(
            spec,
            &fields,
            &mut |t| {
                let mut view = v.clone();
                crate::commands::at(&mut view, &fields[v.var], crate::view::Axis::Time, t)?;
                tx.send(Reply::Progress(
                    id,
                    t - spec.playback.start,
                    spec.playback.end + 1 - spec.playback.start,
                ))?;
                Ok(Arc::new(engine.frame(&view, &mut check)?))
            },
            &current,
        )?;
    } else {
        let f = engine.frame(v, &mut check)?;
        export::still_checked(spec, &f, &engine.info.fields, &current)?;
    }
    let path = std::path::absolute(&spec.path)?;
    Ok(Reply::Saved(id, path.display().to_string()))
}
pub fn load_history(tx: &Sender<Reply>) -> History {
    match config::history_file()
        .context("履歴ファイルを指定できません")
        .and_then(History::load)
    {
        Ok(h) => h,
        Err(e) => {
            let _ = tx.send(Reply::Notice(e.to_string()));
            History::default()
        }
    }
}
