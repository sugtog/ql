//! 実行中の vl と同じ導入先だけを更新する。SSH 先への転送や設定変更は行わない。
use anyhow::{Context, Result, ensure};
use semver::Version;
use serde::Deserialize;
use std::{
    fs::{self, File, TryLockError},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
};

const LATEST: &str = "https://api.github.com/repos/sugtog/viloka/releases/latest";
const DOWNLOAD: &str = "https://github.com/sugtog/viloka/releases/download";
const UNSUPPORTED: &str = "この環境に対応する配布版がありません";
const UNMANAGED: &str = "install.sh で導入した Viloka だけを更新できます";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
}

impl Release {
    fn version(&self) -> Result<Version> {
        let version = Version::parse(
            self.tag_name
                .strip_prefix('v')
                .context("GitHub release tag")?,
        )?;
        ensure!(
            !self.draft && !self.prerelease && version.pre.is_empty() && version.build.is_empty(),
            "GitHub の正式版を確認できません"
        );
        Ok(version)
    }

    fn asset(&self, version: &Version) -> Result<&Asset> {
        let name = format!("viloka-{version}-{}.tar.gz", platform()?);
        self.assets
            .iter()
            .find(|a| a.name == name)
            .context(UNSUPPORTED)
    }
}

#[cfg(any(
    test,
    all(target_arch = "x86_64", target_os = "linux", target_env = "gnu")
))]
fn linux_build(glibc: &str) -> Result<&'static str> {
    let mut parts = glibc.split('.');
    let major: u32 = parts.next().context(UNSUPPORTED)?.parse()?;
    let minor: u32 = parts.next().context(UNSUPPORTED)?.parse()?;
    match (major, minor) {
        (2, 28..) => Ok("x86_64-unknown-linux-gnu"),
        _ => anyhow::bail!(UNSUPPORTED),
    }
}

fn platform() -> Result<&'static str> {
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    {
        Ok("aarch64-apple-darwin")
    }
    #[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: glibc はプロセスの終了まで有効な NUL 終端の静的文字列を返す。
        let version = unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) };
        linux_build(version.to_str()?)
    }
    #[cfg(not(any(
        all(target_arch = "aarch64", target_os = "macos"),
        all(target_arch = "x86_64", target_os = "linux", target_env = "gnu")
    )))]
    {
        anyhow::bail!(UNSUPPORTED)
    }
}

fn curl() -> Command {
    let mut c = Command::new("curl");
    c.args([
        "-q",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "10",
        "--max-time",
        "120",
        "--retry",
        "2",
        "--user-agent",
        concat!("viloka/", env!("CARGO_PKG_VERSION")),
    ]);
    c
}

fn latest() -> Result<Release> {
    let out = curl().arg(LATEST).output().context("curl")?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}

fn checksum(tool: &str, args: &[&str], file: &Path) -> Result<String> {
    let out = Command::new(tool)
        .args(args)
        .stdin(File::open(file)?)
        .output()
        .context(tool.to_owned())?;
    ensure!(
        out.status.success(),
        "{tool}: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?.trim_end().to_owned())
}

fn record_for(file: &Path) -> Result<String> {
    // install.sh と同じ導入記録。手動で置き換えた同名コマンドは上書きしない。
    Ok(format!("viloka-v1 {}\n", checksum("cksum", &[], file)?))
}

fn fetch(asset: &Asset, version: &Version, dir: &Path) -> Result<()> {
    let archive = dir.join("download.tar.gz");
    let url = format!("{DOWNLOAD}/v{version}/{}", asset.name);
    let status = curl()
        .arg("--output")
        .arg(&archive)
        .arg(url)
        .status()
        .context("curl")?;
    ensure!(status.success(), "配布物をダウンロードできません");
    // GitHub が記録したダイジェストを照合してから、実行ファイルだけを取り出す。
    let hash = if cfg!(target_os = "macos") {
        checksum("shasum", &["-a", "256"], &archive)?
    } else {
        checksum("sha256sum", &[], &archive)?
    };
    let expected = asset
        .digest
        .as_deref()
        .and_then(|s| s.strip_prefix("sha256:"));
    ensure!(
        fs::metadata(&archive)?.len() == asset.size
            && expected
                .is_some_and(|hex| hex.len() == 64 && hash.split_whitespace().next() == Some(hex)),
        "ダウンロードしたファイルが公開された配布物と一致しません"
    );
    let name = asset.name.trim_end_matches(".tar.gz");
    let new = dir.join("vl");
    let status = Command::new("tar")
        .arg("-xzOf")
        .arg(&archive)
        .arg(format!("{name}/bin/vl"))
        .stdout(File::create(&new)?)
        .status()
        .context("tar")?;
    ensure!(status.success(), "配布物を展開できません");
    fs::set_permissions(&new, fs::Permissions::from_mode(0o755))?;
    let check = Command::new(new)
        .arg("--version")
        .output()
        .context("新しい Viloka の起動またはバージョン確認に失敗しました")?;
    ensure!(
        check.status.success() && check.stdout == format!("Viloka {version}\n").as_bytes(),
        "新しい Viloka の起動またはバージョン確認に失敗しました"
    );
    Ok(())
}

fn install(asset: &Asset, version: &Version) -> Result<()> {
    let exe = std::env::current_exe()?;
    let bin = exe.parent().context(UNMANAGED)?;
    ensure!(
        exe.ends_with("bin/vl") && exe.symlink_metadata()?.is_file(),
        UNMANAGED
    );
    let share = bin.parent().context(UNMANAGED)?.join("share/viloka");
    let record = share.join("install.cksum");
    ensure!(
        record.symlink_metadata().is_ok_and(|m| m.is_file()),
        UNMANAGED
    );
    // NFS でも排他ロックを取得できるように書き込み可能な状態で開く。
    let lock = File::options().read(true).write(true).open(&record)?;
    match lock.try_lock() {
        Ok(()) => (),
        Err(TryLockError::WouldBlock) => anyhow::bail!("ほかの更新が実行中です"),
        Err(TryLockError::Error(e)) => return Err(e.into()),
    }
    let original = fs::read_to_string(&record)?;
    ensure!(record_for(&exe)? == original, UNMANAGED);
    let stage = tempfile::Builder::new()
        .prefix(".viloka-update-")
        .tempdir_in(bin)?;
    fetch(asset, version, stage.path())?;
    let new = stage.path().join("vl");
    let mut receipt = tempfile::NamedTempFile::new_in(&share)?;
    receipt.write_all(record_for(&new)?.as_bytes())?;
    ensure!(
        exe.symlink_metadata()?.is_file()
            && record.symlink_metadata()?.is_file()
            && record_for(&exe)? == original
            && fs::read_to_string(&record)? == original,
        "更新中に導入先のファイルが変更されました"
    );
    let backup = stage.path().join("previous");
    fs::hard_link(&exe, &backup)?;
    fs::rename(new, &exe)?;
    if let Err(e) = receipt.persist(&record) {
        fs::rename(backup, &exe)?;
        return Err(e.error.into());
    }
    Ok(())
}

pub fn run(dry_run: bool) -> Result<()> {
    let en = viloka::config::Config::load().is_ok_and(|c| c.language == "en");
    let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
    let release = latest().context("GitHub の正式版を確認できません")?;
    let version = release.version()?;
    if version <= current {
        if en {
            println!("Viloka {current} is up to date.");
        } else {
            println!("Viloka {current} は更新不要です。");
        }
        return Ok(());
    }
    let asset = release.asset(&version)?;
    println!("Viloka {current} → {version}");
    if !dry_run {
        install(asset, &version)?;
        if en {
            println!("Updated to Viloka {version}.");
        } else {
            println!("Viloka {version} に更新しました。");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_linux_build_for_every_supported_glibc() {
        assert!(linux_build("2.27").is_err());
        for v in ["2.28", "2.34", "2.35", "2.39"] {
            assert_eq!(linux_build(v).unwrap(), "x86_64-unknown-linux-gnu");
        }
    }

    #[test]
    fn only_accept_stable_version_tags() {
        let mut r = Release {
            tag_name: "v1.10.0".into(),
            draft: false,
            prerelease: false,
            assets: vec![],
        };
        let version = r.version().unwrap();
        assert!(version > Version::new(1, 9, 0));
        assert!(r.asset(&version).is_err());
        for tag in ["v1.2.0-rc.1", "v1.2.0/other", "nightly"] {
            r.tag_name = tag.into();
            assert!(r.version().is_err());
        }
    }

    #[test]
    fn selects_only_the_viloka_archive() {
        let version = Version::new(1, 2, 0);
        let Ok(target) = platform() else { return };
        let mut release = Release {
            tag_name: format!("v{version}"),
            draft: false,
            prerelease: false,
            assets: vec![Asset {
                name: format!("other-{version}-{target}.tar.gz"),
                size: 1,
                digest: None,
            }],
        };
        assert!(release.asset(&version).is_err());
        release.assets.push(Asset {
            name: format!("viloka-{version}-{target}.tar.gz"),
            size: 1,
            digest: None,
        });
        assert_eq!(
            release.asset(&version).unwrap().name,
            release.assets[1].name
        );
    }
}
