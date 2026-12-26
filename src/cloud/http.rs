//! HTTP Range を要求ごとに中断可能にする。別の表示への移動や終了時には、
//! 古い通信のタイムアウトを待たず、起動した curl を回収する。
mod curl;
mod pacing;

use crate::engine::ReadOptions;
use anyhow::{Context, Result, bail, ensure};
use std::{
    io::{self, Read},
    os::fd::AsRawFd,
    process::{Command, Stdio},
    sync::atomic::Ordering,
};

pub(super) fn offline() -> bool {
    std::env::var_os("VILOKA_ERA5_CACHE").as_deref() == Some(std::ffi::OsStr::new("only"))
}

const MAX_METADATA: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) struct Transfer<'a> {
    input: &'a ReadOptions,
    id: u64,
    local_only: bool,
}

impl<'a> Transfer<'a> {
    pub(super) fn at(input: &'a ReadOptions, id: u64) -> Self {
        Self {
            input,
            id,
            local_only: false,
        }
    }

    pub(super) fn local(mut self) -> Self {
        self.local_only = true;
        self
    }

    pub(super) fn new(input: &'a ReadOptions) -> Self {
        Self {
            input,
            local_only: false,
            id: input
                .generation
                .as_ref()
                .map_or(0, |n| n.load(Ordering::Acquire)),
        }
    }

    fn check(&self) -> Result<()> {
        ensure!(
            self.id != u64::MAX
                && self
                    .input
                    .generation
                    .as_ref()
                    .is_none_or(|n| n.load(Ordering::Acquire) == self.id),
            "中止しました"
        );
        Ok(())
    }

    pub(super) fn get(&self, url: &str, max: usize) -> Result<Vec<u8>> {
        self.run(url, None, max)
    }

    pub(super) fn get_metadata(&self, base: &str) -> Result<Vec<u8>> {
        self.get(&format!("{base}/.zmetadata"), MAX_METADATA)
            .context("ARCO-ERA5 の Zarr metadata")
    }

    pub(super) fn get_range(&self, url: &str, start: u64, end: u64, max: usize) -> Result<Vec<u8>> {
        let len = end
            .checked_sub(start)
            .and_then(|n| n.checked_add(1))
            .context("HTTP Range が不正です")?;
        ensure!(len <= max as u64, "ERA5 の圧縮ブロックが上限を超えました");
        self.run(url, Some((start, end)), len as usize)
    }

    fn entry(&self, url: &str, range: Option<(u64, u64)>) -> Option<super::cache::Entry> {
        super::cache::Entry::new(self.input.cache.as_deref(), url, range)
            .map(|c| c.epoch(self.input.cache_epoch))
    }

    pub(super) fn on_disk(&self, url: &str, start: usize, end: usize) -> Option<Vec<u8>> {
        let len = end - start;
        self.entry(url, Some((start as u64, end as u64 - 1)))?
            .read(len, offline())
            .filter(|bytes| bytes.len() == len)
    }

    pub(super) fn has_range(&self, url: &str, (start, end): (usize, usize)) -> bool {
        self.entry(url, Some((start as u64, end as u64 - 1)))
            .and_then(|c| c.payload_len(end - start, offline()))
            == Some(end - start)
    }

    pub(super) fn tail_enabled(&self) -> bool {
        !offline() && std::env::var_os("VILOKA_CURL").is_none()
    }

    pub(super) fn suffix(&self, url: &str, count: usize) -> Result<Option<(u64, Vec<u8>)>> {
        self.network(url, || {
            curl::suffix(url, count, self.input.generation.clone(), self.id).transpose()
        })
    }

    /// 先頭表で照合できた区間だけを通常の Range と同じキーで記録する。
    pub(super) fn save_range(&self, url: &str, start: usize, bytes: &[u8]) -> Result<()> {
        self.check()?;
        if let Some(cache) = self.entry(url, Some((start as u64, (start + bytes.len() - 1) as u64)))
        {
            cache.save(bytes);
        }
        Ok(())
    }

    fn run(&self, url: &str, range: Option<(u64, u64)>, max: usize) -> Result<Vec<u8>> {
        self.check()?;
        let offline = offline();
        let cache = self.entry(url, range);
        if let Some(data) = cache.as_ref().and_then(|c| c.read(max, offline))
            && (range.is_none() || data.len() == max)
        {
            return Ok(data);
        }
        ensure!(
            !offline,
            "VILOKA_ERA5_CACHE=only: キャッシュに必要な範囲がありません ({url})"
        );
        let data = self.network(url, || {
            if let Some(executable) = std::env::var_os("VILOKA_CURL") {
                self.read(&mut curl_command(executable, url, range, max), max, range)
            } else if let Some(result) =
                curl::get(url, range, max, self.input.generation.clone(), self.id)
            {
                result
            } else {
                self.read(&mut curl_command("curl", url, range, max), max, range)
            }
        })?;
        self.check()?;
        ensure!(!data.is_empty(), "ERA5 の取得データが空です");
        ensure!(
            range.is_none() || data.len() == max,
            "ERA5 の Range GET が不完全です。{} != {max}",
            data.len()
        );
        if let Some(cache) = cache {
            cache.save(&data);
        }
        Ok(data)
    }

    fn network<T>(&self, url: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
        ensure!(!self.local_only, "キャッシュ外の時刻です");
        let root = self
            .input
            .cache
            .as_deref()
            .filter(|_| url.starts_with(super::BASE_URL));
        let permit = pacing::Permit::acquire(root, || self.check())?;
        let result = f();
        match &result {
            Ok(_) => permit.succeeded(),
            Err(e) => {
                if let Some(rejection) = e.downcast_ref::<curl::Rejected>()
                    && matches!(rejection.status, 408 | 429 | 500..=599)
                {
                    permit.rejected(rejection.retry_seconds);
                }
            }
        }
        result
    }

    fn read(
        &self,
        command: &mut Command,
        limit: usize,
        range: Option<(u64, u64)>,
    ) -> Result<Vec<u8>> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("curl を起動できません。curl を PATH に追加してください")?;
        let mut stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let mut fds = [stdout.as_raw_fd(), stderr.as_raw_fd()].map(|fd| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
        let mut streams: [&mut dyn Read; 2] = [&mut stdout, &mut stderr];
        let mut buffers = [Vec::new(), Vec::new()];
        let result = (|| -> Result<()> {
            let mut buf = [0; 32768];
            while fds.iter().any(|f| f.fd >= 0) {
                self.check()?;
                // SAFETY: 2つの pipe と pollfd 配列は呼び出しの間、有効なまま。
                let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, 40) };
                if ready < 0 {
                    let error = io::Error::last_os_error();
                    if error.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(error.into());
                }
                for (i, fd) in fds.iter_mut().enumerate() {
                    if fd.revents == 0 {
                        continue;
                    }
                    let n = streams[i].read(&mut buf)?;
                    if n == 0 {
                        fd.fd = -1;
                        continue;
                    }
                    ensure!(
                        buffers[i].len() + n <= [limit, 65536][i],
                        "ERA5 の取得データが上限を超えました"
                    );
                    buffers[i].extend_from_slice(&buf[..n]);
                }
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = child.kill();
        }
        let status = child.wait()?;
        self.check()?;
        let [data, err] = buffers;
        let response = match curl::validate_external_response(&err, range, limit, &data) {
            Err(error) if error.downcast_ref::<curl::Rejected>().is_some() => return Err(error),
            response => response,
        };
        result?;
        if status.success() {
            response?;
            return Ok(data);
        }
        bail!(
            "ERA5 の公開データを取得できません。{}",
            String::from_utf8_lossy(&err).trim()
        )
    }
}

fn curl_command(
    executable: impl AsRef<std::ffi::OsStr>,
    url: &str,
    range: Option<(u64, u64)>,
    max: usize,
) -> Command {
    let mut command = Command::new(executable);
    command.args([
        "-q",
        "--fail",
        "--silent",
        "--show-error",
        "--dump-header",
        "/dev/stderr",
        "--location",
        "--connect-timeout",
        "10",
        "--max-time",
        "30",
    ]);
    if let Some((start, end)) = range {
        command.arg("--range").arg(format!("{start}-{end}"));
    }
    command.args(["--max-filesize", &max.to_string(), "--url", url]);
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, atomic::AtomicU64};
    #[test]
    fn cached_frames_cannot_use_the_network() {
        let options = ReadOptions::default();
        let result = Transfer::new(&options)
            .local()
            .network::<()>(super::super::BASE_URL, || {
                panic!("キャッシュ探索で HTTP を開始しました")
            });
        assert!(result.is_err());
    }

    #[test]
    fn stopped_request_reaps_its_own_process() -> Result<()> {
        let id = Arc::new(AtomicU64::new(1));
        let input = ReadOptions {
            generation: Some(id.clone()),
            cache: None,
            ..Default::default()
        };
        let transfer = Transfer::new(&input);
        let switch = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(25));
            id.store(2, Ordering::Release);
        });
        let now = std::time::Instant::now();
        let error = transfer
            .read(Command::new("/bin/sleep").arg("4"), 10, None)
            .unwrap_err();
        switch.join().unwrap();
        assert_eq!(error.to_string(), "中止しました");
        assert!(now.elapsed().as_secs() < 2);
        Ok(())
    }
}
