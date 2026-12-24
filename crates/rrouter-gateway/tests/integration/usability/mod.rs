use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt;
use rrouter_gateway::config::Config;
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::support::chaos::{Chaos, Fault};
use crate::support::gateway::Gateway;

const LIMIT: Duration = Duration::from_secs(5);
const MALFORMED: &str = "{\"model\": }";

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Reply {
    fn message(&self) -> String {
        self.body
            .pointer("/error/message")
            .or_else(|| self.body.pointer("/error/error/message"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    fn kind(&self) -> String {
        self.body
            .pointer("/error/type")
            .or_else(|| self.body.pointer("/error/error/type"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    fn code(&self) -> String {
        self.body
            .pointer("/error/code")
            .or_else(|| self.body.pointer("/error/error/code"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    fn allow(&self) -> String {
        self.headers
            .get(axum::http::header::ALLOW)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string()
    }

    fn header(&self, name: &str) -> String {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string()
    }
}

fn require_key_config(config: &mut Config) {
    config.require_api_key = true;
}

async fn send(
    gateway: &Gateway,
    method: Method,
    path: &str,
    body: Option<&str>,
    headers: &[(&str, String)],
) -> Reply {
    let mut builder = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        builder = builder.header(*name, value);
    }
    let body = match body {
        Some(raw) => {
            builder = builder.header("content-type", "application/json");
            Body::from(raw.to_string())
        }
        None => Body::empty(),
    };
    let request = builder.body(body).expect("request");
    let served = tokio::time::timeout(LIMIT, gateway.router.clone().oneshot(request))
        .await
        .expect("gateway answered")
        .expect("oneshot");
    let status = served.status();
    let headers = served.headers().clone();
    let bytes = served.into_body().collect().await.expect("body").to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    Reply {
        status,
        headers,
        body,
    }
}

async fn post(gateway: &Gateway, path: &str, body: &str) -> Reply {
    send(gateway, Method::POST, path, Some(body), &[]).await
}

fn bearer(key: &str) -> Vec<(&'static str, String)> {
    vec![("authorization", format!("Bearer {key}"))]
}

async fn new_key(gateway: &Gateway, patch: Value) -> String {
    let created = post(
        gateway,
        "/api/keys",
        &json!({"name": "usability"}).to_string(),
    )
    .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);
    let key = created.body["key"]
        .as_str()
        .expect("plaintext key")
        .to_string();
    let id = created.body["id"].as_str().expect("key id").to_string();
    let patched = send(
        gateway,
        Method::PATCH,
        &format!("/api/keys/{id}"),
        Some(&patch.to_string()),
        &[],
    )
    .await;
    assert_eq!(patched.status, StatusCode::OK, "{}", patched.body);
    key
}

fn assert_guidance(message: &str, needles: &[&str]) {
    for needle in needles {
        assert!(
            message.contains(needle),
            "message {message:?} is missing {needle:?}"
        );
    }
    for internal in [
        "translation failed",
        "openai_chat",
        "anthropic_messages",
        "api_error",
    ] {
        assert!(
            !message.contains(internal),
            "message {message:?} leaks {internal:?}"
        );
    }
}

#[tokio::test]
async fn usability_malformed_json_is_a_400_that_says_where_and_what_to_do() {
    let gateway = Gateway::new();
    for path in [
        "/v1/chat/completions",
        "/v1/messages",
        "/v1/responses",
        "/v1/embeddings",
        "/v1/rerank",
        "/v1/search",
        "/api/keys",
    ] {
        let reply = post(&gateway, path, MALFORMED).await;
        assert_eq!(
            reply.status,
            StatusCode::BAD_REQUEST,
            "{path}: {:?}",
            reply.body
        );
        assert_eq!(
            reply.kind(),
            "invalid_request_error",
            "{path}: {:?}",
            reply.body
        );
        let message = reply.message();
        assert_guidance(&message, &["not valid JSON", "line 1 column"]);
        assert!(
            message.contains("syntax"),
            "{path}: {message:?} names no next step"
        );
    }
}

#[tokio::test]
async fn usability_empty_body_is_named_instead_of_a_parser_eof() {
    let gateway = Gateway::new();
    for path in ["/v1/chat/completions", "/v1/responses"] {
        let reply = post(&gateway, path, "").await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path}");
        assert_guidance(&reply.message(), &["body is empty"]);
    }
}

#[tokio::test]
async fn usability_missing_model_names_the_field_and_shows_an_example() {
    let gateway = Gateway::new();
    for (path, body) in [
        ("/v1/chat/completions", "{}"),
        ("/v1/messages", "{}"),
        ("/v1/embeddings", "{\"model\": null}"),
    ] {
        let reply = post(&gateway, path, body).await;
        assert_eq!(
            reply.status,
            StatusCode::BAD_REQUEST,
            "{path}: {:?}",
            reply.body
        );
        assert_eq!(
            reply.kind(),
            "invalid_request_error",
            "{path}: {:?}",
            reply.body
        );
        let message = reply.message();
        assert_guidance(&message, &["\"model\"", "GET /v1/models", "provider/model"]);
        assert!(
            message.contains("request body"),
            "{path}: {message:?} names no location"
        );
    }
}

#[tokio::test]
async fn usability_unknown_model_points_at_the_model_list_and_provider_setup() {
    let gateway = Gateway::new();
    let body = json!({
        "model": "nope/never-connected",
        "messages": [{"role": "user", "content": "hello"}]
    })
    .to_string();
    let reply = post(&gateway, "/v1/chat/completions", &body).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND, "{:?}", reply.body);
    assert_eq!(reply.code(), "model_not_found", "{:?}", reply.body);
    let message = reply.message();
    assert_guidance(
        &message,
        &["no connected provider", "GET /v1/models", "dashboard"],
    );
    assert!(
        !message.contains("no candidate was declared") && !message.contains("request policy"),
        "{message:?} still speaks routing internals"
    );

    let listed = send(&gateway, Method::GET, "/v1/models/nope-none", None, &[]).await;
    assert_eq!(listed.status, StatusCode::NOT_FOUND, "{:?}", listed.body);
    assert_eq!(listed.code(), "model_not_found", "{:?}", listed.body);
    assert_guidance(
        &listed.message(),
        &["nope-none", "GET /v1/models", "dashboard"],
    );
}

fn assert_method_not_allowed(reply: &Reply, allowed: &[&str]) {
    assert_eq!(
        reply.status,
        StatusCode::METHOD_NOT_ALLOWED,
        "{:?}",
        reply.body
    );
    assert!(
        reply.body.is_object(),
        "405 body is not JSON: {:?}",
        reply.body
    );
    assert_eq!(reply.kind(), "invalid_request_error", "{:?}", reply.body);
    assert!(
        !reply.message().is_empty(),
        "405 carries no message: {:?}",
        reply.body
    );
    let allow = reply.allow();
    assert!(!allow.is_empty(), "405 lost the Allow header");
    for method in allowed {
        assert!(
            allow.split(',').any(|entry| entry.trim() == *method),
            "Allow {allow:?} is missing {method}"
        );
    }
}

#[tokio::test]
async fn usability_wrong_method_is_json_and_keeps_the_allow_header() {
    let gateway = Gateway::new();

    let chat = send(&gateway, Method::GET, "/v1/chat/completions", None, &[]).await;
    assert_method_not_allowed(&chat, &["POST"]);
    assert_guidance(&chat.message(), &["GET", "not allowed"]);

    let anthropic = send(&gateway, Method::GET, "/v1/messages", None, &[]).await;
    assert_method_not_allowed(&anthropic, &["POST"]);
    assert_eq!(anthropic.body["type"], "error", "{:?}", anthropic.body);
    assert_eq!(
        anthropic.body["error"]["type"], "invalid_request_error",
        "{:?}",
        anthropic.body
    );

    let admin = send(&gateway, Method::PUT, "/api/keys", None, &[]).await;
    assert_method_not_allowed(&admin, &["GET", "POST"]);
}

#[tokio::test]
async fn usability_key_failures_say_what_is_wrong_and_what_to_do() {
    let gateway = Gateway::with(require_key_config);
    let body = json!({"model": "x/y", "messages": []}).to_string();

    let missing = post(&gateway, "/v1/chat/completions", &body).await;
    assert_eq!(missing.status, StatusCode::UNAUTHORIZED);
    assert_eq!(missing.kind(), "authentication_error");
    assert_guidance(
        &missing.message(),
        &["no API key", "Authorization: Bearer", "x-api-key"],
    );

    let unknown = send(
        &gateway,
        Method::POST,
        "/v1/chat/completions",
        Some(&body),
        &bearer("sk-rr-not-a-real-key"),
    )
    .await;
    assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);
    let message = unknown.message();
    assert_guidance(&message, &["not recognized", "dashboard"]);
    assert!(
        !message.contains("sk-rr-not-a-real-key"),
        "message {message:?} echoes the presented key"
    );

    let disabled_key = new_key(&gateway, json!({"is_active": false})).await;
    let disabled = send(
        &gateway,
        Method::POST,
        "/v1/chat/completions",
        Some(&body),
        &bearer(&disabled_key),
    )
    .await;
    assert_eq!(disabled.status, StatusCode::FORBIDDEN);
    assert_eq!(disabled.code(), "api_key_inactive");
    assert_guidance(&disabled.message(), &["disabled", "API keys"]);

    let expired_key = new_key(&gateway, json!({"expires_at": 1})).await;
    let expired = send(
        &gateway,
        Method::POST,
        "/v1/chat/completions",
        Some(&body),
        &bearer(&expired_key),
    )
    .await;
    assert_eq!(expired.status, StatusCode::FORBIDDEN);
    assert_eq!(expired.code(), "api_key_expired");
    assert_guidance(&expired.message(), &["expired", "create a new key"]);
}

#[tokio::test]
async fn usability_upstream_broken_json_is_a_502_and_never_the_callers_fault() {
    let chaos = Chaos::repeating(Fault::reply(200, "application/json", "{\"choices\": ")).await;
    let gateway = Gateway::new();
    gateway.connect("openai", &chaos).await;
    let body =
        json!({"model": "gpt-4.1", "messages": [{"role": "user", "content": "hi"}]}).to_string();

    let reply = post(&gateway, "/v1/chat/completions", &body).await;
    assert_eq!(reply.status, StatusCode::BAD_GATEWAY, "{:?}", reply.body);
    assert_eq!(reply.kind(), "api_error", "{:?}", reply.body);
    let message = reply.message();
    assert!(message.contains("upstream"), "{message:?}");
    assert!(
        !message.contains("request body") && !message.contains("not valid JSON"),
        "{message:?} blames the caller"
    );
}

#[tokio::test]
async fn usability_upstream_response_without_choices_is_a_502() {
    let chaos = Chaos::repeating(Fault::json(200, json!({"id": "x", "model": "gpt-4.1"}))).await;
    let gateway = Gateway::new();
    gateway.connect("openai", &chaos).await;
    let body =
        json!({"model": "gpt-4.1", "messages": [{"role": "user", "content": "hi"}]}).to_string();

    let reply = post(&gateway, "/v1/chat/completions", &body).await;
    assert_eq!(reply.status, StatusCode::BAD_GATEWAY, "{:?}", reply.body);
    assert_eq!(reply.kind(), "api_error", "{:?}", reply.body);
    assert!(reply.message().contains("no choices"), "{:?}", reply.body);
}

#[tokio::test]
async fn usability_rate_limit_says_the_limit_and_how_to_wait() {
    let gateway = Gateway::with(require_key_config);
    let key = new_key(&gateway, json!({"rpm": 1})).await;
    let body = json!({"model": "x/y", "messages": []}).to_string();

    let first = send(
        &gateway,
        Method::POST,
        "/v1/chat/completions",
        Some(&body),
        &bearer(&key),
    )
    .await;
    assert_ne!(
        first.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{:?}",
        first.body
    );

    let second = send(
        &gateway,
        Method::POST,
        "/v1/chat/completions",
        Some(&body),
        &bearer(&key),
    )
    .await;
    assert_eq!(
        second.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{:?}",
        second.body
    );
    assert_eq!(second.code(), "rate_limited");
    assert_guidance(&second.message(), &["1 request per minute", "Retry-After"]);
    assert!(second.headers.contains_key("retry-after"));
}

#[tokio::test]
async fn usability_keyed_connection_without_a_key_is_a_400_that_names_the_field() {
    let gateway = Gateway::new();
    let reply = post(
        &gateway,
        "/api/connections",
        &json!({"provider": "openai"}).to_string(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    let message = reply.message();
    assert_guidance(&message, &["openai", "credentials.api_key"]);
    assert!(
        message.contains("{\"provider\":\"openai\""),
        "message {message:?} shows no example body"
    );

    for blank in ["", "   "] {
        let reply = post(
            &gateway,
            "/api/connections",
            &json!({"provider": "openai", "credentials": {"api_key": blank}}).to_string(),
        )
        .await;
        assert_eq!(
            reply.status,
            StatusCode::BAD_REQUEST,
            "blank key {blank:?}: {:?}",
            reply.body
        );
    }

    let reply = post(
        &gateway,
        "/api/connections",
        &json!({"provider": "openai", "credentials": {"api_key": "sk-live"}}).to_string(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    assert_eq!(reply.body["has_api_key"], json!(true));
}

#[tokio::test]
async fn usability_providers_without_a_key_still_save() {
    let gateway = Gateway::new();
    for provider in ["ollama", "claude", "opencode", "qoder"] {
        let reply = post(
            &gateway,
            "/api/connections",
            &json!({"provider": provider}).to_string(),
        )
        .await;
        assert_eq!(
            reply.status,
            StatusCode::CREATED,
            "{provider}: {:?}",
            reply.body
        );
        assert_eq!(reply.body["provider"], json!(provider));
    }
}

#[tokio::test]
async fn usability_admin_404_does_not_claim_a_model_is_missing() {
    let gateway = Gateway::new();
    for path in [
        "/api/usage/nope/capture",
        "/api/usage/00000000-0000-0000-0000-000000000000",
    ] {
        let reply = send(&gateway, Method::GET, path, None, &[]).await;
        assert_eq!(
            reply.status,
            StatusCode::NOT_FOUND,
            "{path}: {:?}",
            reply.body
        );
        assert_eq!(reply.kind(), "not_found_error", "{path}: {:?}", reply.body);
        assert_ne!(
            reply.code(),
            "model_not_found",
            "{path} blames the model: {:?}",
            reply.body
        );
    }

    let wire = send(&gateway, Method::GET, "/v1/models/nope", None, &[]).await;
    assert_eq!(wire.status, StatusCode::NOT_FOUND, "{:?}", wire.body);
    assert_eq!(wire.code(), "model_not_found", "{:?}", wire.body);
}

#[tokio::test]
async fn usability_unknown_path_is_a_404_even_when_the_method_is_wrong() {
    let gateway = Gateway::new();
    for (method, path) in [
        (Method::POST, "/api/auth/register"),
        (Method::POST, "/api/auth/bootstrap"),
        (Method::DELETE, "/api/combos/none"),
        (Method::PUT, "/api/nope"),
        (Method::GET, "/api/nope"),
        (Method::POST, "/v1/telemetry"),
    ] {
        let reply = send(&gateway, method.clone(), path, Some("{}"), &[]).await;
        assert_eq!(
            reply.status,
            StatusCode::NOT_FOUND,
            "{method} {path}: {:?}",
            reply.body
        );
        assert_eq!(
            reply.code(),
            "endpoint_not_found",
            "{method} {path}: {:?}",
            reply.body
        );
        let message = reply.message();
        assert!(
            message.contains(path),
            "{method} {path}: message {message:?} does not name the path"
        );
        assert!(
            message.contains("docs/API.md"),
            "{method} {path}: message {message:?} points nowhere"
        );
    }

    let real = send(&gateway, Method::PUT, "/api/keys", None, &[]).await;
    assert_method_not_allowed(&real, &["GET", "POST"]);
}

#[tokio::test]
async fn usability_a_client_that_dropped_v1_is_told_its_base_url_is_wrong() {
    let gateway = Gateway::new();
    for path in [
        "/chat/completions",
        "/responses",
        "/messages",
        "/embeddings",
        "/images/generations",
    ] {
        let reply = send(&gateway, Method::POST, path, Some(MALFORMED), &[]).await;
        assert_eq!(
            reply.status,
            StatusCode::NOT_FOUND,
            "POST {path}: {:?}",
            reply.body
        );
        assert_eq!(
            reply.code(),
            "endpoint_not_found",
            "POST {path}: {:?}",
            reply.body
        );
        assert_eq!(
            reply.kind(),
            "not_found_error",
            "POST {path}: {:?}",
            reply.body
        );
        let message = reply.message();
        assert!(
            message.starts_with(&format!("there is no endpoint at {path};")),
            "POST {path}: message {message:?} does not name the path"
        );
        assert_guidance(&message, &["under /v1", "base URL", "127.0.0.1:", "/v1"]);
        assert!(
            message.contains("docs/API.md"),
            "POST {path}: message {message:?} points nowhere"
        );
    }

    let hosted = send(
        &gateway,
        Method::POST,
        "/chat/completions",
        Some(MALFORMED),
        &[("host", "rrouter.test:8080".to_string())],
    )
    .await;
    assert!(
        hosted.message().contains("rrouter.test:8080/v1"),
        "the hint ignores the Host header: {:?}",
        hosted.body
    );

    let models = send(
        &gateway,
        Method::GET,
        "/models",
        None,
        &[("accept", "application/json".to_string())],
    )
    .await;
    assert_eq!(models.status, StatusCode::NOT_FOUND, "{:?}", models.body);
    assert_eq!(models.code(), "endpoint_not_found", "{:?}", models.body);
    assert_guidance(&models.message(), &["under /v1", "base URL"]);

    let keyed = send(
        &gateway,
        Method::GET,
        "/models",
        None,
        &bearer("sk-rr-not-a-real-key"),
    )
    .await;
    assert_eq!(keyed.status, StatusCode::NOT_FOUND, "{:?}", keyed.body);
    assert_guidance(&keyed.message(), &["under /v1", "base URL"]);

    let page = send(&gateway, Method::GET, "/models", None, &[]).await;
    assert!(
        matches!(page.status, StatusCode::OK | StatusCode::TEMPORARY_REDIRECT),
        "a browser navigation to a dashboard page was answered {:?}",
        page.status
    );

    let browser = send(
        &gateway,
        Method::GET,
        "/models",
        None,
        &[(
            "accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9".to_string(),
        )],
    )
    .await;
    assert!(
        matches!(
            browser.status,
            StatusCode::OK | StatusCode::TEMPORARY_REDIRECT
        ),
        "a browser navigation was answered {:?}",
        browser.status
    );

    for credentials in [
        "Basic dXNlcjpwYXNz",
        "Bearer sk-rr-not-a-real-key",
        "Bearer sk-rr-owner-token",
    ] {
        let guarded = send(
            &gateway,
            Method::GET,
            "/models",
            None,
            &[
                (
                    "accept",
                    "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8".to_string(),
                ),
                ("authorization", credentials.to_string()),
            ],
        )
        .await;
        assert!(
            matches!(
                guarded.status,
                StatusCode::OK | StatusCode::TEMPORARY_REDIRECT
            ),
            "a browser navigation carrying {credentials} was answered {:?}: {:?}",
            guarded.status,
            guarded.body
        );

        let json = send(
            &gateway,
            Method::GET,
            "/models",
            None,
            &[
                ("accept", "application/json".to_string()),
                ("authorization", credentials.to_string()),
            ],
        )
        .await;
        assert_eq!(
            json.status,
            StatusCode::NOT_FOUND,
            "a JSON client carrying {credentials} got {:?}",
            json.body
        );
        assert_guidance(&json.message(), &["under /v1", "base URL"]);
    }
}

#[tokio::test]
async fn usability_a_doubled_v1_prefix_asks_for_one_v1() {
    let gateway = Gateway::new();
    for path in ["/v1/v1/chat/completions", "/v1/v1/models"] {
        let reply = send(
            &gateway,
            Method::POST,
            path,
            Some(MALFORMED),
            &[("host", "rrouter.test:8080".to_string())],
        )
        .await;
        assert_eq!(
            reply.status,
            StatusCode::NOT_FOUND,
            "POST {path}: {:?}",
            reply.body
        );
        assert_eq!(
            reply.code(),
            "endpoint_not_found",
            "POST {path}: {:?}",
            reply.body
        );
        let message = reply.message();
        assert!(
            message.starts_with(&format!("there is no endpoint at {path};")),
            "POST {path}: message {message:?} does not name the path"
        );
        assert_guidance(
            &message,
            &["remove one /v1", "rrouter.test:8080/v1", "docs/API.md"],
        );
    }
}

fn concrete_route(pattern: &str) -> String {
    pattern.replace("/**", "/probe").replace("/*", "/probe")
}

#[tokio::test]
async fn usability_every_v1_endpoint_it_names_is_a_real_route() {
    let gateway = Gateway::new();
    for known in rrouter_gateway::ui::V1_ENDPOINTS {
        let concrete = concrete_route(known);
        let reply = send(&gateway, Method::GET, &concrete, None, &[]).await;
        assert!(
            reply.code() != "endpoint_not_found",
            "{known} is named to clients but GET {concrete} is not a route: {:?}",
            reply.body
        );

        let bare = concrete.trim_start_matches("/v1");
        let dropped = send(&gateway, Method::POST, bare, Some("{}"), &[]).await;
        assert_eq!(
            dropped.status,
            StatusCode::NOT_FOUND,
            "POST {bare}: {:?}",
            dropped.body
        );
        assert_eq!(
            dropped.code(),
            "endpoint_not_found",
            "POST {bare}: {:?}",
            dropped.body
        );
        assert_guidance(&dropped.message(), &["under /v1", "base URL"]);
    }
}

#[tokio::test]
async fn usability_unknown_posts_are_not_blamed_on_the_method_or_on_v1() {
    let gateway = Gateway::new();
    for path in [
        "/not-a-route",
        "/rerank/bogus",
        "/context",
        "/files/probe/extra/garbage",
        "/batches/probe/cancel/extra",
        "/model/probe",
    ] {
        let reply = send(&gateway, Method::POST, path, Some("{}"), &[]).await;
        assert_eq!(
            reply.status,
            StatusCode::NOT_FOUND,
            "POST {path}: {:?}",
            reply.body
        );
        assert_eq!(
            reply.code(),
            "endpoint_not_found",
            "POST {path}: {:?}",
            reply.body
        );
        let message = reply.message();
        assert!(
            message.starts_with(&format!("there is no endpoint at {path};")),
            "POST {path}: message {message:?} does not name the path"
        );
        assert!(
            !message.contains("under /v1") && !message.contains("base URL"),
            "POST {path}: message {message:?} blames the base URL for a path that is not a gateway route"
        );
        assert!(
            !message.contains("not allowed"),
            "POST {path}: message {message:?} blames the method"
        );
        assert_guidance(&message, &["docs/API.md"]);
    }

    for (method, path) in [
        (Method::PUT, "/style.css"),
        (Method::POST, "/assets/logo.png"),
        (Method::DELETE, "/intro/getting-started.js"),
        (Method::PUT, "/ext/acme/panel.js"),
    ] {
        let reply = send(&gateway, method.clone(), path, Some("{}"), &[]).await;
        assert_method_not_allowed(&reply, &["GET", "HEAD"]);
        assert_ne!(
            reply.code(),
            "endpoint_not_found",
            "{method} {path}: a static path was reported missing: {:?}",
            reply.body
        );
    }
}

#[tokio::test]
async fn usability_static_paths_answer_get_and_head_and_refuse_to_take_a_body() {
    let gateway = Gateway::new();

    for (path, content_type) in [
        ("/app.js", "text/javascript; charset=utf-8"),
        ("/style.css", "text/css; charset=utf-8"),
    ] {
        for method in [Method::GET, Method::HEAD] {
            let reply = send(&gateway, method.clone(), path, None, &[]).await;
            assert_eq!(reply.status, StatusCode::OK, "{method} {path}");
            assert_eq!(
                reply.header("content-type"),
                content_type,
                "{method} {path}"
            );
        }
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            let reply = send(&gateway, method.clone(), path, Some("{}"), &[]).await;
            assert_method_not_allowed(&reply, &["GET", "HEAD"]);
            assert!(
                reply.header("location").is_empty(),
                "{method} {path} was redirected: {:?}",
                reply.headers
            );
        }
    }

    let page = send(
        &gateway,
        Method::POST,
        "/intro/getting-started",
        Some("{}"),
        &[],
    )
    .await;
    assert_eq!(
        page.status,
        StatusCode::NOT_FOUND,
        "POST to a page is not a page request: {:?}",
        page.body
    );
    assert_eq!(page.code(), "endpoint_not_found", "{:?}", page.body);
    assert!(
        page.header("location").is_empty(),
        "POST to a page is redirected with its body: {:?}",
        page.headers
    );

    let served = send(&gateway, Method::GET, "/intro/getting-started", None, &[]).await;
    if rrouter_ui::is_built() {
        assert_eq!(
            served.status,
            StatusCode::TEMPORARY_REDIRECT,
            "{:?}",
            served.body
        );
        assert_eq!(served.header("location"), "/app/intro/getting-started");
    } else {
        assert_eq!(served.status, StatusCode::OK, "{:?}", served.body);
    }

    let ext = send(
        &gateway,
        Method::POST,
        "/ext/acme/panel.js",
        Some("{}"),
        &[],
    )
    .await;
    assert_method_not_allowed(&ext, &["GET", "HEAD"]);

    let preflight = send(
        &gateway,
        Method::OPTIONS,
        "/app.js",
        None,
        &[("origin", "https://dash.example".to_string())],
    )
    .await;
    assert_eq!(
        preflight.status,
        StatusCode::OK,
        "a browser preflight reached the catch-all: {:?}",
        preflight.body
    );
}

#[tokio::test]
async fn usability_usage_numbers_out_of_range_or_not_numbers_are_named() {
    let gateway = Gateway::new();
    let cases: [(&str, &[&str]); 10] = [
        ("/api/usage?limit=abc", &["limit", "abc", "1", "1000"]),
        ("/api/usage?limit=0", &["limit", "0", "1", "1000"]),
        ("/api/usage?limit=1001", &["limit", "1001", "1", "1000"]),
        ("/api/usage?before=yesterday", &["before", "yesterday"]),
        ("/api/usage?before_id=x", &["before_id", "x"]),
        ("/api/usage?hours=soon", &["hours", "soon", "1", "8760"]),
        ("/api/usage?hours=0", &["hours", "0", "1", "8760"]),
        ("/api/usage/series?hours=soon", &["hours", "soon"]),
        ("/api/usage/summary?group_by=week", &["group_by", "week"]),
        (
            "/api/usage/context-waste?hours=0",
            &["hours", "0", "1", "8760"],
        ),
    ];
    for (path, needles) in cases {
        let reply = send(&gateway, Method::GET, path, None, &[]).await;
        assert_eq!(
            reply.status,
            StatusCode::BAD_REQUEST,
            "{path}: {:?}",
            reply.body
        );
        let message = reply.message();
        for needle in needles {
            assert!(
                message.contains(needle),
                "{path}: message {message:?} is missing {needle:?}"
            );
        }
    }

    let bucket = send(
        &gateway,
        Method::GET,
        "/api/usage/series?bucket=week",
        None,
        &[],
    )
    .await;
    assert_eq!(bucket.status, StatusCode::BAD_REQUEST, "{:?}", bucket.body);
    assert_guidance(&bucket.message(), &["bucket", "week", "hour"]);

    for path in [
        "/api/usage?limit=&before=&before_id=&hours=",
        "/api/usage?limit=1000&hours=168",
        "/api/usage?limit=100&hours=8760&before=1&before_id=1",
        "/api/usage/series?hours=24&bucket=hour",
        "/api/usage/summary?hours=168&group_by=connection",
        "/api/usage/summary?group_by=session&limit=500",
        "/api/usage/context-waste?hours=168",
    ] {
        let reply = send(&gateway, Method::GET, path, None, &[]).await;
        assert_eq!(reply.status, StatusCode::OK, "{path}: {:?}", reply.body);
    }
}

async fn connection_rows(gateway: &Gateway) -> Vec<Value> {
    let list = send(gateway, Method::GET, "/api/connections", None, &[]).await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    list.body["data"].as_array().cloned().unwrap_or_default()
}

async fn combo_rows(gateway: &Gateway) -> Vec<Value> {
    let list = send(gateway, Method::GET, "/api/combos", None, &[]).await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    list.body["data"].as_array().cloned().unwrap_or_default()
}

#[tokio::test]
async fn usability_a_misspelled_credential_field_is_refused_and_nothing_is_saved() {
    let gateway = Gateway::new();
    let reply = post(
        &gateway,
        "/api/connections",
        &json!({
            "provider": "openai",
            "credentials": {"api_key": "sk-live", "base_url": "http://127.0.0.1:9/v1"},
        })
        .to_string(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    assert_guidance(
        &reply.message(),
        &[
            "credentials.base_url",
            "base_url_override",
            "nothing was changed",
        ],
    );
    assert!(
        connection_rows(&gateway).await.is_empty(),
        "a refused connection must not be saved"
    );
}

#[tokio::test]
async fn usability_a_misspelled_connection_field_is_refused_and_nothing_is_saved() {
    let gateway = Gateway::new();
    let reply = post(
        &gateway,
        "/api/connections",
        &json!({
            "provider": "openai",
            "credentials": {"api_key": "sk-live"},
            "prioritty": 5,
        })
        .to_string(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    assert_guidance(
        &reply.message(),
        &["prioritty", "check the spelling", "priority", "credentials"],
    );
    assert!(
        connection_rows(&gateway).await.is_empty(),
        "a refused connection must not be saved"
    );

    let created = post(
        &gateway,
        "/api/connections",
        &json!({"provider": "openai", "credentials": {"api_key": "sk-live"}}).to_string(),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["id"].as_str().expect("id").to_string();
    let patched = send(
        &gateway,
        Method::PATCH,
        &format!("/api/connections/{id}"),
        Some(&json!({"actve": false}).to_string()),
        &[],
    )
    .await;
    assert_eq!(
        patched.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        patched.body
    );
    assert_guidance(
        &patched.message(),
        &["actve", "is not a connection setting"],
    );
    let rows = connection_rows(&gateway).await;
    let row = rows
        .iter()
        .find(|row| row["id"] == json!(id))
        .unwrap_or_else(|| panic!("connection {id} vanished: {rows:?}"));
    assert_eq!(row["is_active"], json!(true), "{row}");
}

#[tokio::test]
async fn usability_a_connection_read_back_and_sent_whole_back_is_accepted() {
    let gateway = Gateway::new();
    let created = post(
        &gateway,
        "/api/connections",
        &json!({"provider": "openai", "credentials": {"api_key": "sk-live"}}).to_string(),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let mut body = created.body.clone();
    assert!(body["base_url_override"].is_null(), "{body}");
    body["name"] = json!("renamed");
    body["priority"] = json!(2);
    let patched = send(
        &gateway,
        Method::PATCH,
        &format!("/api/connections/{}", body["id"].as_str().expect("id")),
        Some(&body.to_string()),
        &[],
    )
    .await;
    assert_eq!(patched.status, StatusCode::OK, "{:?}", patched.body);
    assert_eq!(patched.body["name"], json!("renamed"));
    assert_eq!(patched.body["priority"], json!(2));
}

#[tokio::test]
async fn usability_creating_a_connection_refuses_a_name_only_a_patch_honours() {
    let gateway = Gateway::new();
    let reply = post(
        &gateway,
        "/api/connections",
        &json!({
            "provider": "openai",
            "credentials": {"api_key": "sk-live"},
            "base_url_override": "http://127.0.0.1:9/v1",
        })
        .to_string(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    assert_guidance(
        &reply.message(),
        &["base_url_override", "inside credentials", "credentials"],
    );
    assert!(
        connection_rows(&gateway).await.is_empty(),
        "a refused connection must not be saved"
    );

    for body in [
        json!({"provider": "openai", "credentials": {"api_key": "sk-live"}, "is_active": false}),
        json!({"provider": "openai", "credentials": {"api_key": "sk-live"}, "created_at": 1}),
    ] {
        let reply = post(&gateway, "/api/connections", &body.to_string()).await;
        assert_eq!(
            reply.status,
            StatusCode::BAD_REQUEST,
            "{body}: {:?}",
            reply.body
        );
        assert_guidance(
            &reply.message(),
            &["cannot be set while creating a connection"],
        );
    }
    assert!(
        connection_rows(&gateway).await.is_empty(),
        "nothing was written"
    );
}

#[tokio::test]
async fn usability_a_connection_takes_provider_settings_flat_or_under_extra() {
    let gateway = Gateway::new();
    let nested = post(
        &gateway,
        "/api/connections",
        &json!({"provider": "qoder", "credentials": {"api_key": "dt-1", "extra": {"user_id": "u-1"}}})
            .to_string(),
    )
    .await;
    assert_eq!(nested.status, StatusCode::CREATED, "{:?}", nested.body);
    let flat = post(
        &gateway,
        "/api/connections",
        &json!({"provider": "qoder", "credentials": {"api_key": "dt-2", "user_id": "u-2"}})
            .to_string(),
    )
    .await;
    assert_eq!(flat.status, StatusCode::CREATED, "{:?}", flat.body);

    for (body, expected) in [(&nested.body, "u-1"), (&flat.body, "u-2")] {
        let id = body["id"].as_str().expect("id");
        let stored = gateway
            .state
            .store
            .get_connection(id.parse().expect("uuid"))
            .await
            .expect("store")
            .expect("connection");
        assert_eq!(
            stored.credentials.extra.get("user_id"),
            Some(&json!(expected)),
            "{body}"
        );
        assert!(
            !stored.credentials.extra.contains_key("extra"),
            "the documented credentials.extra form must not be stored one level too deep: {:?}",
            stored.credentials.extra
        );
    }

    let project = post(
        &gateway,
        "/api/connections",
        &json!({"provider": "google-antigravity", "credentials": {"extra": {"project_id": "proj-9"}}})
            .to_string(),
    )
    .await;
    assert_eq!(project.status, StatusCode::CREATED, "{:?}", project.body);
    assert_eq!(
        project.body["project_id"],
        json!("proj-9"),
        "{:?}",
        project.body
    );
    let project_id = project.body["id"].as_str().expect("id").to_string();
    let patched = send(
        &gateway,
        Method::PATCH,
        &format!("/api/connections/{project_id}"),
        Some(
            &json!({"credentials": {"extra": {"project_id": "proj-10", "machine_id": "m-1"}}})
                .to_string(),
        ),
        &[],
    )
    .await;
    assert_eq!(patched.status, StatusCode::OK, "{:?}", patched.body);
    assert_eq!(
        patched.body["project_id"],
        json!("proj-10"),
        "{:?}",
        patched.body
    );
    let stored = gateway
        .state
        .store
        .get_connection(project_id.parse().expect("uuid"))
        .await
        .expect("store")
        .expect("connection");
    assert_eq!(
        stored.credentials.extra.get("machine_id"),
        Some(&json!("m-1"))
    );

    let qoder_id = nested.body["id"].as_str().expect("id").to_string();
    let patched = send(
        &gateway,
        Method::PATCH,
        &format!("/api/connections/{qoder_id}"),
        Some(&json!({"credentials": {"user_id": "u-3", "email": "dev@example.test"}}).to_string()),
        &[],
    )
    .await;
    assert_eq!(patched.status, StatusCode::OK, "{:?}", patched.body);
    let stored = gateway
        .state
        .store
        .get_connection(qoder_id.parse().expect("uuid"))
        .await
        .expect("store")
        .expect("connection");
    assert_eq!(stored.credentials.extra.get("user_id"), Some(&json!("u-3")));
    assert_eq!(
        stored.credentials.extra.get("email"),
        Some(&json!("dev@example.test"))
    );

    let refused = post(
        &gateway,
        "/api/connections",
        &json!({"provider": "qoder", "credentials": {"extra": {"userid": "u-1"}}}).to_string(),
    )
    .await;
    assert_eq!(
        refused.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        refused.body
    );
    assert_guidance(&refused.message(), &["credentials.extra.userid", "user_id"]);
}

#[tokio::test]
async fn usability_a_combo_upsert_keeps_read_only_names_but_a_team_or_model_create_does_not() {
    let gateway = Gateway::new();
    let combo = post(
        &gateway,
        "/api/combos",
        &json!({"name": "fast", "models": ["openai/gpt-4.1"], "aggregate": {}}).to_string(),
    )
    .await;
    assert_eq!(combo.status, StatusCode::OK, "{:?}", combo.body);

    let team = post(
        &gateway,
        "/api/teams",
        &json!({"name": "ops", "id": "00000000-0000-0000-0000-000000000000"}).to_string(),
    )
    .await;
    assert_eq!(team.status, StatusCode::BAD_REQUEST, "{:?}", team.body);
    assert_guidance(
        &team.message(),
        &["id", "cannot be set while creating a team"],
    );

    let model = post(
        &gateway,
        "/api/models/custom",
        &json!({"provider": "openai", "id": "gpt-x", "experimental": true}).to_string(),
    )
    .await;
    assert_eq!(model.status, StatusCode::BAD_REQUEST, "{:?}", model.body);
    assert_guidance(
        &model.message(),
        &[
            "experimental",
            "cannot be set while creating a custom model",
        ],
    );
}

#[tokio::test]
async fn usability_a_custom_model_item_sent_back_is_accepted() {
    let gateway = Gateway::new();
    let created = post(
        &gateway,
        "/api/models/custom",
        &json!({
            "provider": "openai",
            "id": "gpt-x",
            "display": "X",
            "context": 128000,
            "capabilities": {"vision": true, "tools": true},
        })
        .to_string(),
    )
    .await;
    assert_eq!(created.status, StatusCode::OK, "{:?}", created.body);
    let mut item = created.body.clone();
    assert_eq!(item["display"], json!("X"), "{item}");
    assert_eq!(item["source"], json!("custom"), "{item}");

    item["display"] = json!("Edited");
    let saved = post(&gateway, "/api/models/custom", &item.to_string()).await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(saved.body["display"], json!("Edited"), "{:?}", saved.body);
    assert_eq!(saved.body["source"], json!("custom"), "{:?}", saved.body);
    assert_eq!(saved.body["capabilities"]["vision"], json!(true));
}

#[tokio::test]
async fn usability_a_misspelled_combo_field_is_refused_and_nothing_is_saved() {
    let gateway = Gateway::new();
    let models = json!(["openai/gpt-4.1", "anthropic/claude-sonnet-4-5"]);
    let reply = post(
        &gateway,
        "/api/combos",
        &json!({"name": "fast", "models": models, "stratgy": "round_robin"}).to_string(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    assert_guidance(
        &reply.message(),
        &["stratgy", "check the spelling", "strategy"],
    );
    assert!(
        combo_rows(&gateway).await.is_empty(),
        "a refused combo must not be saved"
    );
}

#[tokio::test]
async fn usability_a_combo_read_back_and_sent_whole_back_is_accepted() {
    let gateway = Gateway::new();
    let models = json!(["openai/gpt-4.1", "anthropic/claude-sonnet-4-5"]);
    let created = post(
        &gateway,
        "/api/combos",
        &json!({"name": "fast", "models": models}).to_string(),
    )
    .await;
    assert_eq!(created.status, StatusCode::OK, "{:?}", created.body);
    let mut body = created.body.clone();
    assert!(body["members"].is_array(), "{body}");
    body["strategy"] = json!("round_robin");
    let saved = post(&gateway, "/api/combos", &body.to_string()).await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(saved.body["strategy"], json!("round_robin"));
    assert_eq!(saved.body["models"], body["models"]);
}

#[tokio::test]
async fn usability_a_misspelled_alias_and_team_field_is_refused() {
    let gateway = Gateway::new();
    let alias = post(
        &gateway,
        "/api/aliases",
        &json!({"alias": "cheap", "target": "openai/gpt-4.1", "tags": []}).to_string(),
    )
    .await;
    assert_eq!(alias.status, StatusCode::BAD_REQUEST, "{:?}", alias.body);
    assert_guidance(&alias.message(), &["tags", "check the spelling", "target"]);

    let team = post(
        &gateway,
        "/api/teams",
        &json!({"name": "ops", "budgte_tokens": 10}).to_string(),
    )
    .await;
    assert_eq!(team.status, StatusCode::BAD_REQUEST, "{:?}", team.body);
    assert_guidance(
        &team.message(),
        &["budgte_tokens", "check the spelling", "budget_tokens"],
    );
}

#[tokio::test]
async fn usability_a_misspelled_custom_model_field_is_refused() {
    let gateway = Gateway::new();
    let reply = post(
        &gateway,
        "/api/models/custom",
        &json!({"provider": "openai", "id": "gpt-probe", "capabilites": {"vision": true}})
            .to_string(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    assert_guidance(
        &reply.message(),
        &["capabilites", "check the spelling", "capabilities"],
    );
    let reply = post(
        &gateway,
        "/api/models/custom",
        &json!({"provider": "openai", "id": "gpt-probe", "capabilities": {"visoin": true}})
            .to_string(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    assert_guidance(&reply.message(), &["capabilities.visoin", "vision"]);
}

#[tokio::test]
async fn usability_combo_without_models_shows_an_example() {
    let gateway = Gateway::new();
    let reply = post(
        &gateway,
        "/api/combos",
        &json!({"name": "fast"}).to_string(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{:?}", reply.body);
    let message = reply.message();
    assert_guidance(
        &message,
        &["non-empty array of model strings", "\"models\":[\""],
    );
}

#[tokio::test]
async fn usability_a_model_row_from_the_list_sent_back_is_accepted() {
    let gateway = Gateway::new();
    let chaos = Chaos::repeating(Fault::json(200, json!({}))).await;
    gateway.connect("openai", &chaos).await;
    let created = post(
        &gateway,
        "/api/models/custom",
        &json!({
            "provider": "openai",
            "id": "gpt-x",
            "display": "X",
            "context": 128000,
            "capabilities": {"vision": true},
        })
        .to_string(),
    )
    .await;
    assert_eq!(created.status, StatusCode::OK, "{:?}", created.body);

    let listed = send(&gateway, Method::GET, "/api/models", None, &[]).await;
    assert_eq!(listed.status, StatusCode::OK, "{:?}", listed.body);
    let rows = listed.body["data"].as_array().expect("data");
    let mut row = rows
        .iter()
        .find(|row| row["provider"] == json!("openai") && row["id"] == json!("gpt-x"))
        .cloned()
        .unwrap_or_else(|| panic!("custom row missing from GET /api/models: {}", rows.len()));
    assert!(row["reference"].is_string(), "{row}");
    assert!(row["also_matches"].is_array(), "{row}");

    row["display"] = json!("Edited from the list");
    let saved = post(&gateway, "/api/models/custom", &row.to_string()).await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(
        saved.body["display"],
        json!("Edited from the list"),
        "{:?}",
        saved.body
    );
    assert_eq!(saved.body["capabilities"]["vision"], json!(true));
}

async fn preset_rows(gateway: &Gateway) -> Vec<Value> {
    let list = send(gateway, Method::GET, "/api/model-presets", None, &[]).await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    list.body["data"].as_array().cloned().unwrap_or_default()
}

async fn eval_suite_rows(gateway: &Gateway) -> Vec<Value> {
    let list = send(gateway, Method::GET, "/api/evals/suites", None, &[]).await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    list.body["data"].as_array().cloned().unwrap_or_default()
}

async fn webhook_rows(gateway: &Gateway) -> Vec<Value> {
    let list = send(gateway, Method::GET, "/api/webhooks", None, &[]).await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    list.body["webhooks"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn grouped_layout() -> Value {
    json!({
        "schema_version": 1,
        "auto_include_new": true,
        "groups": [{"id": "g-main", "name": "Main"}],
        "items": [{"provider": "openai", "id": "gpt-4.1", "group": "g-main", "position": 0, "visible": true}],
    })
}

#[tokio::test]
async fn usability_a_misspelled_preset_field_is_refused_and_nothing_is_saved() {
    let gateway = Gateway::new();
    let before = preset_rows(&gateway).await.len();
    let refused = post(
        &gateway,
        "/api/model-presets",
        &json!({"name": "Board", "layot": {}}).to_string(),
    )
    .await;
    assert_eq!(
        refused.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        refused.body
    );
    assert_guidance(
        &refused.message(),
        &["layot", "check the spelling", "layout"],
    );
    let rows = preset_rows(&gateway).await;
    assert_eq!(rows.len(), before, "a refused preset must not be saved");

    let created = post(
        &gateway,
        "/api/model-presets",
        &json!({"name": "Board", "layout": grouped_layout()}).to_string(),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["id"].as_str().expect("preset id").to_string();

    let renamed = send(
        &gateway,
        Method::PATCH,
        &format!("/api/model-presets/{id}"),
        Some(&json!({"nmae": "q"}).to_string()),
        &[],
    )
    .await;
    assert_eq!(
        renamed.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        renamed.body
    );
    assert_guidance(
        &renamed.message(),
        &["nmae", "nothing was changed", "description"],
    );
    let stored = send(
        &gateway,
        Method::GET,
        &format!("/api/model-presets/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(stored.body["name"], json!("board"), "{:?}", stored.body);

    let duplicated = post(
        &gateway,
        &format!("/api/model-presets/{id}/duplicate"),
        &json!({"name": "Copy", "layout": grouped_layout()}).to_string(),
    )
    .await;
    assert_eq!(
        duplicated.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        duplicated.body
    );
    assert_guidance(
        &duplicated.message(),
        &["layout", "check the spelling", "name"],
    );
    assert_eq!(
        preset_rows(&gateway).await.len(),
        before + 1,
        "a refused duplicate must not be saved"
    );

    let layout = send(
        &gateway,
        Method::PUT,
        &format!("/api/model-presets/{id}/layout"),
        Some(&json!({"revision": 0, "layout": grouped_layout(), "layot": 1}).to_string()),
        &[],
    )
    .await;
    assert_eq!(layout.status, StatusCode::BAD_REQUEST, "{:?}", layout.body);
    assert_guidance(
        &layout.message(),
        &["layot", "nothing was changed", "revision"],
    );
    let unchanged = send(
        &gateway,
        Method::GET,
        &format!("/api/model-presets/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(unchanged.body["revision"], json!(1), "{:?}", unchanged.body);
}

#[tokio::test]
async fn usability_a_preset_read_back_and_sent_whole_back_is_accepted() {
    let gateway = Gateway::new();
    let created = post(
        &gateway,
        "/api/model-presets",
        &json!({"name": "Board", "description": "starter", "layout": grouped_layout()}).to_string(),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["id"].as_str().expect("preset id").to_string();

    let read = send(
        &gateway,
        Method::GET,
        &format!("/api/model-presets/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(read.status, StatusCode::OK, "{:?}", read.body);
    let mut whole = read.body.clone();
    whole["description"] = json!("edited from the read");
    let saved = send(
        &gateway,
        Method::PATCH,
        &format!("/api/model-presets/{id}"),
        Some(&whole.to_string()),
        &[],
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(saved.body["description"], json!("edited from the read"));
    assert_eq!(saved.body["name"], json!("board"));
    assert_eq!(saved.body["layout"]["items"], grouped_layout()["items"]);

    let row = preset_rows(&gateway)
        .await
        .into_iter()
        .find(|row| row["id"] == json!(id))
        .expect("preset row");
    assert!(row.get("layout").is_none(), "{row}");
    let mut from_list = row.clone();
    from_list["name"] = json!("Renamed from the list");
    let saved = send(
        &gateway,
        Method::PATCH,
        &format!("/api/model-presets/{id}"),
        Some(&from_list.to_string()),
        &[],
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(saved.body["name"], json!("renamed-from-the-list"));
}

#[tokio::test]
async fn usability_a_misspelled_group_access_field_is_refused_and_nothing_is_saved() {
    let gateway = Gateway::new();
    let created = post(
        &gateway,
        "/api/model-presets",
        &json!({"name": "grouped", "layout": grouped_layout()}).to_string(),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["id"].as_str().expect("preset id").to_string();
    let promoted = post(&gateway, &format!("/api/model-presets/{id}/default"), "").await;
    assert_eq!(promoted.status, StatusCode::OK, "{:?}", promoted.body);

    let refused = send(
        &gateway,
        Method::PUT,
        "/api/model-groups/g-main/access",
        Some(&json!({"teams": [], "admin": true}).to_string()),
        &[],
    )
    .await;
    assert_eq!(
        refused.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        refused.body
    );
    assert_guidance(
        &refused.message(),
        &["admin", "nothing was changed", "teams, keys, users"],
    );
    let stored = send(
        &gateway,
        Method::GET,
        &format!("/api/model-presets/{id}"),
        None,
        &[],
    )
    .await;
    assert!(
        stored.body["layout"]["groups"][0]["access"].is_null(),
        "{:?}",
        stored.body
    );

    let saved = send(
        &gateway,
        Method::PUT,
        "/api/model-groups/g-main/access",
        Some(&json!({"teams": [], "keys": [], "users": []}).to_string()),
        &[],
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(saved.body["group_id"], json!("g-main"));
}

#[tokio::test]
async fn usability_a_misspelled_eval_field_is_refused_and_nothing_is_saved() {
    let gateway = Gateway::new();
    let refused = post(
        &gateway,
        "/api/evals/suites",
        &json!({"name": "compat", "descripton": "x"}).to_string(),
    )
    .await;
    assert_eq!(
        refused.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        refused.body
    );
    assert_guidance(
        &refused.message(),
        &["descripton", "check the spelling", "description"],
    );
    assert!(
        eval_suite_rows(&gateway).await.is_empty(),
        "a refused suite must not be saved"
    );

    let created = post(
        &gateway,
        "/api/evals/suites",
        &json!({"name": "compat"}).to_string(),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["data"]["id"]
        .as_str()
        .expect("suite id")
        .to_string();

    let renamed = send(
        &gateway,
        Method::PATCH,
        &format!("/api/evals/suites/{id}"),
        Some(&json!({"nmae": "q"}).to_string()),
        &[],
    )
    .await;
    assert_eq!(
        renamed.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        renamed.body
    );
    assert_guidance(
        &renamed.message(),
        &["nmae", "nothing was changed", "system_prompt"],
    );
    let detail = send(
        &gateway,
        Method::GET,
        &format!("/api/evals/suites/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(
        detail.body["data"]["name"],
        json!("compat"),
        "{:?}",
        detail.body
    );

    let case = post(
        &gateway,
        &format!("/api/evals/suites/{id}/cases"),
        &json!({"input": "hi", "expcted": "x"}).to_string(),
    )
    .await;
    assert_eq!(case.status, StatusCode::BAD_REQUEST, "{:?}", case.body);
    assert_guidance(
        &case.message(),
        &["expcted", "check the spelling", "expected"],
    );
    let detail = send(
        &gateway,
        Method::GET,
        &format!("/api/evals/suites/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(
        detail.body["cases"].as_array().map(Vec::len),
        Some(0),
        "a refused case must not be saved: {:?}",
        detail.body
    );

    let run = post(
        &gateway,
        "/api/evals/runs",
        &json!({"suite_id": id, "model": "openai/gpt-4.1", "judge": "openai/gpt-4.1"}).to_string(),
    )
    .await;
    assert_eq!(run.status, StatusCode::BAD_REQUEST, "{:?}", run.body);
    assert_guidance(
        &run.message(),
        &["judge", "check the spelling", "judge_model"],
    );
    let runs = send(&gateway, Method::GET, "/api/evals/runs", None, &[]).await;
    assert!(
        runs.body["data"].as_array().is_some_and(Vec::is_empty),
        "a refused run must not be started: {:?}",
        runs.body
    );
}

#[tokio::test]
async fn usability_a_suite_read_back_and_sent_whole_back_is_accepted() {
    let gateway = Gateway::new();
    let created = post(
        &gateway,
        "/api/evals/suites",
        &json!({"name": "compat", "description": "gateway checks"}).to_string(),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["data"]["id"]
        .as_str()
        .expect("suite id")
        .to_string();
    let detail = send(
        &gateway,
        Method::GET,
        &format!("/api/evals/suites/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(detail.status, StatusCode::OK, "{:?}", detail.body);
    let mut whole = detail.body["data"].clone();
    whole["description"] = json!("edited from the read");
    let saved = send(
        &gateway,
        Method::PATCH,
        &format!("/api/evals/suites/{id}"),
        Some(&whole.to_string()),
        &[],
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(
        saved.body["data"]["description"],
        json!("edited from the read")
    );
    assert_eq!(saved.body["data"]["name"], json!("compat"));
}

#[tokio::test]
async fn usability_a_misspelled_webhook_field_is_refused_and_nothing_is_saved() {
    let gateway = Gateway::new();
    let refused = post(
        &gateway,
        "/api/webhooks",
        &json!({
            "url": "https://example.test/hook",
            "event_types": ["*"],
            "secret_env": "RROUTER_ADMIN_TOKEN",
            "enabld": false,
        })
        .to_string(),
    )
    .await;
    assert_eq!(
        refused.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        refused.body
    );
    assert_guidance(
        &refused.message(),
        &["enabld", "check the spelling", "secret_env"],
    );
    assert!(
        webhook_rows(&gateway).await.is_empty(),
        "a refused webhook must not be saved"
    );

    let created = post(
        &gateway,
        "/api/webhooks",
        &json!({
            "url": "https://example.test/hook",
            "event_types": ["*"],
            "secret_env": "RROUTER_ADMIN_TOKEN",
        })
        .to_string(),
    )
    .await;
    assert_eq!(created.status, StatusCode::OK, "{:?}", created.body);
    let id = created.body["webhook"]["id"]
        .as_str()
        .expect("webhook id")
        .to_string();
    let disabled = send(
        &gateway,
        Method::PATCH,
        &format!("/api/webhooks/{id}"),
        Some(&json!({"enabld": false}).to_string()),
        &[],
    )
    .await;
    assert_eq!(
        disabled.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        disabled.body
    );
    assert_guidance(
        &disabled.message(),
        &["enabld", "nothing was changed", "enabled"],
    );
    let rows = webhook_rows(&gateway).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["enabled"], json!(true), "{rows:?}");

    let mut row = rows[0].clone();
    row["enabled"] = json!(false);
    let saved = send(
        &gateway,
        Method::PATCH,
        &format!("/api/webhooks/{id}"),
        Some(&row.to_string()),
        &[],
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(saved.body["webhook"]["enabled"], json!(false));
    assert_eq!(
        saved.body["webhook"]["url"],
        json!("https://example.test/hook")
    );
}

const FILTER_ID: &str = "7d9c9f4e-6a01-4b8e-9f3c-2a1e5b7d8c90";

async fn get(gateway: &Gateway, path: &str) -> Reply {
    send(gateway, Method::GET, path, None, &[]).await
}

#[tokio::test]
async fn usability_a_misspelled_filter_is_refused_by_every_filtered_read() {
    let gateway = Gateway::new();
    let cases: &[(&str, &str, &str, &[&str])] = &[
        (
            "/api/usage?stauts=zzz",
            "GET /api/usage",
            "stauts",
            &[
                "hours",
                "limit",
                "before",
                "before_id",
                "provider",
                "model",
                "key_id",
                "team_id",
                "status",
                "session_id",
                "end_user",
                "tag",
            ],
        ),
        (
            "/api/usage/export.csv?stauts=zzz",
            "GET /api/usage/export.csv",
            "stauts",
            &[
                "hours",
                "provider",
                "model",
                "key_id",
                "team_id",
                "status",
                "session_id",
                "end_user",
                "tag",
            ],
        ),
        (
            "/api/usage/series?buckett=zzz",
            "GET /api/usage/series",
            "buckett",
            &["hours", "bucket", "by", "team_id", "connection_id"],
        ),
        (
            "/api/usage/summary?range=yesterday",
            "GET /api/usage/summary",
            "range",
            &[
                "hours",
                "limit",
                "group_by",
                "team_id",
                "session_id",
                "end_user",
                "tag",
            ],
        ),
        (
            "/api/usage/context-waste?modle=zzz",
            "GET /api/usage/context-waste",
            "modle",
            &["hours", "team_id", "key_id", "client"],
        ),
        (
            "/api/audit?acton=zzz",
            "GET /api/audit",
            "acton",
            &["kind", "category", "limit", "before"],
        ),
        (
            "/api/system/logs?lmit=zzz",
            "GET /api/system/logs",
            "lmit",
            &["after", "limit"],
        ),
        (
            "/api/compression/stats?team=zzz",
            "GET /api/compression/stats",
            "team",
            &["hours", "team_id"],
        ),
        (
            "/api/evals/runs?suite=zzz",
            "GET /api/evals/runs",
            "suite",
            &["suite_id"],
        ),
        (
            "/api/connections?team=zzz",
            "GET /api/connections",
            "team",
            &["provider", "team_id"],
        ),
        (
            "/api/accounts/usage/7d9c9f4e-6a01-4b8e-9f3c-2a1e5b7d8c90/history?widnow=zzz",
            "GET /api/accounts/usage/{id}/history",
            "widnow",
            &["window"],
        ),
        ("/api/keys?team=zzz", "GET /api/keys", "team", &["team_id"]),
        (
            "/api/free-mode?refesh=zzz",
            "GET /api/free-mode",
            "refesh",
            &["refresh"],
        ),
    ];
    for (path, route, name, accepted) in cases {
        let reply = get(&gateway, path).await;
        assert_eq!(
            reply.status,
            StatusCode::BAD_REQUEST,
            "{path}: {:?}",
            reply.body
        );
        assert_eq!(reply.kind(), "invalid_request_error", "{path}");
        let message = reply.message();
        assert!(
            message.starts_with(&format!(
                "{name} is not a filter of {route}; nothing was returned. Use any of "
            )),
            "{path}: {message}"
        );
        for filter in *accepted {
            assert!(
                message.contains(*filter),
                "{path} omits {filter:?}: {message}"
            );
        }
        assert!(!message.contains("zzz"), "{path} echoed a value: {message}");
    }
    let usage = get(&gateway, "/api/usage?stauts=500").await;
    assert_eq!(
        usage.message(),
        "stauts is not a filter of GET /api/usage; nothing was returned. Use any of hours, limit, \
before, before_id, provider, model, key_id, team_id, status, session_id, end_user, tag"
    );
}

#[tokio::test]
async fn usability_every_documented_filter_is_still_accepted() {
    let gateway = Gateway::new();
    let cases: &[(&str, &[&str])] = &[
        (
            "/api/usage",
            &[
                "hours=1",
                "limit=10",
                "before=1",
                "before_id=1",
                "provider=openai",
                "model=openai/x",
                "key_id=ID",
                "team_id=ID",
                "status=2xx",
                "session_id=s",
                "end_user=e",
                "tag=t",
            ],
        ),
        (
            "/api/usage/export.csv",
            &[
                "hours=1",
                "provider=openai",
                "model=openai/x",
                "key_id=ID",
                "team_id=ID",
                "status=error",
                "session_id=s",
                "end_user=e",
                "tag=t",
            ],
        ),
        (
            "/api/usage/series",
            &[
                "hours=1",
                "bucket=hour",
                "by=model",
                "team_id=ID",
                "connection_id=ID",
            ],
        ),
        (
            "/api/usage/summary",
            &[
                "hours=1",
                "limit=10",
                "group_by=session",
                "group_by=connection",
                "team_id=ID",
                "session_id=s",
                "end_user=e",
                "tag=t",
            ],
        ),
        (
            "/api/usage/context-waste",
            &["hours=1", "team_id=ID", "key_id=ID", "client=c"],
        ),
        (
            "/api/audit",
            &[
                "kind=key_created",
                "category=keys",
                "category=all",
                "limit=10",
                "before=100",
            ],
        ),
        ("/api/system/logs", &["after=0", "limit=10"]),
        ("/api/compression/stats", &["hours=1", "team_id=ID"]),
        ("/api/evals/runs", &["suite_id=ID"]),
        ("/api/connections", &["provider=openai", "team_id=ID"]),
        ("/api/accounts/usage/ID/history", &["window=daily"]),
        ("/api/keys", &["team_id=ID"]),
        ("/api/free-mode", &["refresh=false"]),
    ];
    for (base, queries) in cases {
        let base = base.replace("ID", FILTER_ID);
        for query in *queries {
            let path = format!("{base}?{}", query.replace("ID", FILTER_ID));
            let reply = get(&gateway, &path).await;
            assert_ne!(
                reply.status,
                StatusCode::BAD_REQUEST,
                "{path} refused a documented filter: {:?}",
                reply.body
            );
        }
    }
}

#[tokio::test]
async fn usability_bad_numbers_on_audit_and_logs_name_the_range_as_json() {
    let gateway = Gateway::new();
    for (path, needle) in [
        (
            "/api/audit?limit=abc",
            "limit must be a whole number from 1 to 500: got \"abc\"",
        ),
        (
            "/api/audit?before=abc",
            "before must be a whole number: got \"abc\"",
        ),
        (
            "/api/system/logs?limit=abc",
            "limit must be a whole number from 1 to 2000: got \"abc\"",
        ),
        (
            "/api/system/logs?after=abc",
            "after must be a whole number: got \"abc\"",
        ),
        (
            "/api/compression/stats?hours=abc",
            "hours must be a whole number from 1 to 8760: got \"abc\"",
        ),
    ] {
        let reply = get(&gateway, path).await;
        assert_eq!(
            reply.status,
            StatusCode::BAD_REQUEST,
            "{path}: {:?}",
            reply.body
        );
        assert_eq!(reply.kind(), "invalid_request_error", "{path}");
        assert!(
            reply.message().contains(needle),
            "{path}: {}",
            reply.message()
        );
    }
    for path in [
        "/api/audit?limit=100000",
        "/api/system/logs?limit=100000",
        "/api/system/logs?limit=18446744073709551615",
        "/api/system/logs?after=18446744073709551615",
        "/api/compression/stats?hours=100000",
    ] {
        let reply = get(&gateway, path).await;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "{path} must clamp what it clamps today: {:?}",
            reply.body
        );
    }
}
