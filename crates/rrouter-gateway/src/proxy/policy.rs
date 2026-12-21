use super::Pass;
use crate::state::AppState;
use axum::http::HeaderMap;
use rrouter_core::{ChatRequest, Dialect, Error, Result};
use rrouter_router::{Candidate, Plan, ProviderPolicy};
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

fn header_switch(headers: &axum::http::HeaderMap, name: &str, default: fn() -> bool) -> bool {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|value| !matches!(value.to_ascii_lowercase().as_str(), "off" | "0" | "false"))
        .unwrap_or_else(default)
}

pub(super) fn rtk_enabled(headers: &axum::http::HeaderMap) -> bool {
    header_switch(headers, "x-rrouter-rtk", crate::settings::rtk)
}

pub(super) fn context_mode_enabled(headers: &axum::http::HeaderMap) -> bool {
    header_switch(
        headers,
        "x-rrouter-context-mode",
        crate::settings::context_mode,
    )
}

pub(super) fn record_compression(
    state: &Arc<AppState>,
    request_id: Uuid,
    key_id: Option<Uuid>,
    rtk: Option<&rrouter_rtk::Stats>,
    caveman: bool,
) {
    let (rtk_before, rtk_after) = rtk
        .filter(|s| s.hits > 0)
        .map_or((0, 0), |s| (s.before as u64, s.after as u64));
    let (context_before, context_after) = rtk.filter(|s| s.context_hits > 0).map_or((0, 0), |s| {
        (s.context_before as u64, s.context_after as u64)
    });
    let event = rrouter_store::CompressionEvent {
        ts: crate::now_unix(),
        request_id: Some(request_id),
        key_id,
        rtk_before,
        rtk_after,
        caveman,
        context_before,
        context_after,
    };
    let store = Arc::clone(&state.store);
    tokio::spawn(async move {
        if let Err(e) = store.record_compression(&event).await {
            tracing::warn!(error = %e, "compression event not recorded");
        }
    });
}

pub(super) fn record_rtk(stats: &rrouter_rtk::Stats) {
    crate::metrics::rtk(stats);
    if stats.hits > 0 {
        tracing::info!(
            saved = stats.saved(),
            before = stats.before,
            percent = stats.percent(),
            dedup_hits = stats.dedup_hits,
            filters = ?stats.filters,
            "token saver compressed tool output"
        );
    }
    if stats.context_hits > 0 {
        let saved = stats.context_before.saturating_sub(stats.context_after);
        let percent = if stats.context_before == 0 {
            0.0
        } else {
            saved as f64 * 100.0 / stats.context_before as f64
        };
        tracing::info!(
            saved,
            before = stats.context_before,
            percent,
            hits = stats.context_hits,
            "context mode cut tool output"
        );
    }
}

pub(super) fn caveman_enabled(headers: &axum::http::HeaderMap) -> bool {
    header_switch(headers, "x-rrouter-caveman", crate::settings::caveman)
}

pub(super) fn supported(state: &AppState, plan: Plan, kind: Pass) -> Option<Plan> {
    let candidates: Vec<Candidate> = plan
        .candidates
        .iter()
        .filter(|c| {
            state
                .provider_spec(&c.provider)
                .is_some_and(|spec| kind.native(spec).is_some())
        })
        .cloned()
        .collect();
    if candidates.is_empty() {
        return None;
    }
    Some(Plan { candidates, ..plan })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_rules(
    rules: &rrouter_router::RuleSet,
    model: &mut String,
    policy: &mut Option<ProviderPolicy>,
    key: Option<Uuid>,
    team: Option<Uuid>,
    headers: Option<&HeaderMap>,
    body: &Value,
) -> Result<()> {
    if rules.is_empty() {
        return Ok(());
    }
    let owned: Vec<(String, String)> = headers
        .map(|headers| {
            rules
                .header_names()
                .iter()
                .filter_map(|name| {
                    headers
                        .get(name.as_str())
                        .and_then(|value| value.to_str().ok())
                        .map(|value| (name.clone(), value.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    let refs: Vec<(&str, &str)> = owned
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let ctx = rrouter_router::RuleContext {
        model,
        key_id: key,
        team_id: team,
        headers: &refs,
        prompt_tokens: rrouter_router::estimate_prompt_tokens(body),
    };
    let Some((rule, decision)) = rules.evaluate(&ctx) else {
        return Ok(());
    };
    tracing::info!(rule = %rule.id, model = %ctx.model, "routing rule matched");
    match decision {
        rrouter_router::RuleDecision::Route(target) => *model = target,
        rrouter_router::RuleDecision::Reject(message) => {
            return Err(Error::Forbidden {
                code: "routing_rule",
                message,
            })
        }
        rrouter_router::RuleDecision::Providers(order) => {
            *policy = Some(ProviderPolicy {
                order,
                ..policy.clone().unwrap_or_default()
            });
        }
    }
    Ok(())
}

pub(super) async fn divert_on_budget(
    state: &Arc<AppState>,
    routing: &crate::config::RoutingSettings,
    key: Option<Uuid>,
    model: &mut String,
) -> Result<()> {
    let Some(target) = routing.budget_diversion_model.as_deref() else {
        return Ok(());
    };
    if routing.budget_diversion_percent == 0 {
        return Ok(());
    }
    let Some(used) = state.budget_pressure(key).await? else {
        return Ok(());
    };
    if used >= routing.budget_diversion_percent {
        tracing::info!(model = %model, diversion = %target, used_percent = used, "budget threshold reached; diverting");
        *model = target.to_string();
    }
    Ok(())
}

pub(super) fn session_affinity(
    headers: &HeaderMap,
    header: Option<&str>,
    key: Option<Uuid>,
) -> Option<u64> {
    let name = header?;
    let value = headers.get(name)?.to_str().ok()?;
    if value.is_empty() {
        return None;
    }
    let mut material = Vec::with_capacity(value.len() + 17);
    if let Some(key) = key {
        material.extend_from_slice(key.as_bytes());
    }
    material.push(0);
    material.extend_from_slice(value.as_bytes());
    Some(rrouter_router::canary_seed(&material))
}

pub(super) fn affinity_of(req: &ChatRequest) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    req.model.hash(&mut hasher);
    let cache_key = req
        .extra
        .as_ref()
        .and_then(|(_, extra)| extra.get("prompt_cache_key"))
        .and_then(Value::as_str)
        .filter(|key| !key.trim().is_empty());
    if let Some(key) = cache_key {
        key.hash(&mut hasher);
    } else {
        req.system.hash(&mut hasher);
        if let Some(first) = req.messages.first() {
            first.joined_text().hash(&mut hasher);
        }
    }
    hasher.finish()
}

pub(super) fn drop_unsupported_sampling(provider: &str, model: &str, body: &mut Value) {
    let thinking = body
        .get("thinking")
        .and_then(Value::as_object)
        .and_then(|thinking| thinking.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|kind| kind != "disabled");
    let effort = body
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .is_some_and(|effort| effort != "none")
        || body
            .get("output_config")
            .and_then(Value::as_object)
            .and_then(|config| config.get("effort"))
            .is_some();
    let claude_thinking = matches!(provider, "anthropic" | "claude") && (thinking || effort);
    let claude_sampling = rrouter_translate::anthropic::claude_sampling_removed(model);
    if provider != "codex" && !claude_thinking && !claude_sampling {
        return;
    }
    if let Some(obj) = body.as_object_mut() {
        obj.remove("temperature");
        obj.remove("top_p");
        if claude_thinking || claude_sampling {
            obj.remove("top_k");
        }
    }
}

pub(super) fn same_dialect_body(
    dialect: Dialect,
    raw: &Value,
    model: &str,
    stream: bool,
    strip_provider: bool,
) -> Value {
    let mut out = raw.clone();
    rrouter_translate::normalize_off_effort(&mut out);
    let Some(obj) = out.as_object_mut() else {
        return out;
    };
    if strip_provider {
        obj.remove("provider");
    }
    obj.insert("model".into(), Value::String(model.to_string()));
    match dialect {
        Dialect::OpenAiResponses => {
            obj.insert("store".into(), Value::Bool(false));
            if let Some(Value::String(text)) = obj.get("input").cloned() {
                obj.insert(
                    "input".into(),
                    serde_json::json!([{
                        "role": "user",
                        "content": [{"type": "input_text", "text": text}],
                    }]),
                );
            }
        }
        Dialect::OpenAiChat => {
            if stream {
                let mut opts = obj
                    .get("stream_options")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                opts.insert("include_usage".into(), Value::Bool(true));
                obj.insert("stream_options".into(), Value::Object(opts));
            }
        }
        Dialect::AnthropicMessages | Dialect::OpenAiEmbeddings => {}
        Dialect::GoogleCodeAssist | Dialect::QoderAgent => {}
    }
    obj.insert("stream".into(), Value::Bool(stream));
    out
}

pub(super) fn apply_published_effort(
    dialect: Dialect,
    body: &mut Value,
    reasoning: &rrouter_core::Reasoning,
    efforts: &crate::models_registry::PublishedEfforts,
) {
    let slot = match dialect {
        Dialect::OpenAiChat => body.get_mut("reasoning_effort"),
        Dialect::OpenAiResponses => body.pointer_mut("/reasoning/effort"),
        _ => None,
    };
    let Some(slot) = slot else { return };
    if let Some(mapped) =
        rrouter_translate::published_effort(reasoning, &efforts.supported, efforts.mandatory)
    {
        *slot = Value::String(mapped);
    }
}

pub(super) fn reasoning_effort_of(body: &Value) -> Option<String> {
    let effort = body
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .or_else(|| body.pointer("/reasoning/effort").and_then(Value::as_str))
        .or_else(|| {
            body.pointer("/output_config/effort")
                .and_then(Value::as_str)
        })?;
    let effort = effort.trim();
    (!effort.is_empty()).then(|| effort.to_string())
}

pub(super) fn stream_only(state: &AppState, candidate: &Candidate) -> bool {
    state
        .provider_spec(&candidate.provider)
        .is_some_and(|spec| spec.stream_only)
}

pub(super) async fn is_public_free_candidate(
    store: &rrouter_store::Store,
    candidate: &Candidate,
) -> bool {
    if rrouter_router::free_mode::is_anonymous_connection(candidate.connection) {
        return true;
    }
    match crate::free_mode::vendored_free_rule(&candidate.provider) {
        Some("id-suffix:free") => {
            candidate.model.to_ascii_lowercase().ends_with(":free")
                || candidate.model.eq_ignore_ascii_case("openrouter/free")
        }
        _ if candidate.provider == "opencode" => {
            crate::free_mode::is_public_catalog_free_model(
                store,
                &candidate.provider,
                &candidate.model,
            )
            .await
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use axum::http::HeaderMap;
    use rrouter_core::Dialect;

    use axum::http::HeaderValue;
    fn ruleset(json: &str) -> rrouter_router::RuleSet {
        serde_json::from_str::<rrouter_router::rules::RuleFile>(json)
            .expect("rule file")
            .into_set()
            .expect("rules")
    }

    #[test]
    fn a_rule_rewrites_the_model_and_can_replace_the_provider_order() {
        let body = serde_json::json!({"model": "gpt-4.1", "messages": []});
        let set = ruleset(
            r#"{"rules":[
                {"id":"block","match":{"header":{"name":"x-tier","value":"blocked"}},"action":{"reject":"not served"}}
            ]}"#,
        );
        let mut model = "gpt-4.1".to_string();
        let mut policy = None;
        let mut headers = HeaderMap::new();
        headers.insert("x-tier", HeaderValue::from_static("blocked"));
        let err = apply_rules(
            &set,
            &mut model,
            &mut policy,
            None,
            None,
            Some(&headers),
            &body,
        )
        .expect_err("blocked tier");
        assert!(err.to_string().contains("not served"), "{err}");

        let set = ruleset(
            r#"{"rules":[{"id":"cheap","match":{"model":"gpt-4*"},"action":{"route":"openai/gpt-4.1-mini"}}]}"#,
        );
        let mut model = "gpt-4.1".to_string();
        let mut policy = None;
        apply_rules(&set, &mut model, &mut policy, None, None, None, &body).expect("route");
        assert_eq!(model, "openai/gpt-4.1-mini");
        assert!(policy.is_none());

        let set = ruleset(
            r#"{"rules":[{"id":"order","match":{"model":"openai/gpt-4.1-mini"},"action":{"providers":["github","openai"]}}]}"#,
        );
        apply_rules(&set, &mut model, &mut policy, None, None, None, &body).expect("order");
        assert_eq!(model, "openai/gpt-4.1-mini");
        assert_eq!(
            policy.as_ref().map(|policy| policy.order.clone()),
            Some(vec!["github".to_string(), "openai".to_string()])
        );
    }

    #[test]
    fn published_efforts_rewrite_the_outbound_effort_on_both_openai_wires() {
        let efforts = crate::models_registry::PublishedEfforts {
            supported: vec!["xhigh".into(), "high".into(), "low".into(), "none".into()],
            mandatory: false,
        };
        let asked = |effort: &str| rrouter_core::Reasoning {
            effort: Some(effort.to_string()),
            ..Default::default()
        };
        let mut chat = serde_json::json!({"reasoning_effort": "high"});
        apply_published_effort(Dialect::OpenAiChat, &mut chat, &asked("max"), &efforts);
        assert_eq!(chat["reasoning_effort"], "xhigh");
        let mut responses = serde_json::json!({"reasoning": {"effort": "high"}});
        apply_published_effort(
            Dialect::OpenAiResponses,
            &mut responses,
            &asked("xhigh"),
            &efforts,
        );
        assert_eq!(responses["reasoning"]["effort"], "xhigh");
        let mut bare = serde_json::json!({"model": "m"});
        apply_published_effort(Dialect::OpenAiChat, &mut bare, &asked("max"), &efforts);
        assert_eq!(bare, serde_json::json!({"model": "m"}));
    }

    #[test]
    fn claude_thinking_drops_sampling_controls() {
        let mut body = serde_json::json!({
            "thinking": {"type": "enabled"},
            "temperature": 0.2,
            "top_p": 0.9,
        });
        drop_unsupported_sampling("claude", "claude-sonnet-4-6", &mut body);
        assert!(body.get("temperature").is_none());
        assert!(body.get("top_p").is_none());

        let mut disabled = serde_json::json!({
            "thinking": {"type": "disabled"},
            "temperature": 0.2,
        });
        drop_unsupported_sampling("claude", "claude-sonnet-4-6", &mut disabled);
        assert_eq!(disabled["temperature"], 0.2);

        let mut effort = serde_json::json!({
            "output_config": {"effort": "high"},
            "temperature": 0.2,
        });
        drop_unsupported_sampling("claude", "claude-sonnet-4-6", &mut effort);
        assert!(effort.get("temperature").is_none());
    }

    #[test]
    fn provider_object_is_stripped_from_the_upstream_body() {
        let raw = serde_json::json!({
            "model": "client/name",
            "provider": {"order": ["openai"], "zdr": true},
            "messages": [{"role": "user", "content": "hi"}]
        });
        let kept = same_dialect_body(Dialect::OpenAiChat, &raw, "gpt-4.1", false, false);
        assert!(kept.get("provider").is_some());
        let stripped = same_dialect_body(Dialect::OpenAiChat, &raw, "gpt-4.1", false, true);
        assert!(stripped.get("provider").is_none());
        assert_eq!(stripped["model"], "gpt-4.1");
        assert_eq!(stripped["messages"][0]["content"], "hi");
        assert!(raw.get("provider").is_some());
    }
}
