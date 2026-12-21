use super::admission::{
    admit_or_explain, authenticate_headers, provider_policy, read_body, take_slot,
};
use super::capture::{capture_request, capture_response};
use super::trace::{
    attempt_status, inject_trace_headers, record_once, AttemptTrace, Recorded, RequestTrace,
};
use super::upstream::custom_base_present;
use super::upstream::{embeddings_url, request_headers, rewrite_embeddings};
use super::wire::{body_caps, read_capped, transport_error, MAX_BODY_BYTES};
use crate::error::not_implemented;
use crate::overloaded_response;
use crate::state::{dialect_of, AppState, Caller};
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header;
use axum::response::Response;
use rrouter_core::{Dialect, Error, Result, Usage};
use rrouter_router::PlanRequest;
use serde_json::Value;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

pub async fn embeddings(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let inbound = dialect_of(req.uri());
    let (parts, body) = req.into_parts();
    let trace = RequestTrace::new(Uuid::new_v4(), inbound, Some(&parts.headers));
    trace.attach(&state);
    let started = Instant::now();
    let caller = match authenticate_headers(&state, &trace, &parts.headers).await {
        Ok(caller) => caller,
        Err(err) => return trace.fail(&state, started, Dialect::OpenAiEmbeddings, &err),
    };
    let raw = match read_body(&state, body, MAX_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(err) => return trace.fail(&state, started, Dialect::OpenAiEmbeddings, &err),
    };
    let _permit = match take_slot(&state).await {
        Ok(permit) => permit,
        Err(_) => {
            return trace.respond(
                started.elapsed(),
                overloaded_response(Dialect::OpenAiEmbeddings),
            )
        }
    };
    trace.note_inbound_body(&raw);
    capture_request(
        &state,
        trace.request_id,
        Dialect::OpenAiEmbeddings,
        &parts.headers,
        &raw,
        None,
    );
    match embeddings_inner(&state, &parts.headers, &raw, &trace, caller).await {
        Ok(resp) => capture_response(
            &state,
            trace.request_id,
            trace.respond(started.elapsed(), resp),
        ),
        Err(e) => trace.fail(&state, started, Dialect::OpenAiEmbeddings, &e),
    }
}

async fn embeddings_inner(
    state: &Arc<AppState>,
    headers: &axum::http::HeaderMap,
    raw: &[u8],
    trace: &RequestTrace,
    caller: Caller,
) -> Result<Response> {
    let mut body: Value = serde_json::from_slice(raw)?;
    let mut rewritten = None;
    if body.get("model").is_none() {
        if let Some(default) =
            crate::settings::capability_default(crate::settings::CapabilityDefault::Embeddings)
        {
            if let Some(object) = body.as_object_mut() {
                object.insert("model".to_string(), Value::String(default));
                rewritten = Some(serde_json::to_vec(&body)?);
            }
        }
    }
    let requested = body
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::BadRequest("missing model".into()))?
        .to_string();
    let model = state.mapped_model(caller.key_id(), &requested).await?;
    trace.set_model(&model);
    trace.set_requested_model(&requested);
    admit_or_explain(state, &caller, &model, trace).await?;
    let policy = provider_policy(&body, headers)?;
    let config = state.config.load();
    let canary_seed = trace.canary_seed(None);
    let plan = state
        .planner
        .plan(
            state.catalog.as_ref(),
            state.store.as_ref(),
            PlanRequest {
                model: &model,
                stream: false,
                affinity: None,
                strategy: config.strategy,
                policy: policy.as_ref(),
                allowed_models: caller.allowed_models(),
                team_id: caller.team_id(),
                canary: config.canary.as_ref(),
                canary_seed,
                combo_start: None,
                default_group: caller.default_group(),
            },
        )
        .await?;
    trace.label_plan(&plan);
    let candidate = plan
        .candidates
        .first()
        .ok_or_else(|| Error::NoRoute {
            model: model.clone(),
            detail: "no candidates".into(),
        })?
        .clone();
    let spec = state
        .provider_spec(&candidate.provider)
        .ok_or_else(|| Error::NoRoute {
            model: model.clone(),
            detail: format!("unknown provider {}", candidate.provider),
        })?;
    if !matches!(
        spec.default_dialect,
        Dialect::OpenAiChat | Dialect::OpenAiEmbeddings
    ) {
        return Ok(not_implemented(
            Dialect::OpenAiEmbeddings,
            "embeddings for this provider",
        ));
    }
    let creds = state
        .refresher
        .fresh_via(state.store.as_ref(), spec, candidate.connection, |creds| {
            state.http_for(creds)
        })
        .await?;
    if !custom_base_present(state, &candidate.provider, &creds) {
        return Err(Error::Unauthorized(format!(
            "provider {} needs an account base URL",
            candidate.provider
        )));
    }
    let url = creds
        .base_url_override
        .clone()
        .map(|base| rewrite_embeddings(&base, spec.base_url))
        .unwrap_or_else(|| embeddings_url(spec.base_url));
    let (number, started) = trace.next_attempt();
    let child = trace.attempt_context();
    let attempt_trace = AttemptTrace {
        context: child.clone(),
        tracestate: trace.tracestate.clone(),
    };
    let mut outbound = request_headers(spec, &creds)?;
    inject_trace_headers(&mut outbound, &attempt_trace);
    let sent = state
        .http_for(&creds)?
        .post(&url)
        .headers(outbound)
        .body(rewritten.unwrap_or_else(|| raw.to_vec()))
        .timeout(state.request_timeout())
        .send()
        .await;
    let resp = match sent {
        Ok(resp) => {
            trace.attempted(
                state,
                &candidate,
                &child,
                number,
                started,
                resp.status().as_u16(),
                None,
            );
            resp
        }
        Err(e) => {
            let err = transport_error(e);
            trace.attempted(
                state,
                &candidate,
                &child,
                number,
                started,
                attempt_status(&err),
                Some(err.to_string()),
            );
            return Err(err);
        }
    };
    let status = resp.status();
    let content_type = resp.headers().get(header::CONTENT_TYPE).cloned();
    let bytes = read_capped(resp, body_caps(state).0).await?;
    if status.is_success() {
        if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
            record_once(
                state,
                Recorded {
                    candidate: &candidate,
                    model: &model,
                    resolved_ref: None,
                    route_trail: None,
                    endpoint: "/v1/embeddings",
                    usage: embedding_usage(&value),
                    key: caller.key_id(),
                    track_tpm: caller.tracks_tpm(),
                    request_id: trace.request_id,
                    trace_id: trace.trace_id(),
                    meta: trace.meta(),
                    finish_reason: None,
                    started,
                    upstream_ms: 0,
                    ttft: None,
                    streamed: false,
                    status: 200,
                    error: None,
                    budget_hold: trace.take_budget_hold(),
                },
            );
        }
    }
    let mut out = Response::new(Body::from(bytes));
    *out.status_mut() = status;
    if let Some(ct) = content_type {
        out.headers_mut().insert(header::CONTENT_TYPE, ct);
    }
    Ok(out)
}

fn embedding_usage(value: &Value) -> Usage {
    Usage {
        input_tokens: value
            .get("usage")
            .and_then(|u| u.get("prompt_tokens"))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
        ..Usage::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embeddings_url_rewrites_chat_suffix() {
        assert_eq!(
            embeddings_url("https://api.openai.com/v1/chat/completions"),
            "https://api.openai.com/v1/embeddings"
        );
        assert_eq!(
            embeddings_url("http://localhost:1234"),
            "http://localhost:1234/embeddings"
        );
    }
}
