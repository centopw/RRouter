#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod parsers;

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod linux;

#[cfg(target_os = "macos")]
mod macos;

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rrouter_store::StorageStats;

pub const INTERVAL_SECS: u64 = 10;

pub const HISTORY_POINTS: usize = 360;

const STORAGE_TTL: Duration = Duration::from_secs(60);

const REDIS_TTL: Duration = Duration::from_secs(10);

const REDIS_TIMEOUT: Duration = Duration::from_secs(2);

const MIN_RATE_SECS: f64 = 0.05;

const MAX_DIR_ENTRIES: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    Container,
    #[default]
    Process,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Container => "container",
            Self::Process => "process",
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Raw {
    pub scope: Scope,
    pub host_cores: Option<u32>,
    pub cgroup_cpu_usec: Option<u64>,
    pub process_cpu_usec: Option<u64>,
    pub cpu_cores_direct: Option<f64>,
    pub throttled_usec: Option<u64>,
    pub limit_cores: Option<f64>,
    pub memory_used: Option<u64>,
    pub memory_limit: Option<u64>,
    pub rss: Option<u64>,
    pub peak: Option<u64>,
    pub net_rx: Option<u64>,
    pub net_tx: Option<u64>,
    pub io_read: Option<u64>,
    pub io_written: Option<u64>,
    pub threads: Option<u64>,
    pub open_files: Option<u64>,
    pub open_files_limit: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Cpu {
    pub percent_of_limit: Option<f64>,
    pub cores_used: Option<f64>,
    pub limit_cores: Option<f64>,
    pub host_cores: Option<u32>,
    pub throttled_percent: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Memory {
    pub used_bytes: Option<u64>,
    pub limit_bytes: Option<u64>,
    pub process_rss_bytes: Option<u64>,
    pub process_peak_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Network {
    pub received_bytes_total: Option<u64>,
    pub sent_bytes_total: Option<u64>,
    pub received_per_sec: Option<f64>,
    pub sent_per_sec: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DiskIo {
    pub read_per_sec: Option<f64>,
    pub written_per_sec: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Sample {
    pub sampled_at: u64,
    pub scope: Scope,
    pub cpu: Cpu,
    pub memory: Memory,
    pub network: Network,
    pub disk_io: DiskIo,
    pub threads: Option<u64>,
    pub open_files: Option<u64>,
    pub open_files_limit: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct HistoryPoint {
    pub at: u64,
    pub cpu_cores: Option<f64>,
    pub memory_bytes: Option<u64>,
    pub received_per_sec: Option<f64>,
    pub sent_per_sec: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct RedisOut {
    pub used_memory_bytes: Option<u64>,
    pub connected_clients: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
pub struct DiskSpace {
    pub free_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
}

struct Last {
    at: Instant,
    raw: Raw,
}

#[derive(Default)]
struct Inner {
    last: Option<Last>,
    latest: Option<Sample>,
    latest_at: Option<Instant>,
    history: VecDeque<HistoryPoint>,
    database: Option<(Instant, Option<StorageStats>)>,
    data_dir: Option<(Instant, Option<u64>)>,
}

#[derive(Default)]
struct RedisCache {
    at: Option<Instant>,
    url: Option<String>,
    value: Option<RedisOut>,
}

pub struct Resources {
    inner: Mutex<Inner>,
    gate: tokio::sync::Mutex<()>,
    redis_link: tokio::sync::Mutex<Option<(String, Option<redis::aio::ConnectionManager>)>>,
    redis_cache: Mutex<RedisCache>,
}

impl Default for Resources {
    fn default() -> Self {
        Self::new()
    }
}

impl Resources {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            gate: tokio::sync::Mutex::new(()),
            redis_link: tokio::sync::Mutex::new(None),
            redis_cache: Mutex::new(RedisCache::default()),
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn fresh(&self) -> Option<Sample> {
        let inner = self.inner();
        match inner.latest_at {
            Some(at) if at.elapsed() < Duration::from_secs(INTERVAL_SECS) => inner.latest,
            _ => None,
        }
    }

    pub fn latest(&self) -> Option<Sample> {
        self.inner().latest
    }

    pub async fn current(&self) -> Option<Sample> {
        if let Some(sample) = self.fresh() {
            return Some(sample);
        }
        self.refresh().await;
        self.latest()
    }

    pub async fn refresh(&self) -> Option<Sample> {
        let _gate = self.gate.lock().await;
        if let Some(sample) = self.fresh() {
            return Some(sample);
        }
        let raw = match tokio::task::spawn_blocking(read_raw).await {
            Ok(raw) => raw,
            Err(error) => {
                tracing::warn!(error = %error, "resources: sampler task failed");
                return self.latest();
            }
        };
        let previous = {
            let inner = self.inner();
            inner
                .last
                .as_ref()
                .map(|last| (last.raw, last.at.elapsed()))
        };
        let sample = resolve(&raw, previous, crate::now_unix().max(0) as u64);
        let at = Instant::now();
        {
            let mut inner = self.inner();
            inner.last = Some(Last { at, raw });
            inner.latest = Some(sample);
            inner.latest_at = Some(at);
            inner.history.push_back(HistoryPoint {
                at: sample.sampled_at,
                cpu_cores: sample.cpu.cores_used,
                memory_bytes: sample.memory.used_bytes.or(sample.memory.process_rss_bytes),
                received_per_sec: sample.network.received_per_sec,
                sent_per_sec: sample.network.sent_per_sec,
            });
            while inner.history.len() > HISTORY_POINTS {
                inner.history.pop_front();
            }
        }
        Some(sample)
    }

    pub fn history(&self) -> Vec<HistoryPoint> {
        self.inner().history.iter().copied().collect()
    }

    pub async fn database(&self, store: &rrouter_store::Store) -> Option<StorageStats> {
        let cached = {
            let inner = self.inner();
            inner
                .database
                .as_ref()
                .and_then(|(at, data)| (at.elapsed() < STORAGE_TTL).then(|| data.clone()))
        };
        if let Some(data) = cached {
            return data;
        }
        let data = match store.storage_stats().await {
            Ok(stats) => Some(stats),
            Err(error) => {
                tracing::warn!(error = %error, "resources: database sizes unavailable");
                None
            }
        };
        self.inner().database = Some((Instant::now(), data.clone()));
        data
    }

    pub async fn data_dir_bytes(&self, path: &Path) -> Option<u64> {
        let cached = {
            let inner = self.inner();
            match inner.data_dir {
                Some((at, value)) if at.elapsed() < STORAGE_TTL => Some(value),
                _ => None,
            }
        };
        if let Some(value) = cached {
            return value;
        }
        let root = path.to_path_buf();
        let value = tokio::task::spawn_blocking(move || dir_usage(&root))
            .await
            .ok()
            .flatten();
        self.inner().data_dir = Some((Instant::now(), value));
        value
    }

    pub async fn redis(&self, url: Option<&str>) -> Option<RedisOut> {
        let url = url?;
        {
            let cache = self
                .redis_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let fresh = cache.at.map(|at| at.elapsed() < REDIS_TTL).unwrap_or(false);
            if fresh && cache.url.as_deref() == Some(url) {
                return cache.value.clone();
            }
        }
        let value = self.query_redis(url).await;
        {
            let mut cache = self
                .redis_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            cache.at = Some(Instant::now());
            cache.url = Some(url.to_string());
            cache.value = value.clone();
        }
        value
    }

    async fn query_redis(&self, url: &str) -> Option<RedisOut> {
        let mut link = self.redis_link.lock().await;
        if link.as_ref().map(|(known, _)| known.as_str()) != Some(url) {
            *link = Some((url.to_string(), None));
        }
        let (_, slot) = link.as_mut()?;
        if slot.is_none() {
            let client = redis::Client::open(url).ok()?;
            let manager =
                tokio::time::timeout(REDIS_TIMEOUT, redis::aio::ConnectionManager::new(client))
                    .await
                    .ok()?
                    .ok()?;
            *slot = Some(manager);
        }
        let manager = slot.as_mut()?;
        let text: String =
            tokio::time::timeout(REDIS_TIMEOUT, redis::cmd("INFO").query_async(manager))
                .await
                .ok()?
                .ok()?;
        let (used_memory_bytes, connected_clients) = parsers::redis_info(&text);
        Some(RedisOut {
            used_memory_bytes,
            connected_clients,
        })
    }
}

pub fn dir_usage(root: &Path) -> Option<u64> {
    walk_bytes(root, MAX_DIR_ENTRIES)
}

fn walk_bytes(root: &Path, budget: usize) -> Option<u64> {
    let mut total = 0u64;
    let mut left = budget;
    let mut stack = vec![(root.to_path_buf(), true)];
    while let Some((dir, is_root)) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) if is_root => return None,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if left == 0 {
                return None;
            }
            left -= 1;
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push((entry.path(), false));
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    Some(total)
}

#[cfg(unix)]
pub fn host_cores() -> Option<u32> {
    let online = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    u32::try_from(online).ok().filter(|cores| *cores > 0)
}

#[cfg(not(unix))]
pub fn host_cores() -> Option<u32> {
    None
}

#[cfg(target_os = "linux")]
pub fn disk_space(path: &Path) -> DiskSpace {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let Ok(raw) = CString::new(path.as_os_str().as_bytes()) else {
        return DiskSpace {
            free_bytes: None,
            total_bytes: None,
        };
    };
    let mut buf: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(raw.as_ptr(), &mut buf) } != 0 {
        return DiskSpace {
            free_bytes: None,
            total_bytes: None,
        };
    }
    let unit = buf.f_frsize as u64;
    DiskSpace {
        free_bytes: Some((buf.f_bavail as u64).saturating_mul(unit)),
        total_bytes: Some((buf.f_blocks as u64).saturating_mul(unit)),
    }
}

#[cfg(target_os = "macos")]
pub fn disk_space(path: &Path) -> DiskSpace {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let Ok(raw) = CString::new(path.as_os_str().as_bytes()) else {
        return DiskSpace {
            free_bytes: None,
            total_bytes: None,
        };
    };
    let mut buf: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(raw.as_ptr(), &mut buf) } != 0 {
        return DiskSpace {
            free_bytes: None,
            total_bytes: None,
        };
    }
    let unit = buf.f_bsize as u64;
    DiskSpace {
        free_bytes: Some((buf.f_bavail as u64).saturating_mul(unit)),
        total_bytes: Some((buf.f_blocks as u64).saturating_mul(unit)),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn disk_space(_path: &Path) -> DiskSpace {
    DiskSpace {
        free_bytes: None,
        total_bytes: None,
    }
}

#[cfg(target_os = "linux")]
fn read_raw() -> Raw {
    linux::read()
}

#[cfg(target_os = "macos")]
fn read_raw() -> Raw {
    macos::read()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn read_raw() -> Raw {
    Raw::default()
}

fn resolve(raw: &Raw, previous: Option<(Raw, Duration)>, now: u64) -> Sample {
    let previous_raw = previous.map(|(raw, _)| raw);
    let secs = previous
        .map(|(_, elapsed)| elapsed.as_secs_f64())
        .unwrap_or(0.0);
    let measurable = secs >= MIN_RATE_SECS;

    let cores_used = match (
        raw.cgroup_cpu_usec,
        previous_raw.and_then(|prev| prev.cgroup_cpu_usec),
    ) {
        (Some(current), Some(previous)) => cores_from_usec(previous, current, secs),
        _ => match (
            raw.process_cpu_usec,
            previous_raw.and_then(|prev| prev.process_cpu_usec),
        ) {
            (Some(current), Some(previous)) => cores_from_usec(previous, current, secs),
            _ => raw.cpu_cores_direct,
        },
    };

    let throttled_percent = match (
        raw.throttled_usec,
        previous_raw.and_then(|prev| prev.throttled_usec),
    ) {
        (Some(current), Some(previous)) if measurable => delta(previous, current)
            .map(|usec| (usec as f64 / (secs * 1_000_000.0) * 100.0).min(100.0)),
        _ => None,
    };

    let percent_of_limit = match (cores_used, raw.limit_cores) {
        (Some(used), Some(limit)) if limit > 0.0 => Some(used / limit * 100.0),
        _ => None,
    };

    let (received_per_sec, sent_per_sec) = if measurable {
        (
            rate(raw.net_rx, previous_raw.and_then(|prev| prev.net_rx), secs),
            rate(raw.net_tx, previous_raw.and_then(|prev| prev.net_tx), secs),
        )
    } else {
        (None, None)
    };

    let (read_per_sec, written_per_sec) = if measurable {
        (
            rate(
                raw.io_read,
                previous_raw.and_then(|prev| prev.io_read),
                secs,
            ),
            rate(
                raw.io_written,
                previous_raw.and_then(|prev| prev.io_written),
                secs,
            ),
        )
    } else {
        (None, None)
    };

    Sample {
        sampled_at: now,
        scope: raw.scope,
        cpu: Cpu {
            percent_of_limit,
            cores_used,
            limit_cores: raw.limit_cores,
            host_cores: raw.host_cores,
            throttled_percent,
        },
        memory: Memory {
            used_bytes: raw.memory_used,
            limit_bytes: raw.memory_limit,
            process_rss_bytes: raw.rss,
            process_peak_bytes: raw.peak,
        },
        network: Network {
            received_bytes_total: raw.net_rx,
            sent_bytes_total: raw.net_tx,
            received_per_sec,
            sent_per_sec,
        },
        disk_io: DiskIo {
            read_per_sec,
            written_per_sec,
        },
        threads: raw.threads,
        open_files: raw.open_files,
        open_files_limit: raw.open_files_limit,
    }
}

fn cores_from_usec(previous: u64, current: u64, secs: f64) -> Option<f64> {
    if secs < MIN_RATE_SECS {
        return None;
    }
    delta(previous, current).map(|usec| usec as f64 / 1_000_000.0 / secs)
}

fn rate(current: Option<u64>, previous: Option<u64>, secs: f64) -> Option<f64> {
    let delta = delta(previous?, current?)?;
    Some(delta as f64 / secs)
}

fn delta(previous: u64, current: u64) -> Option<u64> {
    current.checked_sub(previous)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw() -> Raw {
        Raw {
            host_cores: Some(8),
            ..Raw::default()
        }
    }

    #[test]
    fn first_sample_has_totals_but_no_rates() {
        let mut current = raw();
        current.cgroup_cpu_usec = Some(5_000_000);
        current.net_rx = Some(4096);
        current.net_tx = Some(8192);
        current.memory_used = Some(1_048_576);
        let sample = resolve(&current, None, 1_700_000_000);
        assert_eq!(sample.cpu.cores_used, None);
        assert_eq!(sample.cpu.throttled_percent, None);
        assert_eq!(sample.network.received_per_sec, None);
        assert_eq!(sample.network.received_bytes_total, Some(4096));
        assert_eq!(sample.memory.used_bytes, Some(1_048_576));
        assert_eq!(sample.cpu.host_cores, Some(8));
    }

    #[test]
    fn cgroup_usage_becomes_cores_over_the_elapsed_window() {
        let mut previous = raw();
        previous.cgroup_cpu_usec = Some(1_000_000);
        let mut current = raw();
        current.cgroup_cpu_usec = Some(1_000_000 + 20_000_000);
        current.limit_cores = Some(2.0);
        let sample = resolve(
            &current,
            Some((previous, Duration::from_secs(4))),
            1_700_000_004,
        );
        assert_eq!(sample.cpu.cores_used, Some(5.0));
        assert_eq!(sample.cpu.percent_of_limit, Some(250.0));
    }

    #[test]
    fn process_usage_is_used_when_the_cgroup_has_none() {
        let mut previous = raw();
        previous.process_cpu_usec = Some(0);
        let mut current = raw();
        current.process_cpu_usec = Some(10_000_000);
        let sample = resolve(
            &current,
            Some((previous, Duration::from_secs(10))),
            1_700_000_010,
        );
        assert_eq!(sample.cpu.cores_used, Some(1.0));
        assert_eq!(sample.cpu.percent_of_limit, None);
    }

    #[test]
    fn a_direct_reading_is_kept_without_a_previous_sample() {
        let mut current = raw();
        current.cpu_cores_direct = Some(0.25);
        let sample = resolve(&current, None, 1_700_000_000);
        assert_eq!(sample.cpu.cores_used, Some(0.25));
    }

    #[test]
    fn counters_that_reset_do_not_produce_a_rate() {
        let mut previous = raw();
        previous.net_rx = Some(10_000);
        let mut current = raw();
        current.net_rx = Some(500);
        let sample = resolve(
            &current,
            Some((previous, Duration::from_secs(10))),
            1_700_000_010,
        );
        assert_eq!(sample.network.received_per_sec, None);
        assert_eq!(sample.network.received_bytes_total, Some(500));
    }

    #[test]
    fn network_and_disk_rates_are_per_second() {
        let mut previous = raw();
        previous.net_rx = Some(0);
        previous.net_tx = Some(0);
        previous.io_read = Some(1_000);
        previous.io_written = Some(0);
        let mut current = raw();
        current.net_rx = Some(20_000);
        current.net_tx = Some(5_000);
        current.io_read = Some(11_000);
        current.io_written = Some(4_000);
        let sample = resolve(
            &current,
            Some((previous, Duration::from_secs(10))),
            1_700_000_010,
        );
        assert_eq!(sample.network.received_per_sec, Some(2_000.0));
        assert_eq!(sample.network.sent_per_sec, Some(500.0));
        assert_eq!(sample.disk_io.read_per_sec, Some(1_000.0));
        assert_eq!(sample.disk_io.written_per_sec, Some(400.0));
    }

    #[test]
    fn throttling_is_a_share_of_the_window_capped_at_full() {
        let mut previous = raw();
        previous.throttled_usec = Some(0);
        let mut current = raw();
        current.throttled_usec = Some(2_500_000);
        let sample = resolve(
            &current,
            Some((previous, Duration::from_secs(10))),
            1_700_000_010,
        );
        assert_eq!(sample.cpu.throttled_percent, Some(25.0));
    }

    #[test]
    fn a_missing_throttle_counter_stays_null_over_two_samples() {
        let previous = raw();
        let mut current = raw();
        current.cgroup_cpu_usec = Some(1_000_000);
        let sample = resolve(
            &current,
            Some((previous, Duration::from_secs(10))),
            1_700_000_010,
        );
        assert_eq!(sample.cpu.throttled_percent, None);
    }

    #[test]
    fn a_throttle_counter_that_does_not_move_is_zero_percent() {
        let mut previous = raw();
        previous.throttled_usec = Some(7);
        let mut current = raw();
        current.throttled_usec = Some(7);
        let sample = resolve(
            &current,
            Some((previous, Duration::from_secs(10))),
            1_700_000_010,
        );
        assert_eq!(sample.cpu.throttled_percent, Some(0.0));
    }

    #[test]
    fn a_window_shorter_than_the_floor_yields_no_rates() {
        let mut previous = raw();
        previous.net_rx = Some(0);
        let mut current = raw();
        current.net_rx = Some(10_000);
        let sample = resolve(&current, Some((previous, Duration::ZERO)), 1_700_000_010);
        assert_eq!(sample.network.received_per_sec, None);
    }

    #[test]
    fn unknown_values_stay_null_rather_than_zero() {
        let sample = resolve(&raw(), None, 1_700_000_000);
        assert_eq!(sample.cpu.cores_used, None);
        assert_eq!(sample.memory.used_bytes, None);
        assert_eq!(sample.memory.limit_bytes, None);
        assert_eq!(sample.network.received_bytes_total, None);
        assert_eq!(sample.disk_io.read_per_sec, None);
        assert_eq!(sample.threads, None);
        assert_eq!(sample.open_files, None);
        assert_eq!(sample.open_files_limit, None);
        assert_eq!(sample.scope.as_str(), "process");
    }

    #[test]
    fn directory_usage_sums_files_in_subdirectories() {
        let root = scratch("walk");
        std::fs::write(root.join("a.db"), vec![b'x'; 1000]).expect("write");
        std::fs::create_dir_all(root.join("captures/2026")).expect("dir");
        std::fs::write(root.join("captures/2026/b.bin"), vec![b'y'; 2500]).expect("write");
        assert_eq!(dir_usage(&root), Some(3500));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_directory_beyond_the_entry_budget_is_unknown() {
        let root = scratch("budget");
        std::fs::write(root.join("a"), b"1").expect("write");
        std::fs::write(root.join("b"), b"2").expect("write");
        assert_eq!(walk_bytes(&root, 1), None);
        assert_eq!(walk_bytes(&root, 2), Some(2));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_missing_directory_is_unknown_rather_than_empty() {
        let missing = std::env::temp_dir().join("rrouter-resources-no-such-dir");
        let _ = std::fs::remove_dir_all(&missing);
        assert_eq!(dir_usage(&missing), None);
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("rrouter-resources-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    #[test]
    fn scope_names_the_wire_values() {
        assert_eq!(Scope::Container.as_str(), "container");
        assert_eq!(Scope::Process.as_str(), "process");
    }
}
