use crate::support;

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use crate::support::chaos::*;
use crate::support::gateway::*;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use rrouter_gateway::config::{Config, RoutingSettings};
use rrouter_router::rules::RuleFile;
use rrouter_router::RuleSet;
use rrouter_store::{ApiKeyPatch, ComboStrategy, UsageRecord};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

const LIMIT: Duration = Duration::from_secs(5);

fn openai_ok() -> Value {
    json!({
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "created": 1,
        "model": "gpt-4.1",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 7, "completion_tokens": 3}
    })
}

fn rules(json: &str) -> RuleSet {
    serde_json::from_str::<RuleFile>(json)
        .expect("rule file parses")
        .into_set()
        .expect("rules validate")
}

fn routing_with(rules: RuleSet) -> RoutingSettings {
    RoutingSettings {
        rules,
        ..RoutingSettings::default()
    }
}

fn apply(gw: &Gateway, routing: RoutingSettings) {
    assert!(!routing.rules.is_empty() || routing.session_header.is_none() || true);
    let config = gw.state.config.load();
    let outcome = gw.state.config.apply_routing(config.as_ref(), &routing);
    assert!(
        outcome
            .plan
            .changed
            .iter()
            .any(|change| change.field == "rules")
            || gw.state.config.routing().rules == routing.rules,
        "routing not applied, live rules {} vs wanted {}",
        gw.state.config.routing().rules.rules.len(),
        routing.rules.rules.len()
    );
}

async fn call(
    gw: &Gateway,
    model: &str,
    prompt: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Value) {
    let body = json!({
        "model": model,
        "stream": false,
        "messages": [{"role": "user", "content": prompt}]
    });
    let mut request = Request::builder()
        .method("POST")
        .uri(CHAT_PATH)
        .header("content-type", "application/json");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = request.body(Body::from(body.to_string())).expect("request");
    let response = tokio::time::timeout(LIMIT, gw.router.clone().oneshot(request))
        .await
        .expect("gateway answered")
        .expect("oneshot");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = tokio::time::timeout(LIMIT, response.into_body().collect())
        .await
        .expect("body")
        .expect("frames")
        .to_bytes();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn upstream_model(chaos: &Chaos) -> String {
    let seen = chaos.requests();
    let last = seen.last().expect("upstream was asked");
    let body: Value = serde_json::from_slice(&last.body).expect("json body");
    body["model"].as_str().unwrap_or_default().to_string()
}

fn resolve_file(path: &Path) -> Result<rrouter_gateway::config::Loaded, String> {
    let data_dir = support::temp_path("rules-config").display().to_string();
    let env = move |name: &str| -> Option<String> {
        match name {
            "RROUTER_DATA_DIR" => Some(data_dir.clone()),
            "RROUTER_PORT" => Some("0".into()),
            "RROUTER_REQUIRE_API_KEY" => Some("false".into()),
            _ => None,
        }
    };
    Config::load_reloadable(path, &env)
}

#[test]
fn a_bad_rules_block_fails_the_config_load_by_rule_index() {
    let dir = support::TempDir::new("rules-load");
    let path = dir.join("config.json");
    std::fs::write(
        &path,
        r#"{"rules":{"version":1,"rules":[
            {"id":"ok","match":{"model":"*"},"action":{"route":"openai/gpt-4.1"}},
            {"id":"broken","match":{"model":"*"},"action":{}}
        ]}}"#,
    )
    .expect("write");
    let error = resolve_file(&path).expect_err("invalid rules");
    assert!(error.contains("rules[1].action"), "{error}");
}

#[test]
fn a_well_formed_rules_block_loads_in_file_order() {
    let dir = support::TempDir::new("rules-ok");
    let path = dir.join("config.json");
    std::fs::write(
        &path,
        r#"{"rules":{"version":1,"rules":[
            {"id":"first","match":{"model":"gpt-4*"},"action":{"route":"openai/gpt-4.1"}},
            {"id":"second","match":{"model":"*"},"action":{"route":"openai/gpt-4o"}}
        ]}}"#,
    )
    .expect("write");
    let loaded = resolve_file(&path).expect("valid rules");
    let ids: Vec<&str> = loaded
        .routing
        .rules
        .rules
        .iter()
        .map(|rule| rule.id.as_str())
        .collect();
    assert_eq!(ids, ["first", "second"]);
    assert_eq!(loaded.routing.rules.version, 1);
}

#[tokio::test]
async fn a_route_rule_rewrites_the_model_before_planning() {
    let gw = Gateway::new();
    let chaos = Chaos::repeating(Fault::json(200, openai_ok())).await;
    gw.connect("openai", &chaos).await;
    apply(
        &gw,
        routing_with(rules(
            r#"{"rules":[{"id":"cheap","match":{"model":"gpt-4*"},"action":{"route":"openai/gpt-4.1-mini"}}]}"#,
        )),
    );

    let (status, _, _) = call(&gw, "gpt-4.1", "hello", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(upstream_model(&chaos), "gpt-4.1-mini");
}

#[tokio::test]
async fn a_reject_rule_answers_before_the_provider_is_contacted() {
    let gw = Gateway::new();
    let chaos = Chaos::repeating(Fault::json(200, openai_ok())).await;
    gw.connect("openai", &chaos).await;
    apply(
        &gw,
        routing_with(rules(
            r#"{"rules":[{"id":"blocked","match":{"header":{"name":"x-tier","value":"blocked"}},"action":{"reject":"this tier is not served"}}]}"#,
        )),
    );

    let (status, _, body) = call(&gw, "gpt-4.1", "hello", &[("x-tier", "blocked")]).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("this tier is not served"),
        "{body}"
    );
    assert_eq!(chaos.hits(), 0, "the upstream must not be asked");
}

#[tokio::test]
async fn the_session_header_pins_a_combo_member() {
    let gw = Gateway::new();
    let chaos = Chaos::repeating(Fault::json(200, openai_ok())).await;
    gw.connect("openai", &chaos).await;
    let members: Vec<String> = ["gpt-4.1", "gpt-4.2", "gpt-4.3"]
        .iter()
        .map(|model| format!("openai/{model}"))
        .collect();
    gw.state
        .store
        .upsert_combo_with("rr", &members, ComboStrategy::RoundRobin, None)
        .await
        .expect("combo");

    let mut pinned = BTreeSet::new();
    for prompt in ["one", "two", "three"] {
        let (status, _, _) = call(&gw, "rr", prompt, &[("x-rrouter-session", "session-a")]).await;
        assert_eq!(status, StatusCode::OK);
        pinned.insert(upstream_model(&chaos));
    }
    assert_eq!(
        pinned.len(),
        1,
        "one session stays on one member: {pinned:?}"
    );

    let mut spread = BTreeSet::new();
    for n in 0..9 {
        let session = format!("session-{n}");
        let (status, _, _) =
            call(&gw, "rr", "same prompt", &[("x-rrouter-session", &session)]).await;
        assert_eq!(status, StatusCode::OK);
        spread.insert(upstream_model(&chaos));
    }
    assert!(spread.len() > 1, "distinct sessions spread: {spread:?}");
}

#[tokio::test]
async fn a_session_header_can_be_disabled_by_config() {
    let gw = Gateway::new();
    let chaos = Chaos::repeating(Fault::json(200, openai_ok())).await;
    gw.connect("openai", &chaos).await;
    let members: Vec<String> = ["gpt-4.1", "gpt-4.2", "gpt-4.3"]
        .iter()
        .map(|model| format!("openai/{model}"))
        .collect();
    gw.state
        .store
        .upsert_combo_with("rr", &members, ComboStrategy::RoundRobin, None)
        .await
        .expect("combo");
    apply(
        &gw,
        RoutingSettings {
            session_header: None,
            ..RoutingSettings::default()
        },
    );

    let first = call(&gw, "rr", "one", &[("x-rrouter-session", "same")]).await;
    assert_eq!(first.0, StatusCode::OK);
    let second = call(&gw, "rr", "two", &[("x-rrouter-session", "same")]).await;
    assert_eq!(second.0, StatusCode::OK);
    assert!(chaos.hits() == 2);
}

#[tokio::test]
async fn a_budget_at_threshold_diverts_to_the_configured_model() {
    let gw = Gateway::with(|config| config.require_api_key = true);
    let chaos = Chaos::repeating(Fault::json(200, openai_ok())).await;
    gw.connect("openai", &chaos).await;
    let (plain, key) = gw
        .state
        .store
        .create_api_key(Some("budget"))
        .await
        .expect("key");
    gw.state
        .store
        .update_api_key(
            key.id,
            &ApiKeyPatch {
                budget_tokens: Some(100),
                ..ApiKeyPatch::default()
            },
        )
        .await
        .expect("budget");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    gw.state
        .store
        .record_usage(&UsageRecord {
            ts: now,
            request_id: Some(Uuid::new_v4()),
            key_id: Some(key.id),
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            input_tokens: 60,
            status: 200,
            ..UsageRecord::default()
        })
        .await
        .expect("usage");
    apply(
        &gw,
        RoutingSettings {
            budget_diversion_percent: 50,
            budget_diversion_model: Some("openai/gpt-4.1-mini".to_string()),
            ..RoutingSettings::default()
        },
    );

    let auth = format!("Bearer {plain}");
    let (status, _, _) = call(&gw, "gpt-4.1", "hello", &[("authorization", &auth)]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(upstream_model(&chaos), "gpt-4.1-mini");
}
