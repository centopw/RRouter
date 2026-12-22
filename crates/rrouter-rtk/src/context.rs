use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

use rrouter_core::Dialect;
use serde_json::Value;

const CHUNK_BYTES: usize = 512;
const DIAGNOSTICS: &str =
    "error errors fail failed failure panic panicked exception traceback warning fatal";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ContextLevel {
    Gentle = 0,
    Balanced = 1,
    Aggressive = 2,
}

impl ContextLevel {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "gentle" => Some(Self::Gentle),
            "balanced" => Some(Self::Balanced),
            "aggressive" => Some(Self::Aggressive),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gentle => "gentle",
            Self::Balanced => "balanced",
            Self::Aggressive => "aggressive",
        }
    }

    pub fn trigger_bytes(self) -> usize {
        match self {
            Self::Gentle => 16384,
            Self::Balanced => 8192,
            Self::Aggressive => 4096,
        }
    }

    pub fn budget_bytes(self) -> usize {
        match self {
            Self::Gentle => 8192,
            Self::Balanced => 4096,
            Self::Aggressive => 1024,
        }
    }
}

pub(super) type Calls<'a> = HashMap<&'a str, &'a Value>;

pub(super) fn index_message<'a>(calls: &mut Calls<'a>, message: &'a Value, dialect: Dialect) {
    let blocks = match dialect {
        Dialect::OpenAiChat => message["tool_calls"].as_array(),
        Dialect::AnthropicMessages => message["content"].as_array(),
        _ => None,
    };
    for block in blocks.into_iter().flatten() {
        let Some(id) = block["id"].as_str() else {
            continue;
        };
        if dialect == Dialect::OpenAiChat {
            calls.insert(id, &block["function"]);
        } else if block["type"] == "tool_use" {
            calls.insert(id, block);
        }
    }
}

fn tokens(lowercase: &str) -> impl Iterator<Item = &str> {
    lowercase
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|token| token.chars().nth(2).is_some())
}

fn add_terms(terms: &mut HashSet<String>, text: &str) {
    terms.extend(tokens(&text.to_lowercase()).map(str::to_owned));
}

fn add_arguments(terms: &mut HashSet<String>, value: &Value) {
    match value {
        Value::String(s) => add_terms(terms, s),
        Value::Array(values) => values.iter().for_each(|v| add_arguments(terms, v)),
        Value::Object(values) => values.values().for_each(|v| add_arguments(terms, v)),
        _ => {}
    }
}

fn preview(name: &str, args: &Value) -> String {
    let detail = [
        "command",
        "file_path",
        "path",
        "pattern",
        "query",
        "url",
        "description",
    ]
    .into_iter()
    .filter_map(|key| args[key].as_str())
    .find(|s| !s.trim().is_empty());
    let mut out = name.to_string();
    if let Some(detail) = detail {
        out.push_str(": ");
        out.push_str(detail);
    }
    out.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(60)
        .collect()
}

fn chunks(mut text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    while text.len() > CHUNK_BYTES {
        let window = &text[..text.floor_char_boundary(CHUNK_BYTES)];
        let end = window.rfind('\n').map_or(window.len(), |i| i + 1);
        out.push(&text[..end]);
        text = &text[end..];
    }
    out.push(text);
    out
}

fn rank(chunks: &[&str], terms: &HashSet<String>) -> Vec<(usize, f64)> {
    let mut document_frequency = HashMap::new();
    let mut docs = Vec::with_capacity(chunks.len());
    let mut total = 0;
    for chunk in chunks {
        let mut frequencies = BTreeMap::new();
        let mut len = 0;
        for token in tokens(&chunk.to_lowercase()) {
            len += 1;
            if let Some(term) = terms.get(token) {
                *frequencies.entry(term).or_insert(0) += 1;
            }
        }
        for &term in frequencies.keys() {
            *document_frequency.entry(term).or_insert(0) += 1;
        }
        total += len;
        docs.push((len, frequencies));
    }
    if document_frequency.is_empty() {
        return Vec::new();
    }
    let n = chunks.len() as f64;
    let average = total as f64 / n;
    let mut ranked = Vec::new();
    for (i, (len, frequencies)) in docs.into_iter().enumerate() {
        let norm = 1.2 * (1.0 - 0.75 + 0.75 * len as f64 / average);
        let mut score = 0.0;
        for (term, frequency) in frequencies {
            let df = document_frequency[term] as f64;
            let idf = ((n + 1.0) / (df + 0.5)).ln();
            let tf = frequency as f64;
            score += idf * tf * 2.2 / (tf + norm);
        }
        if score > 0.0 {
            ranked.push((i, score));
        }
    }
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    ranked
}

fn short_hex(bytes: [u8; 32]) -> String {
    let mut out = String::with_capacity(32);
    for byte in &bytes[..16] {
        write!(out, "{byte:02x}").unwrap();
    }
    out
}

pub(super) fn ranked_spans(text: &str, query: &str) -> Vec<(usize, usize)> {
    let mut terms = HashSet::new();
    add_terms(&mut terms, query);
    let chunks = chunks(text);
    let mut starts = Vec::with_capacity(chunks.len());
    let mut at = 0;
    for chunk in &chunks {
        starts.push(at);
        at += chunk.len();
    }
    rank(&chunks, &terms)
        .into_iter()
        .map(|(i, _)| (starts[i], starts[i] + chunks[i].len()))
        .collect()
}

fn gap_cost(
    chunks: &[&str],
    starts: &[usize],
    newlines: &[usize],
    from: usize,
    to: usize,
) -> usize {
    if to <= from + 1 {
        return 0;
    }
    let region_start = starts[from + 1];
    let region_end = starts[to];
    let mut omitted = newlines[to] - newlines[from + 1];
    if region_start < region_end && !chunks[to - 1].ends_with('\n') {
        omitted += 1;
    }
    let mut digits = 1;
    let mut value = omitted;
    while value >= 10 {
        value /= 10;
        digits += 1;
    }
    let marker = "[... ".len() + digits + " lines omitted ...]\n".len();
    marker + usize::from(!chunks[from].ends_with('\n'))
}

fn select(chunks: &[&str], terms: &HashSet<String>, budget: usize) -> (Vec<bool>, usize) {
    let count = chunks.len();
    let last = count - 1;
    let mut starts = Vec::with_capacity(count + 1);
    let mut newlines = Vec::with_capacity(count + 1);
    starts.push(0);
    newlines.push(0);
    for chunk in chunks {
        starts.push(starts[starts.len() - 1] + chunk.len());
        newlines.push(newlines[newlines.len() - 1] + chunk.bytes().filter(|b| *b == b'\n').count());
    }
    let mut selected = vec![false; count];
    let mut kept = 0;
    let mut picked = std::collections::BTreeSet::new();
    let mut keep_anchor = |i: usize| {
        if !selected[i] && kept + chunks[i].len() <= budget {
            selected[i] = true;
            picked.insert(i);
            kept += chunks[i].len();
        }
    };
    keep_anchor(0);
    keep_anchor(last);
    let mut spent = kept;
    let mut previous = None;
    for &i in &picked {
        if let Some(p) = previous {
            spent += gap_cost(chunks, &starts, &newlines, p, i);
        }
        previous = Some(i);
    }
    let ranked = rank(chunks, terms);
    let fallback = ranked.iter().all(|&(i, _)| selected[i]);
    let mut keep = |i: usize| {
        if selected[i] {
            return;
        }
        let before = picked.range(..i).next_back().copied();
        let after = picked.range(i + 1..).next().copied();
        let old = match (before, after) {
            (Some(p), Some(a)) => gap_cost(chunks, &starts, &newlines, p, a),
            _ => 0,
        };
        let new = before.map_or(0, |p| gap_cost(chunks, &starts, &newlines, p, i))
            + after.map_or(0, |a| gap_cost(chunks, &starts, &newlines, i, a));
        let next = spent - old + new + chunks[i].len();
        if next > budget {
            return;
        }
        selected[i] = true;
        picked.insert(i);
        spent = next;
        kept += chunks[i].len();
    };
    if fallback {
        let mut middle = 1..last;
        while let Some(i) = middle.next() {
            keep(i);
            if let Some(j) = middle.next_back() {
                keep(j);
            }
        }
    } else {
        for (i, _) in ranked {
            keep(i);
        }
    }
    (selected, kept)
}

pub(super) fn cut(
    text: &str,
    level: ContextLevel,
    call: Option<&Value>,
) -> Option<(String, String)> {
    if text.len() <= level.trigger_bytes() {
        return None;
    }
    let call = call.unwrap_or(&Value::Null);
    let name = call["name"].as_str();
    let parsed = call["arguments"]
        .as_str()
        .and_then(|s| serde_json::from_str(s).ok());
    let args = parsed
        .as_ref()
        .or_else(|| call.get("input"))
        .unwrap_or(&call["arguments"]);
    if ["offset", "limit", "view_range"]
        .iter()
        .any(|key| args.get(key).is_some_and(|v| !v.is_null()))
    {
        return None;
    }
    let mut terms = HashSet::new();
    add_terms(&mut terms, DIAGNOSTICS);
    add_terms(&mut terms, name.unwrap_or_default());
    add_arguments(&mut terms, args);
    let chunks = chunks(text);
    let (selected, kept) = select(&chunks, &terms, level.budget_bytes());
    let mut out = String::with_capacity(kept);
    let mut start = 0;
    let mut last_end = 0;
    for (chunk, keep) in chunks.into_iter().zip(selected) {
        if keep {
            if start > last_end {
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                let omitted = text[last_end..start].lines().count();
                writeln!(out, "[... {omitted} lines omitted ...]").unwrap();
            }
            out.push_str(chunk);
            last_end = start + chunk.len();
        }
        start += chunk.len();
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    let total = text.len();
    let preview = preview(name.unwrap_or("this tool call"), args);
    let id = short_hex(crate::sha256_bytes(text));
    write!(out, "[context-mode: kept {kept} of {total} bytes, the parts most relevant to \"{preview}\". Full text for about an hour: GET /v1/context/{id}?q=<words> or ?offset=<line> on this API with the same key. Otherwise re-run the tool with a narrower filter or range.]").unwrap();
    (out.len() < total).then_some((out, id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compress_source, compress_source_with_policy, Cut, Policy, PolicySegment};
    use serde_json::json;
    use sha2::{Digest, Sha256};

    fn content_id(text: &str) -> String {
        let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        digest[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn marker(id: &str, kept: usize, total: usize, preview: &str) -> String {
        format!("[context-mode: kept {kept} of {total} bytes, the parts most relevant to \"{preview}\". Full text for about an hour: GET /v1/context/{id}?q=<words> or ?offset=<line> on this API with the same key. Otherwise re-run the tool with a narrower filter or range.]")
    }

    const CONTEXT_ONLY: Policy = Policy {
        rtk: false,
        context: Some(ContextLevel::Balanced),
    };

    fn payload() -> String {
        (0..20)
            .map(|i| {
                let label = match i {
                    0 => "HEAD",
                    7 => "needle_one",
                    9 => "PANICKED",
                    11 => "nested_term",
                    19 => "TAIL",
                    _ => "unrelated",
                };
                format!("{i:02} {label:<496}\n")
            })
            .collect()
    }

    #[test]
    fn level_names_are_exact_and_triggers_are_exclusive() {
        for (name, level, trigger, budget) in [
            ("gentle", ContextLevel::Gentle, 16384, 8192),
            ("balanced", ContextLevel::Balanced, 8192, 4096),
            ("aggressive", ContextLevel::Aggressive, 4096, 1024),
        ] {
            assert_eq!(ContextLevel::parse(name), Some(level));
            assert_eq!(level.as_str(), name);
            assert_eq!(level.trigger_bytes(), trigger);
            assert_eq!(level.budget_bytes(), budget);
            assert!(cut(&"a".repeat(trigger - 1), level, None).is_none());
            assert!(cut(&"a".repeat(trigger), level, None).is_none());
            assert!(cut(&"a".repeat(trigger + 1), level, None).is_some());
        }
        for invalid in ["", "invalid", "Gentle", "balanced ", " AGGRESSIVE"] {
            assert_eq!(ContextLevel::parse(invalid), None);
        }
    }

    #[test]
    fn context_only_matches_the_originating_call_in_all_dialects_deterministically() {
        let args = json!({"command": "", "query": "NEEDLE_ONE", "flags": [{"tag": "nested_term"}]});
        let text = payload();
        let cases = [
            (
                Dialect::OpenAiChat,
                json!({"messages": [
                    {"role":"assistant", "tool_calls":[
                        {"id":"a","function":{"name":"search","arguments":args.to_string()}},
                        {"id":"b","function":{"name":"read","arguments":"{}"}}
                    ]},
                    {"role":"tool","tool_call_id":"a","content":text}
                ]}),
                "/messages/1/content",
            ),
            (
                Dialect::AnthropicMessages,
                json!({"messages": [
                    {"role":"assistant","content":[{"type":"tool_use","id":"a","name":"search","input":args}]},
                    {"role":"user","content":[{"type":"tool_result","tool_use_id":"a","content":[{"type":"text","text":text}]}]}
                ]}),
                "/messages/1/content/0/content/0/text",
            ),
            (
                Dialect::OpenAiResponses,
                json!({"input": [
                    {"type":"function_call","call_id":"a","name":"search","arguments":args.to_string()},
                    {"type":"function_call_output","call_id":"a","output":[{"type":"input_text","text":text}]}
                ]}),
                "/input/1/output/0/text",
            ),
        ];
        for (dialect, mut body, path) in cases {
            let mut again = body.clone();
            let stats = compress_source_with_policy(&mut body, dialect, &[], CONTEXT_ONLY).unwrap();
            let out = body.pointer(path).unwrap().as_str().unwrap();
            assert!(out.starts_with("00 HEAD"));
            assert!(out.contains("[... 6 lines omitted ...]\n07 needle_one"));
            assert!(out.contains("09 PANICKED"));
            assert!(out.contains("11 nested_term"));
            assert!(out.contains("19 TAIL"));
            assert!(!out.contains("unrelated"));
            let id = content_id(&text);
            assert!(out.ends_with(&format!(
                "\n{}",
                marker(&id, 2500, 10000, "search: NEEDLE_ONE")
            )));
            assert_eq!((stats.before, stats.after, stats.hits), (0, 0, 0));
            assert_eq!(stats.context_hits, 1);
            assert_eq!(stats.context_before, text.len());
            assert_eq!(stats.context_after, out.len());
            assert_eq!(
                stats.cuts,
                [Cut {
                    id: id.clone(),
                    text: text.clone()
                }]
            );
            let again_stats =
                compress_source_with_policy(&mut again, dialect, &[], CONTEXT_ONLY).unwrap();
            assert_eq!(again_stats.cuts, stats.cuts);
            assert_eq!(
                serde_json::to_vec(&body).unwrap(),
                serde_json::to_vec(&again).unwrap()
            );
        }
    }

    #[test]
    fn marker_names_the_content_id_of_the_text_it_cut() {
        let text = payload();
        let call =
            json!({"id":"a","function":{"name":"search","arguments":"{\"query\":\"needle_one\"}"}});
        let body = json!({"messages": [
            {"role":"assistant","content":null,"tool_calls":[call.clone()]},
            {"role":"tool","tool_call_id":"a","content":text}
        ]});
        let mut body = body;
        let stats = compress_source_with_policy(&mut body, Dialect::OpenAiChat, &[], CONTEXT_ONLY)
            .expect("context mode cuts");
        let out = body["messages"][1]["content"].as_str().expect("excerpt");
        let id = content_id(&text);
        assert_eq!(id.len(), 32);
        assert!(
            id.chars()
                .all(|c| c.is_ascii_digit() || c.is_ascii_lowercase()),
            "{id}"
        );
        assert!(
            out.contains(&format!("GET /v1/context/{id}?q=<words> or ?offset=<line>")),
            "{out}"
        );
        assert!(
            out.contains("on this API with the same key. Otherwise re-run the tool"),
            "{out}"
        );
        assert!(
            out.len() < text.len(),
            "the marker must leave the cut smaller"
        );
        assert_eq!(stats.cuts.len(), 1);
        let cut = &stats.cuts[0];
        assert_eq!(cut.id, id);
        assert_eq!(cut.text, text);
    }

    #[test]
    fn different_texts_get_different_ids_and_no_cut_means_no_id() {
        let first = payload();
        let second = first.replace("needle_one", "needle_two");
        assert_ne!(content_id(&first), content_id(&second));
        let mut body = json!({"messages": [
            {"role":"assistant","content":null,"tool_calls":[{"id":"a","function":{"name":"search","arguments":"{}"}}]},
            {"role":"tool","tool_call_id":"a","content":second}
        ]});
        let stats = compress_source_with_policy(&mut body, Dialect::OpenAiChat, &[], CONTEXT_ONLY)
            .expect("context mode cuts");
        assert_eq!(stats.cuts.len(), 1);
        assert_eq!(stats.cuts[0].id, content_id(&stats.cuts[0].text));
        assert_ne!(stats.cuts[0].id, content_id(&first));

        let mut small = json!({"messages": [
            {"role":"assistant","content":null,"tool_calls":[{"id":"a","function":{"name":"read","arguments":"{\"path\":\"big.log\"}"}}]},
            {"role":"tool","tool_call_id":"a","content":"x".repeat(8192)}
        ]});
        assert!(
            compress_source_with_policy(&mut small, Dialect::OpenAiChat, &[], CONTEXT_ONLY)
                .is_none()
        );
        assert_eq!(small["messages"][1]["content"], "x".repeat(8192));
    }

    #[test]
    fn ranked_spans_are_document_offsets_of_matching_chunks() {
        let text = payload();
        let spans = ranked_spans(&text, "needle_one");
        assert!(!spans.is_empty());
        for (start, end) in &spans {
            assert!(start < end && *end <= text.len());
            assert!(text[*start..*end].contains("needle_one"), "{start}..{end}");
        }
        assert!(ranked_spans(&text, "absentterm").is_empty());
    }

    #[test]
    fn below_trigger_is_untouched() {
        let mut body = serde_json::json!({"messages": [
            {"role":"assistant","tool_calls":[
                {"id":"a","function":{"name":"read","arguments":"{\"path\":\"big.log\"}"}}
            ]},
            {"role":"tool","tool_call_id":"a","content":"x".repeat(8192)}
        ]});
        let original = body.clone();
        assert!(
            compress_source_with_policy(&mut body, Dialect::OpenAiChat, &[], CONTEXT_ONLY)
                .is_none()
        );
        assert_eq!(body, original);
    }

    #[test]
    fn ranged_reads_errors_and_cache_breakpoints_are_untouched() {
        let text = payload();
        for key in ["limit", "offset", "view_range"] {
            let mut body = json!({"messages": [
                {"role":"assistant","content":[{"type":"tool_use","id":"a","name":"read","input":{(key):0}}]},
                {"role":"user","content":[
                    {"type":"tool_result","tool_use_id":"a","content":text},
                    {"type":"tool_result","is_error":true,"content":text},
                    {"type":"tool_result","cache_control":{},"content":text},
                    {"type":"tool_result","content":[{"type":"text","cache_control":{},"text":text}]}
                ]},
                {"role":"user","cache_control":{},"content":[{"type":"tool_result","content":text}]}
            ]});
            let original = body.clone();
            assert!(compress_source_with_policy(
                &mut body,
                Dialect::AnthropicMessages,
                &[],
                CONTEXT_ONLY
            )
            .is_none());
            assert_eq!(body, original);
        }
    }

    #[test]
    fn context_sees_rtk_output_including_skips_and_dedup_markers() {
        let text: String = (0..300)
            .map(|i| format!("record {i:03} {}\n", "x".repeat(60)))
            .collect();
        let mut body = json!({"messages": [
            {"role":"tool","tool_call_id":"a","content":text},
            {"role":"tool","tool_call_id":"b","content":text},
            {"role":"tool","content":"short"}
        ]});
        let mut rtk_only = body.clone();
        let intermediate = compress_source(&mut rtk_only, Dialect::OpenAiChat).unwrap();
        let both = Policy {
            rtk: true,
            ..CONTEXT_ONLY
        };
        let stats = compress_source_with_policy(&mut body, Dialect::OpenAiChat, &[], both).unwrap();
        assert_eq!(
            (stats.hits, stats.dedup_hits, stats.context_hits),
            (2, 1, 1)
        );
        assert_eq!(stats.after, intermediate.after);
        assert_eq!(stats.context_before, stats.after);
        assert_eq!(
            stats.context_after,
            body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["content"].as_str().unwrap().len())
                .sum::<usize>()
        );
        assert_eq!(
            body["messages"].as_array().unwrap()[1..],
            rtk_only["messages"].as_array().unwrap()[1..]
        );
    }

    #[test]
    fn context_prefix_replays_unchanged_and_indexes_original_text_for_rtk() {
        let text = payload();
        let mut body = json!({"input":[
            {"type":"function_call","call_id":"a","name":"search","arguments":"broken:needle_one"},
            {"type":"function_call_output","call_id":"a","output":text}
        ]});
        let mut first = body.clone();
        compress_source_with_policy(&mut first, Dialect::OpenAiResponses, &[], CONTEXT_ONLY)
            .unwrap();
        assert!(first["input"][1]["output"]
            .as_str()
            .unwrap()
            .contains("07 needle_one"));
        body["input"].as_array_mut().unwrap().extend([
            json!({"type":"function_call","call_id":"a","name":"read","arguments":"{\"limit\":1}"}),
            json!({"type":"function_call_output","call_id":"a","output":text}),
        ]);
        let prefix = [PolicySegment {
            end: 2,
            policy: CONTEXT_ONLY,
        }];
        let stats = compress_source_with_policy(
            &mut body,
            Dialect::OpenAiResponses,
            &prefix,
            Policy::RTK_ONLY,
        )
        .unwrap();
        assert_eq!(body["input"][1], first["input"][1]);
        assert_eq!((stats.context_hits, stats.dedup_hits), (1, 1));
        assert!(body["input"][3]["output"]
            .as_str()
            .unwrap()
            .contains("earlier tool result a"));
    }

    #[test]
    fn fallback_alternates_and_preserves_unicode_and_line_boundaries() {
        let text: String = (0..20)
            .map(|i| format!("{i:02}{}\n", "界".repeat(165)))
            .collect();
        let out = cut(&text, ContextLevel::Balanced, None).unwrap().0;
        assert!(out.contains("[... 12 lines omitted ...]\n16界"));
        assert!(out.contains("03界"));
        assert!(
            out.contains("kept 3984 of 9960 bytes, the parts most relevant to \"this tool call\"")
        );
        let line = "界".repeat(3000);
        let pieces = chunks(&line);
        assert!(pieces.iter().all(|s| s.len() <= 512));
        assert_eq!(pieces.concat(), line);
        assert_eq!(
            preview("read", &json!({"path": "界".repeat(70)})),
            format!("read: {}", "界".repeat(54))
        );
    }

    #[test]
    fn fallback_fills_budget_when_only_anchors_match() {
        let owned: Vec<String> = (0..10)
            .map(|i| {
                if i == 0 {
                    "alpha000\n".to_string()
                } else {
                    format!("filler{i:02}\n")
                }
            })
            .collect();
        let chunks: Vec<&str> = owned.iter().map(String::as_str).collect();
        let terms = HashSet::from(["alpha000".to_owned()]);
        let (selected, kept) = select(&chunks, &terms, 100);
        assert!(selected[1] && selected[2] && selected[7]);
        assert_eq!(
            selected,
            [true, true, true, true, false, false, true, true, true, true]
        );
        assert_eq!(kept, 72);
    }

    #[test]
    fn ranged_exemption_ignores_null_bounds() {
        let text = payload();
        let full = json!({
            "name": "read",
            "arguments": json!({"file_path": "huge.rs", "offset": null, "limit": null}).to_string()
        });
        assert!(cut(&text, ContextLevel::Balanced, Some(&full)).is_some());
        for key in ["offset", "limit", "view_range"] {
            let null_call = json!({
                "name": "read",
                "arguments": json!({"file_path": "huge.rs", (key): null}).to_string()
            });
            assert!(
                cut(&text, ContextLevel::Balanced, Some(&null_call)).is_some(),
                "{key} null"
            );
            let bounded_call = json!({
                "name": "read",
                "arguments": json!({"file_path": "huge.rs", (key): 1}).to_string()
            });
            assert!(
                cut(&text, ContextLevel::Balanced, Some(&bounded_call)).is_none(),
                "{key} set"
            );
        }
    }

    #[test]
    fn omission_markers_count_against_the_budget() {
        let text: String = (0..500)
            .map(|_| format!("{}\nerr\n", "a".repeat(512)))
            .collect();
        let out = cut(&text, ContextLevel::Balanced, None).unwrap().0;
        let footer = out.lines().last().expect("footer");
        assert!(
            out.len() - footer.len() <= ContextLevel::Balanced.budget_bytes() + 1,
            "{} bytes before the footer",
            out.len() - footer.len()
        );
        assert!(out.starts_with(&"a".repeat(512)));
        assert!(out.contains("lines omitted ...]"));
    }

    #[test]
    fn preview_collapses_whitespace_and_keeps_marker_on_one_line() {
        let args = json!({"command": "cd /repo\n   cargo\ttest"});
        assert_eq!(preview("bash", &args), "bash: cd /repo cargo test");
        let call = json!({"name": "bash", "arguments": args.to_string()});
        let (out, id) = cut(&payload(), ContextLevel::Balanced, Some(&call)).unwrap();
        let marker = out.lines().last().unwrap();
        assert!(marker.starts_with("[context-mode: kept "), "{marker}");
        assert!(marker.contains("\"bash: cd /repo cargo test\""), "{marker}");
        assert!(
            marker.contains(&format!("GET /v1/context/{id}?q=<words> or ?offset=<line>")),
            "{marker}"
        );
        assert!(
            marker.ends_with("re-run the tool with a narrower filter or range.]"),
            "{marker}"
        );
    }

    #[test]
    fn bm25_prefers_rare_terms_and_breaks_ties_by_position() {
        let chunk = |word: &str| format!("{word} {}", "x".repeat(512 - word.len() - 1));
        let first: Vec<String> = ["head", "common", "common", "rare", "common", "tail"]
            .into_iter()
            .map(chunk)
            .collect();
        let first: Vec<&str> = first.iter().map(String::as_str).collect();
        let terms = HashSet::from(["rare".to_owned(), "common".to_owned()]);
        let (selected, kept) = select(&first, &terms, 1600);
        assert_eq!(selected, [true, false, false, true, false, true]);
        assert_eq!(kept, 1536);

        let tied: Vec<String> = ["head", "x", "rare", "rare", "x", "tail"]
            .into_iter()
            .map(chunk)
            .collect();
        let tied: Vec<&str> = tied.iter().map(String::as_str).collect();
        let terms = HashSet::from(["rare".to_owned()]);
        let (selected, kept) = select(&tied, &terms, 1600);
        assert_eq!(selected, [true, false, true, false, false, true]);
        assert_eq!(kept, 1536);
    }
}
