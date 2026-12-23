use std::fs;
use std::process::Command;

use super::parsers;
use super::{Raw, Scope};

pub fn read() -> Raw {
    let mut raw = Raw {
        scope: Scope::Process,
        host_cores: super::host_cores(),
        ..Raw::default()
    };
    if let Some(text) = ps() {
        raw.cpu_cores_direct = parsers::ps_cpu_cores(&text);
        raw.rss = parsers::ps_rss_bytes(&text);
        raw.memory_used = raw.rss;
    }
    raw.open_files = fs::read_dir("/dev/fd")
        .ok()
        .map(|entries| entries.filter_map(Result::ok).count() as u64);
    raw
}

fn ps() -> Option<String> {
    let pid = std::process::id().to_string();
    let output = Command::new("ps")
        .args(["-o", "%cpu=,rss=", "-p", &pid])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}
