//! ログイン先の計算と接続元の図を、同じユーザーの SSH 経路でつなぐ。
//! データのファイル名や対話入力をシェルの引数に展開しない。
use anyhow::{Context, Result, bail, ensure};
use std::env;
use std::fs::{self, DirBuilder};
use std::io::{self, IsTerminal, Read, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

mod messages;
mod setup;
pub(crate) use messages::MESSAGES;
use messages::localized;

pub struct Link {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
}

impl Link {
    fn from_socket(socket: UnixStream) -> Result<Self> {
        Ok(Self {
            reader: Box::new(socket.try_clone()?),
            writer: Box::new(socket),
        })
    }
}

pub fn stdio() -> Link {
    Link {
        reader: Box::new(io::stdin()),
        writer: Box::new(io::stdout()),
    }
}

pub fn is_remote() -> bool {
    ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
        .iter()
        .any(|key| env::var_os(key).is_some_and(|v| !v.is_empty()))
}

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.len() < 254
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

fn check_host(host: &str) -> Result<()> {
    let (user, host) = host
        .split_once('@')
        .map_or((None, host), |(u, h)| (Some(u), h));
    ensure!(
        user.is_none_or(valid_name)
            && (valid_name(host) || host.parse::<std::net::Ipv6Addr>().is_ok()),
        "SSH の接続先はホスト名、別名または user@host で指定してください"
    );
    Ok(())
}

fn valid_id(s: &str) -> bool {
    s.len() == 12 && s.bytes().all(|c| c.is_ascii_alphanumeric())
}

fn new_id() -> Result<String> {
    let f = tempfile::Builder::new()
        .prefix("")
        .rand_bytes(12)
        .tempfile()?;
    let id = f.path().file_name().unwrap().to_string_lossy().into_owned();
    ensure!(valid_id(&id), "転送名を作成できません");
    Ok(id)
}

fn home() -> Result<PathBuf> {
    let home = PathBuf::from(env::var_os("HOME").context("HOME が未設定です")?);
    ensure!(home.is_absolute(), "HOME には絶対パスを指定してください");
    Ok(home)
}

fn socket_dir() -> Result<PathBuf> {
    Ok(home()?.join(".cache/ql/ssh"))
}

fn private_dir(dir: &Path) -> Result<()> {
    DirBuilder::new().mode(0o700).recursive(true).create(dir)?;
    let m = fs::symlink_metadata(dir)?;
    // SAFETY: geteuid は引数やメモリへのアクセスを必要としない。
    ensure!(
        m.is_dir() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0,
        "{} は本人専用のディレクトリにしてください（権限 700）",
        dir.display()
    );
    Ok(())
}

fn ssh(host: &str) -> Result<Command> {
    check_host(host)?;
    let mut cmd = Command::new("ssh");
    cmd.args([
        "-T",
        "-o",
        "RemoteCommand=none",
        "-o",
        "ClearAllForwardings=yes",
        "--",
        host,
    ]);
    Ok(cmd)
}

// SSH 先の非対話シェルでは ~/.local/bin が PATH にない場合がある。
// 引数は固定コマンド名と上で検査した英数字の識別子に限定する。
fn remote(command: &str) -> String {
    // SSH の認証中はパスワード入力などを OpenSSH に任せ、端末の raw モードを開始しない。
    let ready = if command == "__worker" {
        "printf ql1W; "
    } else {
        ""
    };
    format!(
        r#"exec /bin/sh -c '{ready}if command -v ql >/dev/null 2>&1; then exec ql {command}; else exec "$HOME/.local/bin/ql" {command}; fi'"#
    )
}

fn pipe(host: &str, command: &str, expected: &[u8; 4]) -> Result<Link> {
    let mut child = ssh(host)?
        .arg(remote(command))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .with_context(|| format!("ssh {host} を起動できません"))?;
    let mut reader = child.stdout.take().context("SSH の標準出力を開けません")?;
    let writer = child.stdin.take().context("SSH の標準入力を開けません")?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    let mut ready = [0; 4];
    reader
        .read_exact(&mut ready)
        .with_context(|| format!("ssh {host} で ql に接続できません"))?;
    ensure!(
        &ready == expected,
        "SSH の応答が正しくありません。両側の ql の版とログイン時の標準出力を確認してください"
    );
    Ok(Link {
        reader: Box::new(reader),
        writer: Box::new(writer),
    })
}

pub fn worker(host: &str) -> Result<Link> {
    pipe(host, "__worker", b"ql1W")
}

pub fn attach(host: &str, id: Option<&str>) -> Result<Link> {
    let mut cmd = "__attach".to_string();
    if let Some(id) = id {
        ensure!(valid_id(id), "指定された待機番号を確認してください");
        cmd.push(' ');
        cmd.push_str(id);
    }
    pipe(host, &cmd, b"ql1A")
}

const PING: u8 = b'?';
const DISPLAY: u8 = b'D';
const ATTACH: u8 = b'A';

fn timeout(s: &UnixStream, value: Option<Duration>) -> Result<()> {
    s.set_read_timeout(value)?;
    s.set_write_timeout(value)?;
    Ok(())
}

// サービスが受け付けたときだけ GUI プロセスを生成する。疎通検査は図を開かない。
fn request(path: &Path, kind: u8) -> Result<UnixStream> {
    let s = UnixStream::connect(path)
        .with_context(|| format!("転送口 {} に接続できません", path.display()))?;
    begin(s, kind)
}

fn begin(mut s: UnixStream, kind: u8) -> Result<UnixStream> {
    timeout(&s, Some(Duration::from_secs(8)))?;
    let tag = [b'q', b'l', b'1', kind];
    s.write_all(&tag)?;
    let mut ack = [0; 4];
    s.read_exact(&mut ack)
        .context("手元の ql が転送に応答しません")?;
    ensure!(
        tag == ack,
        "ql の転送方式が異なります。両側の ql を更新してください"
    );
    // 疎通確認では相手が応答後すぐに閉じるため、ソケットを再設定しない。
    if kind != PING {
        timeout(&s, None)?;
    }
    Ok(s)
}

fn accept(s: &mut UnixStream, kind: u8) -> Result<bool> {
    timeout(s, Some(Duration::from_secs(4)))?;
    let mut tag = [0; 4];
    s.read_exact(&mut tag)?;
    ensure!(
        &tag[..3] == b"ql1" && (tag[3] == kind || tag[3] == PING),
        "ql の転送要求が正しくありません"
    );
    s.write_all(&tag)?;
    if tag[3] == kind {
        timeout(s, None)?;
    }
    Ok(tag[3] == kind)
}

fn spawn_display(mut socket: UnixStream, executable: &Path) -> Result<()> {
    if accept(&mut socket, DISPLAY)? {
        let input = OwnedFd::from(socket.try_clone()?);
        let output = OwnedFd::from(socket);
        let status = Command::new(executable)
            .arg("__display")
            // launchd の作業場所は / になり得る。手元を保存先に選んだときはホームから始める。
            .current_dir(home()?)
            .stdin(input)
            .stdout(output)
            .status()?;
        ensure!(status.success(), "図の表示を終了しました（{status}）");
    }
    Ok(())
}

// 読み替えた名前でソケットに接続できるのは、同じユーザーの中だけ。
// 一つのログインから複数の図を開いても、それぞれ別のプロセスが受け持つ。
fn listen() -> Result<()> {
    // インストール先の実行ファイルを更新しても、新しい図には更新後の ql を使う。
    let executable = env::current_exe()?;
    let dir = socket_dir()?;
    private_dir(&dir)?;
    let path = dir.join("display");
    remove_stale(&path)?;
    let listener = UnixListener::bind(&path)?;
    for socket in listener.incoming() {
        let socket = socket?;
        let executable = executable.clone();
        thread::spawn(move || {
            if let Err(e) = spawn_display(socket, &executable) {
                eprintln!("ql: {}", localized(&format!("{e:#}")));
            }
        });
    }
    Ok(())
}

fn remove_stale(path: &Path) -> Result<()> {
    if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket())
        && request(path, PING).is_err_and(|e| {
            e.downcast_ref::<io::Error>()
                .is_some_and(|io| io.kind() == io::ErrorKind::ConnectionRefused)
        })
    {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn current_route(dir: &Path, token: &str, connection: &str) -> Result<PathBuf> {
    let Some((client, id)) = token
        .split_once('-')
        .filter(|(c, i)| valid_id(c) && valid_id(i))
    else {
        bail!("この SSH 接続には ql の表示経路がありません");
    };
    let recorded = fs::read_to_string(dir.join(format!("s-{client}-{id}")))
        .context("この SSH 接続の転送情報を確認できません")?;
    ensure!(
        !connection.is_empty() && recorded == connection,
        "このログインとは異なる SSH 経路です"
    );
    Ok(dir.join(format!("r-{id}")))
}

fn from_current_login() -> Result<Link> {
    let dir = socket_dir()?;
    private_dir(&dir)?;
    let socket = current_route(
        &dir,
        &env::var("QL_SSH_ROUTE").unwrap_or_default(),
        &env::var("SSH_CONNECTION").unwrap_or_default(),
    )?;
    Link::from_socket(request(&socket, DISPLAY)?)
}

pub fn connect_display() -> Result<Link> {
    let reason = match from_current_login() {
        Ok(link) => return Ok(link),
        Err(e) => e,
    };
    let host = env::var("QL_SSH_HOST")
        .ok()
        .filter(|s| valid_name(s))
        .unwrap_or_else(|| "HOST".into());
    let note = if host == "HOST" {
        "\nHOST は SSH の接続先の別名です。"
    } else {
        ""
    };
    if !io::stdin().is_terminal() {
        bail!(
            "{reason:#}\n手元で ql setup {host} を実行して再ログインするか、ql {host}:/path/to/data.nc を使ってください。{note}"
        );
    }
    let dir = socket_dir()?;
    private_dir(&dir)?;
    let pending = tempfile::Builder::new()
        .prefix("a-")
        .rand_bytes(12)
        .tempdir_in(&dir)?;
    let id = pending.path().file_name().unwrap().to_string_lossy();
    let listener = UnixListener::bind(pending.path().join("link"))?;
    let message = format!(
        "{reason:#}\n手元の別端末で ql attach {host} {} を実行してください。Ctrl+C で中止できます。{note}",
        &id[2..]
    );
    eprintln!("ql: {}", localized(&message));
    for s in listener.incoming() {
        let mut s = s?;
        if accept(&mut s, ATTACH).unwrap_or(false) {
            return Link::from_socket(s);
        }
    }
    bail!("待機中の図に接続できません")
}

fn waiting(dir: &Path) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for entry in fs::read_dir(dir)? {
        let e = entry?;
        let name = e.file_name();
        let Some(id) = name.to_str().and_then(|name| name.strip_prefix("a-")) else {
            continue;
        };
        if valid_id(id) && e.file_type()?.is_dir() && request(&e.path().join("link"), PING).is_ok()
        {
            ids.push(id.to_string());
        }
    }
    ids.sort();
    Ok(ids)
}

fn relay(id: Option<&str>) -> Result<()> {
    let dir = socket_dir()?;
    private_dir(&dir)?;
    let id = match id {
        Some(id) if valid_id(id) => id.to_string(),
        Some(_) => bail!("待機番号が正しくありません"),
        None => match waiting(&dir)?.as_slice() {
            [] => bail!("このユーザーが接続待ちにしている図はありません"),
            [id] => id.clone(),
            ids => bail!(
                "待機中の図が複数あります。ql attach HOST 番号 で選択してください。\n{}",
                ids.join("\n")
            ),
        },
    };
    let mut reader = request(&dir.join(format!("a-{id}/link")), ATTACH)?;
    let mut writer = reader.try_clone()?;
    io::stdout().write_all(b"ql1A")?;
    io::stdout().flush()?;
    thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut writer);
        let _ = writer.shutdown(Shutdown::Write);
    });
    let mut output = io::stdout().lock();
    let mut buf = [0; 65536];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        output.write_all(&buf[..n])?;
        output.flush()?;
    }
    Ok(())
}

pub fn dispatch(args: &[String]) -> Result<bool> {
    let Some(name) = args.first() else {
        return Ok(false);
    };
    let rest = &args[1..];
    match name.as_str() {
        "setup" => setup::run(rest)?,
        "__listen" if rest.is_empty() => listen()?,
        "__attach" if rest.len() <= 1 => relay(rest.first().map(String::as_str))?,
        "__info" | "__prepare" | "__probe" | "__route" => setup::helper(name, rest)?,
        _ => return Ok(false),
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_and_session_arguments_are_data() {
        for host in ["wind-01", "user@compute.example.org", "192.0.2.1", "::1"] {
            assert!(check_host(host).is_ok());
        }
        for host in [
            "-v",
            "name x",
            "user@-bad",
            "one@two@three",
            "host;echo",
            "*",
            "x\nHost *",
        ] {
            assert!(check_host(host).is_err());
        }
        assert!(attach("target", Some("../bad-name!")).is_err());
    }

    #[test]
    fn ping_does_not_open_a_plot_or_consume_application_bytes() -> Result<()> {
        for kind in [PING, DISPLAY, ATTACH] {
            let (a, mut b) = UnixStream::pair()?;
            let rx = thread::spawn(move || -> Result<bool> {
                let opened = accept(&mut b, if kind == ATTACH { ATTACH } else { DISPLAY })?;
                if opened {
                    let mut buf = [0; 3];
                    b.read_exact(&mut buf)?;
                    assert_eq!(buf, [0, 0xff, 10]);
                }
                Ok(opened)
            });
            let mut link = begin(a, kind)?;
            if kind != PING {
                link.write_all(&[0, 0xff, 10])?;
            }
            assert_eq!(rx.join().unwrap()?, kind != PING);
        }
        Ok(())
    }

    #[test]
    fn another_login_cannot_reuse_an_inherited_route() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let token = "abcdefgh1234-1234abcdefgh";
        let login = "192.0.2.9 12345 192.0.2.30 22";
        fs::write(dir.path().join(format!("s-{token}")), login)?;
        assert_eq!(
            current_route(dir.path(), token, login)?,
            dir.path().join("r-1234abcdefgh")
        );
        assert!(current_route(dir.path(), token, "192.0.2.9 12346 192.0.2.30 22").is_err());
        assert!(current_route(dir.path(), "abcdefgh1255-1234abcdefgh", login).is_err());
        assert!(current_route(dir.path(), "../invalid", login).is_err());
        Ok(())
    }
}
