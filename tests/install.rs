//! 実際のシェル設定には触れず、導入先と PATH を一時ホームで確認する。
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::Path,
    process::Command,
};

fn isolated(program: &str, home: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .env("HOME", home)
        .env("SHELL", "/bin/bash")
        .env("PATH", format!("{}:/usr/bin:/bin", home.display()));
    cmd
}

fn executable(path: &Path, contents: &str) -> anyhow::Result<()> {
    fs::write(path, contents)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn fixture(home: &Path) -> anyhow::Result<String> {
    let binary = home.join("fixture");
    executable(&binary, "#!/bin/sh\nprintf 'Viloka 1.0.0\\n'\n")?;
    Ok(binary.to_str().unwrap().to_owned())
}

fn install(home: &Path, args: &[&str]) -> anyhow::Result<bool> {
    Ok(isolated("./install.sh", home)
        .args(args)
        .status()?
        .success())
}

#[test]
fn path_is_persistent_and_opt_in() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let binary = fixture(home)?;
    let profile = home.join(".bash_login");
    fs::write(&profile, "# user settings\n")?;
    assert!(install(home, &["--binary", &binary])?);
    assert!(!home.join(".bashrc").exists());
    assert!(install(home, &["--path"])?);
    let saved = fs::read_to_string(&profile)?;
    assert!(saved.starts_with("# user settings\n"));
    assert!(install(home, &["--path"])?);
    assert_eq!(fs::read_to_string(&profile)?, saved);
    assert!(!home.join(".bash_profile").exists());
    let status = isolated("/bin/bash", home)
        .args(["--noprofile", "--norc", "-c",
            r#". "$HOME/.bash_login"; . "$HOME/.bashrc"; test "$(command -v vl)" = "$HOME/.local/bin/vl""#])
        .status()?;
    assert!(status.success());
    Ok(())
}

#[test]
fn unmanaged_destinations_are_untouched() -> anyhow::Result<()> {
    for kind in ["file", "directory", "symlink", "dangling"] {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let binary = fixture(home)?;
        let bin = home.join(".local/bin");
        fs::create_dir_all(&bin)?;
        let dest = bin.join("vl");
        let target = home.join("other");
        fs::write(&target, "other command")?;
        match kind {
            "file" => fs::write(&dest, "other command")?,
            "directory" => {
                fs::create_dir(&dest)?;
                fs::write(dest.join("keep"), "other command")?;
            }
            "symlink" => symlink(&target, &dest)?,
            "dangling" => symlink(home.join("missing"), &dest)?,
            _ => unreachable!(),
        }
        for args in [
            vec!["--binary", &binary],
            vec!["--uninstall"],
            vec!["--path"],
        ] {
            assert!(!install(home, &args)?, "{kind}");
        }
        assert_eq!(fs::read_to_string(&target)?, "other command");
        match kind {
            "file" => assert_eq!(fs::read_to_string(&dest)?, "other command"),
            "directory" => assert_eq!(fs::read_to_string(dest.join("keep"))?, "other command"),
            _ => assert!(fs::symlink_metadata(&dest)?.file_type().is_symlink()),
        }
        assert!(!home.join(".local/share/viloka/install.cksum").exists());
    }
    Ok(())
}

#[test]
fn path_collisions_are_rejected_but_managed_symlinks_work() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let binary = fixture(home)?;
    let other = home.join("vl");
    executable(&other, "#!/bin/sh\nprintf 'other\\n'\n")?;
    let other_contents = fs::read(&other)?;
    assert!(!install(home, &["--binary", &binary])?);
    assert!(!home.join(".local/bin/vl").exists());
    assert_eq!(fs::read(&other)?, other_contents);
    fs::remove_file(&other)?;
    assert!(install(home, &["--binary", &binary])?);
    let dest = home.join(".local/bin/vl");
    symlink(".local/../.local/bin/vl", &other)?;
    assert!(install(home, &["--binary", &binary])?);
    assert!(install(home, &["--path"])?);
    fs::remove_file(&other)?;
    executable(&other, "#!/bin/sh\nprintf 'other\\n'\n")?;
    let profile = fs::read(home.join(".bashrc"))?;
    assert!(!install(home, &["--binary", &binary])?);
    assert!(!install(home, &["--path"])?);
    assert_eq!(fs::read(home.join(".bashrc"))?, profile);
    assert!(install(home, &["--uninstall"])?);
    assert!(!dest.exists());
    assert!(other.exists());
    Ok(())
}

#[test]
fn modified_files_and_receipts_are_never_replaced_or_removed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let binary = fixture(home)?;
    assert!(install(home, &["--binary", &binary])?);
    let dest = home.join(".local/bin/vl");
    let record = home.join(".local/share/viloka/install.cksum");
    let original = fs::read(&dest)?;
    let receipt = fs::read(&record)?;
    fs::write(&record, [receipt.as_slice(), b"extra\n"].concat())?;
    for args in [
        vec!["--binary", &binary],
        vec!["--uninstall"],
        vec!["--path"],
    ] {
        assert!(!install(home, &args)?);
        assert_eq!(fs::read(&dest)?, original);
    }
    fs::remove_file(&record)?;
    let external = home.join("receipt");
    fs::write(&external, &receipt)?;
    symlink(&external, &record)?;
    assert!(!install(home, &["--binary", &binary])?);
    assert_eq!(fs::read(&external)?, receipt);
    fs::remove_file(&record)?;
    fs::write(&record, &receipt)?;
    let saved = home.join("saved-vl");
    fs::rename(&dest, &saved)?;
    symlink(&saved, &dest)?;
    assert!(!install(home, &["--uninstall"])?);
    assert!(!install(home, &["--binary", &binary])?);
    assert_eq!(fs::read(&saved)?, original);
    fs::remove_file(&dest)?;
    symlink(home.join("missing"), &dest)?;
    assert!(!install(home, &["--uninstall"])?);
    fs::remove_file(&dest)?;
    fs::rename(&saved, &dest)?;
    fs::write(&dest, "changed")?;
    assert!(!install(home, &["--uninstall"])?);
    assert!(!install(home, &["--binary", &binary])?);
    assert_eq!(fs::read_to_string(&dest)?, "changed");
    Ok(())
}

#[test]
fn invalid_binary_leaves_the_managed_copy_intact() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let binary = fixture(home)?;
    assert!(install(home, &["--binary", &binary])?);
    let dest = home.join(".local/bin/vl");
    let record = home.join(".local/share/viloka/install.cksum");
    let original = fs::read(&dest)?;
    let receipt = fs::read(&record)?;
    for contents in [
        "#!/bin/sh\nprintf 'Other 1.0.0\\n'\n",
        "#!/bin/sh\nprintf 'Viloka 1.bad\\n'\n",
        "#!/bin/sh\nexit 1\n",
    ] {
        let invalid = home.join("invalid");
        executable(&invalid, contents)?;
        assert!(!install(home, &["--binary", invalid.to_str().unwrap()])?);
        assert_eq!(fs::read(&dest)?, original);
        assert_eq!(fs::read(&record)?, receipt);
    }
    let result = isolated("./install.sh", home)
        .env("VILOKA_INSTALL_VERSION", "9.9.9")
        .args(["--binary", &binary])
        .output()?;
    assert!(!result.status.success());
    assert_eq!(fs::read(&dest)?, original);
    assert_eq!(fs::read(&record)?, receipt);
    Ok(())
}

#[test]
fn replacement_during_version_check_is_preserved() -> anyhow::Result<()> {
    for version in ["1.0.0", "1.0.1"] {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let binary = fixture(home)?;
        assert!(install(home, &["--binary", &binary])?);
        let dest = home.join(".local/bin/vl");
        let record = home.join(".local/share/viloka/install.cksum");
        let old_inode = fs::metadata(&dest)?.ino();
        let replacement = home.join("replacement");
        executable(
            &replacement,
            &format!("#!/bin/sh\nprintf 'Viloka {version}\\n'\n"),
        )?;
        let candidate = home.join("candidate");
        executable(
            &candidate,
            r#"#!/bin/sh
set -eu
cp "$TEST_REPLACEMENT" "$TEST_DEST.next"
chmod 755 "$TEST_DEST.next"
mv -f "$TEST_DEST.next" "$TEST_DEST"
printf 'viloka-v1 %s\n' "$(cksum < "$TEST_DEST")" > "$TEST_RECORD.next"
mv -f "$TEST_RECORD.next" "$TEST_RECORD"
printf 'Viloka 1.0.0\n'
"#,
        )?;
        let result = isolated("./install.sh", home)
            .env("TEST_REPLACEMENT", &replacement)
            .env("TEST_DEST", &dest)
            .env("TEST_RECORD", &record)
            .args(["--binary", candidate.to_str().unwrap()])
            .output()?;
        assert!(!result.status.success());
        assert!(String::from_utf8(result.stderr)?.contains("導入先が変更"));
        assert_ne!(fs::metadata(&dest)?.ino(), old_inode);
        assert_eq!(fs::read(&dest)?, fs::read(&replacement)?);
        assert!(install(home, &["--uninstall"])?);
    }
    Ok(())
}

#[test]
fn new_install_does_not_replace_a_competing_file_or_record() -> anyhow::Result<()> {
    for collision in ["vl", "install.cksum"] {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let binary = fixture(home)?;
        let dest = home.join(".local/bin/vl");
        let record = home.join(".local/share/viloka/install.cksum");
        let competing = if collision == "vl" { &dest } else { &record };
        executable(
            &home.join("link"),
            r#"#!/bin/sh
if [ "$2" = "$TEST_COLLISION" ]; then
    printf 'another installation\n' > "$2"
fi
PATH=/usr/bin:/bin exec link "$@"
"#,
        )?;
        let result = isolated("./install.sh", home)
            .env("TEST_COLLISION", competing)
            .args(["--binary", &binary])
            .output()?;
        assert!(!result.status.success());
        assert_eq!(fs::read_to_string(competing)?, "another installation\n");
        if collision == "vl" {
            assert!(!record.exists());
        } else {
            assert!(!dest.exists());
        }
    }
    Ok(())
}

#[test]
fn failed_receipt_rename_restores_the_previous_binary() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let binary = fixture(home)?;
    assert!(install(home, &["--binary", &binary])?);
    let dest = home.join(".local/bin/vl");
    let record = home.join(".local/share/viloka/install.cksum");
    let previous = fs::read(&dest)?;
    let receipt = fs::read(&record)?;
    let previous_inode = fs::metadata(&dest)?.ino();
    let candidate = home.join("candidate");
    executable(&candidate, "#!/bin/sh\nprintf 'Viloka 1.0.0\\n'\n")?;
    executable(
        &home.join("mv"),
        r#"#!/bin/sh
if [ "$3" = "$TEST_RECORD" ]; then exit 1; fi
exec /bin/mv "$@"
"#,
    )?;
    let result = isolated("./install.sh", home)
        .env("TEST_RECORD", &record)
        .args(["--binary", candidate.to_str().unwrap()])
        .output()?;
    assert!(!result.status.success());
    assert!(String::from_utf8(result.stderr)?.contains("旧版に戻しました"));
    assert_eq!(fs::read(&dest)?, previous);
    assert_eq!(fs::metadata(&dest)?.ino(), previous_inode);
    assert_eq!(fs::read(&record)?, receipt);
    assert_eq!(fs::read_dir(dest.parent().unwrap())?.count(), 1);
    Ok(())
}

#[test]
fn failed_receipt_rename_does_not_undo_a_later_replacement() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let binary = fixture(home)?;
    assert!(install(home, &["--binary", &binary])?);
    let dest = home.join(".local/bin/vl");
    let record = home.join(".local/share/viloka/install.cksum");
    let previous = fs::read(&dest)?;
    let receipt = fs::read(&record)?;
    let candidate = home.join("candidate");
    executable(&candidate, "#!/bin/sh\nprintf 'Viloka 1.0.0\\n'\n")?;
    let other = home.join("other");
    executable(&other, "#!/bin/sh\nprintf 'other command\\n'\n")?;
    executable(
        &home.join("mv"),
        r#"#!/bin/sh
if [ "$3" = "$TEST_RECORD" ]; then
    /bin/mv "$TEST_OTHER" "$TEST_DEST"
    exit 1
fi
exec /bin/mv "$@"
"#,
    )?;
    let result = isolated("./install.sh", home)
        .env("TEST_RECORD", &record)
        .env("TEST_DEST", &dest)
        .env("TEST_OTHER", &other)
        .args(["--binary", candidate.to_str().unwrap()])
        .output()?;
    assert!(!result.status.success());
    assert_eq!(
        fs::read_to_string(&dest)?,
        "#!/bin/sh\nprintf 'other command\\n'\n"
    );
    assert_eq!(fs::read(&record)?, receipt);
    let backup = fs::read_dir(dest.parent().unwrap())?
        .map(|entry| entry.map(|entry| entry.path().join("previous")))
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .find(|path| path.is_file())
        .unwrap();
    assert_eq!(fs::read(backup)?, previous);
    Ok(())
}

#[test]
fn incomplete_release_leaves_the_installed_copy_intact() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    assert!(install(home, &["--binary", env!("CARGO_BIN_EXE_vl")])?);
    let curl = home.join("curl");
    executable(
        &curl,
        r#"#!/bin/sh
echo '{"tag_name":"v999.0.0","draft":false,"prerelease":false,"assets":[]}'
"#,
    )?;
    let vl = home.join(".local/bin/vl");
    let before = fs::read(&vl)?;
    for args in [vec!["update", "--dry-run"], vec!["update"]] {
        let result = isolated(vl.to_str().unwrap(), home).args(args).output()?;
        assert!(!result.status.success());
        assert!(String::from_utf8(result.stderr)?.contains("この環境に対応する配布版がありません"));
        assert_eq!(fs::read(&vl)?, before);
    }
    assert!(install(home, &["--uninstall"])?);
    assert!(!vl.exists());
    Ok(())
}
