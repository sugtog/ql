//! 長い読み出しの間だけ、他の処理に余力があれば同時に読む数を増やす。
use std::time::{Duration, Instant};

struct Sample {
    idle: u64,
    total: u64,
    available: usize,
}

pub(crate) struct ReadBudget {
    cpus: usize,
    limit: usize,
    target: usize,
    last: Instant,
    previous: Option<Sample>,
}

impl ReadBudget {
    pub(crate) fn new() -> Self {
        let cpus = std::thread::available_parallelism().map_or(1, usize::from);
        let limit = std::env::var("RAYON_NUM_THREADS")
            .ok()
            .and_then(|n| n.parse().ok())
            .filter(|&n| n > 0)
            .unwrap_or(cpus)
            .min((cpus - 1).max(1));
        Self {
            cpus,
            limit,
            target: 1,
            last: Instant::now(),
            previous: sample(),
        }
    }

    pub(crate) fn workers(&mut self, active: usize, worker_bytes: usize) -> usize {
        if self.limit > 1 && self.last.elapsed() >= Duration::from_millis(200) {
            self.last = Instant::now();
            let current = sample();
            self.target = match (&self.previous, &current) {
                (Some(a), Some(b)) => self.capacity(a, b, active, worker_bytes),
                _ => 1,
            };
            self.previous = current;
        }
        self.target
    }

    fn capacity(&self, a: &Sample, b: &Sample, active: usize, bytes: usize) -> usize {
        let elapsed = b.total.saturating_sub(a.total);
        // OS が同じ統計を返した間も、メモリの空きは別に確認する。
        let cpu = if elapsed < self.cpus as u64 {
            self.target
        } else {
            // 読み出し中の CPU は使用分に含まれる。描画・操作に1コア分を残す。
            let idle = b.idle.saturating_sub(a.idle) as f64 / elapsed as f64;
            (active + (idle * self.cpus as f64).round() as usize).saturating_sub(1)
        };
        // 読み出しで使っている分と空きの合計の半分まで。増やすときは段階的に。
        let memory = (active + b.available / bytes.max(1)) / 2;
        cpu.min(memory).min(self.target * 2).clamp(1, self.limit)
    }
}

#[cfg(target_os = "macos")]
fn sample() -> Option<Sample> {
    use libc::*;
    unsafe extern "C" {
        fn mach_host_self() -> mach_port_t;
        static mach_task_self_: mach_port_t;
        fn mach_port_deallocate(task: mach_port_t, name: mach_port_t) -> kern_return_t;
    }
    // SAFETY: Mach の指定に合わせて各構造体の長さを integer_t 単位で渡す。
    // 取得したホストの送信権は、呼び出しが失敗した場合もここで返す。
    unsafe {
        let host = mach_host_self();
        let mut cpu: host_cpu_load_info = std::mem::zeroed();
        let mut vm: vm_statistics64 = std::mem::zeroed();
        let mut n = HOST_CPU_LOAD_INFO_COUNT;
        let mut m = HOST_VM_INFO64_COUNT;
        let ok = host_statistics(host, HOST_CPU_LOAD_INFO, (&raw mut cpu).cast(), &mut n)
            == KERN_SUCCESS
            && host_statistics64(host, HOST_VM_INFO64, (&raw mut vm).cast(), &mut m)
                == KERN_SUCCESS;
        mach_port_deallocate(mach_task_self_, host);
        let page = sysconf(_SC_PAGESIZE);
        if !ok || page <= 0 {
            return None;
        }
        // 空きとファイルキャッシュのうち再利用が見込める分を数える。
        let pages = vm.free_count + vm.inactive_count.min(vm.external_page_count);
        Some(Sample {
            idle: u64::from(cpu.cpu_ticks[CPU_STATE_IDLE as usize]),
            total: cpu.cpu_ticks.into_iter().map(u64::from).sum(),
            available: pages as usize * page as usize,
        })
    }
}

#[cfg(target_os = "linux")]
fn sample() -> Option<Sample> {
    use std::fs::read_to_string;
    let stat = read_to_string("/proc/stat").ok()?;
    // guest は user 等にも含まれるため、steal までの8列だけを足す。
    let cpu: Vec<u64> = stat
        .lines()
        .next()?
        .split_whitespace()
        .skip(1)
        .take(8)
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let kib: usize = read_to_string("/proc/meminfo")
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let mut available = kib.saturating_mul(1024);
    let read = |name| read_to_string(name).ok()?.trim().parse::<usize>().ok();
    for (limit, used) in [
        ("/sys/fs/cgroup/memory.max", "/sys/fs/cgroup/memory.current"),
        (
            "/sys/fs/cgroup/memory/memory.limit_in_bytes",
            "/sys/fs/cgroup/memory/memory.usage_in_bytes",
        ),
    ] {
        if let (Some(max), Some(now)) = (read(limit), read(used)) {
            available = available.min(max.saturating_sub(now));
        }
    }
    Some(Sample {
        idle: *cpu.get(3)?,
        total: cpu.iter().sum(),
        available,
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn sample() -> Option<Sample> {
    None
}

#[test]
fn read_budget_respects_idle_cpu_memory_and_limit() {
    let budget = ReadBudget {
        cpus: 10,
        limit: 7,
        target: 4,
        ..ReadBudget::new()
    };
    let last = Sample {
        idle: 200,
        total: 1000,
        available: 0,
    };
    let next = |idle: u64, available| {
        let now = Sample {
            idle: 200 + idle,
            total: 1100,
            available,
        };
        budget.capacity(&last, &now, 4, 100)
    };
    assert_eq!(next(60, 2000), 7);
    assert_eq!(next(10, 2000), 4);
    assert_eq!(next(0, 2000), 3);
    assert_eq!(next(60, 0), 2);
    assert_eq!(budget.capacity(&last, &last, 2, 100), 1);
}
