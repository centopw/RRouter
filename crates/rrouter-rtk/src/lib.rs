use std::collections::HashMap;

use rrouter_core::{ChatRequest, Dialect, Message, Part, Role};
use serde_json::Value;
use sha2::{Digest, Sha256};

mod context;
pub use context::ContextLevel;

pub const MIN_COMPRESS_SIZE: usize = 500;
pub const RAW_CAP: usize = 10 * 1024 * 1024;
pub const CROSS_TURN_DEDUP_FILTER: &str = "cross-turn-dedup";
const DETECT_WINDOW: usize = 1024;

#[derive(Clone, PartialEq, Eq)]
pub struct Cut {
    pub id: String,
    pub text: String,
}

impl std::fmt::Debug for Cut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cut")
            .field("id", &self.id)
            .field("bytes", &self.text.len())
            .finish()
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Stats {
    pub before: usize,
    pub after: usize,
    pub hits: u32,
    pub dedup_hits: u32,
    pub context_before: usize,
    pub context_after: usize,
    pub context_hits: u32,
    pub filters: Vec<&'static str>,
    pub cuts: Vec<Cut>,
}

impl Stats {
    pub fn saved(&self) -> usize {
        self.before.saturating_sub(self.after)
    }

    pub fn percent(&self) -> f64 {
        if self.before == 0 {
            0.0
        } else {
            self.saved() as f64 * 100.0 / self.before as f64
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub rtk: bool,
    pub context: Option<ContextLevel>,
}

impl Policy {
    const OFF: Self = Self {
        rtk: false,
        context: None,
    };
    const RTK_ONLY: Self = Self {
        rtk: true,
        context: None,
    };

    pub fn is_active(self) -> bool {
        self.rtk || self.context.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicySegment {
    pub end: usize,
    pub policy: Policy,
}

#[derive(Default)]
struct DedupIndex {
    seen: HashMap<[u8; 32], (String, usize)>,
    ordinal: usize,
}

impl DedupIndex {
    fn next_fallback_id(&mut self) -> String {
        self.ordinal += 1;
        format!("#{}", self.ordinal)
    }

    fn resolve_id(&mut self, explicit: Option<&str>) -> String {
        match explicit.map(str::trim).filter(|id| !id.is_empty()) {
            Some(id) => id.to_string(),
            None => self.next_fallback_id(),
        }
    }

    fn remember(&mut self, text: &str, tool_id: &str) {
        self.seen
            .entry(sha256_bytes(text))
            .or_insert_with(|| (tool_id.to_string(), text.len()));
    }

    fn claim(&mut self, text: &str, tool_id: &str) -> Option<String> {
        let hash = sha256_bytes(text);
        if let Some((earlier_id, orig_bytes)) = self.seen.get(&hash) {
            return Some(format!(
                "[rtk: identical to earlier tool result {earlier_id} ({orig_bytes} bytes)]"
            ));
        }
        self.seen.insert(hash, (tool_id.to_string(), text.len()));
        None
    }
}

pub fn history_len(body: &Value) -> usize {
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        return messages.len();
    }
    if let Some(items) = body.get("input").and_then(Value::as_array) {
        return items.len();
    }
    0
}

pub fn prefix_digest(body: &Value, len: usize) -> [u8; 32] {
    let mut hasher = Sha256::new();
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        hasher.update(b"messages\0");
        hash_items(&mut hasher, &messages[..len.min(messages.len())]);
    } else if let Some(items) = body.get("input").and_then(Value::as_array) {
        hasher.update(b"input\0");
        hash_items(&mut hasher, &items[..len.min(items.len())]);
    } else {
        hasher.update(b"empty\0");
    }
    hasher.finalize().into()
}

fn hash_items(hasher: &mut Sha256, items: &[Value]) {
    hasher.update((items.len() as u64).to_le_bytes());
    for item in items {
        let bytes = serde_json::to_vec(item).unwrap_or_default();
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
}

fn sha256_bytes(text: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher.finalize().into()
}

pub fn ranked_spans(text: &str, query: &str) -> Vec<(usize, usize)> {
    context::ranked_spans(text, query)
}

fn has_cache_control(value: &Value) -> bool {
    value.get("cache_control").is_some_and(|v| !v.is_null())
}

fn policy_for_index(index: usize, prefix_segments: &[PolicySegment], tail: Policy) -> Policy {
    prefix_segments
        .iter()
        .find(|segment| index < segment.end)
        .map_or(tail, |segment| segment.policy)
}

pub fn compress_source(body: &mut Value, dialect: Dialect) -> Option<Stats> {
    compress_source_with_policy(body, dialect, &[], Policy::RTK_ONLY)
}

pub fn compress_source_with_policy(
    body: &mut Value,
    dialect: Dialect,
    prefix_segments: &[PolicySegment],
    tail: Policy,
) -> Option<Stats> {
    let mut stats = Stats::default();
    let mut dedup = DedupIndex::default();
    let index_calls =
        tail.context.is_some() || prefix_segments.iter().any(|s| s.policy.context.is_some());
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        let mut calls = context::Calls::new();
        for (idx, message) in messages.iter_mut().enumerate() {
            let policy = policy_for_index(idx, prefix_segments, tail);
            compress_wire_message(message, policy, &calls, &mut dedup, &mut stats);
            if index_calls && message["role"] == "assistant" {
                context::index_message(&mut calls, message, dialect);
            }
        }
    }
    if let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) {
        let mut calls = context::Calls::new();
        for (idx, item) in items.iter_mut().enumerate() {
            if index_calls && dialect == Dialect::OpenAiResponses && item["type"] == "function_call"
            {
                if let Some(id) = item["call_id"].as_str() {
                    calls.insert(id, item);
                }
                continue;
            }
            if item["type"] != "function_call_output" || item["is_error"] == true {
                continue;
            }
            let policy = policy_for_index(idx, prefix_segments, tail);
            let tool_id =
                dedup.resolve_id(item["call_id"].as_str().or_else(|| item["id"].as_str()));
            compress_output_value(
                item, "output", &tool_id, policy, &calls, &mut dedup, &mut stats,
            );
        }
    }
    (stats.hits > 0 || stats.context_hits > 0).then_some(stats)
}

fn compress_wire_message(
    message: &mut Value,
    policy: Policy,
    calls: &context::Calls,
    dedup: &mut DedupIndex,
    stats: &mut Stats,
) {
    if message["role"] == "tool" {
        if message["is_error"] != true {
            let tool_id = dedup.resolve_id(message["tool_call_id"].as_str());
            compress_output_value(message, "content", &tool_id, policy, calls, dedup, stats);
        }
        return;
    }
    let policy = if has_cache_control(message) {
        Policy::OFF
    } else {
        policy
    };
    let Some(parts) = message.get_mut("content").and_then(Value::as_array_mut) else {
        return;
    };
    for part in parts {
        if part["type"] != "tool_result" || part["is_error"] == true {
            continue;
        }
        let tool_id = dedup.resolve_id(part["tool_use_id"].as_str());
        compress_output_value(part, "content", &tool_id, policy, calls, dedup, stats);
    }
}

fn compress_output_value(
    result: &mut Value,
    key: &str,
    tool_id: &str,
    policy: Policy,
    calls: &context::Calls,
    dedup: &mut DedupIndex,
    stats: &mut Stats,
) {
    let pinned = has_cache_control(result);
    let mut process = |text: &mut String, pinned: bool, shape: &str| {
        if let Some(output) =
            process_tool_text(text, tool_id, pinned || !policy.rtk, dedup, stats, shape)
        {
            *text = output;
        }
        if let Some(level) = policy.context.filter(|_| !pinned) {
            stats.context_before += text.len();
            let original = std::mem::take(text);
            match context::cut(&original, level, calls.get(tool_id).copied()) {
                Some((excerpt, id)) => {
                    stats.context_hits += 1;
                    stats.cuts.push(Cut { id, text: original });
                    *text = excerpt;
                }
                None => *text = original,
            }
            stats.context_after += text.len();
        }
    };
    match result.get_mut(key) {
        Some(Value::String(text)) => process(text, pinned, "wire"),
        Some(Value::Array(parts)) => {
            for part in parts {
                if !matches!(part["type"].as_str(), Some("text" | "input_text")) {
                    continue;
                }
                let part_pinned = pinned || has_cache_control(part);
                if let Some(Value::String(text)) = part.get_mut("text") {
                    process(text, part_pinned, "wire-array");
                }
            }
        }
        _ => {}
    }
}

fn process_tool_text(
    text: &str,
    tool_id: &str,
    read_only: bool,
    dedup: &mut DedupIndex,
    stats: &mut Stats,
    shape: &str,
) -> Option<String> {
    let before = text.len();
    if read_only {
        if (MIN_COMPRESS_SIZE..=RAW_CAP).contains(&before) {
            dedup.remember(text, tool_id);
        }
        return None;
    }
    if !(MIN_COMPRESS_SIZE..=RAW_CAP).contains(&before) {
        stats.before += before;
        stats.after += before;
        return None;
    }
    if let Some(marker) = dedup.claim(text, tool_id) {
        stats.before += before;
        if marker.len() < before {
            stats.after += marker.len();
            stats.hits += 1;
            stats.dedup_hits += 1;
            if !stats.filters.contains(&CROSS_TURN_DEDUP_FILTER) {
                stats.filters.push(CROSS_TURN_DEDUP_FILTER);
            }
            return Some(marker);
        }
        stats.after += before;
        return None;
    }
    let compressed = compress_text(text, stats, shape);
    (compressed != text).then_some(compressed)
}

pub fn compress_request(request: &mut ChatRequest) -> Option<Stats> {
    let mut stats = Stats::default();
    let mut dedup = DedupIndex::default();
    for message in &mut request.messages {
        compress_message(message, &mut dedup, &mut stats);
    }
    (stats.hits > 0).then_some(stats)
}

fn compress_message(message: &mut Message, dedup: &mut DedupIndex, stats: &mut Stats) {
    for part in &mut message.parts {
        match part {
            Part::ToolResult {
                tool_use_id,
                content,
                is_error,
            } if !*is_error => {
                let id = dedup.resolve_id(Some(tool_use_id.as_str()));
                if let Some(compressed) =
                    process_tool_text(content, &id, false, dedup, stats, "tool_result")
                {
                    *content = compressed;
                }
            }
            Part::Text(text) if message.role == Role::Tool => {
                let id = dedup.resolve_id(None);
                if let Some(compressed) =
                    process_tool_text(text, &id, false, dedup, stats, "tool_message")
                {
                    *text = compressed;
                }
            }
            _ => {}
        }
    }
}

fn compress_text(text: &str, stats: &mut Stats, shape: &str) -> String {
    let before = text.len();
    stats.before += before;
    if !(MIN_COMPRESS_SIZE..=RAW_CAP).contains(&before) {
        stats.after += before;
        return text.to_string();
    }
    let Some((name, filter)) = detect(text) else {
        stats.after += before;
        return text.to_string();
    };
    let out = filter(text);
    if out.is_empty() || out.len() >= before {
        stats.after += before;
        return text.to_string();
    }
    stats.after += out.len();
    stats.hits += 1;
    if !stats.filters.contains(&name) {
        stats.filters.push(name);
    }
    let _ = shape;
    out
}

type Filter = fn(&str) -> String;

fn detect(text: &str) -> Option<(&'static str, Filter)> {
    let head: String = text.chars().take(DETECT_WINDOW).collect();
    if looks_git_log(&head) {
        return Some(("git-log", git_log));
    }
    if head.contains("diff --git ") || head.contains("\n@@ ") {
        return Some(("git-diff", git_diff));
    }
    if head.contains("On branch ")
        || head.contains("nothing to commit")
        || porcelain_line(&head, 0.6)
    {
        return Some(("git-status", git_status));
    }
    if looks_build(&head) {
        return Some(("build-output", build_output));
    }
    let non_empty: Vec<&str> = head
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let first5: Vec<&&str> = non_empty.iter().take(5).collect();
    if first5.iter().any(|line| grep_line(line).is_some()) {
        return Some(("grep", grep));
    }
    if non_empty.len() >= 3 && non_empty.iter().all(|line| path_like(line)) {
        return Some(("find", find));
    }
    if head.contains("├──") || head.contains("└──") || head.contains("│  ") {
        return Some(("tree", tree));
    }
    if head.lines().any(ls_line) {
        return Some(("ls", ls));
    }
    if !looks_json(text) && has_consecutive_repeats(text) {
        return Some(("dedup-log", dedup_log));
    }
    if text.lines().count() >= 250 {
        return Some(("smart-truncate", smart_truncate));
    }
    None
}

fn looks_json(text: &str) -> bool {
    let trimmed = text.trim();
    (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
}

fn is_nontrivial_line(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty() && trimmed.chars().any(|c| c.is_alphanumeric())
}

fn has_consecutive_repeats(text: &str) -> bool {
    let mut last: Option<&str> = None;
    let mut run = 0usize;
    let mut dups = 0usize;
    for line in text.lines() {
        if Some(line) == last {
            if is_nontrivial_line(line) {
                run += 1;
                dups += 1;
                if run >= 3 || dups >= 3 {
                    return true;
                }
            }
        } else {
            last = Some(line);
            run = 1;
        }
    }
    false
}

fn looks_git_log(head: &str) -> bool {
    head.lines().any(|line| {
        let line = line.trim_start_matches(|c: char| {
            matches!(c, '*' | '|' | '/' | '\\' | ' ') || c.is_whitespace()
        });
        if let Some(rest) = line.strip_prefix("commit ") {
            let hash = rest.split_whitespace().next().unwrap_or("");
            hash.len() >= 7 && hash.chars().all(|c| c.is_ascii_hexdigit())
        } else {
            false
        }
    })
}

fn porcelain_line(head: &str, share: f64) -> bool {
    let lines: Vec<&str> = head
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.len() < 3 {
        return false;
    }
    let hits = lines
        .iter()
        .filter(|line| {
            let b = line.as_bytes();
            b.len() >= 4 && b[2] == b' ' && b[0] != b' ' && " MADRCU?!".contains(b[0] as char)
        })
        .count();
    hits as f64 / lines.len() as f64 >= share
}

fn looks_build(head: &str) -> bool {
    const MARKERS: &[&str] = &[
        "Compiling ",
        "Downloading ",
        "added ",
        "[ERROR]",
        "BUILD SUCCESS",
        "BUILD FAILED",
        "ERROR:",
        "error[",
        "warning:",
        "npm error",
        "npm warn",
    ];
    MARKERS.iter().any(|marker| head.contains(marker))
}

fn grep_line(line: &str) -> Option<(&str, &str, &str)> {
    let first = line.find(':')?;
    let second = line[first + 1..].find(':')? + first + 1;
    let number = &line[first + 1..second];
    if number.is_empty() || !number.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((&line[..first], number, &line[second + 1..]))
}

fn path_like(line: &str) -> bool {
    let text = line.trim();
    if text.is_empty() || text.contains(':') {
        return false;
    }
    text.starts_with('.') || text.starts_with('/') || text.contains('/')
}

fn ls_line(line: &str) -> bool {
    let bytes = line.as_bytes();
    bytes.len() > 10
        && matches!(bytes[0], b'-' | b'd' | b'l' | b'c' | b'p' | b's')
        && bytes[1..10]
            .iter()
            .all(|b| matches!(b, b'r' | b'w' | b'x' | b'-'))
        && bytes[10] == b' '
}

fn cap_lines(text: &str, keep: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= keep {
        return text.to_string();
    }
    let mut out = lines[..keep].join("\n");
    out.push_str(&format!("\n… +{} lines", lines.len() - keep));
    out
}

fn git_log(input: &str) -> String {
    cap_lines(input, 200)
}

fn git_diff(input: &str) -> String {
    const HUNK_MAX: usize = 100;
    let mut out: Vec<&str> = Vec::new();
    let mut hunk = 0usize;
    let mut skipped = 0usize;
    for line in input.lines() {
        if line.starts_with("@@") {
            if skipped > 0 {
                out.push("… hunk truncated");
                skipped = 0;
            }
            hunk = 0;
            out.push(line);
            continue;
        }
        if hunk < HUNK_MAX || line.starts_with("diff --git ") {
            out.push(line);
        } else {
            skipped += 1;
        }
        hunk += 1;
    }
    if skipped > 0 {
        out.push("… hunk truncated");
    }
    out.join("\n")
}

fn git_status(input: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut files = 0usize;
    for line in input.lines() {
        let trimmed = line.trim_end();
        if trimmed.starts_with("On branch ") || trimmed.contains("nothing to commit") {
            out.push(trimmed);
            continue;
        }
        if trimmed.is_empty() {
            out.push("");
            continue;
        }
        if files < 10 {
            out.push(trimmed);
            files += 1;
        }
    }
    let total = input.lines().filter(|line| !line.trim().is_empty()).count();
    if total > files + 3 {
        out.push("… more changed files omitted");
    }
    out.join("\n")
}

fn build_output(input: &str) -> String {
    use std::collections::{hash_map::Entry, HashMap};
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut unique: Vec<(&str, usize)> = Vec::new();
    for line in input.lines() {
        let next_idx = seen.len();
        match seen.entry(line) {
            Entry::Occupied(entry) => {
                let idx = *entry.get();
                if idx < 200 {
                    unique[idx].1 += 1;
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(next_idx);
                if next_idx < 200 {
                    unique.push((line, 1));
                }
            }
        }
    }
    let mut out: Vec<String> = unique
        .iter()
        .map(|(line, count)| {
            if *count > 1 {
                format!("{line}  ×{count}")
            } else {
                (*line).to_string()
            }
        })
        .collect();
    if seen.len() > 200 {
        out.push(format!("… +{} unique lines", seen.len() - 200));
    }
    out.join("\n")
}

fn grep(input: &str) -> String {
    use std::collections::BTreeMap;
    let mut by_file: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    let mut total = 0usize;
    for line in input.lines() {
        if let Some((file, number, content)) = grep_line(line) {
            total += 1;
            by_file.entry(file).or_default().push((number, content));
        }
    }
    if total == 0 {
        return input.to_string();
    }
    let mut out = format!("{total} matches in {} files:\n\n", by_file.len());
    for (file, matches) in &by_file {
        out.push_str(&format!("{file} ({}):\n", matches.len()));
        for (number, content) in matches.iter().take(10) {
            out.push_str(&format!("  {number:>4}: {}\n", content.trim()));
        }
        if matches.len() > 10 {
            out.push_str(&format!("  +{}\n", matches.len() - 10));
        }
        out.push('\n');
    }
    out
}

fn find(input: &str) -> String {
    use std::collections::BTreeMap;
    let mut by_dir: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for line in input.lines().filter(|line| !line.trim().is_empty()) {
        let path = line.trim();
        let trimmed = if path == "/" {
            "/"
        } else {
            path.trim_end_matches('/')
        };
        let (dir, file) = if trimmed == "/" {
            ("/", "/")
        } else {
            match trimmed.rsplit_once('/') {
                Some(("", file)) => ("/", file),
                Some((dir, file)) => (dir, file),
                None => (".", trimmed),
            }
        };
        by_dir.entry(dir).or_default().push(file);
    }
    let dirs = by_dir.len();
    let mut out = format!("{dirs} directories:\n");
    for (index, (dir, files)) in by_dir.iter().enumerate() {
        if index >= 20 {
            out.push_str(&format!("… +{} directories\n", dirs - 20));
            break;
        }
        if *dir == "/" {
            out.push_str("/\n");
        } else {
            out.push_str(&format!("{dir}/\n"));
        }
        for file in files.iter().take(10) {
            out.push_str(&format!("  {file}\n"));
        }
        if files.len() > 10 {
            out.push_str(&format!("  +{}\n", files.len() - 10));
        }
    }
    out
}

fn tree(input: &str) -> String {
    cap_lines(input, 200)
}

fn ls(input: &str) -> String {
    let lines: Vec<&str> = input.lines().collect();
    if lines.len() <= 40 {
        return input.to_string();
    }
    let mut out = lines[..40].join("\n");
    out.push_str(&format!("\n… +{} entries", lines.len() - 40));
    out
}

fn dedup_log(input: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut last: Option<(&str, usize)> = None;
    for line in input.lines() {
        match last {
            Some((seen, count)) if seen == line => last = Some((seen, count + 1)),
            Some((seen, count)) => {
                out.push(render(seen, count));
                last = Some((line, 1));
            }
            None => last = Some((line, 1)),
        }
    }
    if let Some((seen, count)) = last {
        out.push(render(seen, count));
    }
    if out.len() > 200 {
        let head = &out[..120];
        let tail = &out[out.len() - 60..];
        let cut = out.len() - head.len() - tail.len();
        let mut truncated = head.join("\n");
        truncated.push_str(&format!("\n… +{cut} lines truncated\n"));
        truncated.push_str(&tail.join("\n"));
        return truncated;
    }
    out.join("\n")
}

fn render(line: &str, count: usize) -> String {
    if count > 1 {
        format!("{line}  ×{count}")
    } else {
        line.to_string()
    }
}

fn smart_truncate(input: &str) -> String {
    let lines: Vec<&str> = input.lines().collect();
    if lines.len() < 250 {
        return input.to_string();
    }
    let head = &lines[..120];
    let tail = &lines[lines.len() - 60..];
    let cut = lines.len() - head.len() - tail.len();
    let mut out = head.join("\n");
    out.push_str(&format!("\n… +{cut} lines truncated\n"));
    out.push_str(&tail.join("\n"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rrouter_core::{ChatRequest, Message, Part};

    fn request_with(content: &str, is_error: bool) -> ChatRequest {
        let mut request = ChatRequest::new("claude/haiku");
        request.messages.push(Message {
            role: Role::Tool,
            parts: vec![Part::ToolResult {
                tool_use_id: "t1".into(),
                content: content.into(),
                is_error,
            }],
        });
        request
    }

    #[test]
    fn grep_results_are_grouped_and_capped() {
        let mut input = String::new();
        for line in 1..=40 {
            input.push_str(&format!(
                "src/main.rs:{line}:    let value = compute({line});\n"
            ));
        }
        let mut request = request_with(&input, false);
        let stats = compress_request(&mut request).expect("compressed");
        let text = match &request.messages[0].parts[0] {
            Part::ToolResult { content, .. } => content,
            _ => panic!("tool result"),
        };
        assert!(text.contains("40 matches in 1 files"));
        assert!(text.contains("+30"));
        assert!(stats.saved() > 0);
        assert!(stats.percent() > 50.0);
    }

    #[test]
    fn errors_small_and_unrecognised_are_untouched() {
        let big = "x".repeat(2000);
        let mut request = request_with(&big, true);
        assert!(
            compress_request(&mut request).is_none(),
            "errors are preserved"
        );

        let mut request = request_with("short output", false);
        assert!(
            compress_request(&mut request).is_none(),
            "small output is skipped"
        );
    }

    #[test]
    fn smart_truncate_keeps_head_and_tail() {
        let input = (0..400)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut request = request_with(&input, false);
        let stats = compress_request(&mut request).expect("compressed");
        let text = match &request.messages[0].parts[0] {
            Part::ToolResult { content, .. } => content,
            _ => panic!("tool result"),
        };
        assert_eq!(stats.filters, vec!["smart-truncate"]);
        assert!(text.contains("… +"));
        assert!(text.starts_with("line 0\n"));
        assert!(text.contains("line 399"));
        assert!(text.len() < input.len());
        assert!(stats.saved() > 0);
    }

    #[test]
    fn dedup_and_build_logs_collapse_repeats() {
        let input = (0..120)
            .map(|_| "warning: unused import".to_string())
            .chain((0..20).map(|n| format!("Compiling crate{n}")))
            .collect::<Vec<_>>()
            .join("\n");
        let mut request = request_with(&input, false);
        assert!(compress_request(&mut request).is_some());
        let text = match &request.messages[0].parts[0] {
            Part::ToolResult { content, .. } => content,
            _ => panic!("tool result"),
        };
        assert!(text.contains("×120"), "{text}");
    }

    #[test]
    fn build_output_preserves_order_counts_and_truncation() {
        let mut lines: Vec<String> = Vec::new();
        lines.push("Compiling alpha v0.1.0".to_string());
        lines.push("warning: first warning".to_string());
        for i in 0..198 {
            lines.push(format!("Compiling crate-{i:03} v0.1.0"));
        }
        lines.push("warning: first warning".to_string());
        lines.push("Compiling alpha v0.1.0".to_string());
        for i in 0..25 {
            lines.push(format!("Compiling extra-{i:03} v0.1.0"));
        }
        lines.push("Compiling extra-000 v0.1.0".to_string());
        lines.push("warning: first warning".to_string());

        let input = lines.join("\n");
        let output = build_output(&input);
        let out_lines: Vec<&str> = output.lines().collect();

        assert_eq!(out_lines.len(), 201);
        assert_eq!(out_lines[0], "Compiling alpha v0.1.0  ×2");
        assert_eq!(out_lines[1], "warning: first warning  ×3");
        assert_eq!(out_lines[2], "Compiling crate-000 v0.1.0");
        assert_eq!(out_lines[199], "Compiling crate-197 v0.1.0");
        assert_eq!(out_lines[200], "… +25 unique lines");

        assert_eq!(build_output(""), "");
        assert_eq!(
            build_output("Compiling solo v0.1.0"),
            "Compiling solo v0.1.0"
        );
    }

    #[test]
    fn build_output_handles_a_large_unique_log() {
        let input = (0..50_000)
            .map(|i| format!("Compiling crate-{i:05} v0.1.0"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut request = request_with(&input, false);
        let stats = compress_request(&mut request).expect("compressed");

        let text = match &request.messages[0].parts[0] {
            Part::ToolResult { content, .. } => content,
            _ => panic!("tool result"),
        };
        assert!(text.starts_with("Compiling crate-00000 v0.1.0\n"));
        assert!(text.ends_with("… +49800 unique lines"));
        assert_eq!(stats.filters, vec!["build-output"]);
        assert_eq!(stats.before, input.len());
        assert_eq!(stats.after, text.len());
        assert!(stats.after < stats.before, "50k lines must shrink");
    }

    #[test]
    fn short_json_payloads_are_untouched_and_long_json_uses_smart_truncate() {
        let mut short_json = String::from("[\n");
        for i in 0..20 {
            let comma = if i + 1 < 20 { "," } else { "" };
            short_json.push_str(&format!(
                "  {{\n    \"id\": {i},\n    \"status\": \"ok\",\n    \"status\": \"ok\",\n    \"status\": \"ok\"\n  }}{comma}\n"
            ));
        }
        short_json.push(']');
        assert!(short_json.len() >= MIN_COMPRESS_SIZE);
        assert!(short_json.lines().count() < 250);

        let mut request = request_with(&short_json, false);
        assert!(compress_request(&mut request).is_none());
        let text = match &request.messages[0].parts[0] {
            Part::ToolResult { content, .. } => content,
            _ => panic!("tool result"),
        };
        assert_eq!(text, &short_json);

        let mut long_json = String::from("[\n");
        for i in 0..80 {
            let comma = if i + 1 < 80 { "," } else { "" };
            long_json.push_str(&format!(
                "  {{\n    \"id\": {i},\n    \"status\": \"ok\",\n    \"status\": \"ok\",\n    \"status\": \"ok\"\n  }}{comma}\n"
            ));
        }
        long_json.push(']');
        assert!(long_json.lines().count() >= 250);

        let mut request = request_with(&long_json, false);
        let stats = compress_request(&mut request).expect("compressed");
        assert_eq!(stats.filters, vec!["smart-truncate"]);
        let text = match &request.messages[0].parts[0] {
            Part::ToolResult { content, .. } => content,
            _ => panic!("tool result"),
        };
        assert!(text.contains("\"id\": 0"));
        assert!(text.contains("\"id\": 79"));
        assert!(!text.contains("×"));
    }

    #[test]
    fn trivial_repeated_braces_and_blank_lines_do_not_trigger_dedup() {
        let mut source = String::new();
        for i in 0..25 {
            source.push_str(&format!(
                "fn handler_{i}() {{\n    if true {{\n        let x = {i};\n    }}\n    }}\n    }}\n\n\n\n"
            ));
        }
        assert!(source.len() >= MIN_COMPRESS_SIZE);
        assert!(source.lines().count() < 250);

        let mut request = request_with(&source, false);
        assert!(compress_request(&mut request).is_none());
    }

    #[test]
    fn cut_debug_names_the_id_and_length_never_the_text() {
        let cut = Cut {
            id: "0123456789abcdef0123456789abcdef".to_string(),
            text: "secret tool output".to_string(),
        };
        let shown = format!("{cut:?}");
        assert!(
            shown.contains("0123456789abcdef0123456789abcdef"),
            "{shown}"
        );
        assert!(shown.contains("bytes: 18"), "{shown}");
        assert!(!shown.contains("secret"), "{shown}");
        let stats = Stats {
            cuts: vec![cut],
            ..Default::default()
        };
        assert!(!format!("{stats:?}").contains("secret"));
    }

    #[test]
    fn dedup_log_keeps_head_and_tail() {
        let mut lines: Vec<String> = Vec::new();
        for _ in 0..10 {
            lines.push("INFO heartbeat ok".to_string());
        }
        for i in 0..260 {
            lines.push(format!("event {i}"));
        }
        lines.push("SUMMARY: 1 failed, 259 passed".to_string());
        let input = lines.join("\n");

        let mut request = request_with(&input, false);
        let stats = compress_request(&mut request).expect("compressed");
        assert_eq!(stats.filters, vec!["dedup-log"]);
        let text = match &request.messages[0].parts[0] {
            Part::ToolResult { content, .. } => content,
            _ => panic!("tool result"),
        };
        assert!(text.starts_with("INFO heartbeat ok  ×10\n"));
        assert!(text.contains("… +"));
        assert!(text.contains("lines truncated"));
        assert!(text.ends_with("SUMMARY: 1 failed, 259 passed"));
        assert!(stats.saved() > 0);
    }

    #[test]
    fn find_emits_basenames_with_positive_savings_and_handles_root_paths() {
        let mut paths: Vec<String> = (0..12)
            .map(|i| format!("crates/rrouter-gateway/src/routes/handler_module_{i}.rs"))
            .collect();
        paths.push("/hosts".to_string());
        paths.push("/etc/hosts".to_string());
        let input = paths.join("\n");
        assert!(input.len() >= MIN_COMPRESS_SIZE);

        let mut request = request_with(&input, false);
        let stats = compress_request(&mut request).expect("compressed");
        assert_eq!(stats.filters, vec!["find"]);
        assert!(stats.saved() > 0);
        let text = match &request.messages[0].parts[0] {
            Part::ToolResult { content, .. } => content,
            _ => panic!("tool result"),
        };
        assert!(text.contains("crates/rrouter-gateway/src/routes/\n"));
        assert!(text.contains("  handler_module_0.rs\n"));
        assert!(!text.contains("  crates/rrouter-gateway/src/routes/handler_module_0.rs"));
        assert!(text.contains("/\n  hosts\n"));
        assert!(text.contains("/etc/\n  hosts\n"));
        assert!(!text.contains("//\n"));
    }

    #[test]
    fn build_output_preserves_order_and_scales_linearly() {
        let mut lines = vec![
            "Compiling app v0.1.0".to_string(),
            "warning: alpha".to_string(),
            "warning: beta".to_string(),
            "warning: alpha".to_string(),
            "warning: gamma".to_string(),
            "warning: beta".to_string(),
            "warning: alpha".to_string(),
        ];
        for i in 0..5000 {
            lines.push(format!("Compiling crate_{i} v0.1.0"));
        }
        let input = lines.join("\n");

        let mut request = request_with(&input, false);
        let stats = compress_request(&mut request).expect("compressed");
        assert_eq!(stats.filters, vec!["build-output"]);
        let text = match &request.messages[0].parts[0] {
            Part::ToolResult { content, .. } => content,
            _ => panic!("tool result"),
        };
        let out_lines: Vec<&str> = text.lines().collect();
        assert_eq!(out_lines[0], "Compiling app v0.1.0");
        assert_eq!(out_lines[1], "warning: alpha  ×3");
        assert_eq!(out_lines[2], "warning: beta  ×2");
        assert_eq!(out_lines[3], "warning: gamma");
        assert_eq!(out_lines[4], "Compiling crate_0 v0.1.0");
        assert!(text.ends_with("… +4804 unique lines"));
    }

    #[test]
    fn openai_tool_dedup_replaces_later_duplicate_with_compact_stub() {
        let mut payload = String::new();
        let line = "pub fn sample_function_body_line(arg: usize) -> usize { arg + 1 }\n";
        while payload.len() + line.len() <= 17_483 {
            payload.push_str(line);
        }
        while payload.len() < 17_483 {
            payload.push('x');
        }
        assert_eq!(payload.len(), 17_483);

        let mut body = serde_json::json!({
            "model": "gpt-4.1",
            "messages": [
                {"role": "user", "content": "read file"},
                {"role": "tool", "tool_call_id": "file_read_1", "content": payload},
                {"role": "assistant", "content": "ok"},
                {"role": "user", "content": "read again"},
                {"role": "tool", "tool_call_id": "file_read_2_dup", "content": payload}
            ]
        });

        let stats = compress_source(&mut body, Dialect::OpenAiChat).expect("compressed");
        let first = body["messages"][1]["content"].as_str().expect("first");
        let second = body["messages"][4]["content"].as_str().expect("second");

        assert!(first.contains("pub fn sample_function_body_line"));
        assert!(second.len() < 200, "stub too large: {}", second.len());
        assert!(second.contains("file_read_1"), "{second}");
        assert!(second.contains("17483"), "{second}");
        assert_eq!(stats.dedup_hits, 1);
        assert!(stats.filters.contains(&CROSS_TURN_DEDUP_FILTER));
        assert!(stats.saved() > 17_000);
    }

    #[test]
    fn responses_function_call_output_deduplicates_chronologically() {
        let payload = "alpha beta gamma delta epsilon\n".repeat(40);
        let mut body = serde_json::json!({
            "model": "gpt-4.1",
            "input": [
                {"type": "message", "role": "user", "content": "run"},
                {"type": "function_call_output", "call_id": "call_1", "output": payload},
                {"type": "function_call_output", "call_id": "call_2", "output": payload}
            ]
        });

        let stats = compress_source(&mut body, Dialect::OpenAiResponses).expect("compressed");
        let second = body["input"][2]["output"].as_str().expect("second output");
        assert!(second.len() < 200);
        assert!(second.contains("call_1"), "{second}");
        assert!(second.contains(&payload.len().to_string()), "{second}");
        assert_eq!(stats.dedup_hits, 1);
        assert!(stats.filters.contains(&CROSS_TURN_DEDUP_FILTER));
    }

    #[test]
    fn anthropic_tool_result_dedup_and_cache_control_preservation() {
        let payload = (0..40)
            .map(|n| format!("src/lib.rs:{n}:    let item = value({n});"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut body = serde_json::json!({
            "model": "claude-sonnet-4",
            "messages": [
                {
                    "role": "user",
                    "content": [
                        {
                            "type": "tool_result",
                            "tool_use_id": "tu_pinned",
                            "cache_control": {"type": "ephemeral"},
                            "content": payload
                        }
                    ]
                },
                {
                    "role": "assistant",
                    "content": [{"type": "text", "text": "noted"}]
                },
                {
                    "role": "user",
                    "content": [
                        {
                            "type": "tool_result",
                            "tool_use_id": "tu_repeat_unmarked",
                            "content": payload
                        },
                        {
                            "type": "tool_result",
                            "tool_use_id": "tu_repeat_marked",
                            "content": [
                                {
                                    "type": "text",
                                    "text": payload,
                                    "cache_control": {"type": "ephemeral"}
                                }
                            ]
                        }
                    ]
                }
            ]
        });

        let stats = compress_source(&mut body, Dialect::AnthropicMessages).expect("compressed");
        assert_eq!(
            body["messages"][0]["content"][0]["content"].as_str(),
            Some(payload.as_str()),
            "cache_control tool_result must remain byte-identical"
        );
        let unmarked = body["messages"][2]["content"][0]["content"]
            .as_str()
            .expect("unmarked");
        assert!(unmarked.contains("tu_pinned"), "{unmarked}");
        assert!(unmarked.len() < 200);
        assert_eq!(
            body["messages"][2]["content"][1]["content"][0]["text"].as_str(),
            Some(payload.as_str()),
            "cache_control inner text part must remain byte-identical"
        );
        assert_eq!(stats.dedup_hits, 1);
        assert!(stats.filters.contains(&CROSS_TURN_DEDUP_FILTER));
    }

    #[test]
    fn error_and_small_tool_outputs_are_never_deduped() {
        let big_err = "error line detail\n".repeat(60);
        let small = "short ok output";
        let mut body = serde_json::json!({
            "model": "claude-sonnet-4",
            "messages": [
                {
                    "role": "user",
                    "content": [
                        {"type": "tool_result", "tool_use_id": "e1", "is_error": true, "content": big_err},
                        {"type": "tool_result", "tool_use_id": "s1", "content": small}
                    ]
                },
                {
                    "role": "user",
                    "content": [
                        {"type": "tool_result", "tool_use_id": "e2", "is_error": true, "content": big_err},
                        {"type": "tool_result", "tool_use_id": "s2", "content": small}
                    ]
                }
            ]
        });

        assert!(compress_source(&mut body, Dialect::AnthropicMessages).is_none());
        assert_eq!(
            body["messages"][0]["content"][0]["content"].as_str(),
            Some(big_err.as_str())
        );
        assert_eq!(
            body["messages"][1]["content"][0]["content"].as_str(),
            Some(big_err.as_str())
        );
        assert_eq!(
            body["messages"][1]["content"][1]["content"].as_str(),
            Some(small)
        );
    }

    #[test]
    fn disabled_prefix_is_frozen_and_indexed_for_later_enabled_turns() {
        let payload = (0..40)
            .map(|n| format!("src/main.rs:{n}:    let v = {n};"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut body = serde_json::json!({
            "model": "gpt-4.1",
            "messages": [
                {"role": "user", "content": "search"},
                {"role": "tool", "tool_call_id": "t1", "content": payload},
                {"role": "assistant", "content": "done"},
                {"role": "tool", "tool_call_id": "t2", "content": payload}
            ]
        });

        let segments = [PolicySegment {
            end: 2,
            policy: Policy::OFF,
        }];
        let stats = compress_source_with_policy(
            &mut body,
            Dialect::OpenAiChat,
            &segments,
            Policy::RTK_ONLY,
        )
        .expect("compressed");
        assert_eq!(
            body["messages"][1]["content"].as_str(),
            Some(payload.as_str()),
            "prefix message before watermark must stay untouched"
        );
        let later = body["messages"][3]["content"].as_str().expect("later");
        assert!(later.contains("t1"), "{later}");
        assert!(later.len() < 200);
        assert_eq!(stats.dedup_hits, 1);
        assert_eq!(stats.filters, vec![CROSS_TURN_DEDUP_FILTER]);
    }

    #[test]
    fn prefix_digest_is_stable_across_appends_and_sensitive_to_edits() {
        let turn1 = serde_json::json!({
            "messages": [
                {"role": "user", "content": "hello"},
                {"role": "tool", "tool_call_id": "t1", "content": "raw"}
            ]
        });
        let turn2 = serde_json::json!({
            "messages": [
                {"role": "user", "content": "hello"},
                {"role": "tool", "tool_call_id": "t1", "content": "raw"},
                {"role": "assistant", "content": "hi"}
            ]
        });
        let edited = serde_json::json!({
            "messages": [
                {"role": "user", "content": "hello edited"},
                {"role": "tool", "tool_call_id": "t1", "content": "raw"},
                {"role": "assistant", "content": "hi"}
            ]
        });
        assert_eq!(history_len(&turn1), 2);
        assert_eq!(prefix_digest(&turn1, 2), prefix_digest(&turn2, 2));
        assert_ne!(prefix_digest(&turn1, 2), prefix_digest(&edited, 2));
    }
}
