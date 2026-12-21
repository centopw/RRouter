use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;

use axum::http::HeaderMap;
use bytes::Bytes;
use rrouter_core::{ChatRequest, Dialect, Role};
use rrouter_store::{ContextSnapshotRecord, ContextToolGroupRecord};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::state::AppState;

pub const CLIENT_CLAUDE_CODE: &str = "claude-code";
pub const CLIENT_CODEX: &str = "codex";
pub const CLIENT_OPENCODE: &str = "opencode";
pub const CLIENT_OMP: &str = "omp";
pub const CLIENT_CURSOR: &str = "cursor";
pub const CLIENT_CLINE: &str = "cline";
pub const CLIENT_OTHER: &str = "other";

fn header_value<'a>(headers: Option<&'a HeaderMap>, name: &str) -> Option<&'a str> {
    headers?
        .get(name)?
        .to_str()
        .ok()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn has_header(headers: Option<&HeaderMap>, name: &str) -> bool {
    headers.is_some_and(|headers| headers.contains_key(name))
}

fn has_header_prefix(headers: Option<&HeaderMap>, prefix: &str) -> bool {
    headers.is_some_and(|headers| headers.keys().any(|name| name.as_str().starts_with(prefix)))
}

fn ua_has_token(ua: &str, needle: &str) -> bool {
    ua.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-') && c != '_')
        .any(|token| token == needle)
}

pub fn client_label(headers: Option<&HeaderMap>) -> &'static str {
    let ua = header_value(headers, "user-agent")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let originator = header_value(headers, "originator")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ua.contains("claude-code")
        || ua.contains("claude_cli")
        || ua.contains("claude-cli")
        || ua.contains("claude_code")
        || has_header(headers, "x-claude-code-session-id")
    {
        return CLIENT_CLAUDE_CODE;
    }
    if ua.contains("codex")
        || originator.contains("codex")
        || has_header_prefix(headers, "x-codex-")
    {
        return CLIENT_CODEX;
    }
    if ua.contains("opencode") || has_header(headers, "x-opencode-session") {
        return CLIENT_OPENCODE;
    }
    if ua_has_token(&ua, "omp") || ua.contains("oh-my-pi") || has_header_prefix(headers, "x-omp-") {
        return CLIENT_OMP;
    }
    if ua.contains("cursor") || has_header_prefix(headers, "x-cursor-") {
        return CLIENT_CURSOR;
    }
    if ua.contains("cline") || has_header_prefix(headers, "x-cline-") {
        return CLIENT_CLINE;
    }
    CLIENT_OTHER
}

pub fn session_key(
    explicit_session: Option<&str>,
    prompt_cache_key: Option<&str>,
    key_id: Option<Uuid>,
    model: &str,
    system: &str,
    first_user: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"rrouter-context-session\0");
    hasher.update(
        key_id
            .map(|id| id.to_string())
            .unwrap_or_default()
            .as_bytes(),
    );
    hasher.update(b"\0");
    if let Some(explicit) = explicit_session {
        hasher.update(b"session\0");
        hasher.update(explicit.as_bytes());
    } else if let Some(cache_key) = prompt_cache_key {
        hasher.update(b"cache\0");
        hasher.update(cache_key.as_bytes());
    } else {
        hasher.update(b"prompt\0");
        hasher.update(model.as_bytes());
        hasher.update(b"\0");
        hasher.update(Sha256::digest(system.as_bytes()));
        hasher.update(b"\0");
        hasher.update(Sha256::digest(first_user.as_bytes()));
    }
    let digest = hasher.finalize();
    hex::encode(&digest[..8])
}

fn prompt_cache_key(request: &ChatRequest) -> Option<&str> {
    request
        .extra
        .as_ref()
        .and_then(|(_, extra)| extra.get("prompt_cache_key"))
        .and_then(Value::as_str)
        .filter(|key| !key.trim().is_empty())
}

fn first_user_text(request: &ChatRequest) -> String {
    request
        .messages
        .iter()
        .find(|message| message.role == Role::User)
        .map(|message| message.joined_text())
        .unwrap_or_default()
}

fn group_kind(name: &str, group: &Value) -> &'static str {
    if name == "builtin" {
        return "builtin";
    }
    let prefix = format!("mcp__{name}__");
    let mcp = group
        .get("top")
        .and_then(Value::as_array)
        .is_some_and(|tools| {
            tools.iter().any(|tool| {
                tool.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|tool| tool.starts_with(&prefix))
            })
        });
    if mcp {
        "mcp"
    } else {
        "namespace"
    }
}

fn number(anatomy: &Value, pointer: &str) -> u64 {
    anatomy
        .pointer(pointer)
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

pub struct RecordInput<'a> {
    pub request_id: Uuid,
    pub ts: i64,
    pub key_id: Option<Uuid>,
    pub client: String,
    pub explicit_session: Option<String>,
    pub model: &'a str,
    pub canonical: &'a ChatRequest,
    pub anatomy: &'a Value,
}

pub fn build_records(
    request_id: Uuid,
    ts: i64,
    key_id: Option<Uuid>,
    headers: &HeaderMap,
    model: &str,
    canonical: &ChatRequest,
    anatomy: &Value,
) -> (ContextSnapshotRecord, Vec<ContextToolGroupRecord>) {
    build_records_from(RecordInput {
        request_id,
        ts,
        key_id,
        client: client_label(Some(headers)).to_string(),
        explicit_session: crate::headers::session_id_of(Some(headers)),
        model,
        canonical,
        anatomy,
    })
}

fn build_records_from(
    input: RecordInput<'_>,
) -> (ContextSnapshotRecord, Vec<ContextToolGroupRecord>) {
    let RecordInput {
        request_id,
        ts,
        key_id,
        client,
        explicit_session,
        model,
        canonical,
        anatomy,
    } = input;
    let system = canonical.system.as_deref().unwrap_or_default();
    let first_user = first_user_text(canonical);
    let snapshot = ContextSnapshotRecord {
        request_id,
        ts,
        key_id,
        session_key: session_key(
            explicit_session.as_deref(),
            prompt_cache_key(canonical),
            key_id,
            model,
            system,
            &first_user,
        ),
        client,
        dialect: anatomy
            .get("dialect")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        model: model.to_string(),
        total_tokens: number(anatomy, "/total/tokens"),
        system_tokens: number(anatomy, "/system/tokens"),
        tools_tokens: number(anatomy, "/tools/tokens"),
        messages_count: number(anatomy, "/messages/count"),
        results_tokens: number(anatomy, "/tool_results/tokens"),
        oversized_results_count: number(anatomy, "/oversized_results/count"),
        oversized_results_tokens: number(anatomy, "/oversized_results/tokens"),
    };
    let mut called: BTreeMap<String, u64> = BTreeMap::new();
    if let Some(groups) = anatomy
        .pointer("/tool_calls/groups")
        .and_then(Value::as_array)
    {
        for group in groups {
            if let (Some(name), Some(count)) = (
                group.get("name").and_then(Value::as_str),
                group.get("count").and_then(Value::as_u64),
            ) {
                called.insert(name.to_string(), count);
            }
        }
    }
    let mut records = Vec::new();
    if let Some(groups) = anatomy.pointer("/tools/groups").and_then(Value::as_array) {
        for group in groups {
            let Some(name) = group.get("name").and_then(Value::as_str) else {
                continue;
            };
            records.push(ContextToolGroupRecord {
                request_id,
                group_name: name.to_string(),
                group_kind: group_kind(name, group).to_string(),
                declared_tools: group.get("count").and_then(Value::as_u64).unwrap_or(0),
                declared_tokens: group.get("tokens").and_then(Value::as_u64).unwrap_or(0),
                called_count: called.get(name).copied().unwrap_or(0),
            });
        }
    }
    (snapshot, records)
}

pub fn spawn_record(
    state: &Arc<AppState>,
    snapshot: ContextSnapshotRecord,
    groups: Vec<ContextToolGroupRecord>,
) {
    let store = Arc::clone(&state.store);
    tokio::spawn(async move {
        if let Err(e) = store.record_context_snapshot(&snapshot, &groups).await {
            tracing::warn!(error = %e, "context snapshot not recorded");
        }
    });
}

pub struct RawRecord {
    pub request_id: Uuid,
    pub ts: i64,
    pub key_id: Option<Uuid>,
    pub model: String,
    pub dialect: Dialect,
    pub client: String,
    pub explicit_session: Option<String>,
}

pub fn spawn_raw_record(state: &Arc<AppState>, raw: Bytes, record: RawRecord) {
    let store = Arc::clone(&state.store);
    tokio::spawn(async move {
        let computed = tokio::task::spawn_blocking(move || {
            let body: Value = serde_json::from_slice(&raw).ok()?;
            let anatomy = rrouter_translate::request_anatomy(record.dialect, &body);
            let canonical = rrouter_translate::parse_request(record.dialect, &body).ok()?;
            Some(build_records_from(RecordInput {
                request_id: record.request_id,
                ts: record.ts,
                key_id: record.key_id,
                client: record.client,
                explicit_session: record.explicit_session,
                model: &record.model,
                canonical: &canonical,
                anatomy: &anatomy,
            }))
        })
        .await;
        match computed {
            Ok(Some((snapshot, groups))) => {
                if let Err(e) = store.record_context_snapshot(&snapshot, &groups).await {
                    tracing::warn!(error = %e, "context snapshot not recorded");
                }
            }
            Ok(None) => tracing::warn!("context snapshot not recorded: body could not be parsed"),
            Err(e) => tracing::warn!(error = %e, "context snapshot task failed"),
        }
    });
}

const CONTEXT_TOP_GROUPS: usize = 50;
const UNUSED_MIN_REQUESTS: u64 = 50;
const UNUSED_MIN_SESSIONS: u64 = 5;
const HEAVY_AVG_TOKENS: u64 = 5_000;
const HIGH_TOOL_SHARE: f64 = 0.5;
const HIGH_TOOL_SHARE_MIN_REQUESTS: u64 = 50;

fn rounded_avg(sum: u64, count: u64) -> u64 {
    if count == 0 {
        return 0;
    }
    (sum as f64 / count as f64).round() as u64
}

fn money(value: f64) -> f64 {
    if !value.is_finite() || value <= 0.0 {
        return 0.0;
    }
    (value * 1_000_000.0).round() / 1_000_000.0
}

fn median_limit_offset(requests: u64) -> (i64, i64) {
    if requests == 0 {
        (0, 0)
    } else if requests % 2 == 1 {
        (1, (requests / 2) as i64)
    } else {
        (2, (requests / 2 - 1) as i64)
    }
}

pub(crate) fn context_waste_disabled(hours: i64) -> Value {
    json!({
        "hours": hours,
        "enabled": false,
        "requests": 0,
        "sessions": 0,
        "avg_total_tokens": 0,
        "avg_system_tokens": 0,
        "avg_tools_tokens": 0,
        "tool_share_median": 0.0,
        "unused_group_tokens": 0,
        "est_wasted_usd_cached": 0.0,
        "est_wasted_usd_uncached": 0.0,
        "oversized_results": {"requests": 0, "tokens": 0},
        "tool_groups": [],
        "by_client": [],
        "findings": [],
    })
}

struct ContextGroupAccum {
    name: String,
    kind: String,
    requests: u64,
    sessions: u64,
    declared_tools: u64,
    total_tokens: u64,
    calls: u64,
    called_sessions: u64,
    est_cached: f64,
    est_uncached: f64,
}

fn group_bucket_usd(
    bucket: &rrouter_store::ContextToolGroupPricing,
    rates: &HashMap<(String, String), Option<crate::model_shapes::Cost>>,
) -> (f64, f64) {
    let priced = bucket
        .provider
        .as_ref()
        .zip(bucket.usage_model.as_ref())
        .and_then(|(provider, model)| {
            rates
                .get(&(provider.clone(), model.clone()))
                .and_then(|cost| cost.as_ref())
        });
    if let Some(cost) = priced {
        let (input, cache_read) = cost.token_rates();
        let tokens = bucket.declared_tokens as f64;
        let uncached = tokens * input / 1_000_000.0;
        let cached = tokens * cache_read.unwrap_or(input) / 1_000_000.0;
        return (cached, uncached);
    }
    (bucket.fallback_usd, bucket.fallback_usd)
}

pub(crate) struct WasteQuery<'a> {
    pub hours: i64,
    pub since: i64,
    pub teams: Option<&'a [Uuid]>,
    pub key_id: Option<Uuid>,
    pub client: Option<&'a str>,
    pub context_mode: bool,
}

pub(crate) async fn context_waste<P, Fut>(
    state: &Arc<AppState>,
    query: WasteQuery<'_>,
    price: P,
) -> rrouter_core::Result<Value>
where
    P: Fn(String, String) -> Fut,
    Fut: Future<Output = Option<crate::model_shapes::Cost>>,
{
    let WasteQuery {
        hours,
        since,
        teams,
        key_id,
        client,
        context_mode,
    } = query;
    let summary = state
        .store
        .context_snapshot_summary(since, teams, key_id, client)
        .await?;
    let mut client_summaries = state
        .store
        .context_client_summaries(since, teams, key_id, client)
        .await?;
    let group_summaries = state
        .store
        .context_tool_group_summaries(since, teams, key_id, client)
        .await?;
    let pricing_buckets = state
        .store
        .context_tool_group_pricing(since, teams, key_id, client)
        .await?;
    let client_unused_rows = state
        .store
        .context_client_unused_group_tokens(since, teams, key_id, client)
        .await?;

    let mut rates: HashMap<(String, String), Option<crate::model_shapes::Cost>> = HashMap::new();
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut seen_pairs: HashSet<(String, String)> = HashSet::new();
    for bucket in &pricing_buckets {
        if let (Some(provider), Some(model)) = (&bucket.provider, &bucket.usage_model) {
            let pair = (provider.clone(), model.clone());
            if seen_pairs.insert(pair.clone()) {
                pairs.push(pair);
            }
        }
    }
    for (provider, model) in pairs {
        let cost = price(provider.clone(), model.clone()).await;
        rates.insert((provider, model), cost);
    }

    let (median_limit, median_offset) = median_limit_offset(summary.requests);
    let share_median = state
        .store
        .context_tool_share_median(since, teams, key_id, client, median_limit, median_offset)
        .await?;

    let mut groups: HashMap<String, ContextGroupAccum> = group_summaries
        .into_iter()
        .map(|group| {
            (
                group.group_name.clone(),
                ContextGroupAccum {
                    name: group.group_name,
                    kind: group.group_kind,
                    requests: group.requests,
                    sessions: group.sessions,
                    declared_tools: group.declared_tools,
                    total_tokens: group.total_tokens,
                    calls: group.calls,
                    called_sessions: group.called_sessions,
                    est_cached: 0.0,
                    est_uncached: 0.0,
                },
            )
        })
        .collect();
    for bucket in &pricing_buckets {
        let (cached, uncached) = group_bucket_usd(bucket, &rates);
        if let Some(entry) = groups.get_mut(&bucket.group_name) {
            entry.est_cached += cached;
            entry.est_uncached += uncached;
        }
    }

    let mut group_list: Vec<&ContextGroupAccum> = groups.values().collect();
    group_list.sort_by(|a, b| {
        b.total_tokens
            .cmp(&a.total_tokens)
            .then_with(|| a.name.cmp(&b.name))
    });

    let mut unused_group_tokens = 0u64;
    let mut wasted_cached = 0.0;
    let mut wasted_uncached = 0.0;
    let mut findings: Vec<Value> = Vec::new();
    let mut tool_groups_json: Vec<Value> = Vec::new();
    for (index, group) in group_list.iter().enumerate() {
        let unused = group.called_sessions == 0;
        let avg_tokens = rounded_avg(group.total_tokens, group.requests);
        if unused {
            unused_group_tokens += group.total_tokens;
            wasted_cached += group.est_cached;
            wasted_uncached += group.est_uncached;
        }
        if index < CONTEXT_TOP_GROUPS {
            tool_groups_json.push(json!({
                "name": group.name,
                "kind": group.kind,
                "requests": group.requests,
                "sessions": group.sessions,
                "declared_tools": group.declared_tools,
                "avg_tokens": avg_tokens,
                "total_tokens": group.total_tokens,
                "calls": group.calls,
                "called_sessions": group.called_sessions,
                "unused": unused,
                "est_usd_cached": money(group.est_cached),
                "est_usd_uncached": money(group.est_uncached),
            }));
        }
        if unused
            && (group.requests >= UNUSED_MIN_REQUESTS || group.sessions >= UNUSED_MIN_SESSIONS)
        {
            findings.push(json!({
                "kind": "unused_group",
                "severity": if avg_tokens >= HEAVY_AVG_TOKENS { "warn" } else { "info" },
                "group": group.name,
                "client": null,
                "requests": group.requests,
                "sessions": group.sessions,
                "tokens": group.total_tokens,
                "avg_tokens": avg_tokens,
                "est_usd_cached": money(group.est_cached),
                "est_usd_uncached": money(group.est_uncached),
            }));
        }
        if !unused && avg_tokens >= HEAVY_AVG_TOKENS {
            findings.push(json!({
                "kind": "heavy_group",
                "severity": "info",
                "group": group.name,
                "client": null,
                "requests": group.requests,
                "sessions": group.sessions,
                "tokens": group.total_tokens,
                "avg_tokens": avg_tokens,
                "est_usd_cached": money(group.est_cached),
                "est_usd_uncached": money(group.est_uncached),
            }));
        }
    }

    if summary.requests >= HIGH_TOOL_SHARE_MIN_REQUESTS && share_median >= HIGH_TOOL_SHARE {
        findings.push(json!({
            "kind": "high_tool_share",
            "severity": "info",
            "share": share_median,
            "requests": summary.requests,
        }));
    }
    if summary.oversized_tokens > 0 {
        findings.push(json!({
            "kind": "oversized_results",
            "severity": if context_mode { "info" } else { "warn" },
            "requests": summary.oversized_requests,
            "tokens": summary.oversized_tokens,
            "context_mode": context_mode,
        }));
    }
    findings.sort_by(|a, b| {
        let rank = |value: &Value| {
            if value.get("severity").and_then(Value::as_str) == Some("warn") {
                0
            } else {
                1
            }
        };
        let tokens = |value: &Value| value.get("tokens").and_then(Value::as_u64).unwrap_or(0);
        rank(a)
            .cmp(&rank(b))
            .then_with(|| tokens(b).cmp(&tokens(a)))
            .then_with(|| {
                a.get("kind")
                    .and_then(Value::as_str)
                    .cmp(&b.get("kind").and_then(Value::as_str))
            })
            .then_with(|| {
                a.get("group")
                    .and_then(Value::as_str)
                    .cmp(&b.get("group").and_then(Value::as_str))
            })
    });

    client_summaries.sort_by(|a, b| {
        b.requests
            .cmp(&a.requests)
            .then_with(|| a.client.cmp(&b.client))
    });
    let client_unused: HashMap<String, u64> = client_unused_rows
        .into_iter()
        .map(|row| (row.client, row.tokens))
        .collect();
    let mut by_client: Vec<Value> = Vec::with_capacity(client_summaries.len());
    for client_row in &client_summaries {
        let (limit, offset) = median_limit_offset(client_row.requests);
        let client_median = state
            .store
            .context_tool_share_median(
                since,
                teams,
                key_id,
                Some(&client_row.client),
                limit,
                offset,
            )
            .await?;
        let unused = client_unused.get(&client_row.client).copied().unwrap_or(0);
        by_client.push(json!({
            "client": client_row.client,
            "requests": client_row.requests,
            "sessions": client_row.sessions,
            "avg_total_tokens": rounded_avg(client_row.total_tokens, client_row.requests),
            "tool_share_median": client_median,
            "unused_group_tokens": unused,
        }));
    }

    Ok(json!({
        "hours": hours,
        "enabled": true,
        "requests": summary.requests,
        "sessions": summary.sessions,
        "avg_total_tokens": rounded_avg(summary.total_tokens, summary.requests),
        "avg_system_tokens": rounded_avg(summary.system_tokens, summary.requests),
        "avg_tools_tokens": rounded_avg(summary.tools_tokens, summary.requests),
        "tool_share_median": share_median,
        "unused_group_tokens": unused_group_tokens,
        "est_wasted_usd_cached": money(wasted_cached),
        "est_wasted_usd_uncached": money(wasted_uncached),
        "oversized_results": {
            "requests": summary.oversized_requests,
            "tokens": summary.oversized_tokens,
        },
        "tool_groups": tool_groups_json,
        "by_client": by_client,
        "findings": findings,
    }))
}

#[cfg(test)]
mod tests {
    use super::{
        build_records, client_label, session_key, CLIENT_CLAUDE_CODE, CLIENT_CLINE, CLIENT_CODEX,
        CLIENT_CURSOR, CLIENT_OMP, CLIENT_OPENCODE, CLIENT_OTHER,
    };
    use axum::http::{HeaderMap, HeaderValue};
    use rrouter_core::{ChatRequest, Message, Role};
    use serde_json::json;
    use uuid::Uuid;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.insert(
                axum::http::HeaderName::from_bytes(name.as_bytes()).expect("name"),
                HeaderValue::from_str(value).expect("value"),
            );
        }
        headers
    }

    #[test]
    fn client_labels_cover_real_user_agents_and_headers() {
        let cases: &[(&str, &str)] = &[
            ("claude-cli/2.1.318 (external, cli)", CLIENT_CLAUDE_CODE),
            ("claude-code/1.2.3 (darwin)", CLIENT_CLAUDE_CODE),
            (
                "codex_cli_rs/0.177.3 (Mac OS 15.6.0; arm64) iTerm.app/3.6.6",
                CLIENT_CODEX,
            ),
            (
                "opencode/0.15.4 ai-sdk/provider-utils/3.0.16 runtime/bun/1.2.15",
                CLIENT_OPENCODE,
            ),
            ("omp/16.2.1 (darwin; arm64)", CLIENT_OMP),
            ("Cursor/1.7.2 (darwin arm64)", CLIENT_CURSOR),
            ("Cline/3.26.4 (darwin arm64)", CLIENT_CLINE),
            ("curl/8.7.1", CLIENT_OTHER),
            ("python-requests/2.32.3", CLIENT_OTHER),
        ];
        for (ua, expected) in cases {
            let headers = headers(&[("user-agent", ua)]);
            assert_eq!(client_label(Some(&headers)), *expected, "{ua}");
        }
        let claude_header = headers(&[("x-claude-code-session-id", "abc")]);
        assert_eq!(client_label(Some(&claude_header)), CLIENT_CLAUDE_CODE);
        let opencode_header = headers(&[("x-opencode-session", "ses_1")]);
        assert_eq!(client_label(Some(&opencode_header)), CLIENT_OPENCODE);
        let codex_originator = headers(&[
            ("user-agent", "OpenAI/JS 6.0.0"),
            ("originator", "codex_cli_rs"),
        ]);
        assert_eq!(client_label(Some(&codex_originator)), CLIENT_CODEX);
        assert_eq!(client_label(None), CLIENT_OTHER);
    }

    #[test]
    fn session_key_always_hashes_and_scopes_to_key() {
        let key = Uuid::new_v4();
        let other_key = Uuid::new_v4();
        let explicit = session_key(Some("default"), None, Some(key), "m", "sys", "hi");
        assert_eq!(explicit.len(), 16);
        assert!(explicit.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(explicit, "default");
        assert_eq!(
            explicit,
            session_key(Some("default"), None, Some(key), "m", "sys", "hi")
        );
        assert_ne!(
            explicit,
            session_key(Some("default"), None, Some(other_key), "m", "sys", "hi")
        );
        assert_ne!(
            explicit,
            session_key(Some("other"), None, Some(key), "m", "sys", "hi")
        );
        let cached = session_key(
            None,
            Some("prompt-cache-1"),
            Some(key),
            "gpt-4.1",
            "sys",
            "hello",
        );
        assert_eq!(cached.len(), 16);
        assert!(cached.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(
            cached,
            session_key(
                None,
                Some("prompt-cache-1"),
                Some(key),
                "gpt-4.1",
                "sys changed",
                "hello changed",
            )
        );
        assert_ne!(
            cached,
            session_key(
                None,
                Some("prompt-cache-2"),
                Some(key),
                "gpt-4.1",
                "sys",
                "hello",
            )
        );
        assert_ne!(
            cached,
            session_key(
                None,
                Some("prompt-cache-1"),
                Some(other_key),
                "gpt-4.1",
                "sys",
                "hello",
            )
        );
        let first = session_key(None, None, Some(key), "gpt-4.1", "sys", "hello");
        assert_eq!(first.len(), 16);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(
            first,
            session_key(None, None, Some(key), "gpt-4.1", "sys", "hello")
        );
        assert_ne!(
            first,
            session_key(None, None, Some(key), "gpt-4.1", "sys changed", "hello")
        );
        assert_ne!(
            first,
            session_key(None, None, Some(key), "gpt-4.1", "sys", "hello again")
        );
        assert_ne!(
            first,
            session_key(None, None, Some(other_key), "gpt-4.1", "sys", "hello")
        );
        assert_ne!(
            first,
            session_key(None, None, None, "gpt-4.1", "sys", "hello")
        );
        let explicit_headers = headers(&[("x-session-id", "default")]);
        let mut request = ChatRequest::new("gpt-4.1");
        request.system = Some("sys".into());
        request.messages = vec![Message::text(Role::User, "hi")];
        let anatomy = json!({"dialect": "openai_chat"});
        let (snapshot, _) = build_records(
            Uuid::new_v4(),
            1,
            Some(key),
            &explicit_headers,
            "gpt-4.1",
            &request,
            &anatomy,
        );
        assert_eq!(snapshot.session_key, explicit);
        assert_ne!(snapshot.session_key, "default");
        request.extra = Some((
            rrouter_core::Dialect::OpenAiChat,
            json!({"prompt_cache_key": "prompt-cache-1"}),
        ));
        let (snapshot, _) = build_records(
            Uuid::new_v4(),
            1,
            Some(key),
            &headers(&[("user-agent", "bare")]),
            "gpt-4.1",
            &request,
            &anatomy,
        );
        assert_eq!(snapshot.session_key, cached);
    }

    #[test]
    fn build_records_maps_anatomy_groups_and_calls() {
        let mut request = ChatRequest::new("gpt-4.1");
        request.system = Some("sys".into());
        request.messages = vec![Message::text(Role::User, "hi")];
        let anatomy = json!({
            "dialect": "openai_chat",
            "total": {"bytes": 100, "tokens": 25, "count": 3},
            "system": {"bytes": 10, "tokens": 2, "count": 1},
            "tools": {
                "bytes": 80, "tokens": 20, "count": 3,
                "groups": [
                    {"name": "builtin", "count": 1, "tokens": 5, "bytes": 20, "top": [{"name": "bash"}]},
                    {"name": "linear", "count": 2, "tokens": 15, "bytes": 60, "top": [{"name": "mcp__linear__a"}]},
                    {"name": "functions", "count": 1, "tokens": 10, "bytes": 40, "top": [{"name": "exec"}]}
                ]
            },
            "messages": {"count": 2},
            "tool_results": {"tokens": 7},
            "oversized_results": {"count": 1, "bytes": 9000, "tokens": 2250},
            "tool_calls": {
                "groups": [
                    {"name": "linear", "count": 2, "tools": [{"name": "mcp__linear__a", "count": 2}]},
                    {"name": "functions", "count": 1, "tools": [{"name": "exec", "count": 1}]}
                ]
            }
        });
        let headers = headers(&[("user-agent", "codex_cli_rs/0.177.3")]);
        let id = Uuid::new_v4();
        let (snapshot, groups) =
            build_records(id, 1234, None, &headers, "gpt-4.1", &request, &anatomy);
        assert_eq!(snapshot.client, CLIENT_CODEX);
        assert_eq!(snapshot.total_tokens, 25);
        assert_eq!(snapshot.system_tokens, 2);
        assert_eq!(snapshot.tools_tokens, 20);
        assert_eq!(snapshot.messages_count, 2);
        assert_eq!(snapshot.results_tokens, 7);
        assert_eq!(snapshot.oversized_results_count, 1);
        assert_eq!(snapshot.oversized_results_tokens, 2250);
        assert_eq!(groups.len(), 3);
        let linear = groups
            .iter()
            .find(|group| group.group_name == "linear")
            .expect("linear");
        assert_eq!(linear.group_kind, "mcp");
        assert_eq!(linear.declared_tools, 2);
        assert_eq!(linear.declared_tokens, 15);
        assert_eq!(linear.called_count, 2);
        let builtin = groups
            .iter()
            .find(|group| group.group_name == "builtin")
            .expect("builtin");
        assert_eq!(builtin.group_kind, "builtin");
        assert_eq!(builtin.called_count, 0);
        let functions = groups
            .iter()
            .find(|group| group.group_name == "functions")
            .expect("functions");
        assert_eq!(functions.group_kind, "namespace");
        assert_eq!(functions.called_count, 1);
    }
}
