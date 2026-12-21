//! 画面の切り取りは使わず、確定した表示条件で原図を描く。
mod compress;
pub use compress::png;

use crate::{
    commands,
    config::ThemeMode,
    model::Meta,
    render::{Renderer, Size},
    view::{Axis, Format, Frame, Playback, View},
};
use anyhow::{Context, Result, ensure};
use cairo::ImageSurface;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) const MESSAGES: &[(&str, &str)] = &[
    ("PNG の圧縮に失敗しました", "Could not compress PNG data"),
    (
        "一括保存する時刻または層を指定してください",
        "Select a time or level range for export",
    ),
    (
        "この図で {} は一括保存の対象にできません",
        "This view cannot export a sequence along {}",
    ),
    (
        "一括保存の範囲を確認してください",
        "Check the range for the sequence",
    ),
    (
        "形式は PNG または PDF を指定してください",
        "Choose PNG or PDF",
    ),
    (
        "一括保存の例　batch time #1 #8 png",
        "Example: batch time #1 #8 png",
    ),
    (
        "時刻軸を含む図は動画にできません",
        "A view with a time axis cannot be animated",
    ),
    ("{} 枚保存済み　{}", "Saved {} files in {}"),
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Save {
    pub path: PathBuf,
    pub format: Format,
    pub dpi: u32,
    pub inches: f64,
    /// 保存図の背景テーマ。省略された旧 SSH メッセージは白地にする。
    #[serde(default = "default_save_theme")]
    pub theme: ThemeMode,
    pub playback: Playback,
    pub movie_size: u32,
    pub overwrite: bool,
    pub batch: Option<Batch>,
}

fn default_save_theme() -> ThemeMode {
    ThemeMode::Light
}

/// 両端を含む。指定しない軸は平均区間も含めて元の表示を引き継ぐ。
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Batch {
    pub time: Option<[usize; 2]>,
    pub level: Option<[usize; 2]>,
}
impl Batch {
    pub(crate) fn available(v: &View, m: &Meta, a: Axis) -> bool {
        !v.varies(a) && commands::positions(v, m, a) > 1
    }
    pub(crate) fn validate(self, v: &View, m: &Meta) -> Result<()> {
        ensure!(
            self.time.is_some() || self.level.is_some(),
            "一括保存する時刻または層を指定してください"
        );
        for (axis, range) in [(Axis::Time, self.time), (Axis::Z, self.level)] {
            if let Some([a, b]) = range {
                ensure!(
                    Self::available(v, m, axis),
                    "この図で {} は一括保存の対象にできません",
                    axis.name()
                );
                ensure!(
                    a <= b && b < commands::positions(v, m, axis),
                    "一括保存の範囲を確認してください"
                );
            }
        }
        Ok(())
    }
    fn times(self) -> usize {
        self.time.map_or(1, |[a, b]| b - a + 1)
    }
    pub(crate) fn count(self) -> usize {
        self.times() * self.level.map_or(1, |[a, b]| b - a + 1)
    }
    // 同じ層を先に描き切るので、層ごとの統計や読み込み結果を再利用できる。
    pub(crate) fn view(self, v: &View, m: &Meta, index: usize) -> Result<View> {
        let mut next = v.clone();
        if let Some([a, _]) = self.time {
            commands::at(&mut next, m, Axis::Time, a + index % self.times())?;
        }
        if let Some([a, _]) = self.level {
            commands::at(&mut next, m, Axis::Z, a + index / self.times())?;
        }
        Ok(next)
    }
}

pub(crate) fn stem(m: &Meta) -> String {
    m.name
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("figure")
        .replace(|c: char| c.is_control() || c == ':', "_")
}

fn frame_name(v: &View, m: &Meta, format: Format) -> String {
    let mut name = stem(m);
    for (axis, available) in [
        (Axis::Time, !m.times.is_empty()),
        (Axis::Z, !m.levels.is_empty()),
    ] {
        if !available || v.varies(axis) {
            continue;
        }
        let label = |i: usize| {
            if axis == Axis::Time {
                m.times[i]
                    .to_string()
                    .replace(['-', ':'], "")
                    .replace(' ', "T")
            } else {
                format!("{}{}", m.levels[i], m.z_unit.replace(['/', ':', ' '], "_"))
            }
        };
        let pick = v.pick(axis);
        name.push('_');
        name.push_str(&label(pick.first()));
        if pick.last() != pick.first() {
            name.push('-');
            name.push_str(&label(pick.last()));
        }
    }
    format!("{name}.{}", format.suffix())
}

/// 1枚ずつ確定し、中断時にも完成済みのファイルを残す。手元・接続先で共用。
pub(crate) fn batch_checked(
    spec: &Save,
    v: &View,
    fields: &[Meta],
    mut fetch: impl FnMut(usize) -> Result<Arc<Frame>>,
    check: &dyn Fn() -> Result<()>,
) -> Result<()> {
    let batch = spec.batch.context("一括保存の範囲を確認してください")?;
    ensure!(
        !spec.format.movie(),
        "形式は PNG または PDF を指定してください"
    );
    batch.validate(v, &fields[v.var])?;
    check()?;
    fs::create_dir_all(&spec.path)
        .with_context(|| format!("保存先を確認してください。{}", spec.path.display()))?;
    let mut renderer = Renderer::new()?;
    let one = Save {
        batch: None,
        overwrite: false,
        ..spec.clone()
    };
    let page = |frame: &Frame| -> Result<Save> {
        let mut save = one.clone();
        save.path = spec
            .path
            .join(frame_name(&frame.view, &fields[v.var], spec.format));
        if let Some(other) = alternative(&save)? {
            save.path = other;
        }
        Ok(save)
    };
    // PNG は走査線で並列化済み。PDF は時間がかかる場合だけ最大3枚を並行して描く。
    let n = batch.count();
    let saved = |i| format!("{i} 枚保存済み　{}", spec.path.display());
    let mut budget = (spec.format == Format::Pdf && n > 2).then(crate::runtime::ReadBudget::new);
    let mut i = 0;
    while i < n {
        check()?;
        let frame = fetch(i)?;
        let count = budget.as_mut().map_or(1, |b| {
            // Cairo のパス、各格子の値・等値線、書体などを含む1枚の概算。
            let points: usize = frame.layers.iter().map(|l| l.values.len()).sum();
            b.workers(1, (96 << 20) + points.saturating_mul(128))
                .min(3)
                .min(n - i)
        });
        if count == 1 {
            let save = page(&frame)?;
            draw_still(&mut renderer, &save, &frame, fields, check)
                .and_then(|tmp| commit(tmp, &save))
                .with_context(|| saved(i))?;
            i += 1;
            continue;
        }
        // 読み込みは順番どおりに行う。各描画スレッドは別の Cairo・FreeType を使い、
        // 一時ファイルだけを返す。中止や失敗で確定しなかった分は破棄する。
        std::thread::scope(|scope| -> Result<()> {
            let mut tasks = Vec::new();
            let mut first = Some(frame);
            let mut failure = None;
            for j in i..i + count {
                check()?;
                let frame = match first.take().map_or_else(|| fetch(j), Ok) {
                    Ok(frame) => frame,
                    Err(e) => {
                        failure = Some(e);
                        break;
                    }
                };
                let worker =
                    std::thread::Builder::new().spawn_scoped(scope, move || -> Result<_> {
                        let save = page(&frame)?;
                        let tmp =
                            draw_still(&mut Renderer::new()?, &save, &frame, fields, &|| Ok(()))?;
                        Ok((tmp, save))
                    });
                tasks.push(worker.with_context(|| saved(i))?);
            }
            for task in tasks {
                let (tmp, mut save) = task
                    .join()
                    .map_err(|_| anyhow::anyhow!("PDF の描画が停止しました"))?
                    .with_context(|| saved(i))?;
                check().with_context(|| saved(i))?;
                // 同時に描いた前のコマと出力名が重なった場合も上書きしない。
                if let Some(other) = alternative(&save)? {
                    save.path = other;
                }
                commit(tmp, &save).with_context(|| saved(i))?;
                i += 1;
            }
            failure.map_or(Ok(()), Err)
        })?;
    }
    Ok(())
}
pub(crate) fn output_file(spec: &Save) -> Result<tempfile::NamedTempFile> {
    let p = &spec.path;
    let parent = match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    ensure!(
        spec.overwrite || !p.try_exists()?,
        "同じ名前のファイルがあります。{}",
        p.display()
    );
    tempfile::Builder::new()
        .prefix(".ql-")
        .suffix(&format!(".{}", spec.format.suffix()))
        .tempfile_in(parent)
        .with_context(|| format!("保存先を確認してください。{}", parent.display()))
}
pub(crate) fn commit(file: tempfile::NamedTempFile, spec: &Save) -> Result<()> {
    file.as_file().sync_all()?;
    if spec.overwrite {
        file.persist(&spec.path)?;
    } else {
        file.persist_noclobber(&spec.path)?;
    }
    Ok(())
}
pub(crate) fn rgb_bytes(img: &ImageSurface) -> Result<Vec<u8>> {
    let mut data = vec![0; img.width() as usize * img.height() as usize * 3];
    img.with_data(|bytes| copy_rgb(bytes, &mut data))?;
    Ok(data)
}

fn copy_rgb(bytes: &[u8], dst: &mut [u8]) {
    let pixels = dst.as_chunks_mut::<3>().0;
    for (out, &px) in pixels.iter_mut().zip(bytes.as_chunks::<4>().0) {
        let [_, r, g, b] = u32::from_ne_bytes(px).to_be_bytes();
        *out = [r, g, b];
    }
}
/// 既存ファイルには触れず、同じフォルダに別名を提示する。
pub fn alternative(s: &Save) -> Result<Option<PathBuf>> {
    if s.batch.is_some() || s.overwrite || !s.path.try_exists()? {
        return Ok(None);
    }
    let stem = s
        .path
        .file_stem()
        .context("保存ファイル名を確認してください")?
        .to_string_lossy();
    for n in 2.. {
        let path = s
            .path
            .with_file_name(format!("{stem}_{n}.{}", s.format.suffix()));
        if !path.try_exists()? {
            return Ok(Some(path));
        }
    }
    unreachable!()
}
pub fn still(spec: &Save, frame: &Frame, fields: &[Meta]) -> Result<()> {
    still_checked(spec, frame, fields, &|| Ok(()))
}
pub fn still_checked(
    spec: &Save,
    frame: &Frame,
    fields: &[Meta],
    check: &dyn Fn() -> Result<()>,
) -> Result<()> {
    let tmp = draw_still(&mut Renderer::new()?, spec, frame, fields, check)?;
    commit(tmp, spec)
}
fn draw_still(
    renderer: &mut Renderer,
    spec: &Save,
    frame: &Frame,
    fields: &[Meta],
    check: &dyn Fn() -> Result<()>,
) -> Result<tempfile::NamedTempFile> {
    check()?;
    renderer.set_export_dark(spec.theme == ThemeMode::Dark);
    let mut clean;
    let frame = if frame.view.ref_axis.is_some() {
        clean = frame.clone();
        clean.view.ref_axis = None;
        &clean
    } else {
        frame
    };
    let tmp = output_file(spec)?;
    let width = if spec.format == Format::Pdf {
        72.
    } else {
        spec.dpi as f64
    } * spec.inches;
    ensure!((1. ..=32767.).contains(&width), "図の幅を確認してください");
    let size = Size::image(frame, width.round() as u32);
    match spec.format {
        Format::Png => {
            let (img, _) = renderer.raster(frame, fields, size, true)?;
            check()?;
            compress::save(&img, frame, spec.dpi, File::create(tmp.path())?)?;
        }
        Format::Pdf => {
            let pdf = cairo::PdfSurface::new(
                width,
                width * size.height as f64 / size.width as f64,
                tmp.path(),
            )?;
            let cr = cairo::Context::new(&pdf)?;
            cr.scale(width / size.width as f64, width / size.width as f64);
            renderer.paint(&cr, frame, fields, size, true, true)?;
            cr.show_page()?;
            pdf.finish();
            pdf.status()?;
        }
        _ => anyhow::bail!("動画を保存するには時間軸が必要です"),
    }
    check()?;
    Ok(tmp)
}
