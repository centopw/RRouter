use std::fs;
use std::path::{Path, PathBuf};

use super::parsers;
use super::{Raw, Scope};

const CGROUP_ROOT: &str = "/sys/fs/cgroup";

const RUNTIME_MARKERS: [&str; 6] = [
    "docker",
    "kubepods",
    "containerd",
    "lxc",
    "podman",
    "libpod",
];

const SYSTEMD_UNITS: [&str; 4] = ["system.slice", "init.scope", "user.slice", "machine.slice"];

#[derive(Default)]
struct Cgroup {
    usage_usec: Option<u64>,
    throttled_usec: Option<u64>,
    limit_cores: Option<f64>,
    memory_used: Option<u64>,
    memory_limit: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Markers {
    dockerenv: bool,
    containerenv: bool,
}

impl Markers {
    fn detect() -> Self {
        Self {
            dockerenv: Path::new("/.dockerenv").exists(),
            containerenv: Path::new("/run/.containerenv").exists(),
        }
    }
}

pub fn read() -> Raw {
    read_from(
        Path::new(CGROUP_ROOT),
        Path::new("/proc"),
        Markers::detect(),
    )
}

fn read_from(cgroup_root: &Path, proc_root: &Path, markers: Markers) -> Raw {
    let scope = scope(cgroup_root, proc_root, markers);
    let mut raw = Raw {
        scope,
        host_cores: super::host_cores(),
        ..Raw::default()
    };

    if scope == Scope::Container {
        if let Some(cgroup) = read_cgroup(cgroup_root, proc_root) {
            raw.cgroup_cpu_usec = cgroup.usage_usec;
            raw.throttled_usec = cgroup.throttled_usec;
            raw.limit_cores = cgroup.limit_cores;
            raw.memory_used = cgroup.memory_used;
            raw.memory_limit = cgroup.memory_limit;
        }
    }

    let self_dir = proc_root.join("self");
    let stat = slurp_path(&self_dir.join("stat")).and_then(|text| parsers::proc_self_stat(&text));
    let status = slurp_path(&self_dir.join("status"))
        .map(|text| parsers::proc_self_status(&text))
        .unwrap_or_default();

    if let Some(stat) = stat {
        let ticks = stat.utime_ticks.saturating_add(stat.stime_ticks);
        raw.process_cpu_usec = Some(ticks.saturating_mul(ticks_to_usec()));
        raw.threads = Some(stat.threads);
    }
    if raw.threads.is_none() {
        raw.threads = status.threads;
    }
    raw.rss = status.rss_bytes;
    raw.peak = status.peak_bytes;
    if raw.memory_used.is_none() {
        raw.memory_used = status.rss_bytes;
    }

    if let Some((received, sent)) =
        slurp_path(&proc_root.join("net/dev")).and_then(|text| parsers::proc_net_dev(&text))
    {
        raw.net_rx = Some(received);
        raw.net_tx = Some(sent);
    }
    if let Some(text) = slurp_path(&self_dir.join("io")) {
        let (read, written) = parsers::proc_self_io(&text);
        raw.io_read = read;
        raw.io_written = written;
    }
    if let Some(text) = slurp_path(&self_dir.join("limits")) {
        raw.open_files_limit = parsers::proc_limits_open_files(&text);
    }
    raw.open_files = fs::read_dir(self_dir.join("fd"))
        .ok()
        .map(|entries| entries.filter_map(Result::ok).count() as u64);

    raw
}

fn read_cgroup(cgroup_root: &Path, proc_root: &Path) -> Option<Cgroup> {
    read_v2(cgroup_root, proc_root).or_else(|| read_v1(cgroup_root, proc_root))
}

fn read_v2(root: &Path, proc_root: &Path) -> Option<Cgroup> {
    if !root.join("cgroup.controllers").exists() {
        return None;
    }
    let dir = cgroup_v2_dir(root, proc_root);
    let mut cgroup = Cgroup::default();
    if let Some(stat) =
        slurp_path(&dir.join("cpu.stat")).and_then(|text| parsers::cgroup_cpu_stat_v2(&text))
    {
        cgroup.usage_usec = Some(stat.usage_usec);
        cgroup.throttled_usec = stat.throttled_usec;
    }
    cgroup.limit_cores = slurp_path(&dir.join("cpu.max"))
        .as_deref()
        .and_then(parsers::cpu_max_cores);
    let current = slurp_path(&dir.join("memory.current"))
        .as_deref()
        .and_then(parsers::cgroup_bytes);
    let inactive = slurp_path(&dir.join("memory.stat"))
        .as_deref()
        .and_then(|text| parsers::memory_stat_field(text, "inactive_file"))
        .unwrap_or(0);
    if let Some(current) = current {
        cgroup.memory_used = Some(current.saturating_sub(inactive));
    }
    cgroup.memory_limit = slurp_path(&dir.join("memory.max"))
        .as_deref()
        .and_then(parsers::cgroup_bytes);
    Some(cgroup)
}

fn read_v1(root: &Path, proc_root: &Path) -> Option<Cgroup> {
    let entries = slurp_path(&proc_root.join("self/cgroup"))
        .map(|text| parsers::proc_self_cgroup(&text))
        .unwrap_or_default();
    let path_for = |controller: &str| {
        entries
            .iter()
            .find(|(controllers, _)| controllers.split(',').any(|name| name == controller))
            .map(|(_, path)| path.clone())
            .unwrap_or_else(|| "/".to_string())
    };
    let mut cgroup = Cgroup::default();
    let mut found = false;

    let cpu_path = path_for("cpuacct");
    let cpu_dir = controller_dir(
        root,
        &["cpu,cpuacct", "cpuacct", "cpu"],
        &cpu_path,
        "cpuacct.usage",
    );
    if let Some(dir) = cpu_dir {
        found = true;
        cgroup.usage_usec = slurp_path(&dir.join("cpuacct.usage"))
            .and_then(|text| text.trim().parse::<u64>().ok())
            .map(|ns| ns / 1_000);
        cgroup.throttled_usec = slurp_path(&dir.join("cpu.stat"))
            .as_deref()
            .and_then(parsers::cgroup_throttled_v1_usec);
        let quota = slurp_path(&dir.join("cpu.cfs_quota_us"))
            .and_then(|text| text.trim().parse::<i64>().ok());
        let period = slurp_path(&dir.join("cpu.cfs_period_us"))
            .and_then(|text| text.trim().parse::<i64>().ok());
        cgroup.limit_cores = match (quota, period) {
            (Some(quota), Some(period)) if quota > 0 && period > 0 => {
                Some(quota as f64 / period as f64)
            }
            _ => None,
        };
    }

    let memory_path = path_for("memory");
    let memory_dir = controller_dir(root, &["memory"], &memory_path, "memory.usage_in_bytes");
    if let Some(dir) = memory_dir {
        found = true;
        let current = slurp_path(&dir.join("memory.usage_in_bytes"))
            .as_deref()
            .and_then(parsers::cgroup_bytes);
        let inactive = slurp_path(&dir.join("memory.stat"))
            .as_deref()
            .and_then(|text| parsers::memory_stat_field(text, "inactive_file"))
            .unwrap_or(0);
        if let Some(current) = current {
            cgroup.memory_used = Some(current.saturating_sub(inactive));
        }
        cgroup.memory_limit = slurp_path(&dir.join("memory.limit_in_bytes"))
            .as_deref()
            .and_then(parsers::cgroup_bytes);
    }

    found.then_some(cgroup)
}

fn controller_dir(root: &Path, controllers: &[&str], path: &str, marker: &str) -> Option<PathBuf> {
    let sub = path.trim_start_matches('/');
    for controller in controllers {
        let base = root.join(controller);
        if !base.is_dir() {
            continue;
        }
        let joined = base.join(sub);
        if joined.join(marker).exists() {
            return Some(joined);
        }
        if base.join(marker).exists() {
            return Some(base);
        }
    }
    None
}

fn cgroup_v2_dir(root: &Path, proc_root: &Path) -> PathBuf {
    let Some(path) = cgroup_v2_path(proc_root) else {
        return root.to_path_buf();
    };
    let joined = root.join(path.trim_start_matches('/'));
    if joined.join("cgroup.controllers").exists() {
        joined
    } else {
        root.to_path_buf()
    }
}

fn cgroup_v2_path(proc_root: &Path) -> Option<String> {
    let text = slurp_path(&proc_root.join("self/cgroup"))?;
    for line in text.lines() {
        let mut parts = line.splitn(3, ':');
        if parts.next() == Some("0") {
            parts.next();
            return parts.next().map(|path| path.trim().to_string());
        }
    }
    None
}

fn scope(cgroup_root: &Path, proc_root: &Path, markers: Markers) -> Scope {
    if markers.dockerenv || markers.containerenv {
        return Scope::Container;
    }
    let marked = ["self/cgroup", "1/cgroup"].iter().any(|rel| {
        slurp_path(&proc_root.join(rel))
            .map(|text| RUNTIME_MARKERS.iter().any(|marker| text.contains(marker)))
            .unwrap_or(false)
    });
    if marked {
        return Scope::Container;
    }
    if namespaced_cgroup_root(cgroup_root, proc_root) {
        return Scope::Container;
    }
    Scope::Process
}

fn namespaced_cgroup_root(cgroup_root: &Path, proc_root: &Path) -> bool {
    let Some(path) = cgroup_v2_path(proc_root) else {
        return false;
    };
    if !path.trim_matches('/').is_empty() {
        return false;
    }
    if !cgroup_root.join("cgroup.controllers").exists() {
        return false;
    }
    if pid_one_is_init(proc_root) {
        return false;
    }
    !SYSTEMD_UNITS
        .iter()
        .any(|unit| cgroup_root.join(unit).exists())
}

fn pid_one_is_init(proc_root: &Path) -> bool {
    match slurp_path(&proc_root.join("1/comm")) {
        Some(text) => matches!(
            text.trim(),
            "systemd" | "init" | "openrc-init" | "runit" | "s6-svscan"
        ),
        None => true,
    }
}

fn ticks_to_usec() -> u64 {
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if hz > 0 {
        1_000_000 / hz as u64
    } else {
        10_000
    }
}

fn slurp_path(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CPU_STAT: &str = "usage_usec 5000\nuser_usec 4000\nsystem_usec 1000\n\
        nr_periods 10\nnr_throttled 1\nthrottled_usec 25000\n";
    const PROC_STAT: &str = "42 (rrouter) S 1 42 42 0 -1 4194560 100 200 0 0 300 400 0 0 20 0 6 0 12345 567890 123 18446744073709551615 1 1 0 0 0 0 0 0 0 0 0 0 17 3 0 0 0 0 0 0\n";
    const PROC_STATUS: &str =
        "Name:\trrouter\nVmHWM:\t   20480 kB\nVmRSS:\t   10240 kB\nThreads:\t6\n";
    const PROC_IO: &str = "read_bytes: 4096\nwrite_bytes: 8192\n";
    const PROC_LIMITS: &str = "Limit                     Soft Limit           Hard Limit           Units     \nMax open files            1024                 1048576              files     \n";
    const NET_DEV: &str = "Inter-|   Receive                                                |  Transmit\n face |bytes    packets\n    lo: 9000000 10 0 0 0 0 0 0 9000000 10 0 0 0 0 0 0\n  eth0: 1500 10 0 0 0 0 0 0 2500 10 0 0 0 0 0 0\n";

    struct Tree {
        dir: PathBuf,
    }

    impl Tree {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("rrouter-linux-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("tree");
            Self { dir }
        }

        fn write(&self, rel: &str, body: &str) -> PathBuf {
            let path = self.dir.join(rel);
            fs::create_dir_all(path.parent().expect("parent")).expect("parent dir");
            fs::write(&path, body).expect("write");
            path
        }

        fn dir(&self, rel: &str) -> PathBuf {
            let path = self.dir.join(rel);
            fs::create_dir_all(&path).expect("dir");
            path
        }

        fn cgroup(&self) -> PathBuf {
            self.dir.join("cgroup")
        }

        fn proc(&self) -> PathBuf {
            self.dir.join("proc")
        }

        fn common_proc(&self) {
            self.write("proc/self/stat", PROC_STAT);
            self.write("proc/self/status", PROC_STATUS);
            self.write("proc/self/io", PROC_IO);
            self.write("proc/self/limits", PROC_LIMITS);
            self.write("proc/net/dev", NET_DEV);
            self.dir("proc/self/fd");
            self.write("proc/self/fd/0", "");
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn read(tree: &Tree) -> Raw {
        read_from(&tree.cgroup(), &tree.proc(), Markers::default())
    }

    #[test]
    fn a_kubernetes_pod_with_a_private_cgroup_namespace_is_a_container() {
        let tree = Tree::new("k8s");
        tree.common_proc();
        tree.write("proc/self/cgroup", "0::/\n");
        tree.write("proc/1/cgroup", "0::/\n");
        tree.write("proc/1/comm", "rrouter\n");
        tree.write("cgroup/cgroup.controllers", "cpu memory\n");
        tree.write("cgroup/cpu.stat", CPU_STAT);
        tree.write("cgroup/cpu.max", "50000 100000\n");
        tree.write("cgroup/memory.current", "1000000\n");
        tree.write("cgroup/memory.max", "268435456\n");
        tree.write("cgroup/memory.stat", "anon 500000\ninactive_file 100000\n");

        let raw = read(&tree);
        assert_eq!(raw.scope, Scope::Container);
        assert_eq!(raw.limit_cores, Some(0.5));
        assert_eq!(raw.cgroup_cpu_usec, Some(5000));
        assert_eq!(raw.throttled_usec, Some(25_000));
        assert_eq!(raw.memory_used, Some(900_000));
        assert_eq!(raw.memory_limit, Some(268_435_456));
        assert_eq!(raw.net_rx, Some(1500));
        assert_eq!(raw.net_tx, Some(2500));
        assert_eq!(raw.threads, Some(6));
        assert_eq!(raw.io_read, Some(4096));
        assert_eq!(raw.open_files_limit, Some(1024));
        assert_eq!(raw.open_files, Some(1));
    }

    #[test]
    fn a_container_without_a_throttle_counter_reports_no_throttling() {
        let tree = Tree::new("no-throttle");
        tree.common_proc();
        tree.write("proc/self/cgroup", "0::/\n");
        tree.write("proc/1/cgroup", "0::/\n");
        tree.write("proc/1/comm", "rrouter\n");
        tree.write("cgroup/cgroup.controllers", "cpu memory\n");
        tree.write("cgroup/cpu.stat", "usage_usec 5000\n");
        tree.write("cgroup/cpu.max", "50000 100000\n");

        let raw = read(&tree);
        assert_eq!(raw.scope, Scope::Container);
        assert_eq!(raw.cgroup_cpu_usec, Some(5000));
        assert_eq!(raw.throttled_usec, None, "no line is not a measured zero");
    }

    #[test]
    fn a_host_reports_the_process_and_never_a_cgroup() {
        let tree = Tree::new("host");
        tree.common_proc();
        tree.write("proc/self/cgroup", "0::/system.slice/rrouter.service\n");
        tree.write("proc/1/cgroup", "0::/init.scope\n");
        tree.write("cgroup/cgroup.controllers", "cpu memory\n");
        tree.dir("cgroup/system.slice");
        tree.dir("cgroup/init.scope");
        tree.dir("cgroup/user.slice");
        tree.write("cgroup/cpu.stat", "usage_usec 999999999\n");
        tree.write("cgroup/memory.current", "999999999\n");
        let service = "cgroup/system.slice/rrouter.service";
        tree.write(&format!("{service}/cgroup.controllers"), "cpu memory\n");
        tree.write(&format!("{service}/cpu.stat"), CPU_STAT);
        tree.write(&format!("{service}/cpu.max"), "max 100000\n");
        tree.write(&format!("{service}/memory.current"), "2000000\n");
        tree.write(&format!("{service}/memory.max"), "max\n");
        tree.write(&format!("{service}/memory.stat"), "inactive_file 500000\n");

        let raw = read(&tree);
        assert_eq!(raw.scope, Scope::Process);
        assert_eq!(
            raw.cgroup_cpu_usec, None,
            "a unit cgroup is not the process"
        );
        assert_eq!(raw.throttled_usec, None);
        assert_eq!(raw.limit_cores, None);
        assert_eq!(raw.memory_used, Some(10_485_760), "VmRSS");
        assert_eq!(raw.memory_limit, None);
    }

    #[test]
    fn a_host_root_cgroup_is_never_reported_as_the_process() {
        let tree = Tree::new("host-root");
        tree.common_proc();
        tree.write("proc/self/cgroup", "0::/\n");
        tree.write("proc/1/cgroup", "0::/\n");
        tree.write("proc/1/comm", "systemd\n");
        tree.write("cgroup/cgroup.controllers", "cpu memory\n");
        tree.dir("cgroup/system.slice");
        tree.write("cgroup/cpu.stat", CPU_STAT);
        tree.write("cgroup/cpu.max", "50000 100000\n");
        tree.write("cgroup/memory.current", "9000000\n");
        tree.write("cgroup/memory.max", "1073741824\n");
        tree.write("cgroup/memory.stat", "inactive_file 1000000\n");

        let raw = read(&tree);
        assert_eq!(raw.scope, Scope::Process);
        assert_eq!(raw.cgroup_cpu_usec, None, "the machine root is not us");
        assert_eq!(raw.throttled_usec, None);
        assert_eq!(raw.limit_cores, None);
        assert_eq!(raw.memory_used, Some(10_485_760), "VmRSS, not 8000000");
        assert_eq!(raw.memory_limit, None);
    }

    #[test]
    fn an_unreadable_cgroup_path_leaves_the_process_counters_alone() {
        let tree = Tree::new("unreadable");
        tree.common_proc();
        tree.write("proc/1/comm", "systemd\n");
        tree.write("cgroup/cgroup.controllers", "cpu memory\n");
        tree.write("cgroup/cpu.stat", CPU_STAT);
        tree.write("cgroup/memory.current", "9000000\n");

        let raw = read(&tree);
        assert_eq!(raw.scope, Scope::Process);
        assert_eq!(raw.cgroup_cpu_usec, None);
        assert_eq!(raw.memory_used, Some(10_485_760), "VmRSS");
    }

    #[test]
    fn runtime_markers_come_from_the_arguments_not_the_machine() {
        let tree = Tree::new("markers");
        tree.common_proc();
        tree.write("proc/self/cgroup", "0::/\n");
        tree.write("proc/1/cgroup", "0::/\n");
        tree.write("proc/1/comm", "systemd\n");
        tree.write("cgroup/cgroup.controllers", "cpu memory\n");
        tree.dir("cgroup/system.slice");
        tree.write("cgroup/cpu.stat", CPU_STAT);

        let dockerenv = Markers {
            dockerenv: true,
            ..Markers::default()
        };
        let container = read_from(&tree.cgroup(), &tree.proc(), dockerenv);
        assert_eq!(container.scope, Scope::Container);
        assert_eq!(container.cgroup_cpu_usec, Some(5000));

        let host = read_from(&tree.cgroup(), &tree.proc(), Markers::default());
        assert_eq!(host.scope, Scope::Process);
        assert_eq!(host.cgroup_cpu_usec, None);
    }

    #[test]
    fn a_cgroup_v1_container_reads_the_controller_root() {
        let tree = Tree::new("v1-container");
        tree.common_proc();
        tree.write(
            "proc/self/cgroup",
            "11:cpu,cpuacct:/docker/abc123\n10:memory:/docker/abc123\n",
        );
        tree.write("cgroup/cpu,cpuacct/cpuacct.usage", "2500000\n");
        tree.write("cgroup/cpu,cpuacct/cpu.cfs_quota_us", "200000\n");
        tree.write("cgroup/cpu,cpuacct/cpu.cfs_period_us", "100000\n");
        tree.write("cgroup/cpu,cpuacct/cpu.stat", "throttled_time 3000000\n");
        tree.write("cgroup/memory/memory.usage_in_bytes", "1048576\n");
        tree.write("cgroup/memory/memory.limit_in_bytes", "536870912\n");
        tree.write("cgroup/memory/memory.stat", "inactive_file 48576\n");

        let raw = read(&tree);
        assert_eq!(
            raw.scope,
            Scope::Container,
            "docker marker in /proc/self/cgroup"
        );
        assert_eq!(raw.cgroup_cpu_usec, Some(2500));
        assert_eq!(raw.limit_cores, Some(2.0));
        assert_eq!(raw.throttled_usec, Some(3000));
        assert_eq!(raw.memory_used, Some(1_000_000));
        assert_eq!(raw.memory_limit, Some(536_870_912));
    }

    #[test]
    fn a_cgroup_v1_host_reports_the_process_not_the_unit_cgroup() {
        let tree = Tree::new("v1-host");
        tree.common_proc();
        tree.write(
            "proc/self/cgroup",
            "11:cpu,cpuacct:/system.slice/rrouter.service\n10:memory:/system.slice/rrouter.service\n",
        );
        tree.write("cgroup/cpu,cpuacct/cpuacct.usage", "999999999\n");
        tree.write("cgroup/memory/memory.usage_in_bytes", "999999999\n");
        let cpu = "cgroup/cpu,cpuacct/system.slice/rrouter.service";
        tree.write(&format!("{cpu}/cpuacct.usage"), "3000000\n");
        let memory = "cgroup/memory/system.slice/rrouter.service";
        tree.write(&format!("{memory}/memory.usage_in_bytes"), "4096\n");

        let raw = read(&tree);
        assert_eq!(raw.scope, Scope::Process);
        assert_eq!(raw.cgroup_cpu_usec, None);
        assert_eq!(raw.memory_used, Some(10_485_760), "VmRSS");
    }

    #[test]
    fn no_cgroup_falls_back_to_the_process_counters() {
        let tree = Tree::new("bare");
        tree.common_proc();
        tree.write("proc/self/cgroup", "0::/\n");
        tree.write("proc/1/comm", "systemd\n");

        let raw = read(&tree);
        assert_eq!(raw.cgroup_cpu_usec, None);
        assert_eq!(raw.memory_limit, None);
        assert_eq!(raw.memory_used, Some(10_485_760), "VmRSS");
        assert!(raw.process_cpu_usec.is_some());
        assert_eq!(raw.scope, Scope::Process);
    }

    #[test]
    fn a_root_cgroup_without_an_init_process_is_a_container() {
        let tree = Tree::new("root-ns");
        tree.common_proc();
        tree.write("proc/self/cgroup", "0::/\n");
        tree.write("proc/1/comm", "rrouter\n");
        tree.write("cgroup/cgroup.controllers", "cpu memory\n");

        let raw = read(&tree);
        assert_eq!(raw.scope, Scope::Container);
    }

    #[test]
    fn an_unknown_pid_one_keeps_the_host_scope() {
        let tree = Tree::new("unknown-init");
        tree.common_proc();
        tree.write("proc/self/cgroup", "0::/\n");
        tree.write("cgroup/cgroup.controllers", "cpu memory\n");

        assert_eq!(read(&tree).scope, Scope::Process);
    }
}
