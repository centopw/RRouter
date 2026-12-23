#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuStat {
    pub usage_usec: u64,
    pub throttled_usec: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProcStat {
    pub utime_ticks: u64,
    pub stime_ticks: u64,
    pub threads: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProcStatus {
    pub rss_bytes: Option<u64>,
    pub peak_bytes: Option<u64>,
    pub threads: Option<u64>,
}

const V1_UNLIMITED_FLOOR: u64 = 1 << 60;

pub fn cgroup_cpu_stat_v2(text: &str) -> Option<CpuStat> {
    let mut usage = None;
    let mut throttled = None;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        match (parts.next(), parts.next()) {
            (Some("usage_usec"), Some(value)) => usage = value.parse::<u64>().ok(),
            (Some("throttled_usec"), Some(value)) => throttled = value.parse::<u64>().ok(),
            _ => {}
        }
    }
    usage.map(|usage_usec| CpuStat {
        usage_usec,
        throttled_usec: throttled,
    })
}

pub fn cgroup_throttled_v1_usec(text: &str) -> Option<u64> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some("throttled_time"), Some(value)) = (parts.next(), parts.next()) {
            return value.parse::<u64>().ok().map(|ns| ns / 1_000);
        }
    }
    None
}

pub fn cpu_max_cores(text: &str) -> Option<f64> {
    let mut parts = text.split_whitespace();
    let quota = parts.next()?;
    if quota == "max" {
        return None;
    }
    let period = parts.next()?;
    let quota = quota.parse::<f64>().ok()?;
    let period = period.parse::<f64>().ok()?;
    if quota <= 0.0 || period <= 0.0 {
        return None;
    }
    Some(quota / period)
}

pub fn cgroup_bytes(text: &str) -> Option<u64> {
    let value = text.trim();
    if value.is_empty() || value == "max" {
        return None;
    }
    value
        .parse::<u64>()
        .ok()
        .filter(|bytes| *bytes < V1_UNLIMITED_FLOOR)
}

pub fn memory_stat_field(text: &str, field: &str) -> Option<u64> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(name), Some(value)) = (parts.next(), parts.next()) {
            if name == field {
                return value.parse::<u64>().ok();
            }
        }
    }
    None
}

pub fn proc_self_stat(text: &str) -> Option<ProcStat> {
    let close = text.rfind(')')?;
    let fields: Vec<&str> = text[close + 1..].split_whitespace().collect();
    let utime = fields.get(11)?.parse::<u64>().ok()?;
    let stime = fields.get(12)?.parse::<u64>().ok()?;
    let threads = fields.get(17)?.parse::<u64>().ok()?;
    Some(ProcStat {
        utime_ticks: utime,
        stime_ticks: stime,
        threads,
    })
}

pub fn proc_self_status(text: &str) -> ProcStatus {
    let mut status = ProcStatus::default();
    for line in text.lines() {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let value = rest.split_whitespace().next().unwrap_or_default();
        match name {
            "VmRSS" => status.rss_bytes = value.parse::<u64>().ok().map(|kb| kb * 1024),
            "VmHWM" => status.peak_bytes = value.parse::<u64>().ok().map(|kb| kb * 1024),
            "Threads" => status.threads = value.parse::<u64>().ok(),
            _ => {}
        }
    }
    status
}

pub fn proc_self_io(text: &str) -> (Option<u64>, Option<u64>) {
    let mut read = None;
    let mut written = None;
    for line in text.lines() {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let value = rest.trim().parse::<u64>().ok();
        match name {
            "read_bytes" => read = value,
            "write_bytes" => written = value,
            _ => {}
        }
    }
    (read, written)
}

pub fn proc_net_dev(text: &str) -> Option<(u64, u64)> {
    let mut received = 0u64;
    let mut sent = 0u64;
    let mut seen = false;
    for line in text.lines().skip(2) {
        let Some((name, counters)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name == "lo" {
            continue;
        }
        let fields: Vec<&str> = counters.split_whitespace().collect();
        let rx = fields.first()?.parse::<u64>().ok()?;
        let tx = fields.get(8)?.parse::<u64>().ok()?;
        received = received.saturating_add(rx);
        sent = sent.saturating_add(tx);
        seen = true;
    }
    seen.then_some((received, sent))
}

pub fn proc_limits_open_files(text: &str) -> Option<u64> {
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() >= 5 && fields[0] == "Max" && fields[1] == "open" && fields[2] == "files" {
            return fields[3].parse::<u64>().ok();
        }
    }
    None
}

pub fn proc_self_cgroup(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.splitn(3, ':');
        let Some(_hierarchy) = parts.next() else {
            continue;
        };
        let Some(controllers) = parts.next() else {
            continue;
        };
        let Some(path) = parts.next() else {
            continue;
        };
        if controllers.is_empty() {
            continue;
        }
        out.push((controllers.to_string(), path.to_string()));
    }
    out
}

#[cfg(any(test, target_os = "macos"))]
pub fn ps_cpu_cores(text: &str) -> Option<f64> {
    text.split_whitespace()
        .next()?
        .parse::<f64>()
        .ok()
        .map(|percent| percent / 100.0)
}

#[cfg(any(test, target_os = "macos"))]
pub fn ps_rss_bytes(text: &str) -> Option<u64> {
    text.split_whitespace()
        .last()?
        .parse::<u64>()
        .ok()
        .map(|kb| kb * 1024)
}

pub fn redis_info(text: &str) -> (Option<u64>, Option<u64>) {
    let mut used = None;
    let mut clients = None;
    for line in text.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let parsed = value.trim().parse::<u64>().ok();
        match name {
            "used_memory" => used = parsed,
            "connected_clients" => clients = parsed,
            _ => {}
        }
    }
    (used, clients)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CPU_STAT_V2: &str = "usage_usec 12000400\nuser_usec 9000000\nsystem_usec 3000000\n\
        nr_periods 1000\nnr_throttled 12\nthrottled_usec 340000\n";

    #[test]
    fn cgroup_v2_cpu_stat_reads_usage_and_throttle() {
        let stat = cgroup_cpu_stat_v2(CPU_STAT_V2).expect("stat");
        assert_eq!(stat.usage_usec, 12_000_400);
        assert_eq!(stat.throttled_usec, Some(340_000));
    }

    #[test]
    fn cgroup_v2_cpu_stat_without_a_throttle_line_stays_unknown() {
        let stat = cgroup_cpu_stat_v2("usage_usec 5000\n").expect("stat");
        assert_eq!(stat.usage_usec, 5000);
        assert_eq!(stat.throttled_usec, None, "0 would read as a measured zero");
    }

    #[test]
    fn cgroup_v2_cpu_stat_without_usage_is_unknown() {
        assert!(cgroup_cpu_stat_v2("garbage\nnr_periods 4\n").is_none());
        assert!(cgroup_cpu_stat_v2("").is_none());
    }

    #[test]
    fn cgroup_v1_throttled_time_is_nanoseconds() {
        let text = "nr_periods 40\nnr_throttled 3\nthrottled_time 2500000\n";
        assert_eq!(cgroup_throttled_v1_usec(text), Some(2_500));
        assert_eq!(cgroup_throttled_v1_usec("nr_periods 1\n"), None);
    }

    #[test]
    fn cpu_max_reads_quota_per_period_and_max_is_unlimited() {
        assert_eq!(cpu_max_cores("50000 100000"), Some(0.5));
        assert_eq!(cpu_max_cores("200000 100000\n"), Some(2.0));
        assert_eq!(cpu_max_cores("max 100000"), None);
        assert_eq!(cpu_max_cores(""), None);
        assert_eq!(cpu_max_cores("0 100000"), None);
        assert_eq!(cpu_max_cores("50000"), None);
    }

    #[test]
    fn cgroup_bytes_treats_max_and_the_v1_sentinel_as_unlimited() {
        assert_eq!(cgroup_bytes("2147483648"), Some(2_147_483_648));
        assert_eq!(cgroup_bytes("max\n"), None);
        assert_eq!(cgroup_bytes("9223372036854771712\n"), None);
        assert_eq!(cgroup_bytes("  "), None);
        assert_eq!(cgroup_bytes("nonsense"), None);
    }

    #[test]
    fn memory_stat_reads_inactive_file() {
        let text = "anon 1048576\nfile 2097152\ninactive_file 1048576\nactive_file 65536\n";
        assert_eq!(memory_stat_field(text, "inactive_file"), Some(1_048_576));
        assert_eq!(memory_stat_field(text, "missing"), None);
    }

    #[test]
    fn proc_self_stat_survives_a_comm_with_spaces() {
        let text = "42 (rrouter (worker)) S 1 42 42 0 -1 4194560 100 200 0 0 300 400 0 0 20 0 8 0 12345 567890 123 18446744073709551615 1 1 0 0 0 0 0 0 0 0 0 0 17 3 0 0 0 0 0\n";
        let stat = proc_self_stat(text).expect("stat");
        assert_eq!(stat.utime_ticks, 300);
        assert_eq!(stat.stime_ticks, 400);
        assert_eq!(stat.threads, 8);
    }

    #[test]
    fn proc_self_stat_without_enough_fields_is_unknown() {
        assert!(proc_self_stat("42 (rrouter) S 1 42").is_none());
        assert!(proc_self_stat("no parens here").is_none());
    }

    #[test]
    fn proc_self_status_converts_kilobytes_to_bytes() {
        let text = "Name:\trrouter\nVmPeak:\t  900000 kB\n\
            VmHWM:\t   20480 kB\nVmRSS:\t   10240 kB\nThreads:\t12\n";
        let status = proc_self_status(text);
        assert_eq!(status.rss_bytes, Some(10_485_760));
        assert_eq!(status.peak_bytes, Some(20_971_520));
        assert_eq!(status.threads, Some(12));
    }

    #[test]
    fn proc_self_status_missing_fields_are_unknown() {
        let status = proc_self_status("Name:\trrouter\n");
        assert_eq!(status.rss_bytes, None);
        assert_eq!(status.peak_bytes, None);
        assert_eq!(status.threads, None);
    }

    #[test]
    fn proc_self_io_sums_the_bytes_counters() {
        let text = "rchar: 100\nwchar: 200\nsyscr: 3\nsyscw: 4\n\
            read_bytes: 4096\nwrite_bytes: 8192\ncancelled_write_bytes: 0\n";
        assert_eq!(proc_self_io(text), (Some(4096), Some(8192)));
        assert_eq!(proc_self_io("rchar: 100\n"), (None, None));
    }

    #[test]
    fn net_dev_sums_interfaces_and_skips_loopback() {
        let text = "Inter-|   Receive                                                |  Transmit\n\
             face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n\
                lo: 9000000    1000    0    0    0     0          0         0  9000000    1000    0    0    0     0       0          0\n\
              eth0:    1500      10    0    0    0     0          0         0     2500      12    0    0    0     0       0          0\n\
             eth1: 100 1 0 0 0 0 0 0 200 1 0 0 0 0 0 0\n";
        assert_eq!(proc_net_dev(text), Some((1600, 2700)));
    }

    #[test]
    fn net_dev_with_loopback_only_is_unknown() {
        let text = "a\nb\n  lo: 12 1 0 0 0 0 0 0 34 1 0 0 0 0 0 0\n";
        assert_eq!(proc_net_dev(text), None);
    }

    #[test]
    fn limits_reads_the_soft_open_file_limit() {
        let text =
            "Limit                     Soft Limit           Hard Limit           Units     \n\
            Max cpu time              unlimited            unlimited            seconds   \n\
            Max open files            1024                 1048576              files     \n";
        assert_eq!(proc_limits_open_files(text), Some(1024));
        assert_eq!(proc_limits_open_files("Max open files unlimited\n"), None);
    }

    #[test]
    fn self_cgroup_splits_controller_paths() {
        let text = "12:memory:/docker/abc123\n\
            11:cpu,cpuacct:/docker/abc123\n\
            0::/docker/abc123\n";
        let cgroups = proc_self_cgroup(text);
        assert_eq!(
            cgroups,
            vec![
                ("memory".to_string(), "/docker/abc123".to_string()),
                ("cpu,cpuacct".to_string(), "/docker/abc123".to_string()),
            ]
        );
    }

    #[test]
    fn macos_ps_output_is_parsed() {
        assert_eq!(ps_cpu_cores("  12.5 \n"), Some(0.125));
        assert_eq!(ps_cpu_cores("0.0"), Some(0.0));
        assert_eq!(ps_cpu_cores(""), None);
        assert_eq!(ps_rss_bytes("12.5  20480\n"), Some(20_971_520));
        assert_eq!(ps_rss_bytes(""), None);
    }

    #[test]
    fn redis_info_reads_memory_and_clients() {
        let text = "# Memory\r\nused_memory:1048576\r\nused_memory_human:1.00M\r\n\
            # Clients\r\nconnected_clients:7\r\n";
        assert_eq!(redis_info(text), (Some(1_048_576), Some(7)));
        assert_eq!(redis_info(""), (None, None));
    }
}
