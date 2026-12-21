use super::admission::{
    admit_model_or_explain, authenticate_headers, provider_policy, read_body, take_slot,
};
use super::cache::{
    cache_bypassed, cache_scope, decode_cached_response, insert_cache_header, serve_cache_hit,
    spawn_cache_write, PendingRecord, SemanticLookup, DEFAULT_STREAM_CACHE_MAX_BYTES,
    SEMANTIC_SCAN_LIMIT,
};
use super::capture::{capture_request, capture_response};
use super::dispatch::{combo_rotation, complete_planned, try_free_fallback};
use super::guard::{
    external_post_check, guard_output, guardrail_blocked_response, guardrail_unavailable_response,
    replace_messages, reply_text,
};
use super::outbound::{build_pending_cache_write, Attempt, StreamRoute};
use super::policy::{
    affinity_of, apply_rules, caveman_enabled, context_mode_enabled, divert_on_budget,
    record_compression, record_rtk, rtk_enabled, session_affinity, stream_only,
};
use super::stream::{reassemble, stream_response};
use super::trace::{endpoint_of, record_once, Recorded, RequestTrace};
use super::upstream::{cache_exempt, embed_text_with_timeout};
use super::wire::{json_text_response, MAX_BODY_BYTES, MAX_INTERNAL_REPLY_BODY};
use crate::config::CacheMode;
use crate::guardrail::Verdict;
use crate::overloaded_response;
use crate::state::{check_prompt, dialect_of, prompt_text, AppState, Caller};
use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::Response;
use bytes::Bytes;
use rrouter_core::{ChatResponse, Dialect, Result};
use rrouter_router::PlanRequest;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub(crate) async fn gateway_chat(
    state: &Arc<AppState>,
    body: Value,
    api_key: Option<&str>,
    timeout: Duration,
    headers: &[(&str, &str)],
) -> std::result::Result<Value, String> {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    if let Some(key) = api_key {
        builder = builder.header("authorization", format!("Bearer {key}"));
    }
    let mut request = builder
        .body(Body::from(body.to_string()))
        .map_err(|_| "could not build the request".to_string())?;
    if api_key.is_none() {
        request.extensions_mut().insert(crate::state::InternalCall);
    }
    let (status, bytes) = tokio::time::timeout(timeout, async move {
        let response = proxy(State(Arc::clone(state)), request).await;
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), MAX_INTERNAL_REPLY_BODY)
            .await
            .unwrap_or_default();
        (status, bytes)
    })
    .await
    .map_err(|_| format!("timed out after {}s", timeout.as_secs()))?;
    let raw = String::from_utf8_lossy(&bytes).to_string();
    let value: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    if !status.is_success() {
        let message = value
            .get("error")
            .and_then(|error| error.get("message").or(Some(error)))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("gateway answered {status}"));
        return Err(message);
    }
    Ok(value)
}

pub async fn proxy(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let inbound = dialect_of(req.uri());
    let (parts, body) = req.into_parts();
    let trace = RequestTrace::new(Uuid::new_v4(), inbound, Some(&parts.headers));
    trace.attach(&state);
    let started = Instant::now();
    let caller = if parts
        .extensions
        .get::<crate::state::InternalCall>()
        .is_some()
    {
        trace.authenticate_internal()
    } else {
        match authenticate_headers(&state, &trace, &parts.headers).await {
            Ok(caller) => caller,
            Err(err) => return trace.fail(&state, started, inbound, &err),
        }
    };
    let raw = match read_body(&state, body, MAX_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(err) => return trace.fail(&state, started, inbound, &err),
    };
    let permit = match take_slot(&state).await {
        Ok(permit) => permit,
        Err(_) => return trace.respond(started.elapsed(), overloaded_response(inbound)),
    };
    trace.note_inbound_body(&raw);
    let supported = matches!(
        inbound,
        Dialect::OpenAiChat | Dialect::OpenAiResponses | Dialect::AnthropicMessages
    );
    let (parsed_body, anatomy, anatomy_text) = if supported && crate::settings::capture_bodies() {
        let parsed_body = serde_json::from_slice::<Value>(&raw).ok();
        let anatomy = parsed_body
            .as_ref()
            .map(|body| rrouter_translate::request_anatomy(inbound, body));
        let anatomy_text = anatomy
            .as_ref()
            .and_then(|value| serde_json::to_string(value).ok());
        (parsed_body, anatomy, anatomy_text)
    } else {
        (None, None, None)
    };
    capture_request(
        &state,
        trace.request_id,
        inbound,
        &parts.headers,
        &raw,
        anatomy_text.as_deref(),
    );
    match handle(
        &state,
        inbound,
        &parts.headers,
        InboundRequest {
            raw: raw.clone(),
            parsed: parsed_body,
            anatomy,
        },
        &trace,
        permit,
        caller,
    )
    .await
    {
        Ok(resp) => capture_response(
            &state,
            trace.request_id,
            trace.respond(started.elapsed(), resp),
        ),
        Err(e) => trace.fail(&state, started, inbound, &e),
    }
}

struct InboundRequest {
    raw: Bytes,
    parsed: Option<Value>,
    anatomy: Option<Value>,
}

async fn handle(
    state: &Arc<AppState>,
    inbound: Dialect,
    headers: &axum::http::HeaderMap,
    request_body: InboundRequest,
    trace: &RequestTrace,
    permit: Option<crate::state::SlotGuard>,
    caller: Caller,
) -> Result<Response> {
    let started = Instant::now();
    let config = state.config.load();

    let InboundRequest {
        raw,
        parsed,
        anatomy,
    } = request_body;
    let mut body: Value = match parsed {
        Some(body) => body,
        None => serde_json::from_slice(&raw)?,
    };
    let mut canonical = rrouter_translate::parse_request(inbound, &body)?;
    let model = state
        .mapped_model(caller.key_id(), &canonical.model)
        .await?;
    trace.set_model(&model);
    trace.set_requested_model(&canonical.model);
    trace.set_reasoning_effort(&body);
    check_prompt(&caller, &prompt_text(&canonical))?;
    let external_guardrail = crate::settings::external_guardrail();
    if let Some(cfg) = external_guardrail
        .as_ref()
        .filter(|cfg| cfg.mode.runs_pre())
    {
        let call = crate::guardrail::Call {
            model: &model,
            key_id: caller.key_id(),
            team_id: caller.team_id(),
            request_id: trace.request_id,
        };
        match crate::guardrail::pre(&state.http, cfg, call, &body).await {
            Verdict::Allow => {}
            Verdict::Redact { payload } => {
                replace_messages(&mut body, payload);
                canonical = rrouter_translate::parse_request(inbound, &body)?;
                check_prompt(&caller, &prompt_text(&canonical))?;
            }
            Verdict::Block { reason } => {
                return Ok(guardrail_blocked_response(inbound, &reason));
            }
            Verdict::Unavailable { detail } => {
                return Ok(guardrail_unavailable_response(inbound, &detail));
            }
        }
    }
    let post_guard = external_guardrail
        .as_ref()
        .filter(|cfg| cfg.mode.runs_post())
        .cloned();
    let redact_pii = caller.guardrails().is_some_and(|policy| policy.redact_pii);
    if redact_pii {
        let report = crate::redaction::redact_json_body(&mut body);
        if report.redacted {
            crate::metrics::pii_redacted(crate::metrics::RedactStage::Input, &report);
            tracing::debug!(stage = "input", %report, "pii redacted");
            canonical = rrouter_translate::parse_request(inbound, &body)?;
        }
    }
    let mut policy = provider_policy(&body, headers)?;
    let routing = state.config.routing();
    let mut model = model;
    apply_rules(
        &routing.rules,
        &mut model,
        &mut policy,
        caller.key_id(),
        caller.team_id(),
        Some(headers),
        &body,
    )?;
    divert_on_budget(state, &routing, caller.key_id(), &mut model).await?;
    trace.set_model(&model);
    let key_id = caller.key_id();
    if let Err(err) = admit_model_or_explain(state, &caller, &model, trace).await {
        let affinity = session_affinity(headers, routing.session_header.as_deref(), key_id)
            .unwrap_or_else(|| affinity_of(&canonical));
        return try_free_fallback(
            state,
            inbound,
            headers,
            &caller,
            &body,
            &canonical,
            affinity,
            &model,
            policy.as_ref(),
            trace,
            started,
            permit,
            redact_pii,
            err,
        )
        .await;
    }
    let key_id = caller.key_id();
    if crate::settings::context_analytics() {
        if let Some(anatomy) = anatomy.as_ref() {
            let (snapshot, groups) = crate::context_analytics::build_records(
                trace.request_id,
                crate::now_unix(),
                key_id,
                headers,
                &model,
                &canonical,
                anatomy,
            );
            crate::context_analytics::spawn_record(state, snapshot, groups);
        } else if matches!(
            inbound,
            Dialect::OpenAiChat | Dialect::OpenAiResponses | Dialect::AnthropicMessages
        ) {
            crate::context_analytics::spawn_raw_record(
                state,
                raw.clone(),
                crate::context_analytics::RawRecord {
                    request_id: trace.request_id,
                    ts: crate::now_unix(),
                    key_id,
                    model: model.clone(),
                    dialect: inbound,
                    client: crate::context_analytics::client_label(Some(headers)).to_string(),
                    explicit_session: crate::headers::session_id_of(Some(headers)),
                },
            );
        }
    }
    let affinity = session_affinity(headers, routing.session_header.as_deref(), key_id)
        .unwrap_or_else(|| affinity_of(&canonical));
    let mut rtk_stats: Option<rrouter_rtk::Stats> = None;
    let rtk_on = rtk_enabled(headers);
    let context_on = context_mode_enabled(headers);
    let current_policy = rrouter_rtk::Policy {
        rtk: rtk_on,
        context: context_on.then(crate::settings::context_mode_level),
    };
    let (prefix_segments, tail_policy) =
        state
            .rtk_watermarks
            .resolve_and_update(affinity, &body, current_policy);
    let rtk_active =
        tail_policy.is_active() || prefix_segments.iter().any(|seg| seg.policy.is_active());
    if rtk_active {
        if let Some(stats) = rrouter_rtk::compress_source_with_policy(
            &mut body,
            inbound,
            &prefix_segments,
            tail_policy,
        ) {
            record_rtk(&stats);
            canonical = rrouter_translate::parse_request(inbound, &body)?;
            rtk_stats = Some(stats);
        }
    }
    let affinity = session_affinity(headers, routing.session_header.as_deref(), key_id)
        .unwrap_or_else(|| affinity_of(&canonical));
    let mut caveman_injected = false;
    if caveman_enabled(headers) {
        let level = crate::settings::caveman_level();
        if rrouter_caveman::inject(&mut body, inbound, level) {
            crate::metrics::caveman();
            tracing::info!(level = level.as_str(), "caveman instruction injected");
            canonical = rrouter_translate::parse_request(inbound, &body)?;
            caveman_injected = true;
        }
    }
    if rtk_stats.is_some() || caveman_injected {
        record_compression(
            state,
            trace.request_id,
            key_id,
            rtk_stats.as_ref(),
            caveman_injected,
        );
    }
    state.sync_lease_config(&routing);
    let canary_seed = trace.canary_seed(Some(affinity));
    let combo_start = combo_rotation(state, &model, &canonical, affinity, key_id, trace).await?;
    let capacity = crate::provider_usage::cached_hints();
    let fit_models = rrouter_router::request_models(&body)?;
    let fit = rrouter_router::ContextFit {
        prompt_tokens: rrouter_router::estimate_prompt_tokens(&body),
        max_tokens: rrouter_router::requested_max_tokens(&body),
        models: &fit_models,
    };
    let plan = match state
        .planner
        .plan_fitted(
            state.catalog.as_ref(),
            state.store.as_ref(),
            PlanRequest {
                model: &model,
                stream: canonical.stream,
                affinity: Some(affinity),
                strategy: config.strategy,
                policy: policy.as_ref(),
                allowed_models: caller.allowed_models(),
                team_id: caller.team_id(),
                canary: config.canary.as_ref(),
                canary_seed,
                combo_start,
                default_group: caller.default_group(),
            },
            fit,
            Some(&capacity),
            f64::from(config.subscription_reserve_percent),
        )
        .await
    {
        Ok(plan) => plan,
        Err(err) => {
            return try_free_fallback(
                state,
                inbound,
                headers,
                &caller,
                &body,
                &canonical,
                affinity,
                &model,
                policy.as_ref(),
                trace,
                started,
                permit,
                redact_pii,
                err,
            )
            .await;
        }
    };
    trace.label_plan(&plan);
    let client_stream = plan.stream || canonical.stream;
    let upstream_stream = client_stream || plan.candidates.iter().any(|c| stream_only(state, c));

    let attempt = Attempt {
        state,
        inbound,
        canonical: canonical.clone(),
        affinity,
        raw: &body,
        upstream_stream,
        trace,
        strip_provider: policy.is_some(),
        client_headers: Some(headers),
        redact_pii,
        recovered: Mutex::new(Vec::new()),
        resolved_dialects: Mutex::new(std::collections::HashMap::new()),
        cached_outbound: Mutex::new(None),
    };

    let bypassed = cache_bypassed(headers);
    let primary_cacheable = !bypassed
        && plan
            .candidates
            .first()
            .is_some_and(|candidate| !cache_exempt(&candidate.provider));
    let scope_key = cache_scope(&caller);
    let cache_key = if primary_cacheable
        && (config.cache != CacheMode::Off || config.semantic_cache != CacheMode::Off)
    {
        match attempt.cache_key(&plan.candidates[0], &scope_key) {
            Ok(key) => Some(key),
            Err(e) => {
                tracing::warn!(error = %e, "response cache: canonical request unavailable");
                None
            }
        }
    } else {
        None
    };
    let constraint_hash = if primary_cacheable && config.semantic_cache != CacheMode::Off {
        Some(crate::semantic::constraint_hash(&attempt.canonical))
    } else {
        None
    };
    let cache = if config.cache != CacheMode::Off {
        cache_key.clone()
    } else {
        None
    };

    if let Some(key) = &cache {
        let hit = match config.cache {
            CacheMode::Sqlite => state.store.cache_get(&key.hash, crate::now_unix()).await,
            CacheMode::Redis => match state.redis() {
                Some(redis) => redis.cache_get(&key.hash).await,
                None => Ok(None),
            },
            CacheMode::Off => Ok(None),
        };
        match hit {
            Ok(Some(body)) => {
                if let Some(cached) = decode_cached_response(&body) {
                    return serve_cache_hit(
                        state,
                        &caller,
                        &plan.candidates[0],
                        &plan.model,
                        inbound,
                        client_stream,
                        key_id,
                        trace,
                        started,
                        cached,
                        "hit",
                        redact_pii,
                    )
                    .await;
                }
                tracing::debug!("response cache: ignoring legacy or undecodable entry");
                crate::metrics::cache_miss();
            }
            Ok(None) => crate::metrics::cache_miss(),
            Err(e) => {
                if config.cache == CacheMode::Redis
                    && state.redis().is_some_and(|r| {
                        r.failure_policy() == crate::config::RedisFailurePolicy::FailClosed
                    })
                {
                    return Err(e);
                }
                tracing::warn!(error = %e, "response cache read failed");
                crate::metrics::cache_miss();
            }
        }
    }

    let mut semantic_lookup = SemanticLookup::Skipped;
    if let (Some(key), Some(embedding_model), Some(constraint_hash)) = (
        &cache_key,
        config.semantic_embedding_model.as_deref(),
        constraint_hash.as_deref(),
    ) {
        if config.semantic_cache != CacheMode::Off {
            let scope = rrouter_store::SemanticCacheScope {
                embedding_model,
                provider: &key.provider,
                model: &key.model,
                scope_key: &scope_key,
                constraint_hash,
            };
            let now = crate::now_unix();
            let has_live = match config.semantic_cache {
                CacheMode::Sqlite => state.store.semantic_cache_has_live(&scope, now).await,
                CacheMode::Redis => match state.redis() {
                    Some(redis) => redis.semantic_cache_has_live(&scope).await,
                    None => Ok(false),
                },
                CacheMode::Off => Ok(false),
            };
            match has_live {
                Ok(false) => {}
                Err(e) => {
                    if config.semantic_cache == CacheMode::Redis
                        && state.redis().is_some_and(|r| {
                            r.failure_policy() == crate::config::RedisFailurePolicy::FailClosed
                        })
                    {
                        return Err(e);
                    }
                    tracing::warn!(error = %e, "semantic cache live check failed");
                    semantic_lookup = SemanticLookup::Failed;
                }
                Ok(true) => {
                    let prompt = crate::semantic::canonical_prompt(&attempt.canonical);
                    match embed_text_with_timeout(
                        state,
                        caller.team_id(),
                        embedding_model,
                        &prompt,
                        config.semantic_embedding_timeout_ms,
                    )
                    .await
                    {
                        Ok(vector) => {
                            match config.semantic_cache {
                                CacheMode::Sqlite => {
                                    match state
                                        .store
                                        .semantic_cache_scan(&scope, now, SEMANTIC_SCAN_LIMIT)
                                        .await
                                    {
                                        Ok(candidates) => {
                                            let mut best: Option<(f32, i64)> = None;
                                            for candidate in candidates {
                                                let score = crate::semantic::cosine_le_bytes(
                                                    &vector,
                                                    &candidate.embedding,
                                                );
                                                if score >= config.semantic_cache_threshold as f32
                                                    && best.is_none_or(|(seen, _)| score > seen)
                                                {
                                                    best = Some((score, candidate.id));
                                                }
                                            }
                                            if let Some((_score, id)) = best {
                                                match state
                                                    .store
                                                    .semantic_cache_claim_hit(id, now)
                                                    .await
                                                {
                                                    Ok(Some(hit))
                                                        if hit.body_format
                                                            == rrouter_store::SEMANTIC_BODY_FORMAT_CANONICAL =>
                                                    {
                                                        match serde_json::from_str::<ChatResponse>(
                                                            &hit.body,
                                                        ) {
                                                            Ok(canonical_resp) => {
                                                                return serve_cache_hit(
                                                                    state,
                                                                    &caller,
                                                                    &plan.candidates[0],
                                                                    &plan.model,
                                                                    inbound,
                                                                    client_stream,
                                                                    key_id,
                                                                    trace,
                                                                    started,
                                                                    canonical_resp,
                                                                    "semantic-hit",
                                                                    redact_pii,
                                                                )
                                                                .await;
                                                            }
                                                            Err(e) => {
                                                                tracing::warn!(
                                                                    error = %e,
                                                                    "semantic cache entry failed canonical decode; serving upstream"
                                                                );
                                                            }
                                                        }
                                                    }
                                                    Ok(Some(_)) | Ok(None) => {}
                                                    Err(e) => {
                                                        tracing::warn!(
                                                            error = %e,
                                                            "semantic cache claim hit failed"
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                        Err(e) => {
                                            tracing::warn!(error = %e, "semantic cache read failed");
                                        }
                                    }
                                }
                                CacheMode::Redis => {
                                    if let Some(redis) = state.redis() {
                                        match redis
                                            .semantic_cache_scan(&scope, now, SEMANTIC_SCAN_LIMIT)
                                            .await
                                        {
                                            Ok(candidates) => {
                                                let mut best: Option<(f32, String)> = None;
                                                for (_hash, stored, body) in candidates {
                                                    let score =
                                                        crate::semantic::cosine(&vector, &stored);
                                                    if score
                                                        >= config.semantic_cache_threshold as f32
                                                        && best
                                                            .as_ref()
                                                            .is_none_or(|(seen, _)| score > *seen)
                                                    {
                                                        best = Some((score, body));
                                                    }
                                                }
                                                if let Some((_score, body)) = best {
                                                    match serde_json::from_str::<ChatResponse>(
                                                        &body,
                                                    ) {
                                                        Ok(canonical_resp) => {
                                                            return serve_cache_hit(
                                                                state,
                                                                &caller,
                                                                &plan.candidates[0],
                                                                &plan.model,
                                                                inbound,
                                                                client_stream,
                                                                key_id,
                                                                trace,
                                                                started,
                                                                canonical_resp,
                                                                "semantic-hit",
                                                                redact_pii,
                                                            )
                                                            .await;
                                                        }
                                                        Err(e) => {
                                                            tracing::warn!(
                                                                error = %e,
                                                                "redis semantic cache entry failed canonical decode; serving upstream"
                                                            );
                                                        }
                                                    }
                                                }
                                            }
                                            Err(e) => {
                                                if redis.failure_policy()
                                                    == crate::config::RedisFailurePolicy::FailClosed
                                                {
                                                    return Err(e);
                                                }
                                                tracing::warn!(
                                                    error = %e,
                                                    "redis semantic cache read failed"
                                                );
                                            }
                                        }
                                    }
                                }
                                CacheMode::Off => {}
                            }
                            semantic_lookup = SemanticLookup::Embedded {
                                vector,
                                prompt_hash: crate::semantic::prompt_hash(&prompt),
                            };
                        }
                        Err(e) => {
                            tracing::warn!(
                                status = e.status(),
                                error = %e,
                                "semantic cache embedding failed; serving without it"
                            );
                            semantic_lookup = SemanticLookup::Failed;
                        }
                    }
                }
            }
        }
    }

    if !client_stream {
        let (served, canonical_resp, out) = if upstream_stream {
            let (candidate, mut bytes, verdict) = match state
                .dispatcher
                .run_streaming(&plan, |c| attempt.open_stream(c))
                .await
            {
                Ok(triple) => triple,
                Err(err) => {
                    return try_free_fallback(
                        state,
                        inbound,
                        headers,
                        &caller,
                        &body,
                        &canonical,
                        affinity,
                        &model,
                        policy.as_ref(),
                        trace,
                        started,
                        permit,
                        redact_pii,
                        err,
                    )
                    .await;
                }
            };
            let open = StreamRoute {
                upstream: attempt.route_dialect(&candidate),
                client_model: candidate.model.clone(),
            };
            let mut assembled = reassemble(&open, &mut bytes, &verdict).await?;
            state.planner.record_lease(
                affinity,
                &plan.model,
                caller.team_id(),
                candidate.connection,
            );
            let recorded = Recorded {
                candidate: &candidate,
                model: &plan.model,
                resolved_ref: trace.resolved_ref(),
                route_trail: trace.route_trail(),
                endpoint: endpoint_of(inbound),
                usage: assembled.usage,
                key: key_id,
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
            if let Some(policy) = caller.output_guardrails() {
                guard_output(state, policy, &reply_text(&assembled), &recorded)?;
            }
            if redact_pii {
                let report = crate::redaction::redact_chat_response(&mut assembled);
                if report.redacted {
                    crate::metrics::pii_redacted(crate::metrics::RedactStage::Output, &report);
                    tracing::debug!(stage = "output", %report, "pii redacted");
                }
            }
            if let Some(cfg) = post_guard.as_deref() {
                let call = crate::guardrail::Call {
                    model: &plan.model,
                    key_id,
                    team_id: caller.team_id(),
                    request_id: trace.request_id,
                };
                if let Some(stop) =
                    external_post_check(&state.http, cfg, &mut assembled, call).await
                {
                    record_once(
                        state,
                        Recorded {
                            status: stop.status(),
                            error: Some(stop.note()),
                            ..recorded.clone()
                        },
                    );
                    trace.mark_recorded();
                    return Ok(stop.response(inbound));
                }
            }
            record_once(state, recorded);
            trace.mark_recorded();
            let built = rrouter_translate::build_response(inbound, &assembled)?;
            (candidate, assembled, built)
        } else {
            let (candidate, mut resp, stop) = match complete_planned(
                &plan,
                &attempt,
                started,
                key_id,
                caller.output_guardrails(),
                post_guard.as_deref(),
                caller.team_id(),
            )
            .await
            {
                Ok(pair) => pair,
                Err(err) => {
                    return try_free_fallback(
                        state,
                        inbound,
                        headers,
                        &caller,
                        &body,
                        &canonical,
                        affinity,
                        &model,
                        policy.as_ref(),
                        trace,
                        started,
                        permit,
                        redact_pii,
                        err,
                    )
                    .await;
                }
            };
            if let Some(stop) = stop {
                return Ok(stop.response(inbound));
            }
            if redact_pii {
                let report = crate::redaction::redact_chat_response(&mut resp);
                if report.redacted {
                    crate::metrics::pii_redacted(crate::metrics::RedactStage::Output, &report);
                    tracing::debug!(stage = "output", %report, "pii redacted");
                }
            }
            let built = rrouter_translate::build_response(inbound, &resp)?;
            (candidate, resp, built)
        };

        let text = out.to_string();
        if !bypassed && !cache_exempt(&served.provider) {
            if let Some(cache_write) = build_pending_cache_write(
                &config,
                &attempt,
                &served,
                attempt.route_dialect(&served),
                cache.as_ref(),
                cache_key.as_ref(),
                constraint_hash.as_deref(),
                &scope_key,
                caller.team_id(),
                semantic_lookup,
            ) {
                spawn_cache_write(Arc::clone(state), cache_write, canonical_resp);
            }
        }
        let mut resp = json_text_response(text);
        if cache.is_some() {
            insert_cache_header(&mut resp, "miss");
        }
        return Ok(resp);
    }

    let (candidate, bytes, verdict) = match state
        .dispatcher
        .run_streaming(&plan, |c| attempt.open_stream(c))
        .await
    {
        Ok(triple) => triple,
        Err(err) => {
            return try_free_fallback(
                state,
                inbound,
                headers,
                &caller,
                &body,
                &canonical,
                affinity,
                &model,
                policy.as_ref(),
                trace,
                started,
                permit,
                redact_pii,
                err,
            )
            .await;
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
    let cache_write = if !bypassed && !cache_exempt(&candidate.provider) {
        build_pending_cache_write(
            &config,
            &attempt,
            &candidate,
            open.upstream,
            cache.as_ref(),
            cache_key.as_ref(),
            constraint_hash.as_deref(),
            &scope_key,
            caller.team_id(),
            semantic_lookup,
        )
    } else {
        None
    };
    let cache_capture_limit = cache_write.as_ref().map(|_| {
        config
            .max_response_bytes
            .min(DEFAULT_STREAM_CACHE_MAX_BYTES)
    });
    let mut resp = stream_response(
        inbound,
        PendingRecord {
            recorded: trace.recorded_flag(),
            state: Arc::clone(state),
            candidate,
            model: plan.model.clone(),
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
            budget_hold: trace.take_budget_hold(),
            cache_write,
        },
        open,
        bytes,
        verdict,
        caller.output_guardrails().cloned(),
        redact_pii,
        cache_capture_limit,
    );
    if cache.is_some() {
        insert_cache_header(&mut resp, "miss");
    }
    Ok(resp)
}

#[cfg(test)]
mod egress_refusal_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use axum::extract::State;
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};
    use axum::Router;
    use serde_json::json;

    use super::super::cache::PendingSemanticEmbedding;
    use super::super::trace::AttemptTrace;
    use super::super::upstream::Prepared;
    use super::super::wire::reported_usage;
    use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
    use rrouter_core::ChatRequest;
    use rrouter_core::Usage;
    use rrouter_router::Candidate;
    #[derive(Clone)]
    struct Mocks {
        relay_hits: Arc<AtomicUsize>,
        direct_hits: Arc<AtomicUsize>,
        direct_auth: Arc<Mutex<String>>,
        direct_client: Arc<Mutex<String>>,
    }

    async fn relay_health() -> impl IntoResponse {
        axum::Json(json!({
            "ok": true,
            "runtime": "test",
            "configured": true,
            "keys": true,
            "targets": true,
            "egress": [{ "ip": "203.0.113.99", "colo": "TST" }],
        }))
    }

    async fn relay_chat(State(state): State<Mocks>) -> Response {
        state.relay_hits.fetch_add(1, Ordering::SeqCst);
        (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({
                "error": {
                    "type": "edge_relay_unauthorized",
                    "message": "missing or invalid bearer token",
                }
            })),
        )
            .into_response()
    }

    async fn direct_chat(State(state): State<Mocks>, headers: HeaderMap) -> Response {
        state.direct_hits.fetch_add(1, Ordering::SeqCst);
        *state.direct_auth.lock().unwrap_or_else(|e| e.into_inner()) = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        *state
            .direct_client
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = headers
            .get("x-account-client")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        axum::Json(json!({
            "id": "chatcmpl-direct",
            "object": "chat.completion",
            "model": "m",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "from direct" },
                "finish_reason": "stop",
            }],
            "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 },
        }))
        .into_response()
    }

    async fn serve(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn relay_refusal_quarantines_the_member_and_retries_direct() {
        let dir = std::env::temp_dir().join(format!("rrouter-egress-unit-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("dir");
        let mut config = crate::config::Config::resolve(&(|_name: &str| None), None)
            .expect("config")
            .config;
        config.data_dir = dir.clone();
        let state = Arc::new(crate::AppState {
            store: Arc::new(rrouter_store::Store::open_in_memory().expect("store")),
            catalog: Arc::new(rrouter_router::Catalog::builtin()),
            refresher: Arc::new(rrouter_auth::Refresher::new(
                reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(10))
                    .build()
                    .expect("client"),
            )),
            planner: std::sync::Arc::new(rrouter_router::Planner::new()),
            dispatcher: Arc::new(rrouter_router::Dispatcher::new(
                rrouter_router::Breaker::new(),
            )),
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .expect("client"),
            config: crate::config::ConfigSnapshot::from(config),
            started: Instant::now(),
            oauth: rrouter_auth::OAuthFlows::new(),
            counters: Default::default(),
            envelope_drops: Default::default(),
            providers: std::sync::RwLock::new(Default::default()),
            concurrency: std::sync::RwLock::new(None),
            proxy_clients: Default::default(),
            rtk_watermarks: Default::default(),
            auth: crate::auth::Auth::load(&dir, false),
        });

        let mocks = Mocks {
            relay_hits: Arc::new(AtomicUsize::new(0)),
            direct_hits: Arc::new(AtomicUsize::new(0)),
            direct_auth: Arc::new(Mutex::new(String::new())),
            direct_client: Arc::new(Mutex::new(String::new())),
        };
        let relay = serve(
            Router::new()
                .route("/health", get(relay_health))
                .route("/v1/chat/completions", post(relay_chat))
                .with_state(mocks.clone()),
        )
        .await;
        let direct = serve(
            Router::new()
                .route("/v1/chat/completions", post(direct_chat))
                .with_state(mocks.clone()),
        )
        .await;

        let now = crate::now_unix();
        state
            .egress()
            .apply(
                crate::egress::MemberInput {
                    id: Some("stale-secret".into()),
                    base_url: Some(format!("{relay}/v1")),
                    secret: Some("stale".into()),
                    platforms: Some(vec!["mock".into()]),
                    ..Default::default()
                },
                now,
            )
            .expect("member");
        let probed = state.egress().probe(&state.http, None, now).await;
        assert!(probed[0].health.keys);
        assert!(state.egress().acquire("mock", false, now).is_some());

        let wire = json!({
            "model": "m",
            "messages": [{ "role": "user", "content": "hi" }],
        });
        let canonical = rrouter_translate::parse_request(Dialect::OpenAiChat, &wire)
            .expect("canonical request");
        let trace = RequestTrace::new(Uuid::new_v4(), Dialect::OpenAiChat, None);
        let candidate = Candidate {
            provider: "mock".to_string(),
            model: "m".to_string(),
            connection: Uuid::new_v4(),
            priority: 0,
            dialect: Dialect::OpenAiChat,
        };
        let affinity = affinity_of(&canonical);
        let attempt = Attempt {
            state: &state,
            inbound: Dialect::OpenAiChat,
            canonical,
            affinity,
            raw: &wire,
            upstream_stream: false,
            trace: &trace,
            strip_provider: false,
            client_headers: None,
            redact_pii: false,
            recovered: Mutex::new(Vec::new()),
            resolved_dialects: Mutex::new(std::collections::HashMap::new()),
            cached_outbound: Mutex::new(None),
        };

        let mut account_defaults = HeaderMap::new();
        account_defaults.insert("x-account-client", HeaderValue::from_static("proxied"));
        let account_http = reqwest::Client::builder()
            .default_headers(account_defaults)
            .build()
            .expect("account client");

        let mut direct_headers = HeaderMap::new();
        direct_headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer account-key"),
        );
        direct_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        let mut prepared = Prepared {
            urls: vec![format!("{direct}/v1/chat/completions")],
            dialect: Dialect::OpenAiChat,
            headers: direct_headers,
            project: None,
            qoder: None,
            http: account_http,
            egress: None,
            direct: None,
        };
        let attempt_trace = AttemptTrace {
            context: trace.trace.child(&mut crate::telemetry::RandomIds),
            tracestate: None,
        };
        assert_eq!(
            attempt
                .route_via_egress(&candidate, &mut prepared, &attempt_trace, false)
                .as_deref(),
            Some("stale-secret"),
            "the probed, secret-bearing member is leaseable for keyless traffic"
        );
        assert_eq!(
            prepared.urls,
            vec![format!("{relay}/v1/chat/completions")],
            "the send is rewritten to the relay"
        );

        let resp = match attempt
            .post_with_fallback(&candidate, &prepared, &wire, None)
            .await
        {
            Ok(resp) => resp,
            Err(failure) => panic!("the direct replay must answer: {}", failure.error),
        };
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value = resp.json().await.expect("json");
        assert_eq!(body["choices"][0]["message"]["content"], "from direct");
        assert_eq!(mocks.relay_hits.load(Ordering::SeqCst), 1);
        assert_eq!(mocks.direct_hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            mocks
                .direct_auth
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_str(),
            "Bearer account-key",
            "the replay carries the account's own credential"
        );
        assert_eq!(
            mocks
                .direct_client
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_str(),
            "proxied",
            "the replay uses the account's own client (its proxy), not the home one"
        );

        let member = state.egress().get("stale-secret").expect("member");
        assert!(!member.health.keys);
        assert!(member.quarantined_until.is_some());
        assert!(
            state.egress().acquire("mock", false, now).is_none(),
            "the refused member is skipped"
        );
        assert!(
            state
                .dispatcher
                .breaker()
                .is_available(candidate.connection),
            "the account was never charged with the relay's refusal"
        );
    }

    #[test]
    fn affinity_of_uses_only_model_and_prompt_cache_key_when_present() {
        let with_key = |system: Option<&str>, user: &str, cache_key: &str| {
            let mut req = ChatRequest::new("gpt-4.1");
            req.system = system.map(str::to_string);
            req.messages = vec![rrouter_core::Message::text(rrouter_core::Role::User, user)];
            req.extra = Some((
                Dialect::OpenAiChat,
                serde_json::json!({"prompt_cache_key": cache_key}),
            ));
            req
        };

        let a = with_key(Some("timestamp=1"), "first turn", "cache-key-42");
        let b = with_key(Some("timestamp=2"), "edited first turn", "cache-key-42");
        let c = with_key(Some("timestamp=1"), "first turn", "cache-key-99");
        assert_eq!(
            affinity_of(&a),
            affinity_of(&b),
            "same prompt_cache_key must hash identically despite system or message edits"
        );
        assert_ne!(
            affinity_of(&a),
            affinity_of(&c),
            "different prompt_cache_key must produce a different affinity"
        );

        let fallback_a = with_key(Some("sys-a"), "hello", "   ");
        let fallback_b = with_key(Some("sys-b"), "hello", "");
        assert_ne!(
            affinity_of(&fallback_a),
            affinity_of(&fallback_b),
            "empty prompt_cache_key falls back to system and first message"
        );
    }

    #[test]
    fn reported_usage_subtracts_cached_tokens_from_prompt_and_input_counts() {
        let chat = json!({
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 25,
                "prompt_tokens_details": {"cached_tokens": 40},
                "completion_tokens_details": {"reasoning_tokens": 10}
            }
        });
        assert_eq!(
            reported_usage(&chat),
            Some(Usage {
                input_tokens: 60,
                output_tokens: 25,
                cache_read_tokens: 40,
                cache_write_tokens: 0,
                reasoning_tokens: 10,
            })
        );

        let responses = json!({
            "usage": {
                "input_tokens": 15,
                "output_tokens": 5,
                "input_tokens_details": {"cached_tokens": 20}
            }
        });
        assert_eq!(
            reported_usage(&responses),
            Some(Usage {
                input_tokens: 0,
                output_tokens: 5,
                cache_read_tokens: 20,
                cache_write_tokens: 0,
                reasoning_tokens: 0,
            })
        );
    }

    fn test_app_state(mut config: crate::config::Config) -> Arc<crate::AppState> {
        let dir = std::env::temp_dir().join(format!("rrouter-proxy-unit-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("dir");
        config.data_dir = dir.clone();
        Arc::new(crate::AppState {
            store: Arc::new(rrouter_store::Store::open_in_memory().expect("store")),
            catalog: Arc::new(rrouter_router::Catalog::builtin()),
            refresher: Arc::new(rrouter_auth::Refresher::new(
                reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(10))
                    .build()
                    .expect("client"),
            )),
            planner: std::sync::Arc::new(rrouter_router::Planner::new()),
            dispatcher: Arc::new(rrouter_router::Dispatcher::new(
                rrouter_router::Breaker::new(),
            )),
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .expect("client"),
            config: crate::config::ConfigSnapshot::from(config),
            started: Instant::now(),
            oauth: rrouter_auth::OAuthFlows::new(),
            counters: Default::default(),
            envelope_drops: Default::default(),
            providers: std::sync::RwLock::new(Default::default()),
            concurrency: std::sync::RwLock::new(None),
            proxy_clients: Default::default(),
            rtk_watermarks: Default::default(),
            auth: crate::auth::Auth::load(&dir, false),
        })
    }

    #[test]
    fn attempt_cache_key_reuses_translated_body_and_preserves_noise_fields() {
        let cfg = crate::config::Config::resolve(&(|_name: &str| None), None)
            .expect("config")
            .config;
        let state = test_app_state(cfg);
        let wire = json!({
            "model": "gpt-4.1",
            "messages": [{"role": "user", "content": "hello"}],
            "user": "u-123",
            "metadata": {"trace": "t-1"},
            "prompt_cache_key": "pck-1",
            "reasoning_effort": "high"
        });
        let canonical =
            rrouter_translate::parse_request(Dialect::OpenAiChat, &wire).expect("parse");
        let trace = RequestTrace::new(Uuid::new_v4(), Dialect::OpenAiChat, None);
        let candidate = Candidate {
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            connection: Uuid::new_v4(),
            priority: 0,
            dialect: Dialect::OpenAiChat,
        };
        let attempt = Attempt {
            state: &state,
            inbound: Dialect::OpenAiChat,
            canonical,
            affinity: 0,
            raw: &wire,
            upstream_stream: false,
            trace: &trace,
            strip_provider: false,
            client_headers: None,
            redact_pii: false,
            recovered: Mutex::new(Vec::new()),
            resolved_dialects: Mutex::new(std::collections::HashMap::new()),
            cached_outbound: Mutex::new(None),
        };

        let key = attempt.cache_key(&candidate, "").expect("cache key");
        assert!(
            attempt
                .cached_outbound
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some(),
            "cache_key should populate cached_outbound"
        );

        let prepared = Prepared {
            urls: vec!["http://localhost/v1/chat/completions".to_string()],
            dialect: key.dialect,
            headers: HeaderMap::new(),
            project: None,
            qoder: None,
            http: reqwest::Client::new(),
            egress: None,
            direct: None,
        };
        let (reused, _) = attempt
            .outbound_dropping(&candidate, &prepared, &[], None)
            .expect("reused outbound");
        assert!(
            attempt
                .cached_outbound
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none(),
            "outbound_dropping should consume cached_outbound"
        );
        assert_eq!(reused["user"], "u-123");
        assert_eq!(reused["metadata"], json!({"trace": "t-1"}));
        assert_eq!(reused["prompt_cache_key"], "pck-1");

        let _ = attempt.cache_key(&candidate, "").expect("repopulate");
        let mismatched = Prepared {
            dialect: Dialect::OpenAiResponses,
            ..prepared
        };
        let (rebuilt, _) = attempt
            .outbound_dropping(&candidate, &mismatched, &[], None)
            .expect("rebuilt outbound");
        assert!(
            attempt
                .cached_outbound
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some(),
            "dialect mismatch should leave cached_outbound intact and fall back to body_for"
        );
        assert!(rebuilt.get("input").is_some());
    }

    #[test]
    fn build_pending_cache_write_reuses_embedded_prompt_hash() {
        let mut cfg = crate::config::Config::resolve(&(|_name: &str| None), None)
            .expect("config")
            .config;
        cfg.semantic_cache = CacheMode::Sqlite;
        cfg.semantic_embedding_model = Some("openai/text-embedding-3-small".to_string());
        let state = test_app_state(cfg.clone());
        let wire = json!({
            "model": "gpt-4.1",
            "messages": [{"role": "user", "content": "hello"}]
        });
        let canonical =
            rrouter_translate::parse_request(Dialect::OpenAiChat, &wire).expect("parse");
        let trace = RequestTrace::new(Uuid::new_v4(), Dialect::OpenAiChat, None);
        let candidate = Candidate {
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            connection: Uuid::new_v4(),
            priority: 0,
            dialect: Dialect::OpenAiChat,
        };
        let attempt = Attempt {
            state: &state,
            inbound: Dialect::OpenAiChat,
            canonical,
            affinity: 0,
            raw: &wire,
            upstream_stream: false,
            trace: &trace,
            strip_provider: false,
            client_headers: None,
            redact_pii: false,
            recovered: Mutex::new(Vec::new()),
            resolved_dialects: Mutex::new(std::collections::HashMap::new()),
            cached_outbound: Mutex::new(None),
        };
        let key = attempt.cache_key(&candidate, "").expect("cache key");
        let pending = build_pending_cache_write(
            &cfg,
            &attempt,
            &candidate,
            key.dialect,
            None,
            Some(&key),
            Some("constraint-1"),
            "",
            None,
            SemanticLookup::Embedded {
                vector: vec![1.0, 0.0],
                prompt_hash: "precomputed-hash".to_string(),
            },
        )
        .expect("pending write");
        let semantic = pending.semantic.expect("semantic write");
        assert_eq!(semantic.prompt_hash, "precomputed-hash");
        assert!(matches!(
            semantic.embedding,
            PendingSemanticEmbedding::Ready(_)
        ));
    }
}
