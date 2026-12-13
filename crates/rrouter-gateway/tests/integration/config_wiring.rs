use std::path::Path;
use std::sync::Arc;

use rrouter_gateway::auth::Auth;
use rrouter_gateway::config::{Config, ConfigSnapshot, RoutingSettings};
use rrouter_gateway::state::dispatcher_with;
use rrouter_gateway::AppState;
use rrouter_router::{Catalog, Strategy};
use rrouter_store::Store;

use crate::support;

fn no_env(_: &str) -> Option<String> {
    None
}

fn load_json(path: &Path, json: &str) -> Config {
    std::fs::write(path, json).expect("write config");
    Config::load_reloadable(path, &no_env)
        .expect("config")
        .config
}

fn routing_at(path: &Path, json: &str) -> RoutingSettings {
    std::fs::write(path, json).expect("write config");
    Config::load_reloadable(path, &no_env)
        .expect("config")
        .routing
}

fn file(dir: &support::TempDir) -> std::path::PathBuf {
    dir.join("rrouter.json")
}

#[test]
fn defaults_preserve_current_behaviour() {
    let dir = support::TempDir::new("wiring-defaults");
    let config = load_json(&file(&dir), r#"{"data_dir":"/tmp/x"}"#);
    let loaded = Config::load_reloadable(&file(&dir), &no_env).expect("config");

    assert_eq!(
        loaded.routing.failure_policy,
        rrouter_router::FailurePolicy::default()
    );
    assert_eq!(
        loaded.routing.failure_policy.ceiling(),
        std::time::Duration::from_secs(60)
    );
    assert_eq!(
        loaded.routing.health,
        rrouter_router::health::HealthConfig::default()
    );
    assert!(loaded.routing.cache_breakpoints);
    assert_eq!(loaded.routing.health_probe_interval_secs, 30);
    assert_eq!(config.strategy, Strategy::Priority);
}

#[test]
fn failure_policy_table_parses_provider_overrides_and_the_ceiling() {
    let dir = support::TempDir::new("wiring-policy");
    let routing = routing_at(
        &file(&dir),
        r#"{
            "data_dir": "/tmp/x",
            "failure_policy": {
                "retry_after_ceiling_secs": 12,
                "classes": { "overload": "failover" },
                "providers": { "anthropic": { "rate_limit": "retry_same" } }
            }
        }"#,
    );

    assert_eq!(routing.failure_policy.retry_after_ceiling_secs, 12);
    let anthropic = routing.failure_policy.rules_for(Some("anthropic"));
    assert_eq!(anthropic.rate_limit, rrouter_router::RetryAction::RetrySame);
    let other = routing.failure_policy.rules_for(Some("openai"));
    assert_eq!(other.rate_limit, rrouter_router::RetryAction::Failover);
    assert_eq!(other.overload, rrouter_router::RetryAction::Failover);
}

#[test]
fn health_table_accepts_litellm_aliases_and_is_sanitized() {
    let dir = support::TempDir::new("wiring-health");
    let routing = routing_at(
        &file(&dir),
        r#"{
            "data_dir": "/tmp/x",
            "health": {
                "allowed_fails": 0,
                "cooldown_time": 9,
                "window_secs": 120,
                "probes": 2
            }
        }"#,
    );

    assert_eq!(routing.health.allowed_fails, 1);
    assert_eq!(routing.health.cooldown_time_secs, 9);
    assert_eq!(routing.health.window_secs, 120);
    assert_eq!(routing.health.probes, 2);
}

#[test]
fn cache_breakpoints_and_probe_interval_are_file_keys() {
    let dir = support::TempDir::new("wiring-flags");
    let routing = routing_at(
        &file(&dir),
        r#"{
            "data_dir": "/tmp/x",
            "cache_breakpoints": false,
            "health_probe_interval_secs": 0
        }"#,
    );

    assert!(!routing.cache_breakpoints);
    assert_eq!(routing.health_probe_interval_secs, 0);
}

#[test]
fn an_unknown_health_key_is_refused_with_the_file_named() {
    let dir = support::TempDir::new("wiring-bad-health");
    let path = file(&dir);
    std::fs::write(&path, r#"{"data_dir":"/tmp/x","health":{"nope":1}}"#).expect("write");

    let error = Config::load_reloadable(&path, &no_env).expect_err("must be refused");
    assert!(error.contains("health"), "{error}");
    assert!(error.contains("nope"), "{error}");
}

#[test]
fn reload_reports_policy_and_health_as_restart_required_but_flips_cache_breakpoints() {
    let old = RoutingSettings::default();
    let mut new = old.clone();
    new.cache_breakpoints = false;
    new.health.allowed_fails = 7;
    new.failure_policy.retry_after_ceiling_secs = 5;

    let plan = old.plan_against(&new);
    let restarts: Vec<&str> = plan
        .restart_required
        .iter()
        .map(|entry| entry.field)
        .collect();
    assert!(restarts.contains(&"failure_policy"), "{restarts:?}");
    assert!(restarts.contains(&"health"), "{restarts:?}");
    assert_eq!(
        plan.changed_fields().collect::<Vec<_>>(),
        ["cache_breakpoints"]
    );
}

fn state(config: Config, routing: RoutingSettings) -> Arc<AppState> {
    let data_dir = config.data_dir.clone();
    Arc::new(AppState {
        store: Arc::new(Store::open_in_memory().expect("store")),
        catalog: Arc::new(Catalog::builtin()),
        refresher: Arc::new(rrouter_auth::Refresher::new(reqwest::Client::new())),
        planner: std::sync::Arc::new(rrouter_router::Planner::new()),
        dispatcher: Arc::new(dispatcher_with(&config, &routing)),
        http: reqwest::Client::new(),
        config: ConfigSnapshot::new(config.clone()).with_routing(routing.clone()),
        started: std::time::Instant::now(),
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

#[test]
fn accessors_report_the_loaded_routing_settings() {
    let dir = support::TempDir::new("wiring-accessors");
    let path = file(&dir);
    let loaded = {
        std::fs::write(
            &path,
            r#"{
                "data_dir": "/tmp/rrouter-wiring-accessors",
                "cache_breakpoints": false,
                "health_probe_interval_secs": 45,
                "health": { "allowed_fails": 5 },
                "failure_policy": { "retry_after_ceiling_secs": 15 }
            }"#,
        )
        .expect("write");
        Config::load_reloadable(&path, &no_env).expect("config")
    };
    let state = state(loaded.config.clone(), loaded.routing.clone());

    assert!(!state.cache_breakpoints());
    assert_eq!(
        state.health_probe_interval(),
        Some(std::time::Duration::from_secs(45))
    );
    assert_eq!(state.failure_policy().retry_after_ceiling_secs, 15);
    assert_eq!(state.health_config().allowed_fails, 5);
    assert_eq!(state.breaker().config(), loaded.routing.health);
}

#[test]
fn a_zero_probe_interval_disables_the_probe() {
    let dir = support::TempDir::new("wiring-probe-off");
    let path = file(&dir);
    let loaded = {
        std::fs::write(
            &path,
            r#"{"data_dir":"/tmp/rrouter-wiring-probe-off","health_probe_interval_secs":0}"#,
        )
        .expect("write");
        Config::load_reloadable(&path, &no_env).expect("config")
    };
    let state = state(loaded.config, loaded.routing);
    assert_eq!(state.health_probe_interval(), None);
}

#[test]
fn apply_reload_keeps_restart_only_routing_and_applies_the_live_flag() {
    let dir = support::TempDir::new("wiring-reload");
    let path = file(&dir);
    let first = {
        std::fs::write(&path, r#"{"data_dir":"/tmp/rrouter-wiring-reload"}"#).expect("write");
        Config::load_reloadable(&path, &no_env).expect("config")
    };
    let state = state(first.config, first.routing);

    let candidate = {
        std::fs::write(
            &path,
            r#"{
                "data_dir": "/tmp/rrouter-wiring-reload",
                "cache_breakpoints": false,
                "health": { "allowed_fails": 9 }
            }"#,
        )
        .expect("write");
        Config::load_reloadable(&path, &no_env).expect("config")
    };
    let outcome = state.apply_reload_with(&candidate.config, &candidate.routing);

    assert!(outcome
        .plan
        .restart_required
        .iter()
        .any(|e| e.field == "health"));
    assert!(outcome
        .plan
        .changed_fields()
        .any(|f| f == "cache_breakpoints"));
    assert!(!state.cache_breakpoints());
    assert_eq!(state.health_config().allowed_fails, 3);
}

#[test]
fn lease_settings_parse_and_hot_reload_without_restart() {
    let dir = support::TempDir::new("wiring-leases");
    let path = file(&dir);
    let first = {
        std::fs::write(&path, r#"{"data_dir":"/tmp/rrouter-wiring-leases"}"#).expect("write");
        Config::load_reloadable(&path, &no_env).expect("config")
    };
    assert_eq!(first.routing.session_lease_ttl_secs, 300);
    assert_eq!(
        first.routing.session_lease_max_entries,
        rrouter_router::DEFAULT_LEASE_MAX_ENTRIES
    );
    assert_eq!(
        first.routing.headroom_hysteresis_delta,
        rrouter_router::DEFAULT_HEADROOM_HYSTERESIS_DELTA
    );

    let state = state(first.config, first.routing);
    let candidate = {
        std::fs::write(
            &path,
            r#"{
                "data_dir": "/tmp/rrouter-wiring-leases",
                "session_lease_ttl_secs": 0,
                "session_lease_max_entries": 256,
                "headroom_hysteresis_delta": 0.25
            }"#,
        )
        .expect("write");
        Config::load_reloadable(&path, &no_env).expect("config")
    };
    let outcome = state.apply_reload_with(&candidate.config, &candidate.routing);
    assert!(outcome.applied);
    assert!(outcome.plan.restart_required.is_empty());
    let changed: Vec<&str> = outcome.plan.changed_fields().collect();
    assert!(changed.contains(&"session_lease_ttl_secs"), "{changed:?}");
    assert!(
        changed.contains(&"session_lease_max_entries"),
        "{changed:?}"
    );
    assert!(
        changed.contains(&"headroom_hysteresis_delta"),
        "{changed:?}"
    );
    let applied = state.planner.lease_config();
    assert_eq!(applied.ttl_secs, 0);
    assert_eq!(applied.max_entries, 256);
    assert_eq!(applied.headroom_hysteresis_delta, 0.25);
}

#[test]
fn cache_breakpoint_ttl_defaults_loads_validates_and_reloads() {
    use rrouter_translate::cache::CacheTtl;

    let dir = support::TempDir::new("wiring-ttl");
    let path = file(&dir);

    std::fs::write(&path, r#"{"data_dir":"/tmp/rrouter-wiring-ttl"}"#).expect("write");
    let first = Config::load_reloadable(&path, &no_env).expect("default config");
    assert_eq!(first.routing.cache_breakpoint_ttl, CacheTtl::FiveMinutes);
    let state = state(first.config, first.routing);
    assert_eq!(state.cache_breakpoint_ttl(), CacheTtl::FiveMinutes);

    let env_1h = |key: &str| {
        if key == "RROUTER_CACHE_BREAKPOINT_TTL" {
            Some("1h".to_string())
        } else {
            None
        }
    };
    let from_env = Config::load_reloadable(&path, &env_1h).expect("env config");
    assert_eq!(from_env.routing.cache_breakpoint_ttl, CacheTtl::OneHour);

    std::fs::write(
        &path,
        r#"{"data_dir":"/tmp/rrouter-wiring-ttl","cache_breakpoint_ttl":"1h"}"#,
    )
    .expect("write");
    let candidate = Config::load_reloadable(&path, &no_env).expect("1h file config");
    assert_eq!(candidate.routing.cache_breakpoint_ttl, CacheTtl::OneHour);
    let outcome = state.apply_reload_with(&candidate.config, &candidate.routing);
    assert!(outcome.plan.restart_required.is_empty());
    assert!(outcome
        .plan
        .changed_fields()
        .any(|f| f == "cache_breakpoint_ttl"));
    assert_eq!(state.cache_breakpoint_ttl(), CacheTtl::OneHour);

    std::fs::write(
        &path,
        r#"{"data_dir":"/tmp/rrouter-wiring-ttl","cache_breakpoint_ttl":"invalid"}"#,
    )
    .expect("write");
    let err = Config::load_reloadable(&path, &no_env).expect_err("invalid ttl must fail");
    assert!(err.contains("cache_breakpoint_ttl"), "{err}");
    assert!(err.contains("5m") && err.contains("1h"), "{err}");
}
