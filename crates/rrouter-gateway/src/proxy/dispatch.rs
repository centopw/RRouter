use super::cache::PendingRecord;
use super::guard::{external_post_check, guard_output, reply_text, PostStop};
use super::outbound::{Attempt, StreamRoute};
use super::policy::{affinity_of, apply_rules, divert_on_budget, stream_only};
use super::stream::{reassemble, stream_response};
use super::trace::{endpoint_of, record_once, Recorded, RequestTrace};
use super::wire::json_text_response;
use crate::state::{AppState, Caller};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::Response;
use rrouter_core::{ChatRequest, ChatResponse, Dialect, Error, Part, Result};
use rrouter_router::{Candidate, Plan, PlanRequest, ProviderPolicy};
use rrouter_store::Guardrails;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

const SMART_DECISION_TIMEOUT: Duration = Duration::from_secs(8);

const SMART_DECISION_MAX_TOKENS: u32 = 128;

const SMART_PROMPT_CHARS: usize = 4_000;

async fn resolve_combo(
    state: &AppState,
    model: &str,
) -> Result<Option<(String, std::sync::Arc<rrouter_store::Combo>)>> {
    let config = state.planner.config(&state.store).await?;
    let direct = model.strip_prefix("combo:").unwrap_or(model);
    if let Some(combo) = config.combo(&state.store, direct).await? {
        return Ok(Some((direct.to_string(), combo)));
    }
    if model == direct {
        if let Some(target) = config.alias_target(model).map(str::to_string) {
            let name = target
                .strip_prefix("combo:")
                .map(str::to_string)
                .unwrap_or(target);
            if let Some(combo) = config.combo(&state.store, &name).await? {
                return Ok(Some((name, combo)));
            }
        }
    }
    Ok(None)
}

pub(super) async fn combo_rotation(
    state: &Arc<AppState>,
    model: &str,
    canonical: &ChatRequest,
    affinity: u64,
    key: Option<Uuid>,
    trace: &RequestTrace,
) -> Result<Option<usize>> {
    let Some((name, combo)) = resolve_combo(state, model).await? else {
        return Ok(None);
    };
    let offered = offered_members(state, &combo).await;
    match combo.strategy {
        rrouter_store::ComboStrategy::Fallback => Ok(None),
        rrouter_store::ComboStrategy::RoundRobin => Ok(match combo.models.len() {
            0 => Some(0),
            count => Some(rotation_pick(
                (affinity % count as u64) as usize,
                offered.as_deref(),
            )),
        }),
        rrouter_store::ComboStrategy::Smart => {
            if let Some(index) = state.planner.lookup_combo_lease(affinity, &name) {
                if index < combo.models.len() && offered.as_ref().is_none_or(|o| o.contains(&index))
                {
                    return Ok(Some(index));
                }
            }
            let start = smart_start(
                state,
                &name,
                &combo,
                canonical,
                key,
                trace,
                offered.as_deref(),
            )
            .await?;
            if let Some(index) = start {
                state.planner.record_combo_lease(affinity, &name, index);
                Ok(Some(index))
            } else {
                Ok(Some(rotation_pick(0, offered.as_deref())))
            }
        }
    }
}

fn rotation_pick(start: usize, offered: Option<&[usize]>) -> usize {
    let Some(offered) = offered else {
        return start;
    };
    match offered.iter().copied().find(|index| *index >= start) {
        Some(index) => index,
        None => offered.first().copied().unwrap_or(start),
    }
}

async fn offered_members(
    state: &Arc<AppState>,
    combo: &rrouter_store::Combo,
) -> Option<Vec<usize>> {
    let listings = state
        .planner
        .combo_listings(
            &state.catalog,
            &state.store,
            &|segment: &str| state.provider_by_ref(segment),
            &combo.models,
        )
        .await?;
    Some(
        listings
            .iter()
            .enumerate()
            .filter(|(_, listing)| listing.state != rrouter_router::MemberListingState::Missing)
            .map(|(index, _)| index)
            .collect(),
    )
}

async fn smart_start(
    state: &Arc<AppState>,
    name: &str,
    combo: &rrouter_store::Combo,
    canonical: &ChatRequest,
    key: Option<Uuid>,
    trace: &RequestTrace,
    offered: Option<&[usize]>,
) -> Result<Option<usize>> {
    let Some(router) = combo
        .router_model
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    else {
        tracing::warn!(request_id = %trace.request_id, combo = %name, "smart combo has no router_model; using the first candidate");
        return Ok(None);
    };
    if router == name || resolve_combo(state, router).await?.is_some() {
        tracing::warn!(request_id = %trace.request_id, combo = %name, router = %router, "smart combo router_model resolves to a combo; using the first candidate");
        return Ok(None);
    }
    let choices: Vec<(usize, String)> = match offered {
        Some(offered) => offered
            .iter()
            .filter_map(|index| {
                combo
                    .models
                    .get(*index)
                    .map(|model| (*index, model.clone()))
            })
            .collect(),
        None => combo
            .models
            .iter()
            .enumerate()
            .map(|(index, model)| (index, model.clone()))
            .collect(),
    };
    if choices.is_empty() {
        return Ok(None);
    }
    let names: Vec<String> = choices.iter().map(|(_, name)| name.clone()).collect();
    let prompt = smart_prompt(canonical, &names);
    let body = serde_json::json!({
        "model": router,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": SMART_DECISION_MAX_TOKENS,
        "temperature": 0.0,
        "stream": false,
    });
    let call = Box::pin(complete_for(state, Dialect::OpenAiChat, &body, key));
    let decision = tokio::time::timeout(SMART_DECISION_TIMEOUT, call).await;
    let start = match decision {
        Ok(Ok(response)) => match smart_choice(&response, &names) {
            Some(index) => Some(choices[index].0),
            None => {
                tracing::warn!(request_id = %trace.request_id, combo = %name, router = %router, "smart combo returned no listed choice; using the first candidate");
                None
            }
        },
        Ok(Err(error)) => {
            tracing::warn!(request_id = %trace.request_id, combo = %name, router = %router, error = %error, "smart combo decision failed; using the first candidate");
            None
        }
        Err(_) => {
            tracing::warn!(request_id = %trace.request_id, combo = %name, router = %router, "smart combo decision timed out; using the first candidate");
            None
        }
    };
    Ok(start)
}

fn smart_prompt(canonical: &ChatRequest, models: &[String]) -> String {
    let request = canonical
        .messages
        .iter()
        .rev()
        .find(|message| message.role == rrouter_core::Role::User)
        .map(|message| message.joined_text())
        .unwrap_or_default();
    let request: String = request.chars().take(SMART_PROMPT_CHARS).collect();
    let mut prompt = String::from(
        "You are a routing policy for a language-model gateway. Choose exactly one \
         candidate for the user request. Reply with JSON only, in the form \
         {\"choice\":\"<exact candidate>\"}.\n\nCandidates:\n",
    );
    for (index, model) in models.iter().enumerate() {
        prompt.push_str(&format!("{}. {model}\n", index + 1));
    }
    prompt.push_str("\nUser request:\n");
    prompt.push_str(&request);
    prompt
}

fn smart_choice(response: &ChatResponse, models: &[String]) -> Option<usize> {
    let text: String = response
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let text = text.trim();
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    let value: Value = serde_json::from_str(&text[start..=end]).ok()?;
    let choice = value.get("choice")?.as_str()?.trim();
    models.iter().position(|model| model == choice)
}

fn free_fallback_reason(err: &Error) -> Option<&'static str> {
    match err {
        Error::Limited { code, .. } => match *code {
            "budget_exhausted" | "team_budget_exhausted" | "quota_exhausted" => Some("quota"),
            "all_candidates_cooling_down" => Some("rate_limit"),
            _ => None,
        },
        Error::Upstream { status: 429, .. } => Some("rate_limit"),
        Error::Upstream { status: 402, .. } => Some("payment_required"),
        _ => None,
    }
}

fn attach_fallback_headers(resp: &mut Response, reason: &str, candidate: &Candidate) {
    let headers = resp.headers_mut();
    headers.insert("x-rrouter-fallback", HeaderValue::from_static("free"));
    if let Ok(val) = HeaderValue::from_str(reason) {
        headers.insert("x-rrouter-fallback-reason", val);
    }
    let model = format!("{}/{}", candidate.provider, candidate.model);
    if let Ok(val) = HeaderValue::from_str(&model) {
        headers.insert("x-rrouter-fallback-model", val);
    }
}

fn restore_paid_labels(trace: &RequestTrace, paid: &(String, Option<Uuid>)) {
    let mut labels = trace.labels();
    labels.provider.clone_from(&paid.0);
    labels.connection = paid.1;
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn try_free_fallback(
    state: &Arc<AppState>,
    inbound: Dialect,
    headers: &HeaderMap,
    caller: &Caller,
    body: &Value,
    canonical: &ChatRequest,
    affinity: u64,
    original_model: &str,
    policy: Option<&ProviderPolicy>,
    trace: &RequestTrace,
    started: Instant,
    permit: Option<crate::state::SlotGuard>,
    redact_pii: bool,
    paid_err: Error,
) -> Result<Response> {
    if rrouter_router::free_mode::is_free_ref(original_model)
        || policy.is_some_and(|p| p.allow_fallbacks == Some(false))
    {
        return Err(paid_err);
    }
    if let Some(allowed) = caller.allowed_models() {
        if !rrouter_router::model_allowed(allowed, "free") {
            return Err(paid_err);
        }
    }
    let Some(reason) = free_fallback_reason(&paid_err) else {
        return Err(paid_err);
    };
    if !crate::free_mode::fallback_enabled(state.store.as_ref()).await {
        return Err(paid_err);
    }

    let paid_labels = {
        let labels = trace.labels();
        (labels.provider.clone(), labels.connection)
    };

    let config = state.config.load();
    let routing = state.config.routing();
    state.sync_lease_config(&routing);
    let capacity = crate::provider_usage::cached_hints();
    let policy_owned = policy.cloned();
    let Ok(plan) = state
        .planner
        .plan_with_capacity(
            state.catalog.as_ref(),
            state.store.as_ref(),
            PlanRequest {
                model: "free",
                stream: canonical.stream,
                affinity: Some(affinity),
                strategy: config.strategy,
                policy: policy_owned.as_ref(),
                allowed_models: None,
                team_id: caller.team_id(),
                canary: None,
                canary_seed: 0,
                combo_start: None,
                default_group: None,
            },
            Some(&capacity),
            f64::from(config.subscription_reserve_percent),
        )
        .await
    else {
        return Err(paid_err);
    };
    if plan.candidates.is_empty() {
        return Err(paid_err);
    }

    tracing::info!(
        request_id = %trace.request_id,
        requested_model = %original_model,
        fallback_reason = reason,
        candidates = plan.candidates.len(),
        "falling back to free model pool"
    );
    trace.set_fallback_reason(Some(reason));
    trace.label_plan(&plan);
    let _ = trace.take_budget_hold();

    let client_stream = plan.stream || canonical.stream;
    let upstream_stream = client_stream || plan.candidates.iter().any(|c| stream_only(state, c));
    let attempt = Attempt {
        state,
        inbound,
        canonical: canonical.clone(),
        affinity,
        raw: body,
        upstream_stream,
        trace,
        strip_provider: policy.is_some(),
        client_headers: Some(headers),
        redact_pii,
        recovered: Mutex::new(Vec::new()),
        resolved_dialects: Mutex::new(std::collections::HashMap::new()),
        cached_outbound: Mutex::new(None),
    };
    let key_id = caller.key_id();

    if !client_stream {
        let outcome: Result<(Candidate, rrouter_core::ChatResponse)> = if upstream_stream {
            match state
                .dispatcher
                .run_streaming(&plan, |c| attempt.open_stream(c))
                .await
            {
                Ok((candidate, mut bytes, verdict)) => {
                    let open = StreamRoute {
                        upstream: attempt.route_dialect(&candidate),
                        client_model: candidate.model.clone(),
                    };
                    reassemble(&open, &mut bytes, &verdict)
                        .await
                        .map(|assembled| (candidate, assembled))
                }
                Err(e) => Err(e),
            }
        } else {
            match state.dispatcher.run(&plan, |c| attempt.send_once(c)).await {
                Ok(out) => out.result.map(|resp| (out.candidate, resp)),
                Err(e) => Err(e),
            }
        };
        let (candidate, mut resp) = match outcome {
            Ok(pair) => pair,
            Err(_) => {
                trace.set_fallback_reason(None);
                restore_paid_labels(trace, &paid_labels);
                return Err(paid_err);
            }
        };
        state.planner.record_lease(
            affinity,
            &plan.model,
            caller.team_id(),
            candidate.connection,
        );
        let served_model = format!("{}/{}", candidate.provider, candidate.model);
        let recorded = Recorded {
            candidate: &candidate,
            model: &served_model,
            resolved_ref: trace.resolved_ref(),
            route_trail: trace.route_trail(),
            endpoint: endpoint_of(inbound),
            usage: resp.usage,
            key: key_id,
            track_tpm: trace.tracks_tpm(),
            request_id: trace.request_id,
            trace_id: trace.trace_id(),
            meta: trace.meta(),
            finish_reason: Some(resp.finish_reason.openai()),
            started,
            upstream_ms: trace.upstream_ms(),
            ttft: None,
            streamed: false,
            status: 200,
            error: None,
            budget_hold: None,
        };
        if let Some(guardrails) = caller.output_guardrails() {
            guard_output(state, guardrails, &reply_text(&resp), &recorded)?;
        }
        if redact_pii {
            let report = crate::redaction::redact_chat_response(&mut resp);
            if report.redacted {
                crate::metrics::pii_redacted(crate::metrics::RedactStage::Output, &report);
            }
        }
        record_once(state, recorded);
        let out = rrouter_translate::build_response(inbound, &resp)?;
        let mut http_resp = json_text_response(out.to_string());
        attach_fallback_headers(&mut http_resp, reason, &candidate);
        return Ok(http_resp);
    }

    let (candidate, bytes, verdict) = match state
        .dispatcher
        .run_streaming(&plan, |c| attempt.open_stream(c))
        .await
    {
        Ok(triple) => triple,
        Err(_) => {
            trace.set_fallback_reason(None);
            restore_paid_labels(trace, &paid_labels);
            return Err(paid_err);
        }
    };
    state.planner.record_lease(
        affinity,
        &plan.model,
        caller.team_id(),
        candidate.connection,
    );
    let open = StreamRoute {
        upstream: attempt.route_dialect(&candidate),
        client_model: candidate.model.clone(),
    };
    let served_model = format!("{}/{}", candidate.provider, candidate.model);
    let mut http_resp = stream_response(
        inbound,
        PendingRecord {
            recorded: trace.recorded_flag(),
            state: Arc::clone(state),
            candidate: candidate.clone(),
            model: served_model,
            resolved_ref: trace.resolved_ref(),
            route_trail: trace.route_trail(),
            started,
            upstream_ms: trace.upstream_ms(),
            key: key_id,
            track_tpm: trace.tracks_tpm(),
            request_id: trace.request_id,
            trace_id: trace.trace_id().to_string(),
            meta: trace.meta(),
            _permit: permit,
            budget_hold: None,
            cache_write: None,
        },
        open,
        bytes,
        verdict,
        caller.output_guardrails().cloned(),
        redact_pii,
        None,
    );
    attach_fallback_headers(&mut http_resp, reason, &candidate);
    trace.mark_recorded();
    Ok(http_resp)
}

pub async fn complete(
    state: &Arc<AppState>,
    inbound: Dialect,
    body: &Value,
) -> Result<rrouter_core::ChatResponse> {
    complete_for(state, inbound, body, None).await
}

pub async fn complete_for(
    state: &Arc<AppState>,
    inbound: Dialect,
    body: &Value,
    key: Option<Uuid>,
) -> Result<rrouter_core::ChatResponse> {
    let trace = RequestTrace::new(Uuid::new_v4(), inbound, None);
    let policy = ProviderPolicy::from_body(body)?;
    let team_id = match key {
        Some(id) => {
            if let Some(api_key) = state.store.get_api_key(id).await? {
                trace.track_tpm_for(&api_key);
                api_key.team_id
            } else {
                None
            }
        }
        None => None,
    };
    let canonical = rrouter_translate::parse_request(inbound, body)?;
    let model = state.mapped_model(key, &canonical.model).await?;
    let affinity = affinity_of(&canonical);
    let combo_start = combo_rotation(state, &model, &canonical, affinity, key, &trace).await?;
    complete_traced(
        state,
        inbound,
        body,
        key,
        None,
        None,
        None,
        policy.as_ref(),
        None,
        team_id,
        combo_start,
        affinity,
        &trace,
        false,
    )
    .await
    .map(|(_, resp, _)| resp)
}

#[allow(clippy::too_many_arguments)]
async fn complete_traced(
    state: &Arc<AppState>,
    inbound: Dialect,
    body: &Value,
    key: Option<Uuid>,
    guardrails: Option<&Guardrails>,
    post_guard: Option<&crate::guardrail::Config>,
    client: Option<&HeaderMap>,
    policy: Option<&ProviderPolicy>,
    allowed_models: Option<&[String]>,
    team_id: Option<Uuid>,
    combo_start: Option<usize>,
    affinity: u64,
    trace: &RequestTrace,
    redact_pii: bool,
) -> Result<(Candidate, rrouter_core::ChatResponse, Option<PostStop>)> {
    trace.set_key(key);
    let started = Instant::now();
    let canonical = rrouter_translate::parse_request(inbound, body)?;
    let model = state.mapped_model(key, &canonical.model).await?;
    trace.set_model(&model);
    trace.set_requested_model(&canonical.model);
    trace.set_reasoning_effort(body);
    let config = state.config.load();
    let routing = state.config.routing();
    state.sync_lease_config(&routing);
    let mut model = model;
    let mut policy_owned = policy.cloned();
    apply_rules(
        &routing.rules,
        &mut model,
        &mut policy_owned,
        key,
        team_id,
        client,
        body,
    )?;
    divert_on_budget(state, &routing, key, &mut model).await?;
    trace.set_model(&model);
    let canary_seed = trace.canary_seed(Some(affinity));
    let capacity = crate::provider_usage::cached_hints();
    let fit_models = rrouter_router::request_models(body)?;
    let fit = rrouter_router::ContextFit {
        prompt_tokens: rrouter_router::estimate_prompt_tokens(body),
        max_tokens: rrouter_router::requested_max_tokens(body),
        models: &fit_models,
    };
    let plan = state
        .planner
        .plan_fitted(
            state.catalog.as_ref(),
            state.store.as_ref(),
            PlanRequest {
                model: &model,
                stream: canonical.stream,
                affinity: Some(affinity),
                strategy: config.strategy,
                policy: policy_owned.as_ref(),
                allowed_models,
                team_id,
                canary: config.canary.as_ref(),
                canary_seed,
                combo_start,
                default_group: None,
            },
            fit,
            Some(&capacity),
            f64::from(config.subscription_reserve_percent),
        )
        .await?;
    trace.label_plan(&plan);
    let upstream_stream =
        plan.stream || canonical.stream || plan.candidates.iter().any(|c| stream_only(state, c));
    let attempt = Attempt {
        state,
        inbound,
        canonical,
        affinity,
        raw: body,
        upstream_stream,
        trace,
        strip_provider: policy.is_some(),
        client_headers: client,
        redact_pii,
        recovered: Mutex::new(Vec::new()),
        resolved_dialects: Mutex::new(std::collections::HashMap::new()),
        cached_outbound: Mutex::new(None),
    };

    complete_planned(
        &plan, &attempt, started, key, guardrails, post_guard, team_id,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn complete_planned(
    plan: &Plan,
    attempt: &Attempt<'_>,
    started: Instant,
    key: Option<Uuid>,
    guardrails: Option<&Guardrails>,
    post_guard: Option<&crate::guardrail::Config>,
    team_id: Option<Uuid>,
) -> Result<(Candidate, rrouter_core::ChatResponse, Option<PostStop>)> {
    let state = attempt.state;
    let inbound = attempt.inbound;
    let affinity = attempt.affinity;
    let trace = attempt.trace;
    let upstream_stream = attempt.upstream_stream;

    if !upstream_stream {
        let outcome = state.dispatcher.run(plan, |c| attempt.send_once(c)).await?;
        let candidate = outcome.candidate.clone();
        let mut resp = outcome.result?;
        state
            .planner
            .record_lease(affinity, &plan.model, team_id, candidate.connection);
        let recorded = Recorded {
            candidate: &candidate,
            model: &plan.model,
            resolved_ref: trace.resolved_ref(),
            route_trail: trace.route_trail(),
            endpoint: endpoint_of(inbound),
            usage: resp.usage,
            key,
            track_tpm: trace.tracks_tpm(),
            request_id: trace.request_id,
            trace_id: trace.trace_id(),
            meta: trace.meta(),
            finish_reason: Some(resp.finish_reason.openai()),
            started,
            upstream_ms: trace.upstream_ms(),
            ttft: None,
            streamed: false,
            status: 200,
            error: None,
            budget_hold: trace.take_budget_hold(),
        };
        if let Some(policy) = guardrails {
            guard_output(state, policy, &reply_text(&resp), &recorded)?;
        }
        if let Some(cfg) = post_guard {
            let call = crate::guardrail::Call {
                model: &plan.model,
                key_id: key,
                team_id,
                request_id: trace.request_id,
            };
            if let Some(stop) = external_post_check(&state.http, cfg, &mut resp, call).await {
                record_once(
                    state,
                    Recorded {
                        status: stop.status(),
                        error: Some(stop.note()),
                        ..recorded.clone()
                    },
                );
                trace.mark_recorded();
                return Ok((candidate, resp, Some(stop)));
            }
        }
        record_once(state, recorded);
        trace.mark_recorded();
        return Ok((candidate, resp, None));
    }

    let (candidate, mut bytes, verdict) = state
        .dispatcher
        .run_streaming(plan, |c| attempt.open_stream(c))
        .await?;
    let open = StreamRoute {
        upstream: attempt.route_dialect(&candidate),
        client_model: candidate.model.clone(),
    };
    let mut assembled = reassemble(&open, &mut bytes, &verdict).await?;
    state
        .planner
        .record_lease(affinity, &plan.model, team_id, candidate.connection);
    let recorded = Recorded {
        candidate: &candidate,
        model: &plan.model,
        resolved_ref: trace.resolved_ref(),
        route_trail: trace.route_trail(),
        endpoint: endpoint_of(inbound),
        usage: assembled.usage,
        key,
        track_tpm: trace.tracks_tpm(),
        request_id: trace.request_id,
        trace_id: trace.trace_id(),
        meta: trace.meta(),
        finish_reason: Some(assembled.finish_reason.openai()),
        started,
        upstream_ms: trace.upstream_ms(),
        ttft: None,
        streamed: false,
        status: 200,
        error: None,
        budget_hold: trace.take_budget_hold(),
    };
    if let Some(policy) = guardrails {
        guard_output(state, policy, &reply_text(&assembled), &recorded)?;
    }
    if let Some(cfg) = post_guard {
        let call = crate::guardrail::Call {
            model: &plan.model,
            key_id: key,
            team_id,
            request_id: trace.request_id,
        };
        if let Some(stop) = external_post_check(&state.http, cfg, &mut assembled, call).await {
            record_once(
                state,
                Recorded {
                    status: stop.status(),
                    error: Some(stop.note()),
                    ..recorded.clone()
                },
            );
            trace.mark_recorded();
            return Ok((candidate, assembled, Some(stop)));
        }
    }
    record_once(state, recorded);
    trace.mark_recorded();
    Ok((candidate, assembled, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    use rrouter_core::Error;

    #[test]
    fn fallback_reason_names_only_quota_rate_limit_and_payment() {
        let quota = |code: &'static str| Error::Limited {
            code,
            message: "x".into(),
            retry_after_secs: 0,
        };
        assert_eq!(
            free_fallback_reason(&quota("budget_exhausted")),
            Some("quota")
        );
        assert_eq!(
            free_fallback_reason(&quota("team_budget_exhausted")),
            Some("quota")
        );
        assert_eq!(
            free_fallback_reason(&quota("quota_exhausted")),
            Some("quota")
        );
        assert_eq!(
            free_fallback_reason(&quota("all_candidates_cooling_down")),
            Some("rate_limit")
        );

        let upstream = |status: u16| Error::Upstream {
            provider: "opencode".into(),
            status,
            body: "{}".into(),
            payload: None,
        };
        assert_eq!(free_fallback_reason(&upstream(429)), Some("rate_limit"));
        assert_eq!(
            free_fallback_reason(&upstream(402)),
            Some("payment_required")
        );

        assert_eq!(free_fallback_reason(&upstream(401)), None);
        assert_eq!(free_fallback_reason(&upstream(400)), None);
        assert_eq!(free_fallback_reason(&upstream(500)), None);
        assert_eq!(free_fallback_reason(&quota("rate_limited_by_rpm")), None);
        assert_eq!(
            free_fallback_reason(&Error::Unauthorized("nope".into())),
            None
        );
    }
}

#[cfg(test)]
mod attempt_rotation_tests {
    use super::rotation_pick;

    #[test]
    fn a_skipped_member_does_not_shift_a_healthy_choice() {
        let offered = [0_usize, 2];
        assert_eq!(rotation_pick(0, Some(&offered)), 0);
        assert_eq!(rotation_pick(2, Some(&offered)), 2);
        assert_eq!(rotation_pick(1, Some(&offered)), 2);
        assert_eq!(rotation_pick(1, None), 1);
    }

    #[test]
    fn a_start_past_the_last_offered_member_wraps_to_the_first() {
        let offered = [0_usize, 2];
        assert_eq!(rotation_pick(2, Some(&offered)), 2);
        let only_later = [0_usize];
        assert_eq!(rotation_pick(2, Some(&only_later)), 0);
    }
}
