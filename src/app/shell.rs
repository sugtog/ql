//! 明示的な ! 入力だけを別のプロセスグループで実行する。
use anyhow::{Result, bail, ensure};
use crossbeam_channel::{Receiver, Sender, bounded};
use regex::Regex;
use std::{
    io::{self, Read},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, Command, Stdio},
    sync::LazyLock,
    thread::{self, JoinHandle},
};

const LIMIT: usize = 64 * 1024;

pub(crate) struct Running {
    output: Receiver<Result<String>>,
    cancel: Sender<()>,
    worker: Option<JoinHandle<()>>,
}

impl Running {
    pub(crate) fn start(command: &str, window: bool) -> Result<Self> {
        ensure!(
            !command.trim().is_empty(),
            "! の後にコマンドを入力してください"
        );
        let command = command.to_owned();
        let (done, output) = bounded(1);
        let (cancel, stop) = bounded(1);
        let worker = thread::Builder::new()
            .name("viloka-shell".into())
            .spawn(move || {
                let _ = done.send(run(&command, window, stop));
                super::wake();
            })?;
        Ok(Self {
            output,
            cancel,
            worker: Some(worker),
        })
    }

    pub(crate) fn poll(&mut self) -> Option<Result<String>> {
        self.output.try_recv().ok()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.cancel.try_send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn run(command: &str, window: bool, stop: Receiver<()>) -> Result<String> {
    let shell = std::env::var_os("SHELL")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".into());
    let mut child = Command::new(shell)
        .arg("-c")
        .arg(command)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (status, [out, err]) = match capture(&mut child, stop) {
        Ok(result) => result,
        Err(error) => {
            // SAFETY: 未回収の子をリーダーとするグループだけを停止し、パイプの両端を閉じる。
            unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
            let _ = child.wait();
            return Err(error);
        }
    };
    if !status.success() {
        let text = display(if err.is_empty() { &out } else { &err });
        if window && !out.is_empty() && !err.is_empty() {
            bail!("{}\n{status}  {text}", display(&out));
        }
        bail!("{status}  {text}");
    }
    Ok(display(&out))
}

fn capture(
    child: &mut Child,
    stop: Receiver<()>,
) -> Result<(std::process::ExitStatus, [Vec<u8>; 2])> {
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut fds = [stdout.as_raw_fd(), stderr.as_raw_fd()].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    let streams: [&mut dyn Read; 2] = [&mut stdout, &mut stderr];
    let mut buffers = [Vec::new(), Vec::new()];
    let mut buf = [0; 16384];
    loop {
        ensure!(stop.try_recv().is_err(), "中止しました");
        if fds.iter().all(|fd| fd.fd < 0)
            && let Some(status) = child.try_wait()?
        {
            return Ok((status, buffers));
        }
        // SAFETY: 両パイプは poll 中も保持し、読了した fd は -1 にして無視する。
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, 20) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.into());
        }
        for (i, fd) in fds.iter_mut().enumerate() {
            if fd.revents != 0 {
                let n = streams[i].read(&mut buf)?;
                if n == 0 {
                    fd.fd = -1;
                }
                // 上限以降も読み捨て、片方の出力でパイプが詰まるのを防ぐ。
                let take = n.min(LIMIT + 1 - buffers[i].len());
                buffers[i].extend_from_slice(&buf[..take]);
            }
        }
    }
}

fn display(bytes: &[u8]) -> String {
    static ANSI: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-_])").unwrap()
    });
    let raw = String::from_utf8_lossy(bytes);
    let text = ANSI.replace_all(&raw, "");
    let mut text = text
        .trim_end()
        .replace(|c: char| c.is_control() && c != '\n', " ");
    if bytes.len() > LIMIT || text.len() > LIMIT {
        text.truncate(text.floor_char_boundary(LIMIT - '…'.len_utf8()));
        text.push('…');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_and_terminal_preserve_lines() -> Result<()> {
        let output = |command, window| {
            let running = Running::start(command, window)?;
            running
                .output
                .recv_timeout(std::time::Duration::from_secs(5))?
        };
        let cmd = r"printf '\033[31m日本\033[0m\n海面水温\n' | cat";
        assert_eq!(output(cmd, true)?, "日本\n海面水温");
        assert_eq!(output(cmd, false)?, "日本\n海面水温");
        let text = display("東".repeat(LIMIT).as_bytes());
        assert!(text.len() <= LIMIT && text.ends_with('…'));
        let err = output("printf problem >&2; exit 3", true).unwrap_err();
        assert!(err.to_string().contains("problem"));
        Ok(())
    }
}
