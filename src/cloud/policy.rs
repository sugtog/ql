//! 保存先と上限の決定は格子を取得するホストに任せる。表示側は選択と通知だけを担う。
use super::{cache, http};
use crate::config;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachePolicy {
    pub saved_mib: u64,
    pub active_mib: u64,
    pub read_only: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    max_mib: u64,
}

impl Default for CachePolicy {
    fn default() -> Self {
        Self {
            saved_mib: cache::DEFAULT_MIB,
            active_mib: cache::DEFAULT_MIB,
            read_only: false,
        }
    }
}

impl CachePolicy {
    pub(crate) const LIMITS: [u64; 6] = [512, 1024, 2048, 5120, 10240, 0];

    fn checked(mib: u64) -> Result<u64> {
        ensure!(
            Self::LIMITS.contains(&mib),
            "cache.toml: max_mib = 0, 512, 1024, 2048, 5120, 10240"
        );
        Ok(mib)
    }

    fn read(path: &Path) -> Result<u64> {
        if !path.try_exists()? {
            return Ok(Self::default().saved_mib);
        }
        let settings: Settings = toml::from_str(&fs::read_to_string(path)?)
            .with_context(|| path.display().to_string())?;
        Self::checked(settings.max_mib)
    }

    fn write(path: &Path, mib: u64) -> Result<()> {
        let settings = Settings {
            max_mib: Self::checked(mib)?,
        };
        config::write_private(path, toml::to_string(&settings)?.as_bytes())
    }

    fn resolve(saved_mib: u64) -> Self {
        let active_mib = cache::effective_mib(saved_mib);
        cache::set_limit_mib(config::cache_dir().as_deref(), active_mib);
        Self {
            saved_mib,
            active_mib,
            read_only: http::offline(),
        }
    }

    pub(crate) fn load(mut warn: impl FnMut(String)) -> Self {
        let mib = config::config_dir()
            .map(|p| Self::read(&p.join("cache.toml")))
            .transpose()
            .unwrap_or_else(|e| {
                warn(format!("{e:#}"));
                None
            })
            .unwrap_or(cache::DEFAULT_MIB);
        Self::resolve(mib)
    }

    pub(crate) fn save(mib: u64) -> Result<Self> {
        let path = config::config_dir()
            .context("HOME または XDG_CONFIG_HOME を指定してください")?
            .join("cache.toml");
        Self::write(&path, mib)?;
        Ok(Self::resolve(mib))
    }
}

#[test]
fn only_menu_limits_can_change_the_data_hosts_settings() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("viloka/cache.toml");
    assert_eq!(CachePolicy::read(&file)?, 2048);
    assert!(!file.exists());
    for mib in CachePolicy::LIMITS {
        CachePolicy::write(&file, mib)?;
        assert_eq!(CachePolicy::read(&file)?, mib);
        assert!(CachePolicy::write(&file, u64::MAX).is_err());
        assert_eq!(CachePolicy::read(&file)?, mib);
    }
    Ok(())
}
