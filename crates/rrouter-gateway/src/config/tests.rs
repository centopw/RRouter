use super::config_file::FileLayer;
use super::defaults::{
    DEFAULT_CACHE_MAX_ENTRIES, DEFAULT_CACHE_TTL_SECS, DEFAULT_DATA_DIR, DEFAULT_HOST, DEFAULT_LOG,
    DEFAULT_MAX_ATTEMPTS, DEFAULT_MAX_CONCURRENCY, DEFAULT_PORT, DEFAULT_RETRY_ATTEMPTS,
    DEFAULT_RETRY_BASE_MS, DEFAULT_RETRY_MAX_MS, DEFAULT_SEMANTIC_EMBEDDING_TIMEOUT_MS,
    DEFAULT_SHUTDOWN_GRACE_SECS, DEFAULT_USAGE_RETENTION_DAYS,
};
use super::layer::{Origin, Raw};
use super::settings::ReloadPlan;
use super::settings::{CacheMode, Config, LogFormat, RedisFailurePolicy};
use super::snapshot::ConfigSnapshot;
use rrouter_router::Strategy;
use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

pub(super) fn base() -> Config {
    Config {
        host: "127.0.0.1".parse().expect("ip"),
        port: DEFAULT_PORT,
        data_dir: PathBuf::from("/tmp/x"),
        master_key: None,
        require_api_key: false,
        request_timeout_secs: 600,
        stream_first_byte_timeout_secs: 60,
        stream_idle_timeout_secs: 120,
        max_response_bytes: 32 * 1024 * 1024,
        max_error_body_bytes: 64 * 1024,
        connect_timeout_secs: 15,
        log_filter: DEFAULT_LOG.into(),
        static_dir: None,
        cors_origins: vec![],
        allow_remote_admin: false,
        admin_token: None,
        max_concurrency: DEFAULT_MAX_CONCURRENCY,
        max_attempts: DEFAULT_MAX_ATTEMPTS,
        retry_attempts: DEFAULT_RETRY_ATTEMPTS,
        retry_base_ms: DEFAULT_RETRY_BASE_MS as u64,
        retry_max_ms: DEFAULT_RETRY_MAX_MS as u64,
        shutdown_grace_secs: DEFAULT_SHUTDOWN_GRACE_SECS,
        strategy: Strategy::Priority,
        cache: CacheMode::Off,
        cache_ttl_secs: DEFAULT_CACHE_TTL_SECS as u64,
        cache_max_entries: DEFAULT_CACHE_MAX_ENTRIES,
        usage_retention_days: DEFAULT_USAGE_RETENTION_DAYS,
        log_format: LogFormat::Text,
        access_log: true,
        hedge_ms: 0,
        canary: None,
        subscription_reserve_percent: 90,
        semantic_cache: CacheMode::Off,
        semantic_cache_threshold: 0.92,
        semantic_embedding_model: None,
        semantic_cache_ttl_secs: 3600,
        semantic_cache_max_entries: 1000,
        semantic_embedding_timeout_ms: DEFAULT_SEMANTIC_EMBEDDING_TIMEOUT_MS as u64,
    }
}

#[test]
fn semantic_cache_settings_are_validated_at_startup() {
    let disabled = Config::resolve(&env_map(&[]), None).expect("defaults");
    assert_eq!(disabled.config.semantic_cache, CacheMode::Off);
    assert_eq!(disabled.config.semantic_cache_threshold, 0.92);
    assert!(disabled.config.semantic_embedding_model.is_none());

    let valid = Config::resolve(
        &env_map(&[
            ("RROUTER_SEMANTIC_CACHE", "sqlite"),
            ("RROUTER_SEMANTIC_CACHE_THRESHOLD", "0.8"),
            (
                "RROUTER_SEMANTIC_EMBEDDING_MODEL",
                "openai/text-embedding-3-small",
            ),
            ("RROUTER_SEMANTIC_CACHE_TTL_SECS", "120"),
            ("RROUTER_SEMANTIC_CACHE_MAX_ENTRIES", "10"),
        ]),
        None,
    )
    .expect("a complete configuration resolves");
    assert_eq!(valid.config.semantic_cache, CacheMode::Sqlite);
    assert!((valid.config.semantic_cache_threshold - 0.8).abs() < 1e-9);
    assert_eq!(
        valid.config.semantic_embedding_model.as_deref(),
        Some("openai/text-embedding-3-small")
    );
    assert_eq!(valid.config.semantic_cache_ttl_secs, 120);
    assert_eq!(valid.config.semantic_cache_max_entries, 10);

    for (env, expected) in [
        (
            vec![("RROUTER_SEMANTIC_CACHE", "sqlite")],
            "RROUTER_SEMANTIC_EMBEDDING_MODEL is required",
        ),
        (
            vec![
                ("RROUTER_SEMANTIC_CACHE", "sqlite"),
                ("RROUTER_SEMANTIC_EMBEDDING_MODEL", "not-a-ref"),
            ],
            "must be provider/model",
        ),
        (
            vec![
                ("RROUTER_SEMANTIC_CACHE", "sqlite"),
                ("RROUTER_SEMANTIC_EMBEDDING_MODEL", "nope/model"),
            ],
            "must be provider/model",
        ),
        (
            vec![("RROUTER_SEMANTIC_CACHE", "banana")],
            "is not one of off, sqlite",
        ),
        (
            vec![("RROUTER_SEMANTIC_CACHE_THRESHOLD", "1.5")],
            "must be a number in 0..=1",
        ),
    ] {
        let error =
            Config::resolve(&env_map(&env), None).expect_err(&format!("{env:?} must be refused"));
        assert!(
            error.contains(expected),
            "{env:?}: {error} is missing {expected:?}"
        );
    }
}

#[test]
fn redacted_view_hides_the_key_material() {
    let mut cfg = base();
    cfg.master_key = Some("ab".repeat(32));
    let json = serde_json::to_string(&cfg.redacted()).expect("serialize");
    assert!(json.contains("\"port\":20128"));
    assert!(!json.contains(&"ab".repeat(32)));
    assert!(json.contains("\"master_key\":\"env\""));
    assert!(json.contains("\"admin_token\":\"unset\""));
}

#[test]
fn redacted_view_says_whether_an_admin_token_is_configured_without_showing_it() {
    let token = "adm-0123456789abcdef";
    let mut cfg = base();
    cfg.admin_token = Some(token.into());
    cfg.max_concurrency = 7;
    cfg.max_attempts = 2;
    cfg.shutdown_grace_secs = 0;
    cfg.cache = CacheMode::Sqlite;
    cfg.cache_ttl_secs = 60;
    cfg.cache_max_entries = 5;
    let json = serde_json::to_string(&cfg.redacted()).expect("serialize");
    assert!(json.contains("\"admin_token\":\"set\""));
    assert!(
        !json.contains(token),
        "the token itself must never be printed: {json}"
    );
    assert!(json.contains("\"max_concurrency\":7"));
    assert!(json.contains("\"max_attempts\":2"));
    assert!(json.contains("\"shutdown_grace_secs\":0"));
    assert!(json.contains("\"strategy\":\"priority\""));
    assert!(json.contains("\"cache\":\"sqlite\""));
    assert!(json.contains("\"cache_ttl_secs\":60"));
    assert!(json.contains("\"cache_max_entries\":5"));
}

pub(super) fn raw_env(name: &str, value: &str) -> Option<Raw> {
    Some(Raw::env(name, value.to_string()))
}

pub(super) fn env_map(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: BTreeMap<String, String> = pairs
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    move |name| map.get(name).cloned()
}

pub(super) fn file_at(path: &str, json: &str) -> Result<FileLayer, String> {
    FileLayer::parse(Path::new(path), json, &env_map(&[]))
}

#[test]
fn defaults_are_unchanged_without_a_file_or_environment() {
    let loaded = Config::resolve(&env_map(&[]), None).expect("defaults must always resolve");
    let expected = base();
    assert_eq!(loaded.config.host, expected.host);
    assert_eq!(loaded.config.port, DEFAULT_PORT);
    assert_eq!(loaded.config.data_dir, PathBuf::from(DEFAULT_DATA_DIR));
    assert!(!loaded.config.require_api_key);
    assert_eq!(loaded.config.max_attempts, DEFAULT_MAX_ATTEMPTS);
    assert_eq!(loaded.config.retry_attempts, DEFAULT_RETRY_ATTEMPTS);
    assert_eq!(loaded.config.strategy, Strategy::Priority);
    assert_eq!(loaded.config.cache, CacheMode::Off);
    assert_eq!(loaded.config.cache_ttl_secs, DEFAULT_CACHE_TTL_SECS as u64);
    assert_eq!(loaded.config.log_format, LogFormat::Text);
    assert!(loaded.config.access_log);
    assert!(loaded.config.master_key.is_none());
    assert!(loaded.config.admin_token.is_none());
    assert!(loaded.config.cors_origins.is_empty());
    assert_eq!(loaded.sources.counts(), (0, 0, 51));
    assert!(loaded.config_file.is_none());
}

#[test]
fn the_environment_overrides_the_file() {
    let file = file_at(
        "/etc/rrouter.json",
        r#"{"cache":"sqlite","max_concurrency":7,"max_attempts":2,"strategy":"weighted"}"#,
    )
    .expect("file parses");
    let env = env_map(&[("RROUTER_CACHE", "off"), ("RROUTER_MAX_CONCURRENCY", "9")]);
    let loaded = Config::resolve(&env, Some(file)).expect("merge");

    assert_eq!(loaded.config.cache, CacheMode::Off, "env wins over file");
    assert_eq!(loaded.config.max_concurrency, 9);
    assert_eq!(
        loaded.config.max_attempts, 2,
        "the file still applies where the environment is silent"
    );
    assert_eq!(loaded.config.strategy, Strategy::Weighted);
    assert_eq!(loaded.sources.origin("cache"), Some(Origin::Env));
    assert_eq!(loaded.sources.origin("max_concurrency"), Some(Origin::Env));
    assert_eq!(loaded.sources.origin("max_attempts"), Some(Origin::File));
    assert_eq!(loaded.sources.origin("port"), Some(Origin::Default));
    assert_eq!(
        loaded.config_file.as_deref().and_then(|p| p.to_str()),
        Some("/etc/rrouter.json")
    );
}

#[test]
fn an_unknown_file_key_names_the_key_and_its_line() {
    let error = file_at("/etc/rrouter.json", "{\n  \"strateg\": 8080\n}")
        .expect_err("unknown keys must be refused");
    assert!(error.contains("/etc/rrouter.json"), "{error}");
    assert!(error.contains("strateg"), "the key must be named: {error}");
    assert!(error.contains("line 2"), "the line must be named: {error}");
    assert!(error.contains("did you mean \"strategy\""), "{error}");
    assert!(!error.contains("expected one of"), "{error}");
}

#[test]
fn a_file_value_with_the_wrong_type_names_the_field_and_the_line() {
    let error = file_at(
        "/etc/rrouter.json",
        "{\n  \"request_timeout_secs\": \"300\"\n}",
    )
    .expect_err("a string timeout must be refused");
    assert!(error.contains("field \"request_timeout_secs\""), "{error}");
    assert!(error.contains("whole number"), "{error}");
    assert!(error.contains("without quotes"), "{error}");
    assert!(error.contains("line 2"), "{error}");
    assert!(!error.contains("RROUTER_REQUEST_TIMEOUT_SECS"), "{error}");
    assert!(!error.contains("u64"), "{error}");
}

#[test]
fn duplicate_file_keys_are_refused_with_the_second_line() {
    let error = file_at(
        "/etc/rrouter.json",
        "{\"cache\":\"off\",\n\"cache\":\"sqlite\"}",
    )
    .expect_err("duplicate keys must be refused");
    assert!(error.contains("duplicate key \"cache\""), "{error}");
    assert!(error.contains("line 2"), "{error}");
}

#[test]
fn an_inline_secret_is_refused() {
    let error = file_at(
        "/etc/rrouter.json",
        r#"{"admin_token":"adm-inline-secret"}"#,
    )
    .expect_err("inline secrets must be refused");
    assert!(error.contains("field \"admin_token\""), "{error}");
    assert!(error.contains("inline secrets are not allowed"), "{error}");
    assert!(error.contains("key_env"), "{error}");
    assert!(error.contains("key_file"), "{error}");
    assert!(
        !error.contains("adm-inline-secret"),
        "the rejected value must not be echoed: {error}"
    );
}

#[test]
fn secret_references_resolve_from_the_environment_and_a_file() {
    let key_file =
        std::env::temp_dir().join(format!("rrouter-master-{}.key", uuid::Uuid::new_v4()));
    std::fs::write(&key_file, format!("{}\n", "ab".repeat(32))).expect("write key");
    let json = format!(
        r#"{{"admin_token":{{"key_env":"ADMIN_TOKEN"}},"master_key":{{"key_file":"{}"}}}}"#,
        key_file.display()
    );
    let env = env_map(&[("ADMIN_TOKEN", "token-from-env")]);
    let layer =
        FileLayer::parse(Path::new("/etc/rrouter.json"), &json, &env).expect("secret refs parse");
    let loaded = Config::resolve(&env, Some(layer)).expect("resolve");
    std::fs::remove_file(&key_file).ok();

    let expected_master = "ab".repeat(32);
    assert_eq!(loaded.config.admin_token.as_deref(), Some("token-from-env"));
    assert_eq!(
        loaded.config.master_key.as_deref(),
        Some(expected_master.as_str())
    );
    assert_eq!(loaded.sources.origin("admin_token"), Some(Origin::File));
    assert_eq!(loaded.sources.origin("master_key"), Some(Origin::File));
}

#[test]
fn a_missing_secret_reference_fails_with_its_name() {
    let error = file_at(
        "/etc/rrouter.json",
        r#"{"admin_token":{"key_env":"ABSENT_FOR_THE_TEST"}}"#,
    )
    .expect_err("an unset key_env must fail");
    assert!(error.contains("ABSENT_FOR_THE_TEST"), "{error}");
    assert!(error.contains("not set"), "{error}");

    let error = file_at(
        "/etc/rrouter.json",
        r#"{"admin_token":{"key_env":"A","key_file":"/tmp/b"}}"#,
    )
    .expect_err("both references must fail");
    assert!(error.contains("mutually exclusive"), "{error}");

    let error = file_at("/etc/rrouter.json", r#"{"admin_token":{}}"#)
        .expect_err("an empty reference must fail");
    assert!(error.contains("key_env"), "{error}");
}

#[test]
fn the_file_cannot_set_the_bind_address() {
    let error = file_at("/etc/rrouter.json", r#"{"host":"0.0.0.0","port":8081}"#)
        .expect_err("bind settings are environment-only");
    assert!(error.contains("RROUTER_HOST"), "{error}");
    assert!(error.contains("RROUTER_PORT"), "{error}");
    assert!(error.contains("startup"), "{error}");
}

#[test]
fn a_wildcard_origin_from_the_file_is_refused() {
    let layer = file_at("/etc/rrouter.json", r#"{"cors_origins":["*"]}"#).expect("file parses");
    let error = Config::resolve(&env_map(&[]), Some(layer)).expect_err("wildcard refused");
    assert!(error.contains("not allowed"), "{error}");
    assert!(error.contains("/etc/rrouter.json"), "{error}");
    assert!(error.contains("cors_origins"), "{error}");
}

#[test]
fn print_config_reports_sources_and_redacts_secrets() {
    let env = env_map(&[
        ("ADMIN_TOKEN", "super-secret-admin-token"),
        ("RROUTER_STRATEGY", "weighted"),
    ]);
    let layer = FileLayer::parse(
        Path::new("/etc/rrouter.json"),
        r#"{"admin_token":{"key_env":"ADMIN_TOKEN"},"max_concurrency":3}"#,
        &env,
    )
    .expect("file parses");
    let loaded = Config::resolve(&env, Some(layer)).expect("resolve");
    let sources = loaded.sources.clone();
    let rendered = serde_json::to_string(&loaded.redacted()).expect("serialize");

    assert!(!rendered.contains("super-secret-admin-token"), "{rendered}");
    assert!(rendered.contains("\"admin_token\":\"set\""), "{rendered}");
    assert!(rendered.contains("\"max_concurrency\":3"), "{rendered}");
    assert!(rendered.contains("\"strategy\":\"weighted\""), "{rendered}");
    assert!(
        rendered.contains("\"config_file\":\"/etc/rrouter.json\""),
        "{rendered}"
    );
    assert!(rendered.contains("\"sources\":{"), "{rendered}");
    assert!(
        rendered.contains("\"max_concurrency\":\"file\""),
        "file provenance missing: {rendered}"
    );
    assert!(
        rendered.contains("\"strategy\":\"env\""),
        "env provenance missing: {rendered}"
    );
    assert!(
        rendered.contains("\"port\":\"default\""),
        "default provenance missing: {rendered}"
    );
    assert_eq!(sources.counts(), (1, 2, 48));
}

#[test]
fn check_config_counts_every_setting() {
    let layer = file_at(
        "/etc/rrouter.json",
        r#"{"cache":"sqlite","cache_ttl_secs":60}"#,
    )
    .expect("file parses");
    let env = env_map(&[("RROUTER_STRATEGY", "cheapest")]);
    let loaded = Config::resolve(&env, Some(layer)).expect("resolve");
    let (env, file, defaults) = loaded.sources.counts();
    assert_eq!((env, file, defaults), (1, 2, 48));
    assert_eq!(env + file + defaults, 51);
}

pub(super) fn temp_file(tag: &str, body: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("rrouter-{tag}-{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&path, body).expect("write temp file");
    path
}

#[test]
fn a_changed_strategy_is_a_reload_plan_not_a_restart() {
    let old = Config::resolve(&env_map(&[]), None).expect("old");
    let new = Config::resolve(&env_map(&[("RROUTER_STRATEGY", "weighted")]), None).expect("new");

    let plan = ReloadPlan::between(&old.config, &new.config);

    assert_eq!(plan.changed.len(), 1, "{plan:?}");
    assert_eq!(plan.changed[0].field, "strategy");
    assert_eq!(plan.changed[0].from, "priority");
    assert_eq!(plan.changed[0].to, "weighted");
    assert!(plan.restart_required.is_empty(), "{plan:?}");
    assert!(plan.rejected.is_empty(), "{plan:?}");
    assert!(!plan.is_empty());
    assert_eq!(plan, ReloadPlan::between(&old.config, &new.config));
}

#[test]
fn a_changed_subscription_reserve_is_reloadable() {
    let old = Config::resolve(&env_map(&[]), None).expect("old");
    let new = Config::resolve(
        &env_map(&[("RROUTER_SUBSCRIPTION_RESERVE_PERCENT", "50")]),
        None,
    )
    .expect("new");
    assert_eq!(new.config.subscription_reserve_percent, 50);
    let plan = ReloadPlan::between(&old.config, &new.config);
    assert_eq!(plan.changed.len(), 1, "{plan:?}");
    assert_eq!(plan.changed[0].field, "subscription_reserve_percent");
    assert_eq!(plan.changed[0].to, "50");
    assert_eq!(
        old.config
            .reloaded(&new.config, &plan)
            .subscription_reserve_percent,
        50
    );
}

#[test]
fn subscription_reserve_rejects_an_out_of_range_percentage() {
    for value in ["101", "-1", "ninety"] {
        let env = env_map(&[("RROUTER_SUBSCRIPTION_RESERVE_PERCENT", value)]);
        let error = Config::resolve(&env, None).expect_err("invalid reserve");
        assert!(
            error.contains("SUBSCRIPTION_RESERVE_PERCENT")
                || error.contains("subscription_reserve_percent"),
            "{value}: {error}"
        );
    }
    let env = env_map(&[("RROUTER_SUBSCRIPTION_RESERVE_PERCENT", "0")]);
    assert_eq!(
        Config::resolve(&env, None)
            .expect("0 disables")
            .config
            .subscription_reserve_percent,
        0
    );
}

#[test]
fn host_port_and_data_dir_require_a_restart_and_never_change_live() {
    let old = Config::resolve(&env_map(&[]), None).expect("old");
    let new = Config::resolve(
        &env_map(&[
            ("RROUTER_HOST", "0.0.0.0"),
            ("RROUTER_PORT", "20999"),
            ("RROUTER_DATA_DIR", "/srv/rrouter"),
        ]),
        None,
    )
    .expect("new");

    let plan = ReloadPlan::between(&old.config, &new.config);

    let fields: Vec<&str> = plan
        .restart_required
        .iter()
        .map(|entry| entry.field)
        .collect();
    assert_eq!(fields, vec!["host", "port", "data_dir"], "{plan:?}");
    assert!(
        plan.changed.is_empty(),
        "startup-only settings must never be applied by a reload: {plan:?}"
    );
    assert_eq!(old.config.port, DEFAULT_PORT);
    assert_eq!(old.config.host.to_string(), DEFAULT_HOST);
    assert_eq!(old.config.data_dir, PathBuf::from(DEFAULT_DATA_DIR));
}

#[test]
fn an_invalid_reload_file_returns_an_error_and_leaves_the_old_config_alone() {
    let old = Config::resolve(&env_map(&[]), None).expect("old");
    let before = old.config.clone();
    let path = temp_file("reload-invalid", "{\"cache\":\"memcached\"}");

    let error = Config::load_reloadable(&path, &env_map(&[])).expect_err("invalid file");
    std::fs::remove_file(&path).ok();

    assert!(error.contains("cache"), "{error}");
    assert!(error.contains("off, sqlite, redis"), "{error}");
    assert_eq!(old.config.cache, before.cache);
    assert_eq!(old.config.port, before.port);
    assert!(ReloadPlan::between(&before, &old.config).is_empty());
}

#[test]
fn postgres_backend_requires_master_key_and_database_url() {
    let err = Config::resolve(&env_map(&[("RROUTER_STORE_BACKEND", "postgres")]), None)
        .expect_err("postgres without url or master key must fail");
    assert!(err.contains("RROUTER_DATABASE_URL"), "{err}");
    assert!(err.contains("RROUTER_MASTER_KEY"), "{err}");

    let err = Config::resolve(
        &env_map(&[
            ("RROUTER_STORE_BACKEND", "postgres"),
            (
                "RROUTER_DATABASE_URL",
                "postgres://user:pass@localhost/rrouter",
            ),
        ]),
        None,
    )
    .expect_err("postgres without master key must fail");
    assert!(err.contains("RROUTER_MASTER_KEY"), "{err}");

    let ok = Config::resolve(
        &env_map(&[
            ("RROUTER_STORE_BACKEND", "postgres"),
            (
                "RROUTER_DATABASE_URL",
                "postgres://user:pass@localhost/rrouter",
            ),
            (
                "RROUTER_MASTER_KEY",
                "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            ),
        ]),
        None,
    )
    .expect("postgres with url and master key succeeds");
    assert_eq!(
        ok.ha.store_backend,
        rrouter_store::StoreBackendKind::Postgres
    );
    assert_eq!(ok.ha.redis_failure_policy, RedisFailurePolicy::FailOpen);
}

#[test]
fn redis_cache_requires_redis_url_and_parses_failure_policy() {
    let err = Config::resolve(&env_map(&[("RROUTER_CACHE", "redis")]), None)
        .expect_err("redis cache without url must fail");
    assert!(err.contains("RROUTER_REDIS_URL"), "{err}");

    let ok = Config::resolve(
        &env_map(&[
            ("RROUTER_CACHE", "redis"),
            ("RROUTER_REDIS_URL", "redis://127.0.0.1:6379/0"),
            ("RROUTER_REDIS_FAILURE_POLICY", "fail_closed"),
        ]),
        None,
    )
    .expect("redis cache with url succeeds");
    assert_eq!(ok.config.cache, CacheMode::Redis);
    assert_eq!(ok.ha.redis_failure_policy, RedisFailurePolicy::FailClosed);
}

#[test]
fn an_identical_file_produces_an_empty_plan() {
    let path = temp_file(
        "reload-same",
        r#"{"cache":"sqlite","cache_ttl_secs":60,"strategy":"weighted"}"#,
    );
    let env = env_map(&[]);
    let first = Config::load_reloadable(&path, &env).expect("first");
    let second = Config::load_reloadable(&path, &env).expect("second");
    std::fs::remove_file(&path).ok();

    let plan = second.plan_against(&first.config);
    assert!(plan.is_empty(), "{plan:?}");
    assert_eq!(plan.changed_fields().count(), 0);
}

#[test]
fn a_reload_reads_the_named_file_and_still_lets_the_environment_win() {
    let path = temp_file(
        "reload-env",
        r#"{"cache":"sqlite","log_filter":"rrouter=debug"}"#,
    );
    let env = env_map(&[
        ("RROUTER_CACHE", "off"),
        ("RROUTER_CONFIG", "/nonexistent/ignored.json"),
    ]);

    let loaded = Config::load_reloadable(&path, &env).expect("reload");
    std::fs::remove_file(&path).ok();

    assert_eq!(loaded.config.cache, CacheMode::Off, "environment wins");
    assert_eq!(
        loaded.config.log_filter, "rrouter=debug",
        "the file applies where the environment is silent"
    );
    assert_eq!(loaded.sources.origin("cache"), Some(Origin::Env));
    assert_eq!(loaded.sources.origin("log_filter"), Some(Origin::File));
}

#[test]
fn a_secret_change_is_reported_without_its_value() {
    let old = Config::resolve(
        &env_map(&[("RROUTER_ADMIN_TOKEN", "old-secret-token")]),
        None,
    )
    .expect("old");
    let new = Config::resolve(
        &env_map(&[("RROUTER_ADMIN_TOKEN", "new-secret-token")]),
        None,
    )
    .expect("new");

    let plan = ReloadPlan::between(&old.config, &new.config);
    let rendered = serde_json::to_string(&plan).expect("serialize");

    assert!(!rendered.contains("old-secret-token"), "{rendered}");
    assert!(!rendered.contains("new-secret-token"), "{rendered}");
    assert_eq!(plan.changed.len(), 1, "{plan:?}");
    assert_eq!(plan.changed[0].field, "admin_token");
    assert_eq!(plan.changed[0].from, "set");
    assert_eq!(plan.changed[0].to, "rotated");
}

#[test]
fn master_key_rotation_requires_a_restart_and_prints_no_key() {
    let old_key = "aa".repeat(32);
    let new_key = "bb".repeat(32);
    let old = Config::resolve(&env_map(&[("RROUTER_MASTER_KEY", &old_key)]), None).expect("old");
    let new = Config::resolve(&env_map(&[("RROUTER_MASTER_KEY", &new_key)]), None).expect("new");

    let plan = ReloadPlan::between(&old.config, &new.config);
    let rendered = serde_json::to_string(&plan).expect("serialize");

    assert!(plan.changed.is_empty(), "{plan:?}");
    assert_eq!(plan.restart_required.len(), 1, "{plan:?}");
    assert_eq!(plan.restart_required[0].field, "master_key");
    assert!(!rendered.contains(&old_key), "{rendered}");
    assert!(!rendered.contains(&new_key), "{rendered}");
}

#[test]
fn a_reload_cannot_silently_make_the_admin_api_unreachable() {
    let old = Config::resolve(
        &env_map(&[
            ("RROUTER_HOST", "0.0.0.0"),
            ("RROUTER_ALLOW_REMOTE_ADMIN", "true"),
        ]),
        None,
    )
    .expect("old");
    let new = Config::resolve(&env_map(&[("RROUTER_HOST", "0.0.0.0")]), None).expect("new");

    let plan = ReloadPlan::between(&old.config, &new.config);

    assert_eq!(plan.rejected.len(), 1, "{plan:?}");
    assert_eq!(plan.rejected[0].field, "allow_remote_admin");
    assert!(
        !plan
            .changed_fields()
            .any(|field| field == "allow_remote_admin"),
        "a rejected field must not also be applied: {plan:?}"
    );
}

#[test]
fn a_reload_cannot_enable_remote_admin_without_a_token() {
    let old = Config::resolve(&env_map(&[("RROUTER_HOST", "0.0.0.0")]), None).expect("old");
    let new = Config::resolve(
        &env_map(&[
            ("RROUTER_HOST", "0.0.0.0"),
            ("RROUTER_ALLOW_REMOTE_ADMIN", "true"),
        ]),
        None,
    )
    .expect("new");

    let plan = ReloadPlan::between(&old.config, &new.config);

    assert_eq!(plan.rejected.len(), 1, "{plan:?}");
    assert_eq!(plan.rejected[0].field, "allow_remote_admin");
    assert!(
        !plan
            .changed_fields()
            .any(|field| field == "allow_remote_admin"),
        "a rejected field must not also be applied: {plan:?}"
    );
}

#[test]
fn a_reload_cannot_drop_the_token_of_a_remote_admin_deployment() {
    let old = Config::resolve(
        &env_map(&[
            ("RROUTER_HOST", "0.0.0.0"),
            ("RROUTER_ALLOW_REMOTE_ADMIN", "true"),
            ("RROUTER_ADMIN_TOKEN", "live-token-0123456789"),
        ]),
        None,
    )
    .expect("old");
    let new = Config::resolve(
        &env_map(&[
            ("RROUTER_HOST", "0.0.0.0"),
            ("RROUTER_ALLOW_REMOTE_ADMIN", "true"),
        ]),
        None,
    )
    .expect("new");

    let plan = ReloadPlan::between(&old.config, &new.config);

    assert_eq!(plan.rejected.len(), 1, "{plan:?}");
    assert_eq!(plan.rejected[0].field, "admin_token");
    assert!(
        !plan.changed_fields().any(|field| field == "admin_token"),
        "the live credential must stay: {plan:?}"
    );
}

pub(super) fn candidate_from(live: &Config) -> Config {
    live.clone()
}

#[test]
fn a_reload_swaps_only_reloadable_fields() {
    let mut old = base();
    old.data_dir = PathBuf::from("/live");
    old.master_key = Some("ab".repeat(32));
    let snapshot = ConfigSnapshot::new(old.clone());
    let held = snapshot.load();

    let mut candidate = candidate_from(&old);
    candidate.strategy = Strategy::Weighted;
    candidate.cache = CacheMode::Sqlite;
    candidate.cache_ttl_secs = 60;
    candidate.cache_max_entries = 5;
    candidate.max_concurrency = 4;
    candidate.request_timeout_secs = 120;
    candidate.log_filter = "rrouter=debug".into();
    candidate.log_format = LogFormat::Json;
    candidate.access_log = false;
    candidate.usage_retention_days = 7;
    candidate.cors_origins = vec!["https://console.example".into()];
    candidate.require_api_key = true;
    candidate.allow_remote_admin = true;
    candidate.admin_token = Some("new-admin-token".into());
    candidate.host = "0.0.0.0".parse().expect("ip");
    candidate.port = 20_999;
    candidate.data_dir = PathBuf::from("/other");
    candidate.static_dir = Some(PathBuf::from("/ext"));
    candidate.max_attempts = 8;
    candidate.retry_attempts = 3;
    candidate.retry_base_ms = 50;
    candidate.retry_max_ms = 900;
    candidate.connect_timeout_secs = 5;
    candidate.master_key = Some("cd".repeat(32));

    let outcome = snapshot.apply(&candidate);
    assert!(outcome.applied, "{:?}", outcome.plan);
    let live = snapshot.load();

    assert_eq!(live.strategy, Strategy::Weighted);
    assert_eq!(live.cache, CacheMode::Sqlite);
    assert_eq!(live.cache_ttl_secs, 60);
    assert_eq!(live.cache_max_entries, 5);
    assert_eq!(live.max_concurrency, 4);
    assert_eq!(live.request_timeout_secs, 120);
    assert_eq!(live.log_filter, "rrouter=debug");
    assert_eq!(live.log_format, LogFormat::Json);
    assert!(!live.access_log);
    assert_eq!(live.usage_retention_days, 7);
    assert_eq!(
        live.cors_origins,
        vec!["https://console.example".to_string()]
    );
    assert!(live.require_api_key);
    assert!(live.allow_remote_admin);
    assert_eq!(live.admin_token.as_deref(), Some("new-admin-token"));

    assert_eq!(live.host, old.host);
    assert_eq!(live.port, old.port);
    assert_eq!(live.data_dir, PathBuf::from("/live"));
    assert_eq!(live.static_dir, None);
    assert_eq!(live.max_attempts, 4);
    assert_eq!(live.retry_attempts, 1);
    assert_eq!(live.connect_timeout_secs, 15);
    assert_eq!(live.master_key, old.master_key);

    assert_eq!(held.strategy, Strategy::Priority);
    assert_eq!(held.port, old.port);

    let restart: Vec<&str> = outcome
        .plan
        .restart_required
        .iter()
        .map(|entry| entry.field)
        .collect();
    for field in [
        "host",
        "port",
        "data_dir",
        "static_dir",
        "master_key",
        "max_attempts",
        "retry_attempts",
        "retry_base_ms",
        "retry_max_ms",
        "connect_timeout_secs",
    ] {
        assert!(restart.contains(&field), "{field} missing from {restart:?}");
    }
}

#[test]
fn an_unchanged_candidate_keeps_the_same_arc_and_reports_no_change() {
    let snapshot = ConfigSnapshot::new(base());
    let before = snapshot.load();

    let outcome = snapshot.apply(&before);

    assert!(!outcome.applied);
    assert!(outcome.plan.is_empty());
    assert!(std::sync::Arc::ptr_eq(&before, &outcome.config));
    assert!(std::sync::Arc::ptr_eq(&before, &snapshot.load()));
}

#[test]
fn a_rejected_field_is_reported_and_not_applied() {
    let old = Config::resolve(
        &env_map(&[
            ("RROUTER_HOST", "0.0.0.0"),
            ("RROUTER_ALLOW_REMOTE_ADMIN", "true"),
        ]),
        None,
    )
    .expect("old");
    let snapshot = ConfigSnapshot::new(old.config.clone());
    let mut candidate = candidate_from(&old.config);
    candidate.allow_remote_admin = false;

    let outcome = snapshot.apply(&candidate);

    assert!(!outcome.applied);
    assert_eq!(outcome.plan.rejected.len(), 1, "{:?}", outcome.plan);
    assert_eq!(outcome.plan.rejected[0].field, "allow_remote_admin");
    assert!(!outcome
        .plan
        .changed_fields()
        .any(|f| f == "allow_remote_admin"));
    assert!(
        snapshot.load().allow_remote_admin,
        "live value must not change"
    );
}

#[test]
fn a_reload_outcome_never_carries_secret_values() {
    let mut old = base();
    old.admin_token = Some("secret-old-0123456789".into());
    let snapshot = ConfigSnapshot::new(old.clone());
    let mut candidate = candidate_from(&old);
    candidate.admin_token = Some("secret-new-abcdefghij".into());
    candidate.master_key = Some("ef".repeat(32));

    let outcome = snapshot.apply(&candidate);
    assert!(outcome.applied, "{:?}", outcome.plan);

    let rendered = format!("{:?}", outcome.plan);
    for secret in ["secret-old-0123456789", "secret-new-abcdefghij"] {
        assert!(!rendered.contains(secret), "{rendered}");
    }
    assert!(rendered.contains("rotated"), "{rendered}");
}

#[test]
fn a_cors_entry_that_is_not_a_browser_origin_is_reported() {
    use super::warnings::cors_problem;
    let rejected = [
        "example.com",
        "https://example.com/app",
        "ftp://example.com",
        "https://",
        "https://u@h",
        "https://foo:bad",
        "https://host/?token=TESTONLY",
        "HTTPS://example.com",
        "https://example.com:443",
        "https://user:hunter2@example.com",
        "https://example.com:443/app",
    ];
    for (index, entry) in rejected.into_iter().enumerate() {
        let problem = cors_problem(index + 1, entry).expect(entry);
        assert!(problem.contains("RROUTER_CORS_ORIGINS"), "{problem}");
        assert!(problem.contains("https://example.com"), "{problem}");
        for secret in ["TESTONLY", "hunter2", "u@h", "foo:bad"] {
            assert!(!problem.contains(secret), "{secret} leaked: {problem}");
        }
    }
    for entry in [
        "https://example.com",
        "http://localhost:5173",
        "https://example.com:8443",
        "null",
    ] {
        assert_eq!(cors_problem(1, entry), None, "{entry}");
    }
}

#[test]
fn a_static_directory_that_cannot_serve_is_reported() {
    use super::warnings::static_dir_warnings;
    let missing = static_dir_warnings(Some(Path::new("/nope/rrouter-static")));
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert!(
        missing[0].contains("RROUTER_STATIC_DIR=/nope/rrouter-static"),
        "{missing:?}"
    );
    assert!(missing[0].contains("404"), "{missing:?}");

    let dir = std::env::temp_dir().join(format!("rrouter-static-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let empty = static_dir_warnings(Some(&dir));
    assert_eq!(empty.len(), 1, "{empty:?}");
    assert!(empty[0].contains("index.html"), "{empty:?}");

    std::fs::write(dir.join("index.html"), b"<html></html>").expect("index");
    assert_eq!(static_dir_warnings(Some(&dir)), Vec::<String>::new());
    std::fs::remove_dir_all(&dir).ok();

    assert_eq!(static_dir_warnings(None), Vec::<String>::new());
}

#[test]
fn a_bad_boolean_lists_the_accepted_words() {
    let mut problems = Vec::new();
    let raw = Raw::env("RROUTER_REQUIRE_API_KEY", "maybe".to_string());
    assert!(!raw.flag(&mut problems, false));
    let message = problems.join("; ");
    assert!(message.contains("RROUTER_REQUIRE_API_KEY"), "{message}");
    assert!(message.contains("is not a boolean"), "{message}");
    assert!(message.contains("true or false"), "{message}");
    assert!(message.contains("yes"), "{message}");
}

#[test]
fn a_bad_seconds_value_asks_for_whole_seconds() {
    let mut problems = Vec::new();
    let raw = Raw::env("RROUTER_REQUEST_TIMEOUT_SECS", "5m".to_string());
    assert_eq!(raw.secs(&mut problems, false, 600), 600);
    let message = problems.join("; ");
    assert!(
        message.contains("RROUTER_REQUEST_TIMEOUT_SECS=\"5m\""),
        "{message}"
    );
    assert!(message.contains("for example 300"), "{message}");
}
