//! 初回導入時の SSH 設定。通常の起動時に設定ファイルは変更しない。
use super::*;
use serde::{Deserialize, Serialize};
use std::os::unix::fs::PermissionsExt;
use std::process::Output;

const HELP: &str = "vl setup HOST [--remove] [--dry-run]\nSSH の転送設定を登録・更新します。--remove で登録を解除します。\n--dry-run で変更内容の確認だけを行います。";
const MANAGED: &str = "managed by vl setup";

#[derive(Debug, Deserialize, Serialize)]
struct HostInfo {
    dir: PathBuf,
    user: String,
}

pub(super) fn helper(name: &str, args: &[String]) -> Result<()> {
    match (name, args) {
        ("__info" | "__prepare", []) => {
            let dir = socket_dir()?;
            if name == "__prepare" {
                private_dir(&dir)?;
            }
            let user = env::var("USER").or_else(|_| env::var("LOGNAME"))?;
            println!("{}", serde_json::to_string(&HostInfo { dir, user })?);
        }
        ("__route", [id]) if valid_id(id) => {
            let dir = socket_dir()?;
            private_dir(&dir)?;
            let connection =
                env::var("SSH_CONNECTION").context("SSH の接続識別情報がありません")?;
            println!("{id}-{}", reserve(&dir, id, &connection)?);
        }
        ("__probe", [id]) if valid_id(id) => {
            let dir = socket_dir()?;
            private_dir(&dir)?;
            let path = dir.join(format!("p-{id}"));
            let result = request(&path, PING);
            if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_socket()) {
                let _ = fs::remove_file(&path);
            }
            result?;
        }
        _ => bail!("不正な転送引数です"),
    }
    Ok(())
}

// sshd が作成した転送口をログインごとに別の名前へ移す。
// 同じ端末から二つ目の ssh を開いても一つ目の経路は使い続けられる。
// 接続を共有する ControlMaster では、元端末と SSH_CONNECTION の両方で照合する。
fn reserve(dir: &Path, client: &str, connection: &str) -> Result<String> {
    let incoming = dir.join(format!("in-{client}"));
    // sshd が作った入口を先に解放し、次のログインを待たせない。
    let mut route = None;
    match fs::symlink_metadata(&incoming) {
        Ok(m) => {
            ensure!(
                m.file_type().is_socket(),
                "転送先が Unix ソケットではありません"
            );
            let id = new_id()?;
            match fs::rename(incoming, dir.join(format!("r-{id}"))) {
                Ok(()) => {
                    fs::write(dir.join(format!("s-{client}-{id}")), connection)?;
                    route = Some(id);
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let prefix = format!("s-{client}-");
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_prefix(&prefix)) else {
            continue;
        };
        if !valid_id(id) || !entry.file_type()?.is_file() {
            continue;
        }
        let socket = dir.join(format!("r-{id}"));
        if route.is_none()
            && fs::read_to_string(entry.path()).as_deref().ok() == Some(connection)
            && request(&socket, PING).is_ok()
        {
            route = Some(id.to_owned());
            continue;
        }
        if entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() > 86400)
        {
            let _ = remove_stale(&socket);
            if !socket.exists() {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    route.context("この SSH 接続で転送口を確保できません。別のログインと重なった場合は再接続し、続く場合は AllowStreamLocalForwarding を確認してください")
}

fn path_text(path: &Path) -> Result<&str> {
    let text = path
        .to_str()
        .context("転送用のパスは UTF-8 で指定してください")?;
    ensure!(
        path.is_absolute()
            && !text.contains(['"', '\\', '$', '%', ':'])
            && !text.chars().any(char::is_control),
        "SSH の転送名に使えないパスです"
    );
    // macOS の sockaddr_un.sun_path は終端を含めて 104 バイト。
    ensure!(
        text.len() < 104,
        "SSH 転送口のパスが長すぎます（103 バイトまで）"
    );
    Ok(text)
}

fn block(host: &str, client: &str, info: &HostInfo, display: &Path) -> Result<String> {
    ensure!(
        valid_name(&info.user) && valid_name(host) && valid_id(client),
        "SSH の登録名を確認してください"
    );
    let dest = info.dir.join(format!("in-{client}"));
    let dest = path_text(&dest)?;
    let display = path_text(display)?;
    // RemoteCommand の % は OpenSSH が展開する。
    let resolve = REMOTE_VL.replace('%', "%%");
    // vl が削除された場合でもシェルへのログインを妨げない。
    Ok(format!(
        r#"
# >>> vl ssh {host} {client}
Match originalhost {host} user {user} sessiontype shell
    RequestTTY yes
    RemoteForward "{dest}" "{display}"
    RemoteCommand exec /bin/sh -c '{resolve}export VILOKA_SSH_HOST={host}; VILOKA_SSH_ROUTE=$(vl=$(vl_path) && "$vl" __route {client}); export VILOKA_SSH_ROUTE; exec "$SHELL" -l'
# <<< vl ssh {host}
"#,
        user = info.user
    ))
}

fn registered<'a>(config: &'a str, host: &str) -> Result<Option<(&'a str, &'a str)>> {
    let begin = format!("\n# >>> vl ssh {host} ");
    let end = format!("# <<< vl ssh {host}\n");
    let Some(start) = config.find(&begin) else {
        return Ok(None);
    };
    let suffix = &config[start + begin.len()..];
    let (id, _) = suffix
        .split_once('\n')
        .context("vl の SSH 設定が途中で切れています")?;
    let stop = suffix
        .find(&end)
        .context("vl の SSH 設定の終端が見つかりません")?;
    let body = &suffix[..stop];
    let mut lines = body.lines();
    ensure!(
        valid_id(id)
            && lines.next() == Some(id)
            && lines
                .next()
                .is_some_and(|l| l.starts_with(&format!("Match originalhost {host} user ")))
            && lines.next() == Some("    RequestTTY yes")
            && lines
                .next()
                .is_some_and(|l| l.starts_with("    RemoteForward "))
            && lines
                .next()
                .is_some_and(|l| l.starts_with("    RemoteCommand ") && l.contains("__route "))
            && lines.next().is_none()
            && !suffix.contains(&begin),
        "vl の SSH 設定が編集されています。手元で対象範囲を確認してください"
    );
    Ok(Some((
        &config[start..start + begin.len() + stop + end.len()],
        id,
    )))
}

fn previous(path: &Path) -> Result<String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_file() && meta.uid() == unsafe { libc::geteuid() },
                "本人が所有する通常ファイルだけを変更できます。{}",
                path.display()
            );
            Ok(fs::read_to_string(path)?)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e.into()),
    }
}

fn replace(path: &Path, before: &str, new: &str) -> Result<()> {
    let dir = path.parent().context("保存先がありません")?;
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let mode = fs::metadata(path).map_or(0o600, |m| m.mode() & 0o777);
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    tmp.write_all(new.as_bytes())?;
    tmp.flush()?;
    ensure!(
        previous(path)? == before,
        "編集中に {} が変更されました",
        path.display()
    );
    tmp.persist(path)?;
    Ok(())
}

fn checked(output: Output, action: &str) -> Result<Vec<u8>> {
    ensure!(
        output.status.success(),
        "{action}に失敗しました。\n{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

fn check_source(source: &Path, path: &Path) -> Result<()> {
    let same = fs::canonicalize(source)
        .ok()
        .zip(fs::canonicalize(path).ok())
        .is_some_and(|(source, path)| source == path);
    ensure!(
        same,
        "同名の別サービスが登録されています。{}",
        source.display()
    );
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn launchd_source(text: &str) -> Result<&Path> {
    let body = text
        .split_once('\n')
        .filter(|(header, _)| header.trim_end().ends_with("= {"))
        .map(|(_, body)| body)
        .context("サービスの登録元を確認できません")?;
    let first = body
        .lines()
        .find(|line| !line.trim().is_empty())
        .context("サービスの登録元を確認できません")?;
    let indent = &first[..first.len() - first.trim_start().len()];
    ensure!(!indent.is_empty(), "サービスの登録元を確認できません");
    body.lines()
        .find_map(|line| line.strip_prefix(indent)?.strip_prefix("path = "))
        .filter(|path| !path.is_empty())
        .map(Path::new)
        .context("サービスの登録元を確認できません")
}

#[cfg(any(target_os = "linux", test))]
fn systemd_source(text: &str) -> Result<Option<&Path>> {
    let state = text
        .lines()
        .find_map(|line| line.strip_prefix("LoadState="));
    let path = text
        .lines()
        .find_map(|line| line.strip_prefix("FragmentPath="));
    match (state, path) {
        (Some("not-found"), None | Some("")) => Ok(None),
        (Some("loaded"), Some(path)) if !path.is_empty() => Ok(Some(Path::new(path))),
        _ => bail!("サービスの登録元を確認できません"),
    }
}

fn validate(config: &str, host: &str, route: &str) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(config.as_bytes())?;
    file.flush()?;
    let output = Command::new("ssh")
        .args(["-G", "-F"])
        .arg(file.path())
        .arg(host)
        .output()?;
    let out = checked(
        output,
        "SSH 設定の確認（Match sessiontype 対応の OpenSSH が必要です）",
    )?;
    let text = String::from_utf8_lossy(&out);
    ensure!(
        text.lines()
            .any(|s| matches!(s, "requesttty true" | "requesttty force")),
        "対話用の端末を確保できません。既存の SSH 設定で RequestTTY を確認してください"
    );
    ensure!(
        text.lines()
            .any(|s| s.starts_with("remotecommand ") && s.contains(&format!("__route {route}")))
            && text
                .lines()
                .any(|s| s.starts_with("remoteforward ") && s.contains(&format!("in-{route}"))),
        "既存の SSH 設定と両立できません。RemoteCommand、ClearAllForwardings と送信先ユーザーを確認してください"
    );
    Ok(())
}

fn inspect(host: &str, apply: bool) -> Result<HostInfo> {
    let cmd = if apply { "__prepare" } else { "__info" };
    let out = ssh(host)?.arg(remote(cmd)).output()?;
    let text = checked(out, "接続先の vl の確認")?;
    serde_json::from_slice(&text)
        .context("SSH 先の出力を解釈できません。非対話シェルの標準出力を確認してください")
}

fn probe(host: &str, info: &HostInfo, display: &Path) -> Result<()> {
    let id = new_id()?;
    let path = info.dir.join(format!("p-{id}"));
    let forward = format!("{}:{}", path_text(&path)?, path_text(display)?);
    let output = Command::new("ssh")
        .args([
            "-T",
            "-o",
            "ControlPath=none",
            "-o",
            "RemoteCommand=none",
            "-o",
            "ExitOnForwardFailure=yes",
            "-R",
            &forward,
            "--",
            host,
        ])
        .arg(remote(&format!("__probe {id}")))
        .output()?;
    checked(
        output,
        "SSH の Unix ソケット転送（AllowStreamLocalForwarding と手元の vl を確認してください）",
    )?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn service(home: &Path, exe: &str) -> (PathBuf, String) {
    let path = home.join("Library/LaunchAgents/org.viloka.display.plist");
    let escaped = exe
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- {MANAGED} -->
<plist version="1.0"><dict>
<key>Label</key><string>org.viloka.display</string>
<key>ProgramArguments</key><array><string>{escaped}</string><string>__listen</string></array>
<key>LimitLoadToSessionType</key><string>Aqua</string>
<key>KeepAlive</key><true/>
</dict></plist>
"#
    );
    (path, plist)
}

#[cfg(target_os = "macos")]
fn service_check(path: &Path) -> Result<bool> {
    let domain = format!("gui/{}", unsafe { libc::geteuid() });
    let target = format!("{domain}/org.viloka.display");
    let output = Command::new("launchctl")
        .args(["print", &target])
        .output()?;
    // launchctl は登録されていないサービスに 113 を返す。
    if output.status.code() == Some(113) {
        return Ok(false);
    }
    let source = checked(output, "vl の待受の確認")?;
    check_source(launchd_source(&String::from_utf8_lossy(&source))?, path)?;
    Ok(true)
}

#[cfg(target_os = "macos")]
fn service_action(path: &Path, enable: bool) -> Result<()> {
    let domain = format!("gui/{}", unsafe { libc::geteuid() });
    if service_check(path)? {
        checked(
            Command::new("launchctl")
                .args(["bootout", &domain])
                .arg(path)
                .output()?,
            "vl の待受の解除",
        )?;
    }
    if enable {
        checked(
            Command::new("launchctl")
                .args(["bootstrap", &domain])
                .arg(path)
                .output()?,
            "vl の待受の登録",
        )?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn service(home: &Path, exe: &str) -> (PathBuf, String) {
    let path = home.join(".config/systemd/user/viloka-display.service");
    let exe = exe
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$");
    let unit = format!(
        "# {MANAGED}\n[Unit]\nDescription=vl local display\n[Service]\nExecStart=\"{exe}\" __listen\nRestart=on-failure\n[Install]\nWantedBy=default.target\n"
    );
    (path, unit)
}

#[cfg(target_os = "linux")]
fn service_check(path: &Path) -> Result<bool> {
    systemd_check(path, Path::new("systemctl"))
}

#[cfg(any(target_os = "linux", test))]
fn systemd_check(path: &Path, systemctl: &Path) -> Result<bool> {
    let output = Command::new(systemctl)
        .args([
            "--user",
            "show",
            "--all",
            "--property=LoadState,FragmentPath",
            "viloka-display.service",
        ])
        .output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    // systemctl の版によっては未登録時の終了コードが異なる。
    if systemd_source(&text).is_ok_and(|source| source.is_none()) {
        return Ok(false);
    }
    let source = checked(output, "vl のユーザーサービスの確認")?;
    let source = String::from_utf8_lossy(&source);
    let source = systemd_source(&source)?.context("サービスの登録元を確認できません")?;
    check_source(source, path)?;
    Ok(true)
}

#[cfg(target_os = "linux")]
fn service_action(path: &Path, enable: bool) -> Result<()> {
    systemd_action(path, enable, Path::new("systemctl"))
}

#[cfg(any(target_os = "linux", test))]
fn systemd_action(path: &Path, enable: bool, systemctl: &Path) -> Result<()> {
    systemd_check(path, systemctl)?;
    checked(
        Command::new(systemctl)
            .args(["--user", "daemon-reload"])
            .output()?,
        "vl のユーザーサービスの更新",
    )?;
    ensure!(
        systemd_check(path, systemctl)?,
        "サービスの登録元を確認できません"
    );
    // enable --now では、起動中のサービスが古い実行先のまま残ってしまう。
    let actions: &[&[&str]] = if enable {
        &[&["enable"], &["restart"]]
    } else {
        &[&["disable", "--now"]]
    };
    for action in actions {
        checked(
            Command::new(systemctl)
                .arg("--user")
                .args(*action)
                .arg("viloka-display.service")
                .output()?,
            "vl のユーザーサービスの設定",
        )?;
    }
    Ok(())
}

// SSH の転送確認と設定ファイルの置換まで成功しなければ初回登録を取り消す。
fn activate(
    path: &Path,
    before: &str,
    contents: &str,
    display: &Path,
    finish: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if before == contents && request(display, PING).is_ok() {
        return finish();
    }
    service_check(path)?;
    if before != contents {
        replace(path, before, contents)?;
    }
    let result = (|| {
        service_action(path, true)?;
        for _ in 0..40 {
            if request(display, PING).is_ok() {
                return finish();
            }
            thread::sleep(Duration::from_millis(100));
        }
        bail!("手元の表示用ソケットがまだ開いていません。ログイン後にもう一度実行してください")
    })();
    if let Err(error) = result {
        if before != contents && previous(path)? == contents {
            let rollback = if before.is_empty() {
                let stop = service_action(path, false);
                fs::remove_file(path)?;
                stop.and_then(|_| remove_stale(display))
            } else {
                replace(path, contents, before)?;
                service_action(path, true)
            };
            if let Err(e) = rollback {
                return Err(error).context(format!("待受の復元処理も失敗しました。\n{e:#}"));
            }
        }
        return Err(error);
    }
    Ok(())
}

pub(super) fn run(args: &[String]) -> Result<()> {
    if args.is_empty() || args.iter().any(|s| matches!(s.as_str(), "--help" | "-h")) {
        println!("{}", localized(HELP));
        return Ok(());
    }
    let dry_run = args.iter().any(|s| s == "--dry-run");
    let remove = args.iter().any(|s| s == "--remove");
    let names: Vec<_> = args
        .iter()
        .filter(|s| !matches!(s.as_str(), "--remove" | "--dry-run"))
        .collect();
    ensure!(names.len() == 1 && valid_name(names[0]), "{HELP}");
    let host = names[0];
    let home = home()?;
    let dir = socket_dir()?;
    let display = dir.join("display");
    let path = home.join(".ssh/config");
    let existing = previous(&path)?;
    let reg = registered(&existing, host)?;
    let current_exe = env::current_exe()?;
    let exe = current_exe
        .to_str()
        .context("vl の実行パスが UTF-8 ではありません")?;
    ensure!(
        !exe.chars().any(char::is_control),
        "実行パスが正しくありません"
    );
    let (service_path, service_contents) = service(&home, exe);
    let service_before = previous(&service_path)?;
    ensure!(
        !service_path.exists() || service_before.contains(MANAGED),
        "{} は vl の管理外です",
        service_path.display()
    );
    let (new, info) = if remove {
        let (old, _) = reg.context("この接続先には vl の設定がありません")?;
        println!(
            "{}{old}",
            localized(&format!("{} から次の設定を外します。", path.display()))
        );
        (existing.replacen(old, "", 1), None)
    } else {
        let info = inspect(host, !dry_run)?;
        let id = if let Some((_, id)) = reg {
            id.to_string()
        } else {
            new_id()?
        };
        let stanza = block(host, &id, &info, &display)?;
        let new = if let Some((old, _)) = reg {
            existing.replacen(old, &stanza, 1)
        } else {
            format!("{existing}{stanza}")
        };
        validate(&new, host, &id)?;
        println!(
            "{}{stanza}",
            localized(&format!("{} で vl 用の設定を登録します。", path.display()))
        );
        (new, Some(info))
    };
    let uninstall = remove && !new.contains("\n# >>> vl ssh ");
    if !remove || uninstall {
        let action = format!(
            "{} を{}します。",
            service_path.display(),
            if uninstall { "解除" } else { "登録" }
        );
        println!("{}", localized(&action));
    }
    if dry_run {
        let hint = format!(
            "設定は変更していません。反映するには vl setup {host}{} を実行してください。",
            if remove { " --remove" } else { "" }
        );
        println!("{}", localized(&hint));
        return Ok(());
    }
    if let Some(info) = info {
        private_dir(&dir)?;
        activate(
            &service_path,
            &service_before,
            &service_contents,
            &display,
            || {
                probe(host, &info, &display)?;
                if existing != new {
                    replace(&path, &existing, &new)?;
                }
                Ok(())
            },
        )?;
        println!(
            "{}",
            localized(&format!(
                "設定を確認しました。新たに ssh {host} でログインして vl を使えます。"
            ))
        );
    } else {
        if uninstall && !service_before.is_empty() {
            ensure!(
                previous(&service_path)? == service_before,
                "待受の設定が変わりました"
            );
            service_action(&service_path, false)?;
            fs::remove_file(service_path)?;
            remove_stale(&display)?;
        }
        replace(&path, &existing, &new)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "a1B2c3D4e5F6";

    fn stanza(host: &str) -> Result<String> {
        let remote = HostInfo {
            dir: "/remote/.cache/viloka/ssh".into(),
            user: "tester".into(),
        };
        block(
            host,
            ID,
            &remote,
            Path::new("/local/.cache/viloka/ssh/display"),
        )
    }

    #[test]
    fn setting_only_changes_its_own_block() -> Result<()> {
        let original = "Host jump\n  User test\nHost sky\n  ProxyJump jump";
        let first = format!("{original}{}", stanza("sky")?);
        let second = format!("{first}{}", stanza("sea")?);
        let (old, id) = registered(&second, "sky")?.unwrap();
        assert_eq!(id, ID);
        assert_eq!(
            second.replacen(old, "", 1),
            format!("{original}{}", stanza("sea")?)
        );
        assert!(registered(&first, "sea")?.is_none());
        assert!(
            registered(
                &first.replace("RequestTTY yes", "RequestTTY yes\n    Port 22"),
                "sky"
            )
            .is_err()
        );
        assert!(registered(&first.replace("# <<< vl ssh sky", ""), "sky").is_err());
        assert!(stanza("bad\nHost *").is_err());
        assert!(path_text(Path::new("/remote/dir\nHost bad")).is_err());
        Ok(())
    }

    #[test]
    fn generated_ssh_block_is_accepted_by_openssh() -> Result<()> {
        let config = format!("Host sky\n    User tester\n{}", stanza("sky")?);
        validate(&config, "sky", ID)
    }

    #[test]
    fn service_sources_must_match_the_managed_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let managed = dir.path().join("viloka-display.service");
        let foreign = dir.path().join("other.service");
        fs::write(&managed, "managed")?;
        fs::write(&foreign, "foreign")?;
        let launchd = format!("service = {{\n    path = {}\n}}\n", managed.display());
        assert!(check_source(launchd_source(&launchd)?, &managed).is_ok());
        assert!(check_source(&foreign, &managed).is_err());
        assert!(launchd_source("service = {\n    state = running\n}").is_err());
        assert!(
            launchd_source(
                "service = {\n    state = running\n    env = {\n        path = /other\n    }\n}"
            )
            .is_err()
        );
        let systemd = format!("LoadState=loaded\nFragmentPath={}\n", managed.display());
        assert!(check_source(systemd_source(&systemd)?.unwrap(), &managed).is_ok());
        assert!(systemd_source("LoadState=not-found\nFragmentPath=\n")?.is_none());
        assert!(systemd_source("LoadState=masked\nFragmentPath=/dev/null\n").is_err());
        assert!(systemd_source("LoadState=loaded\nFragmentPath=\n").is_err());
        Ok(())
    }

    #[test]
    fn systemd_never_restarts_another_unit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let managed = dir.path().join("managed");
        let foreign = dir.path().join("foreign");
        let switch = dir.path().join("switch");
        let log = dir.path().join("log");
        let systemctl = dir.path().join("systemctl");
        fs::write(&managed, "managed")?;
        fs::write(
            &systemctl,
            r#"#!/bin/sh
dir=${0%/*}
echo "$2" >> "$dir/log"
case "$2" in
  show)
    if [ -f "$dir/foreign" ]; then source="$dir/foreign"; else source="$dir/managed"; fi
    printf 'LoadState=loaded\nFragmentPath=%s\n' "$source" ;;
  daemon-reload) if [ -f "$dir/switch" ]; then : > "$dir/foreign"; fi ;;
esac
"#,
        )?;
        fs::set_permissions(&systemctl, fs::Permissions::from_mode(0o700))?;

        fs::write(&foreign, "foreign")?;
        assert!(systemd_action(&managed, true, &systemctl).is_err());
        assert_eq!(fs::read_to_string(&log)?, "show\n");

        fs::remove_file(&foreign)?;
        fs::write(&switch, "switch")?;
        fs::write(&log, "")?;
        assert!(systemd_action(&managed, true, &systemctl).is_err());
        assert_eq!(fs::read_to_string(&log)?, "show\ndaemon-reload\nshow\n");

        fs::remove_file(&foreign)?;
        fs::remove_file(&switch)?;
        fs::write(&log, "")?;
        systemd_action(&managed, true, &systemctl)?;
        assert_eq!(
            fs::read_to_string(&log)?,
            "show\ndaemon-reload\nshow\nenable\nrestart\n"
        );
        fs::write(&log, "")?;
        systemd_action(&managed, false, &systemctl)?;
        assert_eq!(
            fs::read_to_string(&log)?,
            "show\ndaemon-reload\nshow\ndisable\n"
        );
        Ok(())
    }

    #[test]
    fn installing_does_not_overwrite_edits_or_links() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config");
        replace(&path, "", "Host one")?;
        fs::write(&path, "Host two")?;
        assert!(replace(&path, "Host one", "Host three").is_err());
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&path, &alias)?;
        assert!(replace(&alias, "Host two", "Host three").is_err());
        assert_eq!(fs::read_to_string(&path)?, "Host two");
        Ok(())
    }
}
