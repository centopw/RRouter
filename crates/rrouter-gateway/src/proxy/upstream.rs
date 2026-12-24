use super::wire::{body_caps, read_capped, transport_error, upstream_error, ByteStream};
use crate::state::AppState;
use axum::http::{header, HeaderMap, HeaderValue};
use bytes::Bytes;
use futures_util::StreamExt;
use rrouter_auth::{Credentials, ProviderSpec};
use rrouter_core::{Dialect, Error, Result};
use rrouter_router::{Candidate, PlanRequest};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const GOOGLE_ANTIGRAVITY: &str = "google-antigravity";

const GEMINI_CLI: &str = "gemini-cli";

pub(super) fn is_google_cca(provider: &str) -> bool {
    provider == GOOGLE_ANTIGRAVITY || provider == GEMINI_CLI
}

const CLAUDE_SUBSCRIPTION: &str = "claude";

fn is_claude_subscription(provider: &str) -> bool {
    provider == CLAUDE_SUBSCRIPTION
}

pub(super) fn carries_rate_limit_headers(headers: &HeaderMap) -> bool {
    headers
        .keys()
        .any(|name| name.as_str().starts_with("anthropic-ratelimit-"))
}

const QODER: &str = "qoder";

pub(super) fn is_qoder(provider: &str) -> bool {
    provider == QODER
}

pub(super) fn cache_exempt(provider: &str) -> bool {
    is_google_cca(provider) || is_qoder(provider)
}

const QODER_PEEK_LIMIT: usize = 64 * 1024;

pub(super) fn cca_project(creds: &Credentials) -> Result<String> {
    creds
        .extra
        .get("project_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|project| !project.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            Error::BadRequest(
                "google-antigravity connection is missing credentials.extra.project_id".into(),
            )
        })
}

pub(super) struct Prepared {
    pub(super) urls: Vec<String>,
    pub(super) dialect: Dialect,
    pub(super) headers: HeaderMap,
    pub(super) project: Option<String>,
    pub(super) qoder: Option<QoderPrepared>,
    pub(super) http: reqwest::Client,
    pub(super) egress: Option<String>,
    pub(super) direct: Option<DirectLeg>,
}

pub(super) struct DirectLeg {
    pub(super) urls: Vec<String>,
    pub(super) headers: HeaderMap,
    pub(super) http: reqwest::Client,
}

pub(super) struct QoderPrepared {
    pub(super) signer: rrouter_auth::qoder::QoderCredentials,
    pub(super) model_config: Value,
    pub(super) model: String,
    pub(super) session_id: String,
}

pub(super) fn sent_bearer(prepared: &Prepared) -> Option<&str> {
    prepared
        .headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

pub(super) fn google_cca_headers(
    spec: &ProviderSpec,
    creds: &Credentials,
    client: Option<&HeaderMap>,
) -> Result<HeaderMap> {
    let mut headers = outbound_headers(spec, creds, client)?;
    headers.insert(
        header::USER_AGENT,
        HeaderValue::from_static(rrouter_translate::google_cca::user_agent()),
    );
    headers.insert(
        "x-goog-api-client",
        HeaderValue::from_static(rrouter_translate::google_cca::CLIENT_HEADER),
    );
    Ok(headers)
}

pub(super) fn signed_qoder_body(
    prepared: &Prepared,
    qoder: &QoderPrepared,
    url: &str,
    wire: &Value,
) -> Result<(HeaderMap, Vec<u8>)> {
    let body = rrouter_auth::qoder::encoding::encode_body(&serde_json::to_vec(wire)?);
    let mut headers = prepared.headers.clone();
    for (name, value) in rrouter_auth::qoder::cosy::sign_headers(&body, url, &qoder.signer)? {
        let (Ok(name), Ok(value)) = (
            header::HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) else {
            return Err(Error::Translation(format!(
                "qoder: header `{name}` is not a valid HTTP header"
            )));
        };
        headers.insert(name, value);
    }
    Ok((headers, body))
}

pub(crate) async fn qoder_stream(resp: reqwest::Response) -> Result<ByteStream> {
    use bytes::Buf as _;

    let mut upstream = resp.bytes_stream();
    let mut buffered = bytes::BytesMut::new();
    loop {
        if let Some((frame, consumed)) = rrouter_translate::qoder::first_line(&buffered) {
            match frame {
                rrouter_translate::qoder::Frame::Empty => {
                    buffered.advance(consumed);
                    continue;
                }
                rrouter_translate::qoder::Frame::Failed(error) => return Err(error),
                rrouter_translate::qoder::Frame::Payload(_)
                | rrouter_translate::qoder::Frame::Done => break,
            }
        }
        if buffered.len() >= QODER_PEEK_LIMIT {
            break;
        }
        match upstream.next().await {
            Some(Ok(chunk)) => buffered.extend_from_slice(&chunk),
            Some(Err(e)) => return Err(transport_error(e)),
            None => break,
        }
    }
    let rest = upstream.map(|chunk| chunk.map_err(transport_error));
    match buffered.is_empty() {
        true => Ok(Box::pin(rest)),
        false => {
            let head = buffered.freeze();
            Ok(Box::pin(
                futures_util::stream::once(async move { Ok(head) }).chain(rest),
            ))
        }
    }
}

pub(super) fn egress_target(url: &str) -> Option<String> {
    let url = url.trim_end_matches('/');
    for suffix in ["/chat/completions", "/completions"] {
        if let Some(base) = url.strip_suffix(suffix) {
            return (!base.is_empty()).then(|| base.to_string());
        }
    }
    None
}

pub(super) fn outbound_headers(
    spec: &ProviderSpec,
    creds: &Credentials,
    client: Option<&axum::http::HeaderMap>,
) -> Result<axum::http::HeaderMap> {
    let mut pairs = rrouter_auth::build_headers(spec, creds)?;
    if let Some(client) = client {
        rrouter_auth::merge_client_headers(spec, &mut pairs, client);
    }
    let mut headers = axum::http::HeaderMap::new();
    for (name, value) in pairs {
        if let (Ok(name), Ok(value)) = (
            header::HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            headers.append(name, value);
        }
    }
    headers
        .entry(header::CONTENT_TYPE)
        .or_insert(HeaderValue::from_static("application/json"));
    Ok(headers)
}

pub(super) fn merge_anthropic_beta(headers: &mut axum::http::HeaderMap, token: &str) {
    let mut merged: Vec<String> = Vec::new();
    for value in headers.get_all("anthropic-beta").iter() {
        let Ok(text) = value.to_str() else {
            continue;
        };
        for part in text.split(',') {
            let part = part.trim();
            if !part.is_empty() && !merged.iter().any(|t| t.eq_ignore_ascii_case(part)) {
                merged.push(part.to_string());
            }
        }
    }
    if !merged.iter().any(|t| t.eq_ignore_ascii_case(token)) {
        merged.push(token.to_string());
    }
    if let Ok(value) = HeaderValue::from_str(&merged.join(",")) {
        headers.insert("anthropic-beta", value);
    }
}

pub(super) fn request_headers(
    spec: &ProviderSpec,
    creds: &Credentials,
) -> Result<axum::http::HeaderMap> {
    outbound_headers(spec, creds, None)
}

pub(super) fn answered(
    candidate: &Candidate,
    status: u16,
    bytes: &Bytes,
    rate_limited: bool,
    retry_after: Option<u64>,
) -> Error {
    if is_google_cca(&candidate.provider) {
        if let Some(refusal) = rrouter_translate::google_cca::refusal(Some(status), bytes) {
            let detail = rrouter_translate::google_cca::refusal_detail(bytes);
            return Error::account_refused(&candidate.provider, refusal, &detail);
        }
    }
    if is_claude_subscription(&candidate.provider) {
        if let Some(refusal) =
            rrouter_translate::anthropic::refusal(Some(status), bytes, rate_limited)
        {
            let detail = rrouter_translate::anthropic::refusal_detail(bytes);
            return Error::account_refused(&candidate.provider, refusal, &detail);
        }
    }
    upstream_error(candidate, status, bytes, retry_after)
}

pub(super) fn custom_base_present(
    state: &AppState,
    provider: &str,
    creds: &rrouter_auth::Credentials,
) -> bool {
    !state.provider_is_custom(provider) || creds.base_url_override.is_some()
}

pub(super) async fn embed_text_with_timeout(
    state: &Arc<AppState>,
    team_id: Option<Uuid>,
    model_ref: &str,
    text: &str,
    timeout_ms: u64,
) -> Result<Vec<f32>> {
    match tokio::time::timeout(
        Duration::from_millis(timeout_ms),
        embed_text(state, team_id, model_ref, text),
    )
    .await
    {
        Ok(res) => res,
        Err(_) => Err(Error::Upstream {
            provider: model_ref
                .split_once('/')
                .map(|(p, _)| p)
                .unwrap_or("embedding")
                .to_string(),
            status: 504,
            body: format!("semantic cache embedding timed out after {timeout_ms}ms"),
            payload: None,
        }),
    }
}

async fn embed_text(
    state: &Arc<AppState>,
    team_id: Option<Uuid>,
    model_ref: &str,
    text: &str,
) -> Result<Vec<f32>> {
    let config = state.config.load();
    let plan = state
        .planner
        .plan(
            state.catalog.as_ref(),
            state.store.as_ref(),
            PlanRequest {
                model: model_ref,
                stream: false,
                affinity: None,
                strategy: config.strategy,
                policy: None,
                allowed_models: None,
                team_id,
                canary: None,
                canary_seed: 0,
                combo_start: None,
                default_group: None,
            },
        )
        .await?;
    let dispatcher =
        rrouter_router::Dispatcher::with_shared_breaker(state.dispatcher.breaker_arc())
            .with_max_attempts(1)
            .without_attempt_notice()
            .with_hedge(None)
            .with_retry_policy(rrouter_router::dispatch::RetryPolicy {
                attempts: 0,
                ..rrouter_router::dispatch::RetryPolicy::default()
            });
    let state = Arc::clone(state);
    let text = text.to_string();
    let outcome = dispatcher
        .run(&plan, move |candidate| {
            let state = Arc::clone(&state);
            let text = text.clone();
            async move { send_embedding_once(&state, candidate, &text).await }
        })
        .await?;
    outcome.result
}

async fn send_embedding_once(
    state: &AppState,
    candidate: Candidate,
    text: &str,
) -> Result<Vec<f32>> {
    let spec = state
        .provider_spec(&candidate.provider)
        .ok_or_else(|| Error::NoRoute {
            model: candidate.model.clone(),
            detail: format!("unknown provider {}", candidate.provider),
        })?;
    if !matches!(
        spec.default_dialect,
        Dialect::OpenAiChat | Dialect::OpenAiEmbeddings
    ) {
        return Err(Error::NoRoute {
            model: candidate.model.clone(),
            detail: format!("{} has no embeddings endpoint", candidate.provider),
        });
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
    let outbound = request_headers(spec, &creds)?;
    let body = serde_json::json!({ "model": candidate.model, "input": text });
    let resp = state
        .http_for(&creds)?
        .post(&url)
        .headers(outbound)
        .json(&body)
        .timeout(state.request_timeout())
        .send()
        .await
        .map_err(transport_error)?;
    let status = resp.status();
    let bytes = read_capped(resp, body_caps(state).0).await?;
    if !status.is_success() {
        return Err(Error::Upstream {
            provider: candidate.provider.clone(),
            status: status.as_u16(),
            body: String::from_utf8_lossy(&bytes).chars().take(512).collect(),
            payload: None,
        });
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|e| Error::Upstream {
        provider: candidate.provider.clone(),
        status: 502,
        body: format!("upstream returned a non-JSON body: {e}"),
        payload: None,
    })?;
    let vector = value
        .get("data")
        .and_then(Value::as_array)
        .and_then(|rows| rows.first())
        .and_then(|row| row.get("embedding"))
        .and_then(Value::as_array)
        .ok_or_else(|| Error::Upstream {
            provider: candidate.provider.clone(),
            status: status.as_u16(),
            body: "embedding response carried no vector".to_string(),
            payload: None,
        })?;
    let mut out = Vec::with_capacity(vector.len());
    for item in vector {
        let Some(number) = item.as_f64() else {
            return Err(Error::Upstream {
                provider: candidate.provider.clone(),
                status: status.as_u16(),
                body: "embedding vector is not numeric".to_string(),
                payload: None,
            });
        };
        out.push(number as f32);
    }
    if out.is_empty() {
        return Err(Error::Upstream {
            provider: candidate.provider.clone(),
            status: status.as_u16(),
            body: "empty embedding vector".to_string(),
            payload: None,
        });
    }
    Ok(out)
}

pub(super) fn rewrite_embeddings(base: &str, native_chat_url: &str) -> String {
    let rewritten = embeddings_url(native_chat_url);
    crate::provider_catalog::rewrite_base(&rewritten, base)
}

pub(super) fn embeddings_url(base_url: &str) -> String {
    base_url
        .strip_suffix("/chat/completions")
        .map(|prefix| format!("{prefix}/embeddings"))
        .unwrap_or_else(|| format!("{base_url}/embeddings"))
}

#[cfg(test)]
mod tests {
    use super::*;

    use axum::http::{header, HeaderMap, HeaderValue};
    use rrouter_auth::Credentials;
    use serde_json::Value;

    #[test]
    fn outbound_headers_forward_only_declared_client_headers() {
        let spec = rrouter_auth::get("claude").expect("claude");
        let creds = Credentials {
            access_token: Some("gw-token".into()),
            ..Credentials::default()
        };
        let mut client = HeaderMap::new();
        client.insert("anthropic-beta", HeaderValue::from_static("client-flag"));
        client.insert("openai-beta", HeaderValue::from_static("assistants=v2"));
        client.insert("authorization", HeaderValue::from_static("Bearer CLIENT"));

        let headers = outbound_headers(spec, &creds, Some(&client)).expect("headers");
        let beta = headers
            .get("anthropic-beta")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        assert!(beta.contains("client-flag"), "beta was {beta:?}");
        assert!(beta.contains("oauth-2025-04-20"), "beta was {beta:?}");
        assert!(
            headers.get("openai-beta").is_none(),
            "claude declares only anthropic-beta"
        );
        assert!(
            headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.contains("gw-token") && !v.contains("CLIENT")),
            "the client's authorization must never replace the gateway's"
        );
    }

    #[test]
    fn google_cca_requires_a_project_and_sends_its_own_headers() {
        let mut creds = Credentials {
            access_token: Some("antigravity-token".into()),
            ..Credentials::default()
        };
        let err = cca_project(&creds).expect_err("no project");
        assert_eq!(err.status(), 400);
        assert!(err.to_string().contains("project_id"), "{err}");

        creds
            .extra
            .insert("project_id".into(), Value::from("  proj-1  "));
        assert_eq!(cca_project(&creds).expect("project"), "proj-1");

        let spec = rrouter_auth::get("claude").expect("claude");
        let headers = google_cca_headers(spec, &creds, None).expect("headers");
        assert_eq!(
            headers
                .get(header::USER_AGENT)
                .and_then(|value| value.to_str().ok()),
            Some(rrouter_translate::google_cca::user_agent())
        );
        assert_eq!(
            headers
                .get("x-goog-api-client")
                .and_then(|value| value.to_str().ok()),
            Some("google-cloud-sdk vscode_cloudshelleditor/0.1")
        );
        assert_eq!(
            headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer antigravity-token")
        );
        assert_eq!(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("application/json")
        );
    }
}
