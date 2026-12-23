use super::cache::{
    PendingCacheWrite, PendingExactCacheWrite, PendingSemanticCacheWrite, PendingSemanticEmbedding,
    SemanticLookup,
};
use super::policy::{
    apply_published_effort, drop_unsupported_sampling, is_public_free_candidate, same_dialect_body,
};
use super::trace::{inject_trace_headers, AttemptTrace, RequestTrace};
use super::upstream::egress_target;
use super::upstream::{
    answered, carries_rate_limit_headers, cca_project, custom_base_present, google_cca_headers,
    is_google_cca, is_qoder, merge_anthropic_beta, outbound_headers, qoder_stream, sent_bearer,
    signed_qoder_body, DirectLeg, Prepared, QoderPrepared,
};
use super::wire::{
    body_caps, first_frame_commits, read_capped, read_truncated, stream_timeouts, transport_error,
    ByteStream,
};
use crate::config::CacheMode;
use crate::state::AppState;
use axum::http::{header, HeaderMap, HeaderValue};
use bytes::Bytes;
use futures_util::StreamExt;
use rrouter_auth::{Credentials, ProviderSpec};
use rrouter_core::{ChatRequest, ChatResponse, Dialect, Error, Result};
use rrouter_router::Candidate;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub(super) struct CacheKey {
    pub(super) hash: String,
    pub(super) model: String,
    pub(super) provider: String,
    pub(super) dialect: Dialect,
}

fn resolve_exact_cache_hash(
    attempt: &Attempt<'_>,
    served: &Candidate,
    primary_key: Option<&CacheKey>,
    scope: &str,
) -> Option<String> {
    if let Some(key) = primary_key {
        if served.model == key.model && attempt.route_dialect(served) == key.dialect {
            return Some(key.hash.clone());
        }
        return None;
    }
    attempt.cache_key(served, scope).ok().map(|key| key.hash)
}

const CACHE_KEY_NOISE_KEYS: &[&str] = &[
    "user",
    "metadata",
    "prompt_cache_key",
    "stream",
    "stream_options",
];

pub(super) struct StreamRoute {
    pub(super) upstream: Dialect,
    pub(super) client_model: String,
}

pub(super) struct Failure {
    pub(super) error: Error,
    answer: Option<(u16, Bytes)>,
}

impl Failure {
    fn transport(error: Error) -> Self {
        Self {
            error,
            answer: None,
        }
    }

    fn answer(error: Error, status: u16, body: Bytes) -> Self {
        Self {
            error,
            answer: Some((status, body)),
        }
    }
}

pub(super) struct CachedOutboundBody {
    provider: String,
    model: String,
    dialect: Dialect,
    body: Value,
    extra_beta: Option<&'static str>,
}

pub(super) struct Attempt<'a> {
    pub(super) state: &'a Arc<AppState>,
    pub(super) inbound: Dialect,
    pub(super) canonical: ChatRequest,
    pub(super) affinity: u64,
    pub(super) raw: &'a Value,
    pub(super) upstream_stream: bool,
    pub(super) trace: &'a RequestTrace,
    pub(super) strip_provider: bool,
    pub(super) client_headers: Option<&'a axum::http::HeaderMap>,
    pub(super) redact_pii: bool,
    pub(super) recovered: Mutex<Vec<Uuid>>,
    pub(super) resolved_dialects: Mutex<std::collections::HashMap<(Uuid, String), Dialect>>,
    pub(super) cached_outbound: Mutex<Option<CachedOutboundBody>>,
}

impl Attempt<'_> {
    fn upstream_error(
        &self,
        candidate: &Candidate,
        status: u16,
        bytes: &Bytes,
        rate_limited: bool,
        retry_after: Option<u64>,
    ) -> Error {
        if self.redact_pii {
            let text = String::from_utf8_lossy(bytes);
            let (redacted, report) = crate::redaction::redact(&text);
            if report.redacted {
                crate::metrics::pii_redacted(crate::metrics::RedactStage::Output, &report);
                let redacted = Bytes::from(redacted.into_owned());
                return answered(candidate, status, &redacted, rate_limited, retry_after);
            }
        }
        answered(candidate, status, bytes, rate_limited, retry_after)
    }

    fn provider(&self, candidate: &Candidate) -> Result<&'static ProviderSpec> {
        self.state
            .provider_spec(&candidate.provider)
            .ok_or_else(|| Error::NoRoute {
                model: candidate.model.clone(),
                detail: format!("unknown provider {}", candidate.provider),
            })
    }

    pub(super) fn route_dialect(&self, candidate: &Candidate) -> Dialect {
        if rrouter_router::free_mode::is_anonymous_connection(candidate.connection) {
            return Dialect::OpenAiChat;
        }
        if let Some(&dialect) = self
            .resolved_dialects
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(candidate.connection, candidate.model.clone()))
        {
            return dialect;
        }
        if is_google_cca(&candidate.provider) {
            return Dialect::GoogleCodeAssist;
        }
        if is_qoder(&candidate.provider) {
            return Dialect::QoderAgent;
        }
        match self.state.provider_spec(&candidate.provider) {
            Some(spec) => crate::provider_catalog::endpoint_for(spec, None, self.inbound).1,
            None => candidate.dialect,
        }
    }

    pub(super) fn outbound_dropping(
        &self,
        candidate: &Candidate,
        prepared: &Prepared,
        extra: &[&'static str],
        efforts: Option<&crate::models_registry::PublishedEfforts>,
    ) -> Result<(Value, Option<&'static str>)> {
        if extra.is_empty() {
            let mut slot = self
                .cached_outbound
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let matches = slot.as_ref().is_some_and(|cached| {
                cached.provider == candidate.provider
                    && cached.model == candidate.model
                    && cached.dialect == prepared.dialect
            });
            if matches {
                if let Some(mut cached) = slot.take() {
                    drop(slot);
                    if let (Some(efforts), Some(reasoning)) = (efforts, &self.canonical.reasoning) {
                        apply_published_effort(
                            prepared.dialect,
                            &mut cached.body,
                            reasoning,
                            efforts,
                        );
                    }
                    self.trace.fill_reasoning_effort(&cached.body);
                    return Ok((cached.body, cached.extra_beta));
                }
            }
        }
        self.body_for(
            candidate,
            prepared.dialect,
            prepared.project.as_deref(),
            prepared.qoder.as_ref(),
            extra,
            efforts,
        )
    }

    fn body_for(
        &self,
        candidate: &Candidate,
        dialect: Dialect,
        project: Option<&str>,
        qoder: Option<&QoderPrepared>,
        extra: &[&'static str],
        efforts: Option<&crate::models_registry::PublishedEfforts>,
    ) -> Result<(Value, Option<&'static str>)> {
        if dialect == Dialect::QoderAgent {
            let qoder = qoder.ok_or_else(|| {
                Error::Translation("qoder needs the account's fetched model_config".into())
            })?;
            let mut request = self.canonical.clone();
            request.model = candidate.model.clone();
            let body = rrouter_translate::qoder::build_request(
                &request,
                &rrouter_translate::qoder::Envelope {
                    model: &qoder.model,
                    model_config: &qoder.model_config,
                    session_id: &qoder.session_id,
                },
            )?;
            return Ok((body, None));
        }
        if dialect == Dialect::GoogleCodeAssist {
            let project = project.ok_or_else(|| {
                Error::BadRequest(
                    "google-antigravity connection is missing credentials.extra.project_id".into(),
                )
            })?;
            let mut dropped = self
                .state
                .envelope_drops
                .get(&candidate.provider, candidate.connection);
            for field in extra {
                if !dropped.contains(field) {
                    dropped.push(field);
                }
            }
            let envelope = rrouter_translate::google_cca::build_request(
                &self.canonical,
                &candidate.model,
                project,
            )?;
            return Ok((
                rrouter_translate::google_cca::without_fields(envelope, &dropped),
                None,
            ));
        }
        let mut body = if dialect == self.inbound {
            same_dialect_body(
                dialect,
                self.raw,
                &candidate.model,
                self.upstream_stream,
                self.strip_provider,
            )
        } else {
            let mut request = self.canonical.clone();
            request.model = candidate.model.clone();
            let wire = self
                .provider(candidate)?
                .wire_profile()
                .with_auto_cache(false);
            rrouter_translate::build_request_with(dialect, &request, self.upstream_stream, &wire)?
        };
        drop_unsupported_sampling(&candidate.provider, &candidate.model, &mut body);
        let mut extra_beta = None;
        if dialect == Dialect::AnthropicMessages {
            crate::claude_code::inject_identity(self.provider(candidate)?, &mut body);
            if self.state.cache_breakpoints() {
                let policy =
                    rrouter_translate::cache::CachePolicy::new(self.state.cache_breakpoint_ttl());
                let added = rrouter_translate::cache::anthropic_breakpoints_with(&mut body, policy);
                if added > 0 {
                    extra_beta = policy.ttl.beta_token();
                }
            }
        }
        if let (Some(efforts), Some(reasoning)) = (efforts, &self.canonical.reasoning) {
            apply_published_effort(dialect, &mut body, reasoning, efforts);
        }
        self.trace.fill_reasoning_effort(&body);
        Ok((body, extra_beta))
    }

    pub(super) fn cache_key(&self, candidate: &Candidate, scope: &str) -> Result<CacheKey> {
        let dialect = self.route_dialect(candidate);
        if dialect == Dialect::GoogleCodeAssist || dialect == Dialect::QoderAgent {
            return Err(Error::Translation(format!(
                "{dialect} envelopes are request-scoped and not cacheable"
            )));
        }
        let (body, extra_beta) = self.body_for(candidate, dialect, None, None, &[], None)?;
        let mut canonical = String::with_capacity(1024);
        canonical.push_str(scope);
        canonical.push('\n');
        canonical.push_str(self.inbound.as_str());
        canonical.push('\n');
        canonical.push_str(dialect.as_str());
        canonical.push('\n');
        crate::semantic::write_canonical_json_skipping(&body, CACHE_KEY_NOISE_KEYS, &mut canonical);
        *self
            .cached_outbound
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(CachedOutboundBody {
            provider: candidate.provider.clone(),
            model: candidate.model.clone(),
            dialect,
            body,
            extra_beta,
        });
        Ok(CacheKey {
            hash: rrouter_store::cache_key(&canonical),
            model: candidate.model.clone(),
            provider: candidate.provider.clone(),
            dialect,
        })
    }

    async fn prepare(&self, candidate: &Candidate, trace: &AttemptTrace) -> Result<Prepared> {
        let rotation = self.state.planner.free_rotation();
        let norm_model =
            rrouter_router::free_mode::normalize_model_key(&candidate.provider, &candidate.model);
        let is_public_free = is_public_free_candidate(self.state.store.as_ref(), candidate).await;

        if is_public_free {
            crate::free_mode::ensure_rotation_seeded(self.state.store.as_ref(), rotation).await;

            if let Some(wait) =
                rotation.provider_limit_wait(candidate.connection, &candidate.provider)
            {
                let secs = wait.as_secs().max(1);
                return Err(Error::Upstream {
                    provider: candidate.provider.clone(),
                    status: 429,
                    body: format!(
                        "Free usage limit cooldown active for {} ({secs}s remaining)",
                        candidate.provider
                    ),
                    payload: Some(serde_json::json!({ "retry_after": secs })),
                });
            }

            if let Some(cap) =
                crate::free_mode::vendored_provider_daily_cap(&candidate.provider, false)
            {
                let count = rotation.provider_day_count(candidate.connection, &candidate.provider);
                if count >= cap {
                    let secs = rrouter_router::free_mode::seconds_until_utc_midnight(
                        crate::now_unix().max(0) as u64,
                    );
                    return Err(Error::Upstream {
                        provider: candidate.provider.clone(),
                        status: 429,
                        body: format!(
                            "{} free-tier daily request cap ({cap}) reached; retry after UTC midnight",
                            candidate.provider
                        ),
                        payload: Some(serde_json::json!({ "retry_after": secs })),
                    });
                }
            }

            let limits = crate::free_mode::effective_model_limits(
                rotation,
                &candidate.provider,
                &candidate.model,
            );
            if let Some(hit) = rotation.check_model_caps(candidate.connection, norm_model, limits) {
                return Err(Error::Upstream {
                    provider: candidate.provider.clone(),
                    status: 429,
                    body: hit.describe(&candidate.provider, &candidate.model),
                    payload: Some(serde_json::json!({ "retry_after": hit.retry_after_secs() })),
                });
            }
        }

        if rrouter_router::free_mode::is_anonymous_connection(candidate.connection) {
            let url = crate::free_mode::anonymous_endpoint_for(
                self.state.store.as_ref(),
                &candidate.provider,
                &candidate.model,
            )
            .await
            .ok_or_else(|| {
                Error::Unauthorized(format!(
                    "anonymous free dispatch is only permitted for verified free models ({}/{})",
                    candidate.provider, candidate.model
                ))
            })?;
            tracing::info!(
                provider = %candidate.provider,
                model = %candidate.model,
                auth_mode = "anonymous",
                "dispatching verified free model anonymously"
            );
            let mut headers = HeaderMap::new();
            headers.insert(
                header::AUTHORIZATION,
                HeaderValue::from_static("Bearer public"),
            );
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            headers.insert(
                header::USER_AGENT,
                HeaderValue::from_static("rrouter-free-mode/1.0"),
            );
            if matches!(candidate.provider.as_str(), "opencode" | "opencode-go") {
                let session =
                    crate::provider_catalog::opencode_session(self.client_headers, self.affinity);
                if let Ok(value) = HeaderValue::from_str(&session) {
                    headers.insert("x-opencode-session", value);
                }
            }
            inject_trace_headers(&mut headers, trace);
            self.resolved_dialects
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    (candidate.connection, candidate.model.clone()),
                    Dialect::OpenAiChat,
                );
            rotation.note_model_send(candidate.connection, norm_model);
            let mut prepared = Prepared {
                urls: vec![url],
                dialect: Dialect::OpenAiChat,
                headers,
                project: None,
                qoder: None,
                http: self.state.http.clone(),
                egress: None,
                direct: None,
            };
            self.route_via_egress(candidate, &mut prepared, trace, false);
            return Ok(prepared);
        }

        let spec = self.provider(candidate)?;
        let creds = self
            .state
            .refresher
            .fresh_via(
                self.state.store.as_ref(),
                spec,
                candidate.connection,
                |creds| self.state.http_for(creds),
            )
            .await?;

        let is_free_send = is_public_free || creds.free_mode;
        if is_free_send && !is_public_free {
            crate::free_mode::ensure_rotation_seeded(self.state.store.as_ref(), rotation).await;
            if let Some(wait) =
                rotation.provider_limit_wait(candidate.connection, &candidate.provider)
            {
                let secs = wait.as_secs().max(1);
                return Err(Error::Upstream {
                    provider: candidate.provider.clone(),
                    status: 429,
                    body: format!(
                        "Free usage limit cooldown active for {} ({secs}s remaining)",
                        candidate.provider
                    ),
                    payload: Some(serde_json::json!({ "retry_after": secs })),
                });
            }
            let limits = crate::free_mode::effective_model_limits(
                rotation,
                &candidate.provider,
                &candidate.model,
            );
            if let Some(hit) = rotation.check_model_caps(candidate.connection, norm_model, limits) {
                return Err(Error::Upstream {
                    provider: candidate.provider.clone(),
                    status: 429,
                    body: hit.describe(&candidate.provider, &candidate.model),
                    payload: Some(serde_json::json!({ "retry_after": hit.retry_after_secs() })),
                });
            }
        }

        let mut prepared = self.prepare_with(candidate, spec, &creds, trace).await?;
        if is_free_send {
            if is_public_free
                && crate::free_mode::vendored_provider_daily_cap(&candidate.provider, false)
                    .is_some()
            {
                rotation.note_provider_day(candidate.connection, &candidate.provider);
            }
            rotation.note_model_send(candidate.connection, norm_model);
            self.route_via_egress(candidate, &mut prepared, trace, true);
        }
        Ok(prepared)
    }

    pub(super) fn route_via_egress(
        &self,
        candidate: &Candidate,
        prepared: &mut Prepared,
        trace: &AttemptTrace,
        keyed: bool,
    ) -> Option<String> {
        if prepared.dialect != Dialect::OpenAiChat || prepared.egress.is_some() {
            return None;
        }
        let target = prepared.urls.first().and_then(|url| egress_target(url))?;
        let account = prepared
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let lease = self
            .state
            .egress()
            .acquire(&candidate.provider, keyed, crate::now_unix())?;
        tracing::info!(
            egress = %lease.id,
            provider = %candidate.provider,
            model = %candidate.model,
            target = %target,
            credential = account.is_some(),
            "routing free-mode send through an egress"
        );
        prepared.direct = Some(DirectLeg {
            urls: prepared.urls.clone(),
            headers: prepared.headers.clone(),
            http: prepared.http.clone(),
        });
        prepared.urls = vec![lease.chat_url()];
        prepared.http = self.state.http.clone();
        let mut headers = lease.request_headers(&target, account.as_deref());
        inject_trace_headers(&mut headers, trace);
        prepared.headers = headers;
        prepared.egress = Some(lease.id.clone());
        Some(lease.id)
    }

    async fn prepare_with(
        &self,
        candidate: &Candidate,
        spec: &'static ProviderSpec,
        creds: &Credentials,
        trace: &AttemptTrace,
    ) -> Result<Prepared> {
        if !custom_base_present(self.state, &candidate.provider, creds) {
            return Err(Error::Unauthorized(format!(
                "provider {} needs an account base URL",
                candidate.provider
            )));
        }
        let http = self.state.http_for(creds)?;
        if is_google_cca(&candidate.provider) {
            let project = cca_project(creds)?;
            let daily = match creds.base_url_override.as_deref() {
                Some(base) => base.trim_end_matches('/').to_string(),
                None => rrouter_translate::google_cca::daily_host(spec.base_url),
            };
            let prod = rrouter_translate::google_cca::prod_host();
            let mut urls = vec![rrouter_translate::google_cca::endpoint(
                &daily,
                self.upstream_stream,
            )];
            if prod != daily {
                urls.push(rrouter_translate::google_cca::endpoint(
                    &prod,
                    self.upstream_stream,
                ));
            }
            let mut headers = google_cca_headers(spec, creds, self.client_headers)?;
            inject_trace_headers(&mut headers, trace);
            return Ok(Prepared {
                urls,
                dialect: Dialect::GoogleCodeAssist,
                headers,
                project: Some(project),
                qoder: None,
                http,
                egress: None,
                direct: None,
            });
        }
        if is_qoder(&candidate.provider) {
            return self
                .prepare_qoder(spec, creds, candidate, trace, http)
                .await;
        }
        let target_inbound = if self.inbound == Dialect::OpenAiResponses
            && candidate.provider == "opencode"
            && crate::free_mode::is_chat_only_free_model(
                self.state.store.as_ref(),
                &candidate.provider,
                &candidate.model,
            )
            .await
        {
            Dialect::OpenAiChat
        } else {
            self.inbound
        };
        let (url, dialect) = crate::provider_catalog::endpoint_for(
            spec,
            creds.base_url_override.as_deref(),
            target_inbound,
        );
        if target_inbound != self.inbound {
            self.resolved_dialects
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((candidate.connection, candidate.model.clone()), dialect);
        }
        let mut headers = outbound_headers(spec, creds, self.client_headers)?;
        if matches!(candidate.provider.as_str(), "opencode" | "opencode-go") {
            let session =
                crate::provider_catalog::opencode_session(self.client_headers, self.affinity);
            if let Ok(value) = HeaderValue::from_str(&session) {
                headers.insert("x-opencode-session", value);
            }
        }
        inject_trace_headers(&mut headers, trace);
        Ok(Prepared {
            urls: vec![url],
            dialect,
            headers,
            project: None,
            qoder: None,
            http,
            egress: None,
            direct: None,
        })
    }

    async fn prepare_qoder(
        &self,
        spec: &'static ProviderSpec,
        creds: &Credentials,
        candidate: &Candidate,
        trace: &AttemptTrace,
        http: reqwest::Client,
    ) -> Result<Prepared> {
        let signer = rrouter_auth::qoder::resolve(&http, creds).await?;
        let base = creds
            .base_url_override
            .as_deref()
            .map(|base| base.trim().trim_end_matches('/').to_string())
            .unwrap_or_else(|| rrouter_translate::qoder::base_for(&signer.token).to_string());
        let model = candidate
            .model
            .strip_prefix("qoder/")
            .unwrap_or(&candidate.model)
            .to_string();
        let model_config = rrouter_auth::qoder::model_config(&http, &signer, &base, &model).await?;
        let mut headers = outbound_headers(spec, creds, self.client_headers)?;
        headers.insert(
            header::ACCEPT,
            HeaderValue::from_static("text/event-stream"),
        );
        headers.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("identity"),
        );
        if let Ok(value) = HeaderValue::from_str(&model) {
            headers.insert("x-model-key", value);
        }
        if let Some(source) = model_config.get("source").and_then(Value::as_str) {
            if let Ok(value) = HeaderValue::from_str(source) {
                headers.insert("x-model-source", value);
            }
        }
        inject_trace_headers(&mut headers, trace);
        Ok(Prepared {
            urls: vec![rrouter_translate::qoder::chat_url(&base)],
            dialect: Dialect::QoderAgent,
            headers,
            project: None,
            egress: None,
            direct: None,
            qoder: Some(QoderPrepared {
                session_id: rrouter_translate::qoder::session_id(&signer.user_id, &model),
                signer,
                model_config,
                model,
            }),
            http,
        })
    }

    pub(super) async fn post_with_fallback(
        &self,
        candidate: &Candidate,
        prepared: &Prepared,
        wire: &Value,
        extra_anthropic_beta: Option<&'static str>,
    ) -> std::result::Result<reqwest::Response, Box<Failure>> {
        let mut transport: Option<Error> = None;
        let mut last_server_error: Option<(u16, Bytes, Option<u64>)> = None;
        for url in &prepared.urls {
            let sent = Instant::now();
            let (mut headers, body) = match &prepared.qoder {
                Some(qoder) => match signed_qoder_body(prepared, qoder, url, wire) {
                    Ok((headers, body)) => (headers, Some(body)),
                    Err(error) => return Err(Box::new(Failure::transport(error))),
                },
                None => (prepared.headers.clone(), None),
            };
            if let Some(token) = extra_anthropic_beta {
                merge_anthropic_beta(&mut headers, token);
            }
            let mut request = prepared.http.post(url).headers(headers);
            if !self.upstream_stream {
                request = request.timeout(self.state.request_timeout());
            }
            request = match body {
                Some(body) => request.body(body),
                None => request.json(wire),
            };
            match request.send().await {
                Ok(resp) => {
                    self.trace.set_upstream_ms(sent.elapsed());
                    let status = resp.status();
                    if status.is_success() {
                        if let Some(id) = prepared.egress.as_deref() {
                            self.state.egress().record_success(id, crate::now_unix());
                        }
                        return Ok(resp);
                    }
                    let rate_limited = carries_rate_limit_headers(resp.headers());
                    let retry_after = crate::free_mode::retry_after_header_secs(resp.headers());
                    let bytes = read_truncated(resp, body_caps(self.state).1)
                        .await
                        .map_err(|e| Box::new(Failure::transport(e)))?;
                    if let Some(id) = prepared.egress.as_deref() {
                        if crate::egress::is_relay_refusal(status.as_u16(), &bytes) {
                            self.state.egress().record_refusal(id, crate::now_unix());
                            if let Some(direct) = prepared
                                .direct
                                .as_ref()
                                .filter(|_| prepared.qoder.is_none())
                            {
                                tracing::warn!(
                                    egress = %id,
                                    status = status.as_u16(),
                                    "egress rejected the relay credential; retrying the account directly"
                                );
                                let fallback = Prepared {
                                    urls: direct.urls.clone(),
                                    dialect: prepared.dialect,
                                    headers: direct.headers.clone(),
                                    project: prepared.project.clone(),
                                    qoder: None,
                                    http: direct.http.clone(),
                                    egress: None,
                                    direct: None,
                                };
                                return Box::pin(self.post_with_fallback(
                                    candidate,
                                    &fallback,
                                    wire,
                                    extra_anthropic_beta,
                                ))
                                .await;
                            }
                        } else {
                            self.state.egress().record_failure(
                                id,
                                Some(status.as_u16()),
                                &format!("upstream HTTP {}", status.as_u16()),
                                crate::now_unix(),
                            );
                        }
                    }
                    if matches!(status.as_u16(), 429 | 413) {
                        let text = String::from_utf8_lossy(&bytes);
                        let rotation = self.state.planner.free_rotation();
                        let norm_model = rrouter_router::free_mode::normalize_model_key(
                            &candidate.provider,
                            &candidate.model,
                        );
                        if let Some((kind, limit)) = crate::free_mode::learn_limit_from_error(&text)
                        {
                            rotation.learn_model_limit(
                                &candidate.provider,
                                &candidate.model,
                                kind,
                                limit,
                            );
                        }
                        if status.as_u16() == 429
                            && crate::free_mode::is_free_usage_limit_error(429, &text)
                        {
                            let wait = crate::free_mode::free_cooldown_duration(
                                429,
                                retry_after,
                                &text,
                                crate::now_unix(),
                            );
                            rotation.record_provider_limit(
                                candidate.connection,
                                &candidate.provider,
                                wait,
                            );
                        } else if crate::free_mode::is_daily_exhaustion(status.as_u16(), &text)
                            && rotation.is_tracking_model(candidate.connection, norm_model)
                        {
                            let wait = crate::free_mode::daily_park_duration(
                                retry_after,
                                &text,
                                crate::now_unix(),
                            );
                            rotation.record_model_daily_park(
                                candidate.connection,
                                norm_model,
                                wait,
                            );
                        }
                    }
                    if status.as_u16() < 500 {
                        let error = self.upstream_error(
                            candidate,
                            status.as_u16(),
                            &bytes,
                            rate_limited,
                            retry_after,
                        );
                        return Err(Box::new(Failure::answer(error, status.as_u16(), bytes)));
                    }
                    last_server_error = Some((status.as_u16(), bytes, retry_after));
                    transport = None;
                }
                Err(e) => {
                    if let Some(id) = prepared.egress.as_deref() {
                        self.state.egress().record_failure(
                            id,
                            None,
                            "egress transport failure",
                            crate::now_unix(),
                        );
                    }
                    transport = Some(transport_error(e));
                }
            }
        }
        if let Some((status, bytes, retry_after)) = last_server_error {
            let error = self.upstream_error(candidate, status, &bytes, false, retry_after);
            return Err(Box::new(Failure::answer(error, status, bytes)));
        }
        Err(Box::new(Failure::transport(transport.unwrap_or_else(
            || Error::Transport("no upstream endpoint".into()),
        ))))
    }

    async fn post_repairing(
        &self,
        candidate: &Candidate,
        prepared: &Prepared,
    ) -> std::result::Result<reqwest::Response, Box<Failure>> {
        let mut repair: Vec<&'static str> = Vec::new();
        let efforts = crate::models_registry::published_efforts_cached(
            &self.state.planner,
            self.state.store.as_ref(),
            &candidate.provider,
            &candidate.model,
        )
        .await;
        loop {
            let (wire, extra_beta) = self
                .outbound_dropping(candidate, prepared, &repair, efforts.as_ref())
                .map_err(|error| Box::new(Failure::transport(error)))?;
            let failure = match self
                .post_with_fallback(candidate, prepared, &wire, extra_beta)
                .await
            {
                Ok(resp) => {
                    self.state.envelope_drops.record(
                        &candidate.provider,
                        candidate.connection,
                        &repair,
                    );
                    return Ok(resp);
                }
                Err(failure) => failure,
            };
            let Some(fields) = self.repairable(prepared, &failure, &repair) else {
                return Err(failure);
            };
            repair.extend(fields);
        }
    }

    fn repairable(
        &self,
        prepared: &Prepared,
        failure: &Failure,
        repair: &[&'static str],
    ) -> Option<Vec<&'static str>> {
        if prepared.dialect != Dialect::GoogleCodeAssist || !repair.is_empty() {
            return None;
        }
        let (status, bytes) = failure.answer.as_ref()?;
        if *status != 400 {
            return None;
        }
        let fields: Vec<&'static str> = rrouter_translate::google_cca::rejected_fields(bytes)
            .into_iter()
            .filter(|field| !repair.contains(field))
            .collect();
        (!fields.is_empty()).then_some(fields)
    }

    async fn attempt_response(
        &self,
        candidate: &Candidate,
        trace: &AttemptTrace,
    ) -> Result<(reqwest::Response, Dialect)> {
        let _busy = self.state.planner.enter_busy(candidate.connection);
        let prepared = self.prepare(candidate, trace).await?;
        let dialect = prepared.dialect;
        match self.post_repairing(candidate, &prepared).await {
            Ok(resp) => Ok((resp, dialect)),
            Err(failure) => {
                self.recover_rejection(candidate, &prepared, trace, failure)
                    .await
            }
        }
    }

    async fn recover_rejection(
        &self,
        candidate: &Candidate,
        prepared: &Prepared,
        trace: &AttemptTrace,
        failure: Box<Failure>,
    ) -> Result<(reqwest::Response, Dialect)> {
        let Some((status, _)) = failure.answer.as_ref() else {
            return Err(failure.error);
        };
        if *status != 401 {
            return Err(failure.error);
        }
        let Ok(spec) = self.provider(candidate) else {
            return Err(failure.error);
        };
        if !spec.is_oauth() || spec.refresh.is_none() || !self.claim_recovery(candidate.connection)
        {
            return Err(failure.error);
        }

        let creds = self
            .state
            .refresher
            .fresh_after_rejection_via(
                self.state.store.as_ref(),
                spec,
                candidate.connection,
                sent_bearer(prepared),
                |creds| self.state.http_for(creds),
            )
            .await?;
        tracing::debug!(
            provider = %candidate.provider,
            connection = %candidate.connection,
            "upstream rejected the bearer; retrying once with the refreshed credential"
        );

        let prepared = self.prepare_with(candidate, spec, &creds, trace).await?;
        let dialect = prepared.dialect;
        let resp = self
            .post_repairing(candidate, &prepared)
            .await
            .map_err(|failure| failure.error)?;
        Ok((resp, dialect))
    }

    fn claim_recovery(&self, connection: Uuid) -> bool {
        let mut recovered = self
            .recovered
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if recovered.contains(&connection) {
            return false;
        }
        recovered.push(connection);
        true
    }

    pub(super) async fn send_once(&self, candidate: Candidate) -> Result<ChatResponse> {
        self.trace
            .time(self.state, candidate, |c, trace| {
                self.send_once_inner(c, trace)
            })
            .await
    }

    async fn send_once_inner(
        &self,
        candidate: Candidate,
        trace: std::sync::Arc<AttemptTrace>,
    ) -> Result<ChatResponse> {
        let (resp, dialect) = self.attempt_response(&candidate, &trace).await?;
        let bytes = read_capped(resp, body_caps(self.state).0).await?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|e| Error::Upstream {
            provider: candidate.provider.clone(),
            status: 502,
            body: format!("upstream returned a non-JSON body: {e}"),
            payload: None,
        })?;
        rrouter_translate::parse_response(dialect, &value).map_err(|e| match e {
            Error::Translation(message) => Error::Upstream {
                provider: candidate.provider.clone(),
                status: 502,
                body: message,
                payload: None,
            },
            other => other,
        })
    }

    pub(super) async fn open_stream(&self, candidate: Candidate) -> Result<ByteStream> {
        let (first, _) = stream_timeouts(self.state);
        let opening = self.trace.time(self.state, candidate, |c, trace| {
            self.open_stream_inner(c, trace)
        });
        if first.is_zero() {
            return opening.await;
        }
        match tokio::time::timeout(first, opening).await {
            Ok(result) => result,
            Err(_) => Err(Error::Timeout(format!(
                "upstream produced no first byte within {}s",
                first.as_secs()
            ))),
        }
    }

    async fn open_stream_inner(
        &self,
        candidate: Candidate,
        trace: std::sync::Arc<AttemptTrace>,
    ) -> Result<ByteStream> {
        let (resp, dialect) = self.attempt_response(&candidate, &trace).await?;
        let (first, idle) = stream_timeouts(self.state);
        if dialect == Dialect::QoderAgent {
            let bytes = qoder_stream(resp).await?;
            return Ok(rrouter_router::with_idle_timeout(bytes, idle, idle));
        }
        let content_type = resp
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        if content_type.starts_with("text/html") {
            return Err(Error::Upstream {
                provider: candidate.provider.clone(),
                status: 502,
                body: "upstream answered a stream request with an HTML page".to_string(),
                payload: None,
            });
        }
        if content_type.starts_with("application/json")
            && matches!(dialect, Dialect::OpenAiChat | Dialect::GoogleCodeAssist)
        {
            let bytes = read_capped(resp, body_caps(self.state).0).await?;
            let body: Value = serde_json::from_slice(&bytes).map_err(|e| Error::Upstream {
                provider: candidate.provider.clone(),
                status: 502,
                body: format!("upstream returned a non-JSON body: {e}"),
                payload: None,
            })?;
            let bytes: ByteStream = if dialect == Dialect::OpenAiChat {
                if !body.get("choices").is_some_and(Value::is_array) {
                    return Err(Error::Upstream {
                        provider: candidate.provider.clone(),
                        status: 502,
                        body: "upstream answered a stream request with a JSON body that is not a chat completion".to_string(),
                        payload: None,
                    });
                }
                let frames = json_chat_as_sse(&body, &candidate.model);
                Box::pin(futures_util::stream::once(async move { Ok(frames) }))
            } else {
                let frame = format!(
                    "data: {}\n\n",
                    serde_json::to_string(&body).unwrap_or_else(|_| "{}".into())
                );
                Box::pin(futures_util::stream::once(
                    async move { Ok(Bytes::from(frame)) },
                ))
            };
            return Ok(rrouter_router::with_idle_timeout(bytes, idle, idle));
        }
        let raw: ByteStream = Box::pin(resp.bytes_stream().map(|c| c.map_err(transport_error)));
        let mut probe = rrouter_translate::StreamDecoder::new(dialect, &candidate.model);
        let peeked =
            rrouter_router::peek_first_frame(raw, rrouter_router::PEEK_LIMIT, first, |chunk| {
                first_frame_commits(&mut probe, chunk)
            })
            .await?;
        Ok(rrouter_router::with_idle_timeout(peeked.stream, idle, idle))
    }
}

fn json_chat_as_sse(body: &Value, model: &str) -> Bytes {
    let id = body.get("id").and_then(Value::as_str).unwrap_or("");
    let text = body
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut frames = String::new();
    if !text.is_empty() {
        let chunk = serde_json::json!({
            "id": id,
            "object": "chat.completion.chunk",
            "model": model,
            "choices": [{"index": 0, "delta": {"role": "assistant", "content": text}, "finish_reason": null}]
        });
        frames.push_str(&format!("data: {chunk}\n\n"));
    }
    let mut finish = serde_json::json!({
        "id": id,
        "object": "chat.completion.chunk",
        "model": model,
        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
    });
    if let Some(usage) = body.get("usage").filter(|value| value.is_object()) {
        finish["usage"] = usage.clone();
    }
    frames.push_str(&format!("data: {finish}\n\n"));
    frames.push_str("data: [DONE]\n\n");
    Bytes::from(frames)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_pending_cache_write(
    config: &crate::config::Config,
    attempt: &Attempt<'_>,
    served: &Candidate,
    served_dialect: Dialect,
    exact_cache_key: Option<&CacheKey>,
    primary_cache_key: Option<&CacheKey>,
    constraint_hash: Option<&str>,
    scope_key: &str,
    team_id: Option<Uuid>,
    semantic_lookup: SemanticLookup,
) -> Option<PendingCacheWrite> {
    let exact = if config.cache != CacheMode::Off {
        resolve_exact_cache_hash(attempt, served, exact_cache_key, scope_key).map(|hash| {
            PendingExactCacheWrite {
                mode: config.cache,
                hash,
                ttl_secs: config.cache_ttl_secs,
                max_entries: config.cache_max_entries,
            }
        })
    } else {
        None
    };
    let semantic = if config.semantic_cache != CacheMode::Off {
        match (
            primary_cache_key,
            config.semantic_embedding_model.as_deref(),
            constraint_hash,
        ) {
            (Some(key), Some(embedding_model), Some(constraint_hash))
                if served.provider == key.provider
                    && served.model == key.model
                    && served_dialect == key.dialect =>
            {
                let pair = match semantic_lookup {
                    SemanticLookup::Embedded {
                        vector,
                        prompt_hash,
                    } => Some((
                        prompt_hash,
                        PendingSemanticEmbedding::Ready(crate::semantic::encode_embedding(&vector)),
                    )),
                    SemanticLookup::Skipped => {
                        let prompt = crate::semantic::canonical_prompt(&attempt.canonical);
                        let prompt_hash = crate::semantic::prompt_hash(&prompt);
                        Some((
                            prompt_hash,
                            PendingSemanticEmbedding::Compute {
                                team_id,
                                prompt,
                                timeout_ms: config.semantic_embedding_timeout_ms,
                            },
                        ))
                    }
                    SemanticLookup::Failed => None,
                };
                pair.map(|(prompt_hash, embedding)| PendingSemanticCacheWrite {
                    mode: config.semantic_cache,
                    prompt_hash,
                    embedding_model: embedding_model.to_string(),
                    provider: served.provider.clone(),
                    model: served.model.clone(),
                    scope_key: scope_key.to_string(),
                    constraint_hash: constraint_hash.to_string(),
                    embedding,
                    ttl_secs: config.semantic_cache_ttl_secs,
                    max_entries: config.semantic_cache_max_entries,
                })
            }
            _ => None,
        }
    } else {
        None
    };
    if exact.is_some() || semantic.is_some() {
        Some(PendingCacheWrite { exact, semantic })
    } else {
        None
    }
}
