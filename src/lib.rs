//! 気象グリッドの読み取り、作図、対話操作。
pub mod analysis;
pub mod coast;
pub mod ctl;
pub mod editor;
pub mod grib;
pub mod grid;
pub mod model;
pub mod nc;
pub mod time;

pub fn open_file(path: &std::path::Path) -> anyhow::Result<Vec<model::Source>> {
    open_checked(path, &|| Ok(()))
}
fn open_checked(
    path: &std::path::Path,
    check: &dyn Fn() -> anyhow::Result<()>,
) -> anyhow::Result<Vec<model::Source>> {
    use anyhow::Context;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let src = match ext.as_str() {
        "ctl" => ctl::open(path),
        "grib" | "grib1" | "grib2" | "grb" | "grb1" | "grb2" => grib::open_checked(path, check),
        _ => nc::detect(path, check),
    }
    .map_err(|e| {
        let label = path.display().to_string();
        if e.to_string().starts_with(&label) {
            e
        } else {
            e.context(label)
        }
    })?;
    src.into_iter()
        .map(grid::normalize)
        .collect::<anyhow::Result<_>>()
        .with_context(|| path.display().to_string())
}
pub mod catalog;
pub mod channel;
pub mod color;
pub mod commands;
pub mod config;
pub mod contour;
pub mod engine;
pub mod export;
pub mod filter;
pub mod projection;
pub mod render;
pub mod resample;
mod runtime;
pub mod service;
pub mod ssh;
pub mod store;
pub mod stream;
pub mod text;
mod theme;
pub mod tty;
pub mod view;
pub mod window;

pub mod app;
pub mod climate;
pub mod cloud;
pub mod i18n;
pub mod movie;
pub mod overlay;
pub mod preset;
pub mod reduce;
pub mod series;
pub mod units;
