use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use rrouter_gateway::maintenance::{check_now, RETENTION_STATE_KEY};
use rrouter_gateway::settings::write_store_value;
use rrouter_store::UsageRecord;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use crate::support;
use crate::support::gateway::{config_with, Gateway};

const ADMIN: &str = "adm-test";

const DAY: i64 = 86_400;

fn harness() -> Gateway {
    Gateway::from_config(config_with(|config| {
        config.usage_retention_days = 30;
        config.admin_token = Some(ADMIN.into());
    }))
}

async fn call(
    gateway: &Gateway,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("x-admin-token", ADMIN);
    let body = match body {
        Some(value) => {
            builder = builder.header("content-type", "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let res = gateway
        .router
        .clone()
        .oneshot(builder.body(body).expect("request"))
        .await
        .expect("oneshot");
    let status = res.status();
    let bytes = res.into_body().collect().await.expect("body").to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn status(gateway: &Gateway) -> Value {
    let (code, body) = call(gateway, Method::GET, "/api/settings/retention", None).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    body
}

async fn sweep(gateway: &Gateway) -> Value {
    let (code, body) = call(gateway, Method::POST, "/api/settings/retention/sweep", None).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    body
}

async fn seed_usage(gateway: &Gateway, ts: i64) {
    gateway
        .state
        .store
        .record_usage(&UsageRecord {
            id: None,
            ts,
            request_id: Some(Uuid::new_v4()),
            trace_id: None,
            provider: "openai".into(),
            model: "gpt-5".into(),
            connection_id: None,
            endpoint: None,
            key_id: None,
            cost_micros: 0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 0,
            ttft_ms: 0,
            upstream_ms: 0,
            status: 200,
            streamed: false,
            error: None,
            requested_model: None,
            finish_reason: None,
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            end_user: None,
            tag: None,
            fallback_reason: None,
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        })
        .await
        .expect("usage row");
}

#[tokio::test]
async fn retention_status_is_admin_only() {
    let gateway = harness();
    for (method, path) in [
        (Method::GET, "/api/settings/retention"),
        (Method::POST, "/api/settings/retention/sweep"),
    ] {
        let res = gateway
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("oneshot");
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{path}");
    }
}

#[tokio::test]
async fn retention_status_names_every_limit_and_where_it_comes_from() {
    let gateway = harness();
    let body = status(&gateway).await;
    assert_eq!(
        body["limits"]["usage"],
        json!({"days": 30, "source": "config"})
    );
    for key in ["attempts", "captures", "audit"] {
        assert_eq!(
            body["limits"][key],
            json!({"days": 30, "source": "usage"}),
            "{key} follows the usage limit: {body}"
        );
    }
    assert_eq!(
        body["limits"]["system_logs"],
        json!({"days": 0, "source": "default"})
    );
    assert_eq!(body["active"], json!(false));
    assert_eq!(body["runs"], json!([]));
    let due = body["next_due_at"].as_i64().expect("a due time");
    assert!(
        due <= rrouter_gateway::now_unix(),
        "nothing has run yet, so the sweep is due: {body}"
    );
}

#[tokio::test]
async fn an_unrelated_save_keeps_the_days_the_config_file_sets() {
    let gateway = harness();
    let _guard = support::lock_settings().await;
    let (code, body) = call(
        &gateway,
        Method::PUT,
        "/api/settings",
        Some(json!({"record_attempts": false})),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let body = status(&gateway).await;
    assert_eq!(
        body["limits"]["usage"],
        json!({"days": 30, "source": "config"}),
        "saving an unrelated key must not pin the usage limit to the UI default: {body}"
    );
    seed_usage(&gateway, rrouter_gateway::now_unix() - 40 * DAY).await;
    let report = sweep(&gateway).await;
    assert_eq!(
        report["usage"],
        json!(1),
        "the configured limit still deletes: {report}"
    );
}

#[tokio::test]
async fn a_new_limit_makes_the_next_run_due_at_once() {
    let gateway = harness();
    let report = sweep(&gateway).await;
    assert_eq!(report["errors"], json!({}));
    let body = status(&gateway).await;
    let due = body["next_due_at"].as_i64().expect("a due time");
    assert!(
        due >= rrouter_gateway::now_unix() + DAY - 120,
        "a successful run is due a day later: {body}"
    );
    let _guard = support::lock_settings().await;
    let (code, body) = call(
        &gateway,
        Method::PUT,
        "/api/settings",
        Some(json!({"usage_retention_days": 10})),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    let body = status(&gateway).await;
    assert_eq!(
        body["limits"]["usage"],
        json!({"days": 10, "source": "settings"})
    );
    let due = body["next_due_at"].as_i64().expect("a due time");
    assert!(
        due <= rrouter_gateway::now_unix(),
        "a new limit is due now instead of a day later: {body}"
    );
}

#[tokio::test]
async fn a_sweep_records_the_run_and_deletes_by_the_limit() {
    let gateway = harness();
    seed_usage(&gateway, rrouter_gateway::now_unix() - 40 * DAY).await;
    seed_usage(&gateway, rrouter_gateway::now_unix() - 2 * DAY).await;
    let report = sweep(&gateway).await;
    assert_eq!(report["usage"], json!(1), "{report}");
    assert_eq!(report["cache"], json!(0), "{report}");
    assert_eq!(report["errors"], json!({}), "{report}");

    let body = status(&gateway).await;
    let runs = body["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{body}");
    let run = &runs[0];
    assert_eq!(run["trigger"], json!("manual"));
    assert_eq!(run["removed"]["usage"], json!(1));
    assert_eq!(run["errors"], json!({}));
    assert!(
        run["started_at"].as_i64().expect("started")
            <= run["finished_at"].as_i64().expect("finished")
    );

    let again = sweep(&gateway).await;
    assert_eq!(
        again["usage"],
        json!(0),
        "the second run finds nothing left"
    );
    assert_eq!(
        status(&gateway).await["runs"]
            .as_array()
            .expect("runs")
            .len(),
        2
    );
}

#[tokio::test]
async fn an_unreadable_settings_blob_deletes_nothing_by_age_and_says_so() {
    let gateway = harness();
    let _guard = support::lock_settings().await;
    seed_usage(&gateway, rrouter_gateway::now_unix() - 40 * DAY).await;

    for blob in ["{ not json", "null", "[]"] {
        write_store_value(&gateway.state, "ui", blob)
            .await
            .expect("seed the broken blob");

        let (code, body) = call(&gateway, Method::GET, "/api/settings", None).await;
        assert_eq!(code, StatusCode::BAD_GATEWAY, "{blob}: {body}");
        let (code, body) = call(&gateway, Method::GET, "/api/settings/retention", None).await;
        assert_eq!(code, StatusCode::BAD_GATEWAY, "{blob}: {body}");

        let report = sweep(&gateway).await;
        assert_eq!(
            report["usage"],
            json!(0),
            "{blob}: an unknown limit must not fall back to the configured 30 days: {report}"
        );
        assert_eq!(report["audit"], json!(0), "{blob}: {report}");
        let error = report["errors"]["settings"]
            .as_str()
            .expect("the error is reported");
        assert!(error.contains("could not be read"), "{blob}: {error}");
        assert!(
            report["cache"].is_number() && report["sessions"].is_number(),
            "{blob}: the steps that need no limit still ran: {report}"
        );
    }

    write_store_value(&gateway.state, "ui", "{}")
        .await
        .expect("repair the blob");
    let report = sweep(&gateway).await;
    assert_eq!(
        report["usage"],
        json!(1),
        "the row survived the failed runs and goes on the next one: {report}"
    );
}

#[tokio::test]
async fn an_automatic_check_after_a_manual_run_does_not_run_again() {
    let gateway = harness();
    sweep(&gateway).await;
    assert!(
        check_now(&gateway.state).await.is_none(),
        "the manual run answered the question the automatic check asks"
    );
    assert_eq!(
        status(&gateway).await["runs"]
            .as_array()
            .expect("runs")
            .len(),
        1,
        "no second run was recorded"
    );
}

#[tokio::test]
async fn a_run_in_progress_refuses_a_second_one() {
    let gateway = harness();
    let held = gateway.state.retention.begin().expect("a free gate");
    assert_eq!(status(&gateway).await["active"], json!(true));
    let (code, body) = call(
        &gateway,
        Method::POST,
        "/api/settings/retention/sweep",
        None,
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], json!("retention_running"), "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|e| e.contains("already in progress")),
        "{body}"
    );
    drop(held);
    assert_eq!(status(&gateway).await["active"], json!(false));
    assert_eq!(
        call(
            &gateway,
            Method::POST,
            "/api/settings/retention/sweep",
            None
        )
        .await
        .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_check_that_cannot_start_leaves_the_run_due() {
    let gateway = harness();
    let held = gateway.state.retention.begin().expect("a free gate");
    assert!(
        check_now(&gateway.state).await.is_none(),
        "the gate is held"
    );
    let body = status(&gateway).await;
    assert_eq!(
        body["runs"],
        json!([]),
        "a skipped check records nothing: {body}"
    );
    assert_eq!(body["next_due_at"], Value::Null);
    drop(held);
    let body = status(&gateway).await;
    let due = body["next_due_at"].as_i64().expect("a due time");
    assert!(
        due <= rrouter_gateway::now_unix(),
        "the sweep is still due, so the next check retries it: {body}"
    );
    assert!(
        check_now(&gateway.state).await.is_some(),
        "the next check runs it"
    );
    assert_eq!(
        status(&gateway).await["runs"]
            .as_array()
            .expect("runs")
            .len(),
        1
    );
}

#[tokio::test]
async fn the_run_history_keeps_twenty_newest_first() {
    let gateway = harness();
    let runs: Vec<Value> = (1..=25)
        .map(|at| {
            json!({
                "started_at": at,
                "finished_at": at,
                "trigger": "automatic",
                "removed": {"usage": 0},
                "errors": {}
            })
        })
        .collect();
    write_store_value(
        &gateway.state,
        RETENTION_STATE_KEY,
        &json!({"runs": runs, "last_success_at": 25, "policy": "0/0/0/0/0"}).to_string(),
    )
    .await
    .expect("seed the log");

    sweep(&gateway).await;
    let body = status(&gateway).await;
    let runs = body["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 20, "{body}");
    assert_eq!(runs[0]["trigger"], json!("manual"));
    let times: Vec<i64> = runs
        .iter()
        .map(|run| run["finished_at"].as_i64().expect("finished"))
        .collect();
    assert!(
        times.windows(2).all(|pair| pair[0] >= pair[1]),
        "newest first: {times:?}"
    );
}
