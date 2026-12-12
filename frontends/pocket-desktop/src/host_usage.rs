//! Optional host counters. The worker owns driver handles and exits when the
//! overlay drops its sender, even while waiting for the next sample.
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Monitor {
    _stop: mpsc::Sender<()>,
    label: Arc<Mutex<String>>,
}

impl Monitor {
    pub fn start() -> Self {
        let (stop, rx) = mpsc::channel();
        let label = Arc::new(Mutex::new(format_label(None, None, None)));
        let output = Arc::clone(&label);
        if let Err(error) = std::thread::Builder::new()
            .name("host-usage".into())
            .spawn(move || {
                let mut gpu = platform::Gpu::open();
                let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
                let mut last = (Instant::now(), platform::cpu_time());
                while matches!(
                    rx.recv_timeout(Duration::from_secs(1)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    let now = (Instant::now(), platform::cpu_time());
                    let cpu = last
                        .1
                        .zip(now.1)
                        .and_then(|(a, b)| b.checked_sub(a))
                        .map(|delta| {
                            100.0 * delta.as_secs_f64()
                                / now.0.duration_since(last.0).as_secs_f64()
                                / cores as f64
                        });
                    last = now;
                    let sample = format_label(
                        cpu,
                        gpu.as_mut().and_then(platform::Gpu::read),
                        platform::resident_kib(),
                    );
                    *output.lock().unwrap_or_else(|e| e.into_inner()) = sample;
                }
            })
        {
            log::warn!("Failed to start host usage monitor: {error}");
        }
        Self { _stop: stop, label }
    }

    pub fn label(&self) -> String {
        self.label.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

fn format_label(cpu: Option<f64>, gpu: Option<f64>, resident_kib: Option<u64>) -> String {
    fn percent(value: Option<f64>) -> String {
        match value {
            Some(v) if v.is_finite() && v >= 0.0 => format!("{:.0}%", v.min(100.0)),
            _ => "N/A".into(),
        }
    }
    let ram = resident_kib.map_or_else(
        || "N/A".into(),
        |kib| format!("{} MiB", kib.saturating_add(512) / 1024),
    );
    format!("CPU {}\nGPU {}\nRAM {ram}", percent(cpu), percent(gpu))
}

#[cfg(target_os = "linux")]
mod platform {
    use std::{fs, path::PathBuf, time::Duration};

    pub fn cpu_time() -> Option<Duration> {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: ts is writable and the process clock includes every thread.
        let result = unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) };
        (result == 0).then(|| Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32))
    }

    pub fn resident_kib() -> Option<u64> {
        let status = fs::read_to_string("/proc/self/status").ok()?;
        let mut fields = status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))?
            .split_whitespace();
        let kib = fields.next()?.parse().ok()?;
        (fields.next() == Some("kB")).then_some(kib)
    }

    pub struct Gpu(Vec<PathBuf>);
    impl Gpu {
        pub fn open() -> Option<Self> {
            let paths = fs::read_dir("/sys/class/drm")
                .ok()?
                .flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .strip_prefix("card")
                        .is_some_and(|s| s.parse::<u32>().is_ok())
                })
                .map(|entry| entry.path().join("device/gpu_busy_percent"))
                .filter(|p| p.is_file())
                .collect();
            Some(Self(paths))
        }

        pub fn read(&mut self) -> Option<f64> {
            self.0
                .iter()
                .filter_map(|path| fs::read_to_string(path).ok()?.trim().parse::<u8>().ok())
                .filter(|v| *v <= 100)
                .max()
                .map(f64::from)
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::{collections::HashMap, time::Duration};
    use windows::{
        core::w,
        Win32::{
            Foundation::FILETIME,
            System::{
                Performance::*,
                ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
                Threading::{GetCurrentProcess, GetProcessTimes},
            },
        },
    };

    pub fn cpu_time() -> Option<Duration> {
        fn ticks(t: FILETIME) -> u64 {
            (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)
        }
        let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
        // SAFETY: pseudo-handle for this process and four distinct output buffers.
        unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut start,
                &mut end,
                &mut kernel,
                &mut user,
            )
            .ok()?
        };
        Some(Duration::from_nanos((ticks(kernel) + ticks(user)) * 100))
    }

    pub fn resident_kib() -> Option<u64> {
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let mut counters = PROCESS_MEMORY_COUNTERS {
            cb: size,
            ..Default::default()
        };
        // SAFETY: the pseudo-handle is valid and size matches the writable buffer.
        unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size).ok()? };
        Some(counters.WorkingSetSize as u64 / 1024)
    }

    pub struct Gpu {
        query: isize,
        counter: isize,
    }
    impl Drop for Gpu {
        fn drop(&mut self) {
            // SAFETY: the query owns all counters and is closed exactly once.
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }
    impl Gpu {
        pub fn open() -> Option<Self> {
            let mut query = 0;
            // SAFETY: PDH initializes the handles. The first collection primes rate counters.
            unsafe {
                if PdhOpenQueryW(None, 0, &mut query) != 0 {
                    return None;
                }
                let mut gpu = Self { query, counter: 0 };
                if PdhAddEnglishCounterW(
                    query,
                    w!(r"\GPU Engine(*)\Utilization Percentage"),
                    0,
                    &mut gpu.counter,
                ) != 0
                {
                    return None;
                }
                PdhCollectQueryData(query);
                Some(gpu)
            }
        }

        pub fn read(&mut self) -> Option<f64> {
            let (mut bytes, mut count) = (0, 0);
            // SAFETY: PDH returns the size including instance names. The aligned
            // allocation stays alive while reading those names and union values.
            unsafe {
                if PdhCollectQueryData(self.query) != 0
                    || PdhGetFormattedCounterArrayW(
                        self.counter,
                        PDH_FMT_DOUBLE,
                        &mut bytes,
                        &mut count,
                        None,
                    ) != PDH_MORE_DATA
                {
                    return None;
                }
                let len =
                    (bytes as usize).div_ceil(std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
                let mut items = vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); len];
                if PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut bytes,
                    &mut count,
                    Some(items.as_mut_ptr()),
                ) != 0
                {
                    return None;
                }
                // Sum processes on the same physical engine, then take the busiest engine.
                let mut engines = HashMap::<String, f64>::new();
                for item in items.iter().take(count as usize) {
                    if item.FmtValue.CStatus > 1 || item.szName.is_null() {
                        continue;
                    }
                    let Ok(name) = item.szName.to_string() else {
                        continue;
                    };
                    let Some((_, engine)) = name.split_once("_luid_") else {
                        continue;
                    };
                    let key = engine.split('#').next()?.to_owned();
                    *engines.entry(key).or_default() += item.FmtValue.Anonymous.doubleValue;
                }
                engines.into_values().reduce(f64::max)
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    pub fn cpu_time() -> Option<std::time::Duration> {
        None
    }
    pub fn resident_kib() -> Option<u64> {
        None
    }
    pub struct Gpu;
    impl Gpu {
        pub fn open() -> Option<Self> {
            None
        }
        pub fn read(&mut self) -> Option<f64> {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn label_distinguishes_idle_and_unavailable() {
        assert_eq!(
            super::format_label(Some(0.0), None, None),
            "CPU 0%\nGPU N/A\nRAM N/A"
        );
        assert_eq!(
            super::format_label(Some(33.7), Some(100.2), Some(131_584)),
            "CPU 34%\nGPU 100%\nRAM 129 MiB"
        );
    }
}
