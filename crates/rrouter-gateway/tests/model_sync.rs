use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, LazyLock};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use http_body_util::BodyExt;
use rrouter_gateway::models_registry::{spawn_daily_sync, MODELS_DEV_URL_ENV, SYNC_INTERVAL_ENV};
use serde_json::{json, Value};
use tower::ServiceExt;

mod support;

use support::gateway::Gateway;

static ENV: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

async fn call(
    gateway: &Gateway,
    method: &str,
    uri: &str,
    from: Option<IpAddr>,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(ip) = from {
        request = request.extension(ConnectInfo(SocketAddr::new(ip, 50_000)));
    }
    let request = request.body(Body::empty()).expect("request");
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

fn feed() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/model-lists/models_dev.json"
    );
    let fixture: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("models.dev fixture"))
            .expect("fixture json");
    fixture["response"].clone()
}

async fn start_feed() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind feed");
    let addr = listener.local_addr().expect("addr");
    let router = Router::new().route("/api.json", get(|| async { Json(feed()) }));
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}/api.json")
}

#[tokio::test]
async fn sync_status_reports_the_interval_and_disabling_leaves_no_task_to_abort() {
    let _env = ENV.lock().await;
    std::env::set_var(SYNC_INTERVAL_ENV, "0");
    let gateway = Gateway::new();
    let (status, body) = call(&gateway, "GET", "/api/models/sync", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(body["interval_secs"], 0);
    assert!(spawn_daily_sync(Arc::clone(&gateway.state)).is_none());

    std::env::set_var(SYNC_INTERVAL_ENV, "21600");
    let handle =
        spawn_daily_sync(Arc::clone(&gateway.state)).expect("enabled interval spawns a task");
    let (status, body) = call(&gateway, "GET", "/api/models/sync", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["interval_secs"], 21600);
    handle.abort();
    std::env::remove_var(SYNC_INTERVAL_ENV);
}

#[tokio::test]
async fn sync_status_has_a_stable_shape_and_is_admin_only() {
    let _env = ENV.lock().await;
    let gateway = Gateway::new();
    let (status, body) = call(&gateway, "GET", "/api/models/sync", None).await;
    assert_eq!(status, StatusCode::OK);
    let keys = ["ok", "models", "providers", "synced_at", "interval_secs"];
    let object = body.as_object().expect("json object");
    for key in keys {
        assert!(object.contains_key(key), "{key}");
    }
    assert!(body["models"].is_u64());
    assert!(body["providers"].is_u64());
    assert!(body["synced_at"].is_i64());
    assert!(body["interval_secs"].is_u64());

    let remote = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));
    let (status, _) = call(&gateway, "GET", "/api/models/sync", Some(remote)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let guarded = Gateway::with(|config| config.admin_token = Some("secret".into()));
    let (status, _) = call(&guarded, "GET", "/api/models/sync", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn posting_a_sync_refreshes_the_last_sync_status() {
    let _env = ENV.lock().await;
    let feed_url = start_feed().await;
    std::env::set_var(MODELS_DEV_URL_ENV, &feed_url);
    std::env::set_var(SYNC_INTERVAL_ENV, "21600");
    let gateway = Gateway::new();
    let (status, before) = call(&gateway, "GET", "/api/models/sync", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(before["synced_at"], 0);
    assert_eq!(before["models"], 0);

    let (status, synced) = call(&gateway, "POST", "/api/models/sync", None).await;
    assert_eq!(status, StatusCode::OK, "{synced}");
    assert_eq!(synced["ok"], true);
    assert!(synced["models"].as_u64().unwrap_or(0) > 0, "{synced}");
    assert!(synced["synced_at"].as_i64().unwrap_or(0) > 0, "{synced}");

    let (status, after) = call(&gateway, "GET", "/api/models/sync", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(after["models"], synced["models"]);
    assert_eq!(after["providers"], synced["providers"]);
    assert_eq!(after["synced_at"], synced["synced_at"]);
    assert_eq!(after["interval_secs"], 21600);
    assert_eq!(json!(after["synced_at"]), json!(synced["synced_at"]));

    std::env::remove_var(MODELS_DEV_URL_ENV);
    std::env::remove_var(SYNC_INTERVAL_ENV);
}
