use anyhow::{Result, ensure};
use std::process::ExitCode;
use viloka::{
    app, catalog,
    channel::{self, Reply, Request},
    config::Config,
    service, ssh,
};

mod update;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mut code = 1;
    if let Err(e) = launch(args, &mut code) {
        let mut msg = format!("{e:#}");
        if !e.is::<service::StartupError>() && Config::load().is_ok_and(|c| c.language == "en") {
            msg = viloka::i18n::translated(&msg)
        }
        eprintln!("vl: {msg}");
        return ExitCode::from(code);
    }
    ExitCode::SUCCESS
}

fn launch(args: Vec<String>, code: &mut u8) -> Result<()> {
    let name = args.first().map(String::as_str).unwrap_or("");
    if args.len() == 1 && matches!(name, "--help" | "-h" | "help") {
        let cfg = Config::load().unwrap_or_default();
        let base = cfg.index_base;
        let end = base + 7;
        println!(
            "vl PATH...\nvl -d [VAR,...] DATASET\nvl -g era5 [VAR,...] [all|final|TIME|START..END]\n\n  vl t.nc\n  vl 'era5_{{u,v,t}}_*.nc'\n  vl -d era5\n  vl -d t era5\n  vl -g era5\n  vl -g era5 q,u,v all\n  vl -g era5 q,u,v 2022-12-31T00:00Z..2023-01-01T00:00Z\n  vl host:/data/t.nc\n  vl host: -d era5\n  vl update [--dry-run]\n  vl setup HOST [--remove] [--dry-run]\n  vl attach HOST\n"
        );
        if cfg.language == "en" {
            println!(
                "In the figure or at vl>, type a command and press Enter.
  Enter  actions    help  usage     Tab  complete     Ctrl+P / Ctrl+N  history
  ← →  time     ↑ ↓  level      Ctrl+B / Ctrl+F  back / forward      Space  play / pause
  Ctrl+E  level       Ctrl+Q  colormap      +  layers
  Ctrl+C  climatology   Ctrl+A  anomaly   Ctrl+S  save   q  quit
  Drag to zoom. Shift-click for a time series. Cmd/Ctrl and + or − resize the window.

  proj                 Choose a projection (Ctrl+G)
  proj platecarree     Switch directly to PlateCarree
  save figure.png      Save a still image
  lon 60 150           Show 60–150°E
  lev 850              Select 850 hPa
  time #{base}              First time in the opened period
  ts 60 150 -10 10     Area mean time series
  unit C               Show temperature in °C
  math 2 -1            Display 2x − 1 after unit conversion
  filter               Filter time or space by period or wavelength
  filter time lanczos lowpass 10d
  filter off           Restore unfiltered data
  range exact          Fix the range using all times on this level
  batch time #{base} #{end} png Save the first eight times as separate images"
            )
        } else {
            println!(
                "図または端末の vl> で入力し、Enter で確定します。
  Enter  操作一覧    help  使い方    Tab  補完    Ctrl+P / Ctrl+N  履歴
  ← →  時刻    ↑ ↓  高度    Ctrl+B / Ctrl+F  戻る・進む    Space  再生・停止
  Ctrl+E  高度        Ctrl+Q  配色        +  重ね描き
  Ctrl+C  気候値    Ctrl+A  偏差    Ctrl+S  保存    q  終了
  ドラッグで拡大、Shift＋クリックで時系列、Cmd / Ctrl と ＋ / − で窓の拡縮

  proj                   地図投影の一覧を開く（Ctrl+G）
  proj platecarree       PlateCarree に直接変更
  save figure.png        静止画を保存
  lon 60 150             東経60〜150°を表示
  lev 850                850 hPa に移動
  time #{base}                開いた期間の先頭に移動
  ts 60 150 -10 10       領域平均の時系列
  unit C                 気温を °C で表示
  math 2 -1              単位換算後の値を2倍して1を引く
  filter                 時間・空間フィルターの一覧
  filter time lanczos lowpass 10d
  filter off             フィルターを解除
  range exact            表示層の全時刻で色範囲を確定
  batch time #{base} #{end} png   先頭8時刻を別々の静止画で保存"
            )
        }
        return Ok(());
    }
    if args.len() == 1 && name == "--version" {
        println!("Viloka {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if name == "update" {
        *code = 2;
        let dry_run = match &args[1..] {
            [] => false,
            [flag] if flag == "--dry-run" => true,
            [flag] if flag == "--help" || flag == "-h" => {
                println!("vl update [--dry-run]");
                return Ok(());
            }
            _ => anyhow::bail!("vl update [--dry-run]"),
        };
        *code = 1;
        return update::run(dry_run);
    }
    if args.len() == 1 && name == "__point" {
        return viloka::engine::point_worker();
    }
    if args.len() == 1 && name == "__climate" {
        return viloka::climate::worker();
    }
    if args.len() == 1 && name == "__planes" {
        return viloka::store::sequence::worker();
    }
    if let Ok(exe) = std::env::current_exe() {
        viloka::engine::point_workers(exe);
    }
    if ssh::dispatch(&args)? {
        return Ok(());
    }
    match name {
        "__worker" if args.len() == 1 => service::serve(
            channel::remote(ssh::stdio(), Request::Disconnected),
            None,
            true,
            false,
        ),
        "__display" if args.len() == 1 => app::run(channel::remote(ssh::stdio(), Reply::End), true),
        "attach" => {
            *code = 2;
            ensure!((2..=3).contains(&args.len()), "vl attach HOST [ID]");
            *code = 1;
            let link = ssh::attach(&args[1], args.get(2).map(String::as_str))?;
            app::run(channel::remote(link, Reply::End), true)
        }
        _ => {
            *code = 2;
            if let Some((host, inputs)) = worker_inputs(&args)? {
                catalog::validate(&inputs)?;
                ensure!(
                    !ssh::is_remote(),
                    "接続先を指定するときは手元から Viloka を起動してください"
                );
                *code = 1;
                let client = channel::remote(ssh::worker(host)?, Reply::End);
                client.tx.send(Request::Start(inputs))?;
                return app::run(client, false);
            }
            catalog::validate(&args)?;
            *code = 1;
            if ssh::is_remote() {
                let link = ssh::connect_display()?;
                service::serve(
                    channel::remote(link, Request::Disconnected),
                    Some(args),
                    true,
                    true,
                )
            } else {
                app::run(service::local(args), false)
            }
        }
    }
}
fn remote_path(s: &str) -> Option<(&str, &str)> {
    let (host, path) = s.split_once(':')?;
    (!host.is_empty() && !host.contains('/')).then_some((host, path))
}

/// HOST: の後の -d/-g は接続先の引数列。日時のコロンをホスト区切りにしない。
fn worker_inputs(args: &[String]) -> Result<Option<(&str, Vec<String>)>> {
    let Some((host, first)) = args.first().and_then(|s| remote_path(s)) else {
        return Ok(None);
    };
    let mut inputs = args[1..].to_vec();
    if !first.is_empty() {
        inputs.insert(0, first.into());
    }
    if !matches!(inputs.first().map(String::as_str), Some("-g" | "-d")) {
        ensure!(!first.is_empty(), "同じ接続先のパスを指定してください");
        for arg in inputs.iter_mut().skip(1) {
            if let Some((h, path)) = remote_path(arg) {
                ensure!(
                    h == host && !path.is_empty(),
                    "同じ接続先のパスを指定してください"
                );
                *arg = path.to_owned();
            }
        }
    }
    Ok(Some((host, inputs)))
}
