use super::catalog::{model_key, sync_public_catalogs};
use super::discovery::egress;
use super::document::{ensure_object, load_config_parts};
use super::eligibility::anonymous_endpoint_for;
use super::retry::{
    daily_park_duration, extract_provider_error_message, free_cooldown_duration,
    is_daily_exhaustion, is_free_usage_limit_error, learn_limit_from_error,
    retry_after_header_secs, scrub,
};
use super::state::build_state_view;
use super::views::{BatchProbeResponse, FreeModelView, ProbeResult, SingleProbeResponse};
use crate::provider_catalog;
use crate::state::AppState;
use rrouter_core::Error;
use rrouter_router::free_mode::{ANONYMOUS_CONNECTION, SOURCE_PUBLIC_CATALOG};
use rrouter_store::{Connection, Store};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PROBE_TIMEOUT: Duration = Duration::from_secs(6);

const PROBE_CONCURRENCY: usize = 5;

pub async fn probe_one(
    state: &AppState,
    raw_provider: &str,
    model: &str,
) -> rrouter_core::Result<SingleProbeResponse> {
    let raw_provider = raw_provider.trim();
    let model = model.trim();
    if raw_provider.is_empty() || model.is_empty() {
        return Err(Error::BadRequest(
            "provider and model are required".to_string(),
        ));
    }
    let provider = state
        .provider_by_ref(raw_provider)
        .unwrap_or_else(|| raw_provider.to_string());

    let view = build_state_view(state).await?;
    let Some(target) = view
        .models
        .iter()
        .find(|m| m.provider == provider && m.model == model)
        .cloned()
    else {
        return Err(Error::NotFound(format!(
            "free model {provider}/{model} not found"
        )));
    };

    let connections = state.store.list_connections(Some(&provider)).await?;
    let outcome = run_single_probe(state, &target, &connections).await;
    persist_probes(
        state.store.as_ref(),
        &[(model_key(&provider, model), outcome.probe.clone())],
        outcome.probe.at,
    )
    .await?;
    Ok(outcome)
}

pub async fn probe_all(
    state: &AppState,
    refresh_catalogs: bool,
) -> rrouter_core::Result<BatchProbeResponse> {
    if refresh_catalogs {
        let _ = sync_public_catalogs(state).await?;
    }
    let view = build_state_view(state).await?;
    let connections = state.store.list_connections(None).await?;
    let targets: Vec<FreeModelView> = view
        .models
        .into_iter()
        .filter(|m| m.usable && m.enabled)
        .collect();

    let sem = Arc::new(tokio::sync::Semaphore::new(PROBE_CONCURRENCY));
    let mut handles = Vec::with_capacity(targets.len());
    for target in targets {
        let permit = Arc::clone(&sem)
            .acquire_owned()
            .await
            .map_err(|e| Error::Store(format!("probe semaphore closed: {e}")))?;
        let provider_conns: Vec<Connection> = connections
            .iter()
            .filter(|c| c.provider == target.provider)
            .cloned()
            .collect();
        handles.push(async move {
            let _permit = permit;
            run_single_probe(state, &target, &provider_conns).await
        });
    }
    let results = futures_util::future::join_all(handles).await;
    let checked_at = crate::now_unix();
    let pairs: Vec<(String, ProbeResult)> = results
        .iter()
        .map(|r| (model_key(&r.provider, &r.model), r.probe.clone()))
        .collect();
    persist_probes(state.store.as_ref(), &pairs, checked_at).await?;

    Ok(BatchProbeResponse {
        ok: true,
        checked_at,
        results,
    })
}

async fn persist_probes(
    store: &Store,
    entries: &[(String, ProbeResult)],
    checked_at: i64,
) -> rrouter_core::Result<()> {
    let (doc, mut routing) = load_config_parts(store).await?;
    {
        let obj = ensure_object(&mut routing);
        let mut probes = obj
            .get("probes")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (key, probe) in entries {
            if let Ok(val) = serde_json::to_value(probe) {
                probes.insert(key.clone(), val);
            }
        }
        obj.insert("probes".to_string(), Value::Object(probes));
        obj.insert("last_checked_at".to_string(), json!(checked_at));
    }
    store.save_free_mode_config(&doc, &routing).await?;
    Ok(())
}

async fn run_single_probe(
    state: &AppState,
    target: &FreeModelView,
    provider_conns: &[Connection],
) -> SingleProbeResponse {
    let at = crate::now_unix();
    if !target.usable {
        return SingleProbeResponse {
            provider: target.provider.clone(),
            model: target.model.clone(),
            endpoint: target.endpoint.clone(),
            probe: ProbeResult {
                ok: false,
                status: 400,
                latency_ms: 0,
                message: target.unusable_reason.clone(),
                needs_key: false,
                at,
            },
        };
    }

    let active_free = provider_conns
        .iter()
        .find(|c| c.is_active && c.credentials.free_mode);
    let active_normal = (target.source == SOURCE_PUBLIC_CATALOG)
        .then(|| {
            provider_conns
                .iter()
                .find(|c| c.is_active && !c.credentials.free_mode)
        })
        .flatten();
    let chosen_conn = active_free.or(active_normal);
    let has_account = chosen_conn.is_some();

    let anonymous_endpoint = if chosen_conn.is_none() {
        anonymous_endpoint_for(state.store.as_ref(), &target.provider, &target.model).await
    } else {
        None
    };

    let (http, mut headers, url, creds_for_scrub, conn_id_for_breaker) = match chosen_conn {
        Some(conn) => {
            let Some(spec) = state.provider_spec(&conn.provider) else {
                return SingleProbeResponse {
                    provider: target.provider.clone(),
                    model: target.model.clone(),
                    endpoint: target.endpoint.clone(),
                    probe: ProbeResult {
                        ok: false,
                        status: 400,
                        latency_ms: 0,
                        message: Some(format!("unknown provider {}", conn.provider)),
                        needs_key: false,
                        at,
                    },
                };
            };
            let creds = match state
                .refresher
                .fresh_via(state.store.as_ref(), spec, conn.id, |c| state.http_for(c))
                .await
            {
                Ok(creds) => creds,
                Err(err) => {
                    return SingleProbeResponse {
                        provider: target.provider.clone(),
                        model: target.model.clone(),
                        endpoint: target.endpoint.clone(),
                        probe: ProbeResult {
                            ok: false,
                            status: err.status(),
                            latency_ms: 0,
                            message: Some(scrub(&err.to_string(), &conn.credentials)),
                            needs_key: err.status() == 401,
                            at,
                        },
                    };
                }
            };
            let http = match egress(state, &creds) {
                Ok(client) => client,
                Err(msg) => {
                    return SingleProbeResponse {
                        provider: target.provider.clone(),
                        model: target.model.clone(),
                        endpoint: target.endpoint.clone(),
                        probe: ProbeResult {
                            ok: false,
                            status: 502,
                            latency_ms: 0,
                            message: Some(msg),
                            needs_key: false,
                            at,
                        },
                    };
                }
            };
            let headers = match provider_catalog::provider_headers(spec, &creds) {
                Ok(h) => h,
                Err(error) => {
                    return SingleProbeResponse {
                        provider: target.provider.clone(),
                        model: target.model.clone(),
                        endpoint: target.endpoint.clone(),
                        probe: ProbeResult {
                            ok: false,
                            status: 401,
                            latency_ms: 0,
                            message: Some(error.to_string()),
                            needs_key: true,
                            at,
                        },
                    };
                }
            };
            let url = if let Some(over) = creds.base_url_override.as_deref() {
                provider_catalog::endpoint_for(spec, Some(over), rrouter_core::Dialect::OpenAiChat)
                    .0
            } else if !target.endpoint.is_empty() {
                target.endpoint.clone()
            } else {
                spec.base_url.to_string()
            };
            (http, headers, url, Some(creds), conn.id)
        }
        None if anonymous_endpoint.is_some() => {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(
                axum::http::header::AUTHORIZATION,
                axum::http::HeaderValue::from_static("Bearer public"),
            );
            let url = anonymous_endpoint.expect("checked Some above");
            (state.http.clone(), headers, url, None, ANONYMOUS_CONNECTION)
        }
        None => {
            return SingleProbeResponse {
                provider: target.provider.clone(),
                model: target.model.clone(),
                endpoint: target.endpoint.clone(),
                probe: ProbeResult {
                    ok: false,
                    status: 401,
                    latency_ms: 0,
                    message: Some(format!(
                        "Add a {} API key on Providers to use its free models",
                        target.provider_display
                    )),
                    needs_key: true,
                    at,
                },
            };
        }
    };

    headers
        .entry(axum::http::header::CONTENT_TYPE)
        .or_insert(axum::http::HeaderValue::from_static("application/json"));
    headers
        .entry(axum::http::header::USER_AGENT)
        .or_insert(axum::http::HeaderValue::from_static(
            "rrouter-free-mode/1.0",
        ));
    if matches!(target.provider.as_str(), "opencode" | "opencode-go") {
        let session = provider_catalog::opencode_session(None, 0xF4EE_0001);
        if let Ok(val) = axum::http::HeaderValue::from_str(&session) {
            headers.insert("x-opencode-session", val);
        }
    }

    let body = json!({
        "model": target.model,
        "messages": [{"role": "user", "content": "ping"}],
        "max_tokens": 16,
        "stream": false,
    });
    let started = Instant::now();
    let resp = http
        .post(&url)
        .headers(headers)
        .json(&body)
        .timeout(PROBE_TIMEOUT)
        .send()
        .await;
    let latency_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;

    match resp {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let retry_after = retry_after_header_secs(resp.headers());
            let norm_model =
                rrouter_router::free_mode::normalize_model_key(&target.provider, &target.model);
            if resp.status().is_success() {
                let probe = state.dispatcher.liveness();
                let ticket = match probe.claim(conn_id_for_breaker, &target.model) {
                    Some(ticket) => ticket,
                    None => {
                        return SingleProbeResponse {
                            provider: target.provider.clone(),
                            model: target.model.clone(),
                            endpoint: url,
                            probe: ProbeResult {
                                ok: true,
                                status,
                                latency_ms,
                                message: None,
                                needs_key: false,
                                at,
                            },
                        }
                    }
                };
                probe.record_success(conn_id_for_breaker, &target.model, ticket);
                state
                    .planner
                    .free_rotation()
                    .clear_provider_limit(conn_id_for_breaker, &target.provider);
                state
                    .planner
                    .free_rotation()
                    .clear_model_daily_park(conn_id_for_breaker, norm_model);
                SingleProbeResponse {
                    provider: target.provider.clone(),
                    model: target.model.clone(),
                    endpoint: url,
                    probe: ProbeResult {
                        ok: true,
                        status,
                        latency_ms,
                        message: None,
                        needs_key: false,
                        at,
                    },
                }
            } else {
                let text = resp.text().await.unwrap_or_default();
                if matches!(status, 429 | 413) {
                    if let Some((kind, limit)) = learn_limit_from_error(&text) {
                        state.planner.free_rotation().learn_model_limit(
                            &target.provider,
                            &target.model,
                            kind,
                            limit,
                        );
                    }
                }
                let free_limit = is_free_usage_limit_error(status, &text);
                if free_limit {
                    let wait = free_cooldown_duration(status, retry_after, &text, at);
                    state.planner.free_rotation().record_provider_limit(
                        conn_id_for_breaker,
                        &target.provider,
                        wait,
                    );
                } else if is_daily_exhaustion(status, &text) {
                    let wait = daily_park_duration(retry_after, &text, at);
                    state.planner.free_rotation().record_model_daily_park(
                        conn_id_for_breaker,
                        norm_model,
                        wait,
                    );
                }
                let message = extract_provider_error_message(&text, creds_for_scrub.as_ref());
                let needs_key = status == 401 || (!has_account && free_limit);
                SingleProbeResponse {
                    provider: target.provider.clone(),
                    model: target.model.clone(),
                    endpoint: url,
                    probe: ProbeResult {
                        ok: false,
                        status,
                        latency_ms,
                        message: Some(message),
                        needs_key,
                        at,
                    },
                }
            }
        }
        Err(err) => {
            let is_timeout = err.is_timeout();
            let msg = if is_timeout {
                "probe timed out".to_string()
            } else if let Some(creds) = creds_for_scrub.as_ref() {
                scrub(&err.without_url().to_string(), creds)
            } else {
                err.without_url().to_string().chars().take(240).collect()
            };
            SingleProbeResponse {
                provider: target.provider.clone(),
                model: target.model.clone(),
                endpoint: url,
                probe: ProbeResult {
                    ok: false,
                    status: if is_timeout { 504 } else { 502 },
                    latency_ms,
                    message: Some(msg),
                    needs_key: false,
                    at,
                },
            }
        }
    }
}
