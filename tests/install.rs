//! 実際のシェル設定や公開先には触れず、導入・更新・削除を一時ホームで試す。
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn isolated(program: &str, home: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .env("HOME", home)
        .env("SHELL", "/bin/bash")
        .env("PATH", format!("{}:/usr/bin:/bin", home.display()));
    cmd
}

#[test]
fn path_is_persistent_and_opt_in() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let install = || isolated("./install.sh", home);
    let profile = home.join(".bash_login");
    fs::write(&profile, "# user settings\n")?;
    assert!(
        install()
            .args(["--binary", env!("CARGO_BIN_EXE_ql")])
            .status()?
            .success()
    );
    assert!(!home.join(".bashrc").exists());
    assert!(install().arg("--path").status()?.success());
    let saved = fs::read_to_string(&profile)?;
    assert!(saved.starts_with("# user settings\n"));
    assert!(install().arg("--path").status()?.success());
    assert_eq!(fs::read_to_string(&profile)?, saved);
    assert!(!home.join(".bash_profile").exists());
    let status = isolated("/bin/bash", home)
        .args(["--noprofile", "--norc", "-c",
            r#". "$HOME/.bash_login"; . "$HOME/.bashrc"; test "$(command -v ql)" = "$HOME/.local/bin/ql""#])
        .status()?;
    assert!(status.success());
    Ok(())
}

#[test]
fn incomplete_release_leaves_the_installed_copy_intact() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let install = || isolated("./install.sh", home);
    assert!(
        install()
            .args(["--binary", env!("CARGO_BIN_EXE_ql")])
            .status()?
            .success()
    );
    let curl = home.join("curl");
    fs::write(
        &curl,
        r#"#!/bin/sh
echo '{"tag_name":"v999.0.0","draft":false,"prerelease":false,"assets":[]}'
"#,
    )?;
    fs::set_permissions(curl, fs::Permissions::from_mode(0o755))?;
    let ql = home.join(".local/bin/ql");
    let before = fs::read(&ql)?;
    for args in [vec!["update", "--dry-run"], vec!["update"]] {
        let result = isolated(ql.to_str().unwrap(), home).args(args).output()?;
        assert!(!result.status.success());
        assert!(String::from_utf8(result.stderr)?.contains("この環境に対応する配布版がありません"));
        assert_eq!(fs::read(&ql)?, before);
    }
    assert!(install().arg("--uninstall").status()?.success());
    assert!(!ql.exists());
    Ok(())
}
