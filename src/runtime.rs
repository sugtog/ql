//! OS の割り当てを尊重しつつ、小さな画面更新で全コアを起こさない。
use std::thread;

mod budget;
pub(crate) use budget::ReadBudget;

// 重い格子演算でもスレッドは既存のプール内に限る。空き具合は描画ごとに
// 初期化せず、連続する処理の間でも ReadBudget が定期的に測り直す。
static BULK: std::sync::LazyLock<std::sync::Mutex<ReadBudget>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(ReadBudget::new()));

pub(crate) fn bulk_threads() -> usize {
    let mut budget = BULK.lock().unwrap_or_else(|e| e.into_inner());
    budget
        .workers(1, 16 << 20)
        .min(rayon::current_num_threads())
}

#[cfg(target_os = "macos")]
fn performance_cores() -> Option<usize> {
    let mut n = 0u32;
    let mut size = size_of_val(&n);
    // SAFETY: hw.perflevel0.physicalcpu は 32 bit の個数。書き込み先の長さも渡す。
    let result = unsafe {
        libc::sysctlbyname(
            c"hw.perflevel0.physicalcpu".as_ptr(),
            (&mut n as *mut u32).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (result == 0 && n > 0).then_some(n as usize)
}

#[cfg(target_os = "linux")]
fn performance_cores() -> Option<usize> {
    // big.LITTLE では CPU ごとの相対容量を利用。affinity は固定しない。
    let caps: Vec<u32> = std::fs::read_dir("/sys/devices/system/cpu")
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            name.to_str()?.strip_prefix("cpu")?.parse::<u32>().ok()?;
            std::fs::read_to_string(entry.path().join("cpu_capacity"))
                .ok()?
                .trim()
                .parse()
                .ok()
        })
        .collect();
    let highest = *caps.iter().max()?;
    Some(
        caps.iter()
            .filter(|&&x| x >= highest.saturating_mul(9) / 10)
            .count(),
    )
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn performance_cores() -> Option<usize> {
    None
}

/// Apple Silicon では OS が優先度と負荷を見て P / E コアを割り当てる。
/// UI 更新とそれを待つ読み込みの優先度を分け、待機中のスピンを避ける。
pub(crate) fn interactive(_drawing: bool) {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn pthread_set_qos_class_self_np(class: u32, relative_priority: i32) -> i32;
        }
        const USER_INTERACTIVE: u32 = 0x21;
        const USER_INITIATED: u32 = 0x19;
        // SAFETY: 現在の Rust ワーカースレッドの QoS だけを変更する。
        unsafe {
            pthread_set_qos_class_self_np(
                if _drawing {
                    USER_INTERACTIVE
                } else {
                    USER_INITIATED
                },
                0,
            );
        }
    }
}

pub(crate) fn pool() {
    std::sync::LazyLock::force(&BULK);
    let available = thread::available_parallelism().map_or(1, usize::from);
    let mut pool = rayon::ThreadPoolBuilder::new()
        .thread_name(|i| format!("viloka-work-{i}"))
        .start_handler(|_| interactive(false));
    if std::env::var_os("RAYON_NUM_THREADS").is_none() {
        let count = performance_cores()
            .unwrap_or(available)
            .min(available)
            .clamp(1, 8);
        pool = pool.num_threads(count);
    }
    // 埋め込み時には呼び出し側が先に初期化したプールを利用する。
    let _ = pool.build_global();
}

// ARCO の時間フィルターを明示したときだけ。メモリを先に確保せず、
// 隣接時刻で使い続ける入力面の合計を、物理メモリの1/8かつ2 GiB以内にする。
pub(crate) fn time_cache_limit() -> usize {
    static LIMIT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        // SAFETY: 引数は sysconf の定義済み定数。負の戻り値は取得失敗。
        let (pages, size) = unsafe {
            (
                libc::sysconf(libc::_SC_PHYS_PAGES),
                libc::sysconf(libc::_SC_PAGESIZE),
            )
        };
        let bytes = if pages > 0 && size > 0 {
            (pages as usize).saturating_mul(size as usize)
        } else {
            8 * 640 * 1024 * 1024
        };
        #[cfg(target_os = "linux")]
        let bytes = [
            "/sys/fs/cgroup/memory.max",
            "/sys/fs/cgroup/memory/memory.limit_in_bytes",
        ]
        .iter()
        .filter_map(|path| {
            std::fs::read_to_string(path)
                .ok()?
                .trim()
                .parse::<usize>()
                .ok()
        })
        .fold(bytes, usize::min);
        (bytes / 8).min(2 * 1024 * 1024 * 1024)
    })
}
