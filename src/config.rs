//! 設定は表示端末、入力と集計用のキャッシュはデータ側、履歴は起動側。
use crate::view::GridStyle;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}
impl ThemeMode {
    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            Self::System => system_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub index_base: usize,
    pub language: String,
    pub theme: ThemeMode,
    /// PNG/PDF/動画の背景。画面テーマとは独立し、既定は白地。
    pub save_theme: ThemeMode,
    pub baseline: [i32; 2],
    pub smooth: bool,
    /// 表示領域の変更に色範囲を連動させる。
    pub autorange: bool,
    pub png_dpi: u32,
    pub width_inches: f64,
    pub movie: String,
    pub movie_size: u32,
    pub fps: Option<f64>,
    pub save_remote: Option<bool>,
    pub palettes: BTreeMap<String, String>,
    /// 新しく開く図に適用するグリッド・目盛ラベルの既定値。
    pub grid: GridStyle,
    /// 陸地マスクの色。`theme` は明暗共通の既定グレー。
    pub land: String,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            index_base: 1,
            language: "ja".into(),
            theme: ThemeMode::System,
            save_theme: ThemeMode::Light,
            baseline: [1991, 2020],
            smooth: false,
            autorange: true,
            png_dpi: 300,
            width_inches: 8.,
            movie: "h264".into(),
            movie_size: 1920,
            fps: None,
            save_remote: None,
            palettes: BTreeMap::new(),
            grid: GridStyle::default(),
            land: "theme".into(),
        }
    }
}
fn dir(env_var: &str, default: &str) -> Option<PathBuf> {
    env::var_os(env_var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(default)))
        .map(|v| v.join("ql"))
}
pub fn config_dir() -> Option<PathBuf> {
    dir("XDG_CONFIG_HOME", ".config")
}
pub fn cache_dir() -> Option<PathBuf> {
    dir("XDG_CACHE_HOME", ".cache")
}
pub fn history_file() -> Option<PathBuf> {
    dir("XDG_STATE_HOME", ".local/state").map(|p| p.join("history"))
}

pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("保存場所がありません")?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let mut f = tempfile::NamedTempFile::new_in(parent)?;
    f.write_all(bytes)?;
    f.flush()?;
    f.persist(path)?;
    Ok(())
}

fn file() -> Result<PathBuf> {
    Ok(config_dir()
        .context("HOME または XDG_CONFIG_HOME を指定してください")?
        .join("config.toml"))
}

// 旧版は他の設定を保存したときも、この値をテーマ追従の印として書き込んだ。
const OLD_GRID_AUTO: [u8; 3] = [92, 102, 120];

impl Config {
    pub fn load() -> Result<Self> {
        let path = file()?;
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        Self::parse(&fs::read_to_string(&path)?).with_context(|| path.display().to_string())
    }
    pub fn parse(s: &str) -> Result<Self> {
        let mut settings: Self = toml::from_str(s)?;
        if settings.grid.color == OLD_GRID_AUTO
            && toml::from_str::<toml::Table>(s)?["grid"]
                .get("literal_color")
                .and_then(toml::Value::as_bool)
                != Some(true)
        {
            settings.grid.color = GridStyle::default().color;
        }
        settings.validate()?;
        Ok(settings)
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            matches!(self.language.as_str(), "ja" | "en"),
            "language should be ja or en"
        );
        ensure!(
            matches!(self.save_theme, ThemeMode::Light | ThemeMode::Dark),
            "save_theme は light または dark を指定してください"
        );
        ensure!(
            self.index_base <= 1,
            "index_base は 0 または 1 を指定してください"
        );
        ensure!(self.baseline[0] <= self.baseline[1], "基準期間が逆です");
        ensure!(
            self.png_dpi > 0 && self.width_inches > 0. && self.width_inches.is_finite(),
            "dpi と幅は正の値を指定してください"
        );
        ensure!(
            matches!(self.movie.as_str(), "h264" | "h265" | "gif"),
            "movie は h264, h265, gif から選んでください"
        );
        ensure!(self.movie_size > 0, "動画の寸法に正の値を指定してください");
        ensure!(
            self.fps.is_none_or(crate::view::Playback::valid_speed),
            "再生速度は正の値を指定してください"
        );
        for v in self.palettes.values() {
            ensure!(
                crate::color::palette_name(v) == Some(v.as_str()),
                "不明な配色 {v}"
            )
        }
        ensure!(
            GridStyle::WIDTH.contains(&self.grid.width),
            "グリッド線の太さは 0.2〜6 px で指定してください"
        );
        ensure!(
            self.land.eq_ignore_ascii_case("theme")
                || crate::color::parse_color(&self.land).is_some(),
            "land は theme または RGB 色名・#RRGGBB を指定してください"
        );
        Ok(())
    }
    pub fn save(&self) -> Result<()> {
        self.validate()?;
        let path = file()?;
        // 個別に書いた設定項目を、開始番号の変更などで消さない。
        let mut table = if path.try_exists()? {
            toml::from_str::<toml::Table>(&fs::read_to_string(&path)?)?
        } else {
            toml::Table::new()
        };
        table.remove("fps");
        table.extend(toml::Table::try_from(self)?);
        // 旧予約色を改めて指定した場合だけ、自動保存された値と区別する。
        if self.grid.color == OLD_GRID_AUTO
            && let Some(grid) = table["grid"].as_table_mut()
        {
            grid.insert("literal_color".into(), true.into());
        }
        write_private(&path, toml::to_string_pretty(&table)?.as_bytes())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn theme_follows_system_unless_overridden() {
        assert_eq!(Config::parse("").unwrap().theme, ThemeMode::System);
        assert_eq!(Config::parse("").unwrap().save_theme, ThemeMode::Light);
        for (name, mode, expected) in [
            ("system", ThemeMode::System, [false, true]),
            ("light", ThemeMode::Light, [false, false]),
            ("dark", ThemeMode::Dark, [true, true]),
        ] {
            let cfg = Config::parse(&format!("theme = '{name}'")).unwrap();
            assert_eq!(cfg.theme, mode);
            assert_eq!([false, true].map(|os| cfg.theme.is_dark(os)), expected);
            assert_eq!(
                toml::Table::try_from(&cfg).unwrap()["theme"].as_str(),
                Some(name)
            );
        }
        assert!(Config::parse("theme = 'blue'").is_err());
        assert_eq!(
            Config::parse("save_theme = 'dark'").unwrap().save_theme,
            ThemeMode::Dark
        );
        assert!(Config::parse("save_theme = 'system'").is_err());
    }

    #[test]
    fn defaults_and_overrides() {
        let settings = Config::parse("").unwrap();
        assert_eq!(settings.index_base, 1);
        assert!(settings.autorange);
        assert_eq!(settings.baseline, [1991, 2020]);
        assert_eq!(settings.png_dpi, 300);
        assert!(!settings.grid.enabled);
        assert!(settings.grid.labels);
        let partial = Config::parse("[grid]\nenabled = true").unwrap();
        assert!(partial.grid.enabled && partial.grid.labels);
        assert_eq!(partial.grid.width, settings.grid.width);
        assert_eq!(partial.grid.color, [51; 3]);
        let old = "[grid]\ncolor = [92, 102, 120]";
        assert_eq!(Config::parse(old).unwrap().grid.color, [51; 3]);
        assert_eq!(
            Config::parse(&format!("{old}\nliteral_color = true"))
                .unwrap()
                .grid
                .color,
            OLD_GRID_AUTO
        );
        let grid = Config::parse(
            "[grid]\nenabled = true\nlabels = false\nwidth = 1.4\ncolor = [12, 34, 56]",
        )
        .unwrap();
        assert_eq!(grid.grid.width, 1.4);
        assert_eq!(grid.grid.color, [12, 34, 56]);
        assert!(!grid.grid.labels);
        assert_eq!(settings.land, "theme");
        assert_eq!(Config::parse("index_base = 0").unwrap().index_base, 0);
        assert!(Config::parse("[grid]\nwidth = 0.1").is_err());
        assert_eq!(
            Config::parse("save_remote = true").unwrap().save_remote,
            Some(true)
        );
        assert!(Config::parse("index_base = 2").is_err());
        assert!(Config::parse("fps = 1e-40").is_err());
        assert!(Config::parse("fps = 1e40").is_err());
        assert_eq!(Config::parse("fps = 6.0").unwrap().fps, Some(6.));
        assert!(Config::parse("baseline=[2000,1990]").is_err());
        assert_eq!(Config::parse("land = '#123456'").unwrap().land, "#123456");
        assert!(Config::parse("land = 'unknown'").is_err());
    }

    #[test]
    fn autorange_can_be_disabled_in_settings() {
        assert!(!Config::parse("autorange = false").unwrap().autorange);
        assert!(Config::parse("autorange = true").unwrap().autorange);
    }
}
