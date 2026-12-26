//! 選択した時刻を1回ずつ描き、描画速度とは独立した時刻で符号化する。
use crate::{
    color::{MISSING, Scale},
    config::ThemeMode,
    export::{Save, commit, output_file, rgb_bytes},
    model::Meta,
    render::{Renderer, Size},
    theme::theme,
    view::{Format, Frame},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
};

#[cfg(test)]
mod tests;

// 秒数を fps に直して戻すときの丸め誤差で、70 ms が 70〜80 ms と表示されるのを防ぐ。
fn centiseconds(n: usize, fps: f64) -> f64 {
    let dt = n as f64 * 100. / fps;
    let half = (dt * 2.).round() * 0.5;
    if (dt - half).abs() <= 2. * f64::EPSILON * dt.abs() {
        half
    } else {
        dt
    }
}

/// GIF の遅延時間は 1/100 秒単位。各コマを別々に丸めると累積誤差が生じる。
pub fn gif_delays(fps: f64) -> Result<[u16; 2]> {
    let dt = centiseconds(1, fps);
    ensure!(
        (1.0..=65535.0).contains(&dt),
        "GIF の表示時間は1コマあたり0.01〜655.35秒で指定してください"
    );
    Ok([dt.floor() as u16, dt.ceil() as u16])
}

fn last_delay(n: usize, fps: f64) -> u16 {
    let end = |i| centiseconds(i, fps).round();
    (end(n) - end(n - 1)) as u16
}

fn size(frame: &Frame, edge: u32) -> Size {
    let mut s = Size::image(frame, edge);
    if s.height > edge {
        let ratio = f64::from(edge) / f64::from(s.height);
        s.scale *= ratio;
        s.width = (f64::from(edge) * ratio).round() as u32;
        s.height = edge;
    }
    s
}

fn program(name: &str) -> PathBuf {
    // 自動起動したウィンドウの PATH には Homebrew が入っていない場合がある。
    env::var_os("PATH")
        .as_deref()
        .into_iter()
        .flat_map(env::split_paths)
        .chain(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from))
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| name.into())
}

fn gif_filter(scale: &Scale) -> String {
    // 全時刻の階級は先頭の凡例に揃っている。欠測・超過色も色表の作成用画像にだけ補う。
    let mut graph = String::from("split[p][v];[p]trim=end_frame=1");
    let colors = [
        Some(MISSING),
        scale.extend[0].then_some(scale.under),
        scale.extend[1].then_some(scale.over),
    ];
    for (i, [r, g, b]) in colors.into_iter().flatten().enumerate() {
        graph.push_str(&format!(
            ",drawbox=x={i}*iw/16:y=ih/3:w=iw/16:h=ih/8:color=0x{r:02X}{g:02X}{b:02X}:t=fill"
        ));
    }
    graph.push_str(",palettegen[lut];[v][lut]paletteuse=dither=none");
    graph
}

/// エンコーダーの有無は動画を選んだときだけ、データの読み出しより先に調べる。
fn ffmpeg(spec: &Save) -> Result<Command> {
    let encoder = match spec.format {
        Format::H264 => "libx264",
        Format::H265 => "libx265",
        Format::Gif => {
            gif_delays(spec.playback.fps)?;
            "gif"
        }
        _ => bail!("動画形式を選んでください"),
    };
    let exe = env::var_os("VILOKA_FFMPEG")
        .map(PathBuf::from)
        .unwrap_or_else(|| program("ffmpeg"));
    let available = Command::new(&exe)
        .args(["-hide_banner", "-encoders"])
        .output()
        .context("FFmpeg を起動できません。PATH または VILOKA_FFMPEG を確認してください")?;
    ensure!(
        available.status.success()
            && String::from_utf8_lossy(&available.stdout)
                .lines()
                .any(|line| line.split_whitespace().nth(1) == Some(encoder)),
        "FFmpeg で {encoder} を利用できません"
    );
    let mut cmd = Command::new(exe);
    cmd.args([
        "-nostdin",
        "-v",
        "error",
        "-y",
        "-f",
        "rawvideo",
        "-pixel_format",
        "rgb24",
    ]);
    Ok(cmd)
}

fn encode(cmd: &mut Command, spec: &Save, s: Size, path: &Path, scale: &Scale) {
    let p = &spec.playback;
    cmd.arg("-video_size")
        .arg(format!("{}x{}", s.width, s.height))
        .arg("-framerate")
        .arg(p.fps.to_string())
        .args(["-i", "pipe:0", "-an", "-fps_mode", "passthrough"]);
    if spec.format == Format::Gif {
        cmd.arg("-filter_complex")
            .arg(gif_filter(scale))
            .args(["-c:v", "gif", "-loop", "0", "-final_delay"])
            .arg(last_delay(p.end - p.start + 1, p.fps).to_string());
    } else {
        // 4:2:0 の偶数画素制約は右・下に最大1画素の背景色の余白を足して満たす。
        let [r, g, b] = theme(spec.theme == ThemeMode::Dark).canvas;
        cmd.arg("-vf").arg(format!(
            "pad=ceil(iw/2)*2:ceil(ih/2)*2:color=0x{r:02X}{g:02X}{b:02X},scale=out_color_matrix=bt709"
        ));
        cmd.args([
            "-pix_fmt",
            "yuv420p",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-preset",
            "fast",
            "-movflags",
            "+faststart",
        ]);
        if spec.format == Format::H264 {
            cmd.args(["-c:v", "libx264", "-crf", "16"]);
        } else {
            cmd.args([
                "-c:v",
                "libx265",
                "-crf",
                "19",
                "-tag:v",
                "hvc1",
                "-x265-params",
                "log-level=error:pools=2:frame-threads=2",
            ]);
        }
    }
    cmd.arg(path);
}

pub fn write(
    spec: &Save,
    fields: &[Meta],
    get: &mut dyn FnMut(usize) -> Result<Arc<Frame>>,
) -> Result<()> {
    write_checked(spec, fields, get, &|| Ok(()))
}

/// 最後の面を引き渡した後でも、保存先に反映するまでは中止できる。
pub fn write_checked(
    spec: &Save,
    fields: &[Meta],
    get: &mut dyn FnMut(usize) -> Result<Arc<Frame>>,
    check: &dyn Fn() -> Result<()>,
) -> Result<()> {
    check()?;
    let p = &spec.playback;
    ensure!(p.start <= p.end, "終了時刻は開始時刻以降を指定してください");
    ensure!(
        crate::view::Playback::valid_speed(p.fps),
        "再生速度は正の値を指定してください"
    );
    ensure!(
        (1..=32767).contains(&spec.movie_size),
        "動画の長辺を確認してください"
    );
    let tmp = output_file(spec)?;
    let mut cmd = ffmpeg(spec)?;
    let first = get(p.start)?;
    let s = size(&first, spec.movie_size);
    let mut renderer = Renderer::new()?;
    renderer.set_export_dark(spec.theme == ThemeMode::Dark);
    let scale = crate::render::scale(&first, fields, first.view.var)?;
    encode(&mut cmd, spec, s, tmp.path(), &scale);

    // 長い診断出力で画素の書き込みが停止しないように stderr を退避する。
    let mut log = tempfile::tempfile()?;
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(log.try_clone()?)
        .spawn()
        .context("FFmpeg を起動できません")?;
    let mut stream = (|| -> Result<()> {
        let mut input = child.stdin.take().unwrap();
        let mut send = |frame: &Frame| -> Result<()> {
            let (image, _) = renderer.raster_for(frame, fields, s, crate::text::Output::Movie)?;
            check()?;
            input.write_all(&rgb_bytes(&image)?)?;
            Ok(())
        };
        send(&first)?;
        drop(first);
        for t in (p.start..=p.end).skip(1) {
            send(get(t)?.as_ref())?;
        }
        Ok(())
    })();
    while stream.is_ok() && child.try_wait()?.is_none() {
        std::thread::sleep(std::time::Duration::from_millis(15));
        stream = check();
    }
    if stream.is_err() {
        let _ = child.kill();
    }
    let exit = child.wait()?;
    if !exit.success() {
        log.rewind()?;
        let mut errors = String::new();
        log.take(2048).read_to_string(&mut errors)?;
        if !errors.trim().is_empty() {
            bail!("FFmpeg: {}", errors.trim());
        }
    }
    stream?;
    ensure!(
        exit.success() && tmp.as_file().metadata()?.len() > 0,
        "動画を保存できません"
    );
    check()?;
    commit(tmp, spec)
}
