mod support;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use rrouter_auth::Credentials;
use rrouter_gateway::routes::models::initial_fetch;
use rrouter_gateway::state::AppState;
use serde_json::{json, Value};
use support::gateway::Gateway;
use tower::ServiceExt;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const MODEL: &str = "llama3.2:latest";

async fn connect(state: &Arc<AppState>, base: &str) -> uuid::Uuid {
    let creds = Credentials {
        base_url_override: Some(base.to_string()),
        ..Credentials::default()
    };
    state
        .store
        .create_connection("ollama", "api_key", creds, Some("local"))
        .await
        .expect("connection")
        .id
}

async fn send(gateway: &Gateway, request: Request<Body>) -> (StatusCode, String) {
    let response = tokio::time::timeout(
        Duration::from_secs(10),
        gateway.router.clone().oneshot(request),
    )
    .await
    .expect("timed out")
    .expect("oneshot");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

async fn get(gateway: &Gateway, path: &str) -> (StatusCode, Value) {
    let request = Request::builder()
        .method("GET")
        .uri(path)
        .header("authorization", "Bearer test-key")
        .body(Body::empty())
        .expect("request");
    let (status, text) = send(gateway, request).await;
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

fn listed_name(tags: &Value) -> String {
    tags["models"]
        .as_array()
        .and_then(|models| {
            models.iter().find(|entry| {
                entry["name"]
                    .as_str()
                    .is_some_and(|name| name.ends_with(MODEL))
            })
        })
        .and_then(|entry| entry["name"].as_str())
        .expect("the discovered model is listed")
        .to_string()
}

async fn post(gateway: &Gateway, path: &str, body: Value) -> (StatusCode, String) {
    let request = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .header("authorization", "Bearer test-key")
        .body(Body::from(body.to_string()))
        .expect("request");
    send(gateway, request).await
}

async fn tags_upstream(server: &MockServer, context: u64) {
    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "models": [{
                "name": MODEL,
                "model": MODEL,
                "modified_at": "2026-01-02T03:04:05.000000Z",
                "size": 1234,
                "digest": "sha256:abc",
                "details": {
                    "format": "gguf",
                    "family": "llama",
                    "parameter_size": "3.2B",
                    "quantization_level": "Q4_K_M"
                }
            }]
        })))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/show"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "details": { "family": "llama", "parameter_size": "3.2B" },
            "model_info": { "llama.context_length": context }
        })))
        .mount(server)
        .await;
}

#[tokio::test]
async fn discovery_maps_tags_and_show_context_into_the_models_table() {
    let server = MockServer::start().await;
    tags_upstream(&server, 131_072).await;
    let gateway = Gateway::new();
    let id = connect(&gateway.state, &server.uri()).await;

    initial_fetch(Arc::clone(&gateway.state), id).await;

    let rows = gateway.state.store.list_models().await.expect("rows");
    let row = rows
        .iter()
        .find(|row| row.provider == "ollama" && row.model == MODEL)
        .expect("discovered model");
    assert_eq!(row.context, Some(131_072));
    assert_eq!(row.source, "upstream");
}

#[tokio::test]
async fn discovery_falls_back_to_the_openai_model_list() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/tags"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "object": "list",
            "data": [{ "id": MODEL }]
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/show"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let gateway = Gateway::new();
    let id = connect(&gateway.state, &server.uri()).await;

    initial_fetch(Arc::clone(&gateway.state), id).await;

    let rows = gateway.state.store.list_models().await.expect("rows");
    assert!(
        rows.iter()
            .any(|row| row.provider == "ollama" && row.model == MODEL),
        "the /v1/models fallback must still register the model"
    );
}

#[tokio::test]
async fn a_client_reads_tags_version_and_show() {
    let server = MockServer::start().await;
    tags_upstream(&server, 131_072).await;
    let gateway = Gateway::new();
    let id = connect(&gateway.state, &server.uri()).await;
    initial_fetch(Arc::clone(&gateway.state), id).await;

    let (status, tags) = get(&gateway, "/api/tags").await;
    assert_eq!(status, StatusCode::OK, "{tags}");
    let listed = tags["models"].as_array().expect("models");
    let entry = listed
        .iter()
        .find(|entry| {
            entry["name"]
                .as_str()
                .is_some_and(|name| name.ends_with(MODEL))
        })
        .expect("discovered model is listed");
    let name = entry["name"].as_str().expect("name").to_string();
    assert_eq!(entry["model"], name);
    assert_eq!(entry["size"], 0);
    assert!(entry["digest"]
        .as_str()
        .expect("digest")
        .starts_with("sha256:"));

    let (status, version) = get(&gateway, "/api/version").await;
    assert_eq!(status, StatusCode::OK);
    assert!(version["version"].as_str().is_some_and(|v| !v.is_empty()));

    let (status, shown) = post(&gateway, "/api/show", json!({ "model": name })).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    let shown: Value = serde_json::from_str(&shown).expect("show json");
    assert_eq!(
        shown["model_info"]["general.context_length"], 131_072,
        "{shown}"
    );
    assert_eq!(shown["capabilities"], json!(["completion", "tools"]));

    let (status, _) = post(&gateway, "/api/show", json!({ "model": "nope" })).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_non_streaming_chat_round_trips_through_the_internal_request() {
    let server = MockServer::start().await;
    tags_upstream(&server, 131_072).await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(body_partial_json(json!({
            "stream": false,
            "messages": [{ "role": "user", "content": "hello" }],
            "temperature": 0.1
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "chatcmpl-1",
            "object": "chat.completion",
            "model": MODEL,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "hi there" },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 9, "completion_tokens": 3, "total_tokens": 12 }
        })))
        .mount(&server)
        .await;
    let gateway = Gateway::new();
    let id = connect(&gateway.state, &server.uri()).await;
    initial_fetch(Arc::clone(&gateway.state), id).await;

    let (_, tags) = get(&gateway, "/api/tags").await;
    let name = listed_name(&tags);

    let (status, body) = post(
        &gateway,
        "/api/chat",
        json!({
            "model": name,
            "messages": [{ "role": "user", "content": "hello" }],
            "stream": false,
            "options": { "temperature": 0.1 }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(body["message"]["role"], "assistant");
    assert_eq!(body["message"]["content"], "hi there");
    assert_eq!(body["done"], true);
    assert_eq!(body["done_reason"], "stop");
    assert_eq!(body["prompt_eval_count"], 9);
    assert_eq!(body["eval_count"], 3);
}

#[tokio::test]
async fn a_streaming_chat_answers_in_ndjson() {
    let server = MockServer::start().await;
    tags_upstream(&server, 131_072).await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(body_partial_json(json!({ "stream": true })))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(concat!(
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"}}]}\n\n",
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\" there\"},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n"
                )),
        )
        .mount(&server)
        .await;
    let gateway = Gateway::new();
    let id = connect(&gateway.state, &server.uri()).await;
    initial_fetch(Arc::clone(&gateway.state), id).await;

    let (_, tags) = get(&gateway, "/api/tags").await;
    let name = listed_name(&tags);

    let (status, body) = post(
        &gateway,
        "/api/chat",
        json!({
            "model": name,
            "messages": [{ "role": "user", "content": "hello" }],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let lines: Vec<Value> = body
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("ndjson line"))
        .collect();
    assert!(lines.len() >= 3, "{body}");
    assert_eq!(lines[0]["message"]["content"], "hi");
    assert_eq!(lines[0]["done"], false);
    assert_eq!(lines[1]["message"]["content"], " there");
    let last = lines.last().expect("last");
    assert_eq!(last["done"], true);
    assert_eq!(last["done_reason"], "stop");
}

#[tokio::test]
async fn a_generate_prompt_answers_with_a_response_field() {
    let server = MockServer::start().await;
    tags_upstream(&server, 131_072).await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(body_partial_json(json!({
            "messages": [
                { "role": "system", "content": "be brief" },
                { "role": "user", "content": "say hi" }
            ]
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "chatcmpl-2",
            "object": "chat.completion",
            "model": MODEL,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "hi" },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 4, "completion_tokens": 1 }
        })))
        .mount(&server)
        .await;
    let gateway = Gateway::new();
    let id = connect(&gateway.state, &server.uri()).await;
    initial_fetch(Arc::clone(&gateway.state), id).await;

    let (_, tags) = get(&gateway, "/api/tags").await;
    let name = listed_name(&tags);

    let (status, body) = post(
        &gateway,
        "/api/generate",
        json!({
            "model": name,
            "prompt": "say hi",
            "system": "be brief",
            "stream": false
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body: Value = serde_json::from_str(&body).expect("json");
    assert_eq!(body["response"], "hi");
    assert_eq!(body["done"], true);
}

#[tokio::test]
async fn a_missing_model_is_refused_in_ollama_shape() {
    let gateway = Gateway::new();
    let (status, body) = post(&gateway, "/api/chat", json!({ "messages": [] })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let body: Value = serde_json::from_str(&body).expect("json");
    assert!(body["error"].as_str().is_some_and(|e| !e.is_empty()));
}
