//! 同じキャッシュを使う Viloka の窓の間でも、公開ストアの利用枠を共有する。
//! ロックは取得終了・プロセス終了で OS が解放する。ファイルに残るのは時刻だけ。
use super::{IN_FLIGHT, PER_SECOND};
use std::{
    fs::{self, File, TryLockError},
    io,
    os::unix::fs::{FileExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

// 別プロセスでの時計の丸めと通信開始までの揺れに余裕を持たせる。
const WINDOW_MS: u64 = 1050;
const HISTORY: usize = PER_SECOND / IN_FLIGHT;
const _: () = assert!(PER_SECOND.is_multiple_of(IN_FLIGHT));

// 別スレッドが同時に子プロセスを起動すると、exec まで fd が複製される。
// 最後の fd が閉じるのを待たず、要求の終了時点でロックを解放する。
struct Held(File);

impl Held {
    fn try_lock(file: File) -> io::Result<Option<Self>> {
        match file.try_lock() {
            Ok(()) => Ok(Some(Self(file))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub(super) struct Slot {
    _file: Held,
    dir: PathBuf,
}

enum State {
    Ready(Held),
    Busy(u64),
    Blocked(u64),
}

fn clock_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn open(path: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    Ok(file)
}

fn deadline(file: &File) -> io::Result<u64> {
    if file.metadata()?.len() == 0 {
        return Ok(0);
    }
    let mut bytes = [0; 8];
    file.read_exact_at(&mut bytes, 0)?;
    Ok(u64::from_le_bytes(bytes))
}

fn pause(dir: &Path, until: u64) -> io::Result<()> {
    let f = open(&dir.join("until"))?;
    f.lock()?;
    let lock = Held(f);
    if deadline(&lock.0)? < until {
        lock.0.write_all_at(&until.to_le_bytes(), 0)?;
    }
    Ok(())
}

// 枠ごとに直近4回の開始時刻を記録する。9枠を合わせ、任意の1秒間で最大36回。
fn reserve(dir: &Path, now: u64) -> io::Result<State> {
    let Some(gate) = Held::try_lock(open(&dir.join("until"))?)? else {
        return Ok(State::Busy(1));
    };
    let until = deadline(&gate.0)?;
    if until > now {
        return Ok(State::Blocked((until - now).div_ceil(1000)));
    }
    let mut wait = WINDOW_MS;
    for i in 0..IN_FLIGHT {
        let Some(slot) = Held::try_lock(open(&dir.join(i.to_string()))?)? else {
            wait = wait.min(12);
            continue;
        };
        let mut starts = [0; HISTORY * 8];
        if slot.0.metadata()?.len() > 0 {
            slot.0.read_exact_at(&mut starts, 0)?;
        }
        let oldest = u64::from_le_bytes(starts[..8].try_into().unwrap());
        if oldest <= now && now - oldest < WINDOW_MS {
            wait = wait.min(WINDOW_MS - (now - oldest));
            continue;
        }
        starts.copy_within(8.., 0);
        starts[(HISTORY - 1) * 8..].copy_from_slice(&now.to_le_bytes());
        slot.0.write_all_at(&starts, 0)?;
        return Ok(State::Ready(slot));
    }
    Ok(State::Busy(wait))
}

impl Slot {
    pub(super) fn acquire(
        root: &Path,
        check: &impl Fn() -> anyhow::Result<()>,
    ) -> anyhow::Result<Option<Self>> {
        let dir = root.join("arco-http-v1");
        use std::os::unix::fs::DirBuilderExt;
        if fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&dir)
            .is_err()
            || !dir.symlink_metadata().is_ok_and(|m| m.is_dir())
        {
            return Ok(None);
        }
        loop {
            check()?;
            match reserve(&dir, clock_ms()) {
                Ok(State::Ready(file)) => return Ok(Some(Self { _file: file, dir })),
                Ok(State::Blocked(s)) => {
                    anyhow::bail!("ERA5 の通信を一時停止しています。{s} 秒後に再度お試しください")
                }
                Ok(State::Busy(ms)) => std::thread::sleep(Duration::from_millis(ms.min(40))),
                // 読み取り専用環境や非対応のファイルシステムでもプロセス内の制限は維持する。
                Err(_) => return Ok(None),
            }
        }
    }
    pub(super) fn block(&self, duration: Duration) {
        let _ = pause(
            &self.dir,
            clock_ms().saturating_add(duration.as_millis() as u64),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_readers_share_open_connections_and_the_rolling_window() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let now = 48_000;
        for _ in 0..PER_SECOND / IN_FLIGHT {
            let mut held = vec![];
            for _ in 0..IN_FLIGHT {
                let State::Ready(file) = reserve(dir.path(), now)? else {
                    panic!("正常なリクエストが拒否されました")
                };
                held.push(file);
            }
            assert!(matches!(reserve(dir.path(), now)?, State::Busy(_)));
        }
        assert!(matches!(
            reserve(dir.path(), now + WINDOW_MS - 1)?,
            State::Busy(_)
        ));
        assert!(matches!(
            reserve(dir.path(), now + WINDOW_MS)?,
            State::Ready(_)
        ));
        Ok(())
    }

    #[test]
    fn duplicated_descriptor_does_not_extend_the_request() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let State::Ready(file) = reserve(dir.path(), 48_000)? else {
            unreachable!()
        };
        let _child = file.0.try_clone()?;
        drop(file);
        let mut live = Vec::new();
        for _ in 0..IN_FLIGHT {
            let State::Ready(file) = reserve(dir.path(), 48_000)? else {
                panic!("転送終了後も子プロセスが取得枠を占有しています")
            };
            live.push(file);
        }
        assert!(matches!(reserve(dir.path(), 48_000)?, State::Busy(_)));
        Ok(())
    }

    #[test]
    fn later_sessions_observe_the_longest_pause_even_after_exit() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        pause(dir.path(), 50_000)?;
        pause(dir.path(), 41_000)?;
        assert!(matches!(reserve(dir.path(), 42_000)?, State::Blocked(8)));
        assert!(matches!(reserve(dir.path(), 50_000)?, State::Ready(_)));
        Ok(())
    }
}
