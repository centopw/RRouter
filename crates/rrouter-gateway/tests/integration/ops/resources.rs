use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use rrouter_gateway::{app, auth::Auth, config::Config, AppState};
use rrouter_store::Store;
use serde_json::Value;
use tower::ServiceExt;

use crate::support;

const ADMIN_TOKEN: &str = "adm-test";

struct H {
    state: Arc<AppState>,
    router: Router,
    data_dir: support::TempDir,
}

fn harness() -> H {
    let data_dir = support::TempDir::new("resources");
    let config = Config {
        host: "127.0.0.1".parse().expect("ip"),
        port: 0,
        data_dir: data_dir.path().to_path_buf(),
        master_key: None,
        require_api_key: false,
        request_timeout_secs: 5,
        stream_first_byte_timeout_secs: 60,
        stream_idle_timeout_secs: 120,
        max_response_bytes: 32 * 1024 * 1024,
        max_error_body_bytes: 64 * 1024,
        connect_timeout_secs: 1,
        log_filter: "rrouter=error".into(),
        static_dir: None,
        cors_origins: vec![],
        allow_remote_admin: false,
        admin_token: Some(ADMIN_TOKEN.into()),
        max_concurrency: 0,
        max_attempts: 4,
        retry_attempts: 1,
        retry_base_ms: 200,
        retry_max_ms: 5000,
        shutdown_grace_secs: 20,
        strategy: rrouter_router::Strategy::Priority,
        cache: rrouter_gateway::config::CacheMode::Off,
        cache_ttl_secs: 300,
        cache_max_entries: 1000,
        usage_retention_days: 0,
        log_format: rrouter_gateway::config::LogFormat::Text,
        access_log: false,
        hedge_ms: 0,
        canary: None,
        subscription_reserve_percent: 90,
        semantic_cache: rrouter_gateway::config::CacheMode::Off,
        semantic_cache_threshold: 0.92,
        semantic_embedding_model: None,
        semantic_cache_ttl_secs: 3600,
        semantic_cache_max_entries: 1000,
        semantic_embedding_timeout_ms: 1500,
    };
    let state = Arc::new(AppState::new(
        Arc::new(Store::open_in_memory().expect("store")),
        reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .expect("client"),
        rrouter_gateway::config::ConfigSnapshot::from(config),
        Auth::load(data_dir.path(), false),
    ));
    let router = app(Arc::clone(&state));
    H {
        state,
        router,
        data_dir,
    }
}

impl H {
    async fn get(&self, uri: &str, headers: &[(&str, &str)]) -> (StatusCode, String) {
        let mut builder = Request::builder().method(Method::GET).uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let request = builder.body(Body::empty()).expect("request");
        let res = self.router.clone().oneshot(request).await.expect("oneshot");
        let status = res.status();
        let bytes = res.into_body().collect().await.expect("body").to_bytes();
        (status, String::from_utf8_lossy(&bytes).to_string())
    }

    async fn resources(&self) -> Value {
        let (status, body) = self
            .get("/api/system/resources", &[("x-admin-token", ADMIN_TOKEN)])
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        serde_json::from_str(&body).expect("json")
    }
}

fn number(value: &Value) -> f64 {
    value
        .as_f64()
        .unwrap_or_else(|| panic!("not a number: {value}"))
}

fn optional_number(value: &Value, name: &str) {
    assert!(
        value.is_null() || value.is_number(),
        "{name} must be a number or null, got {value}"
    );
}

#[tokio::test]
async fn resources_are_admin_only() {
    let h = harness();
    let (status, body) = h.get("/api/system/resources", &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
}

#[tokio::test]
async fn resources_keep_the_documented_shape() {
    let h = harness();
    let body = h.resources().await;

    for key in [
        "sampled_at",
        "interval_secs",
        "scope",
        "cpu",
        "memory",
        "network",
        "disk_io",
        "process",
        "storage",
        "redis",
        "history",
    ] {
        assert!(body.get(key).is_some(), "missing {key}: {body}");
    }
    assert_eq!(body["interval_secs"], 10);
    let scope = body["scope"].as_str().expect("scope");
    assert!(scope == "container" || scope == "process", "{scope}");
    assert!(body["sampled_at"].as_u64().unwrap_or(0) > 1_600_000_000);

    assert!(
        body["cpu"]["host_cores"].is_null() || number(&body["cpu"]["host_cores"]) >= 1.0,
        "host_cores must be the machine's online CPUs or null: {}",
        body["cpu"]
    );
    for key in [
        "percent_of_limit",
        "cores_used",
        "limit_cores",
        "throttled_percent",
    ] {
        optional_number(&body["cpu"][key], key);
    }
    for key in [
        "used_bytes",
        "limit_bytes",
        "process_rss_bytes",
        "process_peak_bytes",
    ] {
        optional_number(&body["memory"][key], key);
    }
    for key in [
        "received_bytes_total",
        "sent_bytes_total",
        "received_per_sec",
        "sent_per_sec",
    ] {
        optional_number(&body["network"][key], key);
    }
    for key in ["read_per_sec", "written_per_sec"] {
        optional_number(&body["disk_io"][key], key);
    }
    for key in [
        "threads",
        "open_files",
        "open_files_limit",
        "requests_in_flight",
    ] {
        optional_number(&body["process"][key], key);
    }
    assert!(body["process"]["uptime_secs"].is_number());
    assert!(body["redis"].is_null(), "no redis is configured: {body}");
    assert!(body["history"].is_array());
}

#[tokio::test]
async fn storage_names_the_data_dir_and_the_sqlite_backend() {
    let h = harness();
    let body = h.resources().await;
    let data_dir = body["storage"]["data_dir"].clone();
    assert_eq!(
        data_dir["path"].as_str().expect("path"),
        h.data_dir.path().to_string_lossy().as_ref()
    );
    assert!(
        data_dir["used_bytes"].is_null() || data_dir["used_bytes"].as_u64().is_some(),
        "used_bytes must be a byte count or null: {data_dir}"
    );
    for key in ["disk_free_bytes", "disk_total_bytes"] {
        assert!(
            data_dir[key].is_null() || data_dir[key].as_u64().unwrap_or(0) > 0,
            "{key}: {data_dir}"
        );
    }

    let database = &body["storage"]["database"];
    assert_eq!(database["backend"], "sqlite");
    assert!(
        database["total_bytes"].as_u64().unwrap_or(0) > 0,
        "a migrated database has pages: {database}"
    );
    assert!(
        database["connections"].as_u64().unwrap_or(0) >= 1,
        "{database}"
    );
    assert!(database["max_connections"].is_null());

    let tables = database["tables"].as_array().expect("tables");
    assert!(
        tables.iter().any(|table| table["name"] == "api_keys"),
        "{database}"
    );
    for table in tables {
        assert!(table["name"].is_string(), "{table}");
        optional_number(&table["bytes"], "bytes");
        optional_number(&table["rows"], "rows");
    }
}

#[tokio::test]
async fn history_accumulates_one_point_per_sample() {
    let h = harness();
    h.state.resources.refresh().await.expect("sample");
    let points = h.state.resources.history();
    assert!(!points.is_empty(), "a sample leaves a history point");
    let point = points.last().expect("point");
    assert!(point.at > 1_600_000_000);

    let body = h.resources().await;
    let history = body["history"].as_array().expect("history");
    assert!(history.len() >= points.len(), "{history:?}");
    assert!(history[0]["at"].is_number());
    for key in [
        "cpu_cores",
        "memory_bytes",
        "received_per_sec",
        "sent_per_sec",
    ] {
        optional_number(&history[0][key], key);
    }
}

#[tokio::test]
async fn metrics_carry_the_resource_gauges() {
    let h = harness();
    let (status, body) = h.get("/metrics", &[("x-admin-token", ADMIN_TOKEN)]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("rrouter_database_bytes "),
        "database size is known for SQLite: {body}"
    );
    for name in [
        "rrouter_process_cpu_cores",
        "rrouter_memory_used_bytes",
        "rrouter_network_received_bytes_total",
        "rrouter_network_sent_bytes_total",
    ] {
        let present = body.lines().any(|line| line.starts_with(name));
        let unknown = h.state.resources.latest().is_none_or(|sample| match name {
            "rrouter_process_cpu_cores" => sample.cpu.cores_used.is_none(),
            "rrouter_memory_used_bytes" => sample.memory.used_bytes.is_none(),
            _ => sample.network.received_bytes_total.is_none(),
        });
        assert!(
            present || unknown,
            "{name} is missing although the sample has it: {body}"
        );
    }
}
