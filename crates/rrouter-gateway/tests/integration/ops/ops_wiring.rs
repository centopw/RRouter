use std::time::{Duration, Instant};

use crate::support::chaos::{Chaos, Fault};
use crate::support::gateway::Gateway;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use rrouter_gateway::probe::{liveness_round, spawn_liveness_probe, LivenessWatch};
use rrouter_gateway::webhooks::{sweep_budgets, BudgetWatch};
use rrouter_router::BreakerState;
use rrouter_store::{
    ApiKeyPatch, BudgetScope, BudgetUtilisation, BudgetWindow, Store, UsageRecord,
};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

const MODEL: &str = "gpt-4.1";

const CHAT_OK: &str = "pong";

fn chat_ok() -> Value {
    json!({
        "id": "chatcmpl-liveness",
        "object": "chat.completion",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": CHAT_OK}}],
        "usage": {"prompt_tokens": 3, "completion_tokens": 1, "total_tokens": 4}
    })
}

const FIXED_EPOCH: i64 = 1_700_000_000;

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64
}

async fn get(gateway: &Gateway, uri: &str) -> (StatusCode, Value) {
    let request = Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .expect("request");
    let response = gateway
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("oneshot");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn benched_past_cooldown(gateway: &Gateway, connection: Uuid) -> Instant {
    let breaker = gateway.state.dispatcher.breaker();
    let past = Instant::now() - Duration::from_secs(40);
    for _ in 0..5 {
        breaker.record_failure_for_at(connection, MODEL, 500, None, past);
    }
    assert!(
        breaker.check_candidate(connection, MODEL).is_none(),
        "the cooldown has elapsed, so the candidate is claimable"
    );
    Instant::now()
}

async fn outbox_events(gateway: &Gateway) -> Vec<Value> {
    gateway
        .state
        .store
        .recent_events(100)
        .await
        .expect("outbox")
        .into_iter()
        .map(|row| {
            let payload: Value = serde_json::from_str(&row.payload).unwrap_or(Value::Null);
            json!({"type": row.event_type, "payload": payload})
        })
        .collect()
}

fn event_types(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .filter_map(|row| row["type"].as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn a_liveness_probe_closes_the_bench_through_the_epoch_ticket() {
    let chaos = Chaos::repeating(Fault::json(200, chat_ok())).await;
    let gateway = Gateway::new();
    let connection = gateway.connect("openai", &chaos).await;
    let now = benched_past_cooldown(&gateway, connection).await;
    let breaker = gateway.state.dispatcher.breaker();

    let mut watch = LivenessWatch::default();
    let report = liveness_round(&gateway.state, &mut watch, now).await;

    assert_eq!(report.candidates, 1, "one unhealthy candidate");
    assert_eq!(report.sent, 1, "the probe went out");
    assert_eq!(report.ok, 1, "the provider answered");
    assert_eq!(report.failed, 0);
    assert_eq!(chaos.hits(), 1, "exactly one minimal request");
    let sent = chaos.requests();
    assert_eq!(sent.len(), 1);
    assert!(
        String::from_utf8_lossy(&sent[0].body).contains("\"ping\""),
        "the probe is the minimal ping, not a client body"
    );
    assert_eq!(
        breaker.state(connection),
        BreakerState::Closed,
        "a matching epoch ticket closes the bench"
    );
}

#[tokio::test]
async fn a_failed_liveness_probe_re_benches_and_emits_provider_down() {
    let chaos = Chaos::repeating(Fault::json(503, json!({"error": {"message": "down"}}))).await;
    let gateway = Gateway::new();
    let connection = gateway.connect("openai", &chaos).await;
    let now = benched_past_cooldown(&gateway, connection).await;
    let breaker = gateway.state.dispatcher.breaker();

    let mut watch = LivenessWatch::default();
    let report = liveness_round(&gateway.state, &mut watch, now).await;

    assert_eq!(report.sent, 1);
    assert_eq!(report.failed, 1, "the 503 is a failed probe");
    assert_eq!(report.ok, 0);
    assert_eq!(chaos.hits(), 1);
    assert!(
        breaker
            .health_signal(connection, MODEL)
            .benched_for
            .is_some(),
        "a failed probe re-benches the candidate"
    );
    assert_ne!(
        breaker.state(connection),
        BreakerState::Closed,
        "a failed probe never closes the bench"
    );

    let events = outbox_events(&gateway).await;
    let kinds = event_types(&events);
    assert!(kinds.contains(&"provider.down".to_string()), "{kinds:?}");
    assert!(!kinds.contains(&"provider.up".to_string()), "{kinds:?}");
    let down = events
        .iter()
        .find(|row| row["type"] == "provider.down")
        .expect("down event");
    let data = &down["payload"]["data"];
    assert_eq!(data["provider"], "openai");
    assert_eq!(data["connection_id"], connection.to_string());
    assert_eq!(data["model"], MODEL);
    assert_eq!(
        data["reason"], "degraded",
        "the cooldown elapsed, so the error rate is what keeps it down"
    );
    assert!(data["samples"].as_u64().unwrap_or(0) >= 5);
}

#[tokio::test]
async fn provider_up_follows_healthy_samples() {
    let chaos = Chaos::repeating(Fault::json(503, json!({"error": {"message": "down"}}))).await;
    let gateway = Gateway::new();
    let connection = gateway.connect("openai", &chaos).await;
    let now = benched_past_cooldown(&gateway, connection).await;
    let breaker = gateway.state.dispatcher.breaker();
    let mut watch = LivenessWatch::default();
    liveness_round(&gateway.state, &mut watch, now).await;
    assert!(watch.health().is_down(connection, MODEL));

    for _ in 0..7 {
        breaker.record_success_for(connection, MODEL);
    }
    let report = liveness_round(&gateway.state, &mut watch, now).await;
    assert_eq!(report.candidates, 0, "healthy again, nothing to probe");
    assert_eq!(report.sent, 0);
    assert!(!watch.health().is_down(connection, MODEL));

    let kinds = event_types(&outbox_events(&gateway).await);
    assert!(kinds.contains(&"provider.up".to_string()), "{kinds:?}");
}

#[tokio::test]
async fn the_liveness_job_idles_while_the_interval_is_zero() {
    let chaos = Chaos::repeating(Fault::json(200, chat_ok())).await;
    let gateway = Gateway::new();
    let connection = gateway.connect("openai", &chaos).await;
    benched_past_cooldown(&gateway, connection).await;

    let handle = spawn_liveness_probe(&gateway.state, |_| Duration::ZERO)
        .expect("the job is scheduled even when the interval is zero");
    for _ in 0..1_000 {
        tokio::task::yield_now().await;
    }
    assert!(
        !handle.is_finished(),
        "a zero interval pauses the job instead of stopping it"
    );
    handle.abort();
    assert_eq!(chaos.hits(), 0, "a paused job probes nothing");
}

#[tokio::test]
async fn the_liveness_job_probes_the_paid_path_when_scheduled() {
    let chaos = Chaos::repeating(Fault::json(200, chat_ok())).await;
    let gateway = Gateway::new();
    let connection = gateway.connect("openai", &chaos).await;
    benched_past_cooldown(&gateway, connection).await;

    let handle = spawn_liveness_probe(&gateway.state, |_| Duration::from_millis(25))
        .expect("a positive interval spawns the job");
    crate::support::settle(
        "the scheduled liveness job to probe",
        || async { chaos.hits() },
        |hits| *hits >= 1,
    )
    .await;
    handle.abort();
    assert!(chaos.hits() >= 1, "the scheduled job probed the candidate");
}

#[tokio::test]
async fn budget_thresholds_fire_once_per_crossing_and_reset_with_the_window() {
    let store = Store::open_in_memory().expect("store");
    let (_, key) = store.create_api_key(Some("budgeted")).await.expect("key");
    store
        .update_api_key(
            key.id,
            &ApiKeyPatch {
                budget_tokens: Some(100),
                budget_window: Some(BudgetWindow::Total),
                ..Default::default()
            },
        )
        .await
        .expect("patch");

    let row = |tokens: u32| {
        let mut record = usage_row(FIXED_EPOCH, None, None, None);
        record.key_id = Some(key.id);
        record.input_tokens = tokens;
        record
    };
    store.record_usage(&row(85)).await.expect("usage");
    store.drain().await.expect("drain");

    let mut watch = BudgetWatch::default();
    assert_eq!(sweep_budgets(&store, &mut watch).await.expect("sweep"), 1);
    assert_eq!(
        sweep_budgets(&store, &mut watch).await.expect("sweep"),
        0,
        "the 80% crossing fires once"
    );

    store.record_usage(&row(40)).await.expect("usage");
    store.drain().await.expect("drain");
    assert_eq!(sweep_budgets(&store, &mut watch).await.expect("sweep"), 1);
    assert_eq!(
        sweep_budgets(&store, &mut watch).await.expect("sweep"),
        0,
        "the 100% crossing fires once"
    );

    let events = store.recent_events(10).await.expect("outbox");
    let mut thresholds: Vec<u64> = events
        .iter()
        .filter(|row| row.event_type == "budget.threshold")
        .map(|row| {
            let payload: Value = serde_json::from_str(&row.payload).expect("payload");
            let data = &payload["data"];
            assert_eq!(data["scope"], "key");
            assert_eq!(data["id"], key.id.to_string());
            data["threshold_percent"].as_u64().expect("threshold")
        })
        .collect();
    thresholds.sort_unstable();
    assert_eq!(thresholds, vec![80, 100]);
}

#[test]
fn a_new_budget_window_fires_its_thresholds_again() {
    let id = Uuid::new_v4();
    let row = |window_start: i64| BudgetUtilisation {
        scope: BudgetScope::Key,
        id,
        team_id: None,
        name: "budgeted".into(),
        window: BudgetWindow::Daily,
        window_start: Some(window_start),
        resets_at: None,
        tokens_used: 90,
        tokens_limit: 100,
        cost_micros_used: 0,
        cost_micros_limit: 0,
    };
    let mut watch = BudgetWatch::default();
    assert_eq!(watch.crossings(&[row(1_000)]), vec![(80, 0)]);
    assert!(watch.crossings(&[row(1_000)]).is_empty());
    assert_eq!(watch.crossings(&[row(86_400)]), vec![(80, 0)]);
    assert_eq!(watch.fired(&row(86_400)), Some(90));
}

#[tokio::test]
async fn usage_list_and_summary_filter_by_attribution() {
    let gateway = Gateway::new();
    let store = &gateway.state.store;
    for (ts, session, user, tag, cost) in [
        (
            now_unix() - 10,
            Some("ses-a"),
            Some("alice"),
            Some("prod"),
            5,
        ),
        (now_unix() - 20, Some("ses-b"), Some("bob"), Some("prod"), 7),
        (now_unix() - 30, None, None, None, 3),
    ] {
        let mut record = usage_row(ts, session, user, tag);
        record.cost_micros = cost;
        store.record_usage(&record).await.expect("usage");
    }
    store.drain().await.expect("drain");

    let (status, body) = get(&gateway, "/api/usage?hours=24&session_id=ses-b").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body["data"].as_array().expect("rows");
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["session_id"], "ses-b");
    assert_eq!(rows[0]["end_user"], "bob");
    assert_eq!(rows[0]["tag"], "prod");

    let (status, body) = get(&gateway, "/api/usage?hours=24&end_user=alice").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body["data"].as_array().expect("rows");
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["session_id"], "ses-a");

    let (status, body) = get(&gateway, "/api/usage?hours=24&tag=prod").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"].as_array().expect("rows").len(), 2, "{body}");

    let (status, body) = get(&gateway, "/api/usage/summary?hours=24&group_by=tag").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["group_by"], "tag");
    let tags = body["data"].as_array().expect("tags");
    assert_eq!(tags.len(), 2, "{body}");
    let prod = tags
        .iter()
        .find(|row| row["value"] == "prod")
        .expect("prod tag");
    assert_eq!(prod["requests"], 2);
    assert_eq!(prod["cost_micros"], 12);

    let (status, body) = get(
        &gateway,
        "/api/usage/summary?hours=24&group_by=session&end_user=alice",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sessions = body["data"].as_array().expect("sessions");
    assert_eq!(sessions.len(), 1, "{body}");
    assert_eq!(sessions[0]["value"], "ses-a");

    let (status, body) = get(&gateway, "/api/usage/summary?hours=24&group_by=end_user").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let users = body["data"].as_array().expect("users");
    assert_eq!(
        users.len(),
        3,
        "alice, bob and the unattributed row: {body}"
    );
    assert!(
        users.iter().any(|row| row["value"].is_null()),
        "unattributed traffic is its own bucket: {body}"
    );
}

fn usage_row(
    ts: i64,
    session_id: Option<&str>,
    end_user: Option<&str>,
    tag: Option<&str>,
) -> UsageRecord {
    UsageRecord {
        id: None,
        ts,
        request_id: Some(Uuid::new_v4()),
        trace_id: None,
        provider: "openai".to_string(),
        model: MODEL.to_string(),
        connection_id: None,
        endpoint: Some("/v1/chat/completions".to_string()),
        key_id: None,
        cost_micros: 0,
        input_tokens: 5,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        latency_ms: 10,
        ttft_ms: 0,
        upstream_ms: 0,
        status: 200,
        streamed: false,
        error: None,
        requested_model: Some(MODEL.to_string()),
        finish_reason: None,
        reasoning_effort: None,
        reasoning_tokens: 0,
        session_id: session_id.map(str::to_string),
        fallback_reason: None,
        unrouted_reason: None,
        resolved_ref: None,
        route_trail: None,
        end_user: end_user.map(str::to_string),
        tag: tag.map(str::to_string),
    }
}
