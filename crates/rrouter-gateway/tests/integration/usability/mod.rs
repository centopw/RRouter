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
