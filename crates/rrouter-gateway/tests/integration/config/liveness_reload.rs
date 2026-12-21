use crate::support;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::support::chaos::{Chaos, Fault};
use rrouter_gateway::auth::Auth;
use rrouter_gateway::config::{Config, ConfigSnapshot, RoutingSettings};
use rrouter_gateway::probe::spawn_liveness_probe;
use rrouter_gateway::state::dispatcher_with;
use rrouter_gateway::AppState;
use rrouter_router::{Catalog, Planner};
use rrouter_store::{Credentials, Store};
use serde_json::json;

const MODEL: &str = "gpt-4.1";

fn no_env(_: &str) -> Option<String> {
    None
}

fn write_config(path: &Path, dir: &Path, interval_secs: u64) {
    std::fs::write(
        path,
        format!(
            r#"{{"data_dir":"{}","health_probe_interval_secs":{interval_secs}}}"#,
            dir.display()
        ),
    )
    .expect("write config");
}

fn state(config: Config, routing: RoutingSettings) -> Arc<AppState> {
    let data_dir = config.data_dir.clone();
    Arc::new(AppState {
        store: Arc::new(Store::open_in_memory().expect("store")),
        catalog: Arc::new(Catalog::builtin()),
        refresher: Arc::new(rrouter_auth::Refresher::new(reqwest::Client::new())),
        planner: Arc::new(Planner::new()),
        dispatcher: Arc::new(dispatcher_with(&config, &routing)),
        http: reqwest::Client::new(),
        config: ConfigSnapshot::new(config).with_routing(routing),
        started: Instant::now(),
        oauth: rrouter_auth::OAuthFlows::new(),
        counters: Default::default(),
        envelope_drops: Default::default(),
        providers: Default::default(),
        concurrency: std::sync::RwLock::new(None),
        proxy_clients: Default::default(),
        rtk_watermarks: Default::default(),
        auth: Auth::load(&data_dir, false),
    })
}

async fn connect(state: &Arc<AppState>, chaos: &Chaos) -> uuid::Uuid {
    let credentials = Credentials {
        api_key: Some("test-key".into()),
        access_token: Some("test-token".into()),
        base_url_override: Some(chaos.url()),
        ..Credentials::default()
    };
    state
        .store
        .create_connection("openai", "api_key", credentials, Some("chaos"))
        .await
        .expect("connection")
        .id
}

fn bench(state: &Arc<AppState>, connection: uuid::Uuid) {
    let breaker = state.dispatcher.breaker();
    let past = Instant::now() - Duration::from_secs(40);
    for _ in 0..5 {
        breaker.record_failure_for_at(connection, MODEL, 500, None, past);
    }
    assert!(breaker.check_candidate(connection, MODEL).is_none());
}

async fn hits_reach(chaos: &Chaos, wanted: usize) -> usize {
    crate::support::settle(
        &format!("{wanted} probe hits on the provider"),
        || async { chaos.hits() },
        |hits| *hits >= wanted,
    )
    .await
}

async fn hits_stay(chaos: &Chaos, at: usize, window: Duration) {
    let probed = tokio::time::timeout(window, async {
        while chaos.hits() == at {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(probed.is_err(), "the paused probe called the provider");
}

#[tokio::test]
async fn a_reloaded_interval_starts_and_pauses_the_liveness_probe() {
    let dir = support::TempDir::new("liveness-reload");
    let file = dir.join("config.json");
    write_config(&file, dir.path(), 0);
    let loaded = Config::load_reloadable(&file, &no_env).expect("config");
    let state = state(loaded.config, loaded.routing);
    assert_eq!(
        state.health_probe_interval(),
        None,
        "the probe starts paused"
    );

    let chaos = Chaos::repeating(Fault::json(503, json!({"error": {"message": "down"}}))).await;
    let connection = connect(&state, &chaos).await;
    bench(&state, connection);

    let probe = spawn_liveness_probe(&state, |state| {
        state.health_probe_interval().unwrap_or_default()
    })
    .expect("the probe job is scheduled even when the interval is zero");

    hits_stay(&chaos, 0, Duration::from_millis(400)).await;
    assert_eq!(chaos.hits(), 0, "a zero interval never probes");

    write_config(&file, dir.path(), 1);
    let outcome = state.reload_from(&file, &no_env).expect("reload to 1s");
    assert!(
        outcome
            .changed_fields()
            .any(|field| field == "health_probe_interval_secs"),
        "{:?}",
        outcome.changed_fields().collect::<Vec<_>>()
    );
    assert_eq!(state.health_probe_interval(), Some(Duration::from_secs(1)));
    let after_start = hits_reach(&chaos, 1).await;
    assert!(after_start >= 1, "a reload to 1s starts the probe");

    write_config(&file, dir.path(), 0);
    state.reload_from(&file, &no_env).expect("reload to 0");
    assert_eq!(state.health_probe_interval(), None);
    let paused_at = chaos.hits();
    hits_stay(&chaos, paused_at, Duration::from_secs(2)).await;
    assert_eq!(
        chaos.hits(),
        paused_at,
        "a reload back to zero pauses the probe"
    );

    probe.abort();
    assert!(
        probe
            .await
            .expect_err("an aborted probe stops")
            .is_cancelled(),
        "the task ends on shutdown"
    );
}
