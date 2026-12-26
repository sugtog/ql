//! 別の Viloka との交互書き込み時だけ、直近の追加・削除名を共有する。
//! 容量・利用時刻は実ファイルから得る。履歴がつながらなければ全件を調べ直す。
use super::*;

const HISTORY: usize = 24;
const MAX_NAMES: usize = 8;

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Changes(Vec<(SystemTime, SystemTime, Vec<String>)>);

impl CacheState {
    pub(super) fn prepare_changes(
        &mut self,
        dir: &Path,
        stamp: Option<SystemTime>,
    ) -> Option<Changes> {
        let external = self.modified.is_some() && self.modified != stamp;
        // 単独利用に戻ったら、他の Viloka が参照できる履歴の長さで共有を終える。
        if external {
            self.share_left = HISTORY;
        }
        self.mutations.clear();
        if self.share_left == 0 {
            return None;
        }
        self.share_left -= 1;
        let changes = Changes::load(dir).unwrap_or_default();
        if external && !changes.apply(dir, self, stamp) {
            self.modified = None;
        }
        Some(changes)
    }

    pub(super) fn mark_changed(&mut self, path: &Path) {
        // 大量整理の際に全件分のファイル名を記録しない。
        if self.mutations.len() <= MAX_NAMES
            && let Some(name) = path.file_name().and_then(OsStr::to_str)
        {
            self.mutations.push(name.to_owned());
        }
    }
}

impl Changes {
    fn load(dir: &Path) -> Option<Self> {
        let f = fs::File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.with_extension("changes"))
            .ok()?;
        let info = f.metadata().ok()?;
        if !info.is_file() || info.len() > 128 * 1024 {
            return None;
        }
        let log: Self =
            serde_json::from_reader(std::io::BufReader::new(f.take(128 * 1024))).ok()?;
        (log.0.len() <= HISTORY
            && log
                .0
                .iter()
                .all(|(_, _, names)| (1..=MAX_NAMES).contains(&names.len())))
        .then_some(log)
    }

    fn apply(&self, dir: &Path, state: &mut CacheState, mut stamp: Option<SystemTime>) -> bool {
        for (before, after, names) in self.0.iter().rev() {
            if Some(*after) != stamp || before >= after {
                return false;
            }
            for name in names {
                if name.contains('/') || !name.starts_with("arco-") || !name.ends_with(".vlc") {
                    return false;
                }
                let path = dir.join(name);
                if let Some(info) = file_info(&path) {
                    state.record_info(path, info);
                } else if let Some(prev) = state.files.remove(&path) {
                    state.bytes -= prev.bytes;
                    state.lru.remove(&(prev.accessed, path));
                }
            }
            stamp = Some(*before);
            if stamp == state.modified {
                return true;
            }
        }
        false
    }

    pub(super) fn save(
        mut self,
        dir: &Path,
        from: Option<SystemTime>,
        to: Option<SystemTime>,
        names: Vec<String>,
    ) -> Option<()> {
        let path = dir.with_extension("changes");
        let (from, to) = (from?, to?);
        if names.is_empty()
            || names.len() > MAX_NAMES
            || to <= from
            || path.symlink_metadata().is_ok_and(|info| !info.is_file())
        {
            return None;
        }
        if self.0.len() >= HISTORY {
            self.0.remove(0);
        }
        self.0.push((from, to, names));
        let mut file = tempfile::NamedTempFile::new_in(dir.parent()?).ok()?;
        file.write_all(&serde_json::to_vec(&self).ok()?).ok()?;
        file.persist(path).ok()?;
        Some(())
    }
}
