const KNOWN: &[&str] = &[
    "RROUTER_ACCESS_LOG",
    "RROUTER_ADMIN_TOKEN",
    "RROUTER_ALLOW_INSECURE_OAUTH",
    "RROUTER_ALLOW_REMOTE_ADMIN",
    "RROUTER_ANTIGRAVITY_DAILY_HOST",
    "RROUTER_ANTIGRAVITY_PROD_HOST",
    "RROUTER_API_KEY",
    "RROUTER_BASE_URL",
    "RROUTER_BIN",
    "RROUTER_CACHE",
    "RROUTER_CACHE_BREAKPOINTS",
    "RROUTER_CACHE_BREAKPOINT_TTL",
    "RROUTER_CACHE_MAX_ENTRIES",
    "RROUTER_CACHE_TTL_SECS",
    "RROUTER_CANARY",
    "RROUTER_CONFIG",
    "RROUTER_CONNECT_TIMEOUT_SECS",
    "RROUTER_CORS_ORIGINS",
    "RROUTER_DATABASE_URL",
    "RROUTER_DATA_DIR",
    "RROUTER_DB_MAX_CONNECTIONS",
    "RROUTER_DEPLOYMENT",
    "RROUTER_DRY_RUN",
    "RROUTER_EGRESS_POOL",
    "RROUTER_FAILURE_POLICY",
    "RROUTER_FREE_OPENCODE_CATALOG_URL",
    "RROUTER_FREE_OPENROUTER_CATALOG_URL",
    "RROUTER_GEMINI_CCA_HOST",
    "RROUTER_GEMINI_CLI_CLIENT_ID",
    "RROUTER_GEMINI_CLI_CLIENT_SECRET",
    "RROUTER_HEADROOM_HYSTERESIS_DELTA",
    "RROUTER_HEALTH_PROBE_INTERVAL_SECS",
    "RROUTER_HEDGE_MS",
    "RROUTER_HELM_CHART",
    "RROUTER_HELM_RELEASE",
    "RROUTER_HOST",
    "RROUTER_INSTALL_DIR",
    "RROUTER_LOG_FORMAT",
    "RROUTER_MASTER_KEY",
    "RROUTER_MAX_ATTEMPTS",
    "RROUTER_MAX_CONCURRENCY",
    "RROUTER_MAX_ERROR_BODY_BYTES",
    "RROUTER_MAX_RESPONSE_BYTES",
    "RROUTER_MODELS_DEV_URL",
    "RROUTER_MODEL_SYNC_INTERVAL_SECS",
    "RROUTER_OAUTH_CLIENT_ID_GOOGLE_ANTIGRAVITY",
    "RROUTER_OAUTH_CLIENT_SECRET_GOOGLE_ANTIGRAVITY",
    "RROUTER_OTEL_ENDPOINT",
    "RROUTER_OTEL_SAMPLE_RATIO",
    "RROUTER_OTEL_SERVICE_NAME",
    "RROUTER_PORT",
    "RROUTER_POSTGRES_PASSWORD",
    "RROUTER_PUBLIC_URL",
    "RROUTER_QODER_RSA_PUBLIC_KEY",
    "RROUTER_README_SHOTS",
    "RROUTER_REDIS_FAILURE_POLICY",
    "RROUTER_REDIS_KEY_PREFIX",
    "RROUTER_REDIS_URL",
    "RROUTER_REPLICA_ID",
    "RROUTER_REPO",
    "RROUTER_REQUEST_TIMEOUT_SECS",
    "RROUTER_REQUIRE_API_KEY",
    "RROUTER_RETRY_ATTEMPTS",
    "RROUTER_RETRY_BASE_MS",
    "RROUTER_RETRY_MAX_MS",
    "RROUTER_SCREENSHOT_DIR",
    "RROUTER_SEMANTIC_CACHE",
    "RROUTER_SEMANTIC_CACHE_MAX_ENTRIES",
    "RROUTER_SEMANTIC_CACHE_THRESHOLD",
    "RROUTER_SEMANTIC_CACHE_TTL_SECS",
    "RROUTER_SEMANTIC_EMBEDDING_MODEL",
    "RROUTER_SEMANTIC_EMBEDDING_TIMEOUT_MS",
    "RROUTER_SESSION_LEASE_MAX_ENTRIES",
    "RROUTER_SESSION_LEASE_TTL_SECS",
    "RROUTER_SHUTDOWN_GRACE_SECS",
    "RROUTER_STATIC_DIR",
    "RROUTER_STORE_BACKEND",
    "RROUTER_STORE_READERS",
    "RROUTER_STRATEGY",
    "RROUTER_STREAM_FIRST_BYTE_TIMEOUT_SECS",
    "RROUTER_STREAM_IDLE_TIMEOUT_SECS",
    "RROUTER_SUBSCRIPTION_RESERVE_PERCENT",
    "RROUTER_UPDATE_COMMAND",
    "RROUTER_UPDATE_TOKEN",
    "RROUTER_URL",
    "RROUTER_USAGE_RETENTION_DAYS",
    "RROUTER_VERSION",
    "RROUTER_WEBHOOK_SECRET",
];

const KNOWN_PREFIXES: &[&str] = &[
    "RROUTER_OAUTH_CLIENT_ID_",
    "RROUTER_OAUTH_CLIENT_SECRET_",
    "RROUTER_OAUTH_OVERRIDE_",
    "RROUTER_PORT_",
    "RROUTER_SERVICE_",
];

fn known(name: &str) -> bool {
    KNOWN.contains(&name) || KNOWN_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

fn injected_by_kubelet(name: &str, value: &str) -> bool {
    if value.starts_with("tcp://") || value.starts_with("udp://") {
        return true;
    }
    if name.ends_with("_SERVICE_HOST")
        || name.ends_with("_SERVICE_PORT")
        || name.contains("_SERVICE_PORT_")
    {
        return true;
    }
    let Some(index) = name.rfind("_PORT_") else {
        return false;
    };
    let rest = &name[index + "_PORT_".len()..];
    let digits = rest.split('_').next().unwrap_or_default();
    digits.bytes().all(|byte| byte.is_ascii_digit())
        && !digits.is_empty()
        && (rest[digits.len()..].starts_with("_TCP") || rest[digits.len()..].starts_with("_UDP"))
}

fn unknown_from(names: impl Iterator<Item = (String, String)>) -> Vec<String> {
    let mut names: Vec<String> = names
        .filter(|(name, _)| name.starts_with("RROUTER_"))
        .filter(|(name, value)| !known(name) && !injected_by_kubelet(name, value))
        .map(|(name, _)| name)
        .collect();
    names.sort();
    names
}

pub fn unknown_env_vars() -> Vec<String> {
    unknown_from(
        std::env::vars_os().filter_map(|(name, value)| {
            Some((name.into_string().ok()?, value.into_string().ok()?))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::known;
    use super::unknown_from;

    fn pairs(entries: &[(&str, &str)]) -> Vec<(String, String)> {
        entries
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn only_unknown_names_in_the_rrouter_namespace_are_reported() {
        let names = pairs(&[
            ("RROUTER_PROT", "1"),
            ("RROUTER_PORT", "20128"),
            ("RROUTER_OAUTH_OVERRIDE_CLAUDE_TOKEN", "https://token.test"),
            ("RROUTER_MASTER_KEy", "abc"),
            ("PATH", "/usr/bin"),
        ])
        .into_iter();
        assert_eq!(
            unknown_from(names),
            vec!["RROUTER_MASTER_KEy".to_string(), "RROUTER_PROT".to_string()]
        );
    }

    #[test]
    fn kubelet_service_links_are_not_reported() {
        let names = pairs(&[
            ("RROUTER_SERVICE_HOST", "10.0.0.1"),
            ("RROUTER_SERVICE_PORT", "20128"),
            ("RROUTER_SERVICE_PORT_HTTP", "20128"),
            ("RROUTER_PORT", "tcp://10.0.0.1:20128"),
            ("RROUTER_PORT_20128_TCP", "tcp://10.0.0.5:20128"),
            ("RROUTER_PORT_20128_TCP_PROTO", "tcp"),
            ("RROUTER_PORT_20128_TCP_PORT", "20128"),
            ("RROUTER_PORT_20128_TCP_ADDR", "10.0.0.5"),
            ("RROUTER_PORT_20128_TCP_PORT_20128_TCP", "20128"),
            ("RROUTER_POSTGRES_SERVICE_HOST", "10.0.0.6"),
            ("RROUTER_POSTGRES_SERVICE_PORT", "5432"),
            ("RROUTER_POSTGRES_PORT", "tcp://10.0.0.1:5432"),
            ("RROUTER_POSTGRES_PORT_5432_UDP", "udp://10.0.0.1:5432"),
            ("RROUTER_POSTGRES_PASSWORD", "secret"),
        ])
        .into_iter();
        assert_eq!(unknown_from(names), Vec::<String>::new());
    }

    #[test]
    fn known_names_are_listed_once_and_cover_the_prefixes() {
        let names = super::KNOWN;
        let mut sorted = names.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            names.len(),
            "duplicate entry in the known list"
        );
        assert!(known("RROUTER_PORT"));
        assert!(known("RROUTER_SERVICE_HOST"));
        assert!(known("RROUTER_PORT_20128_TCP"));
        assert!(known("RROUTER_OAUTH_OVERRIDE_CLAUDE_TOKEN"));
        assert!(known("RROUTER_OAUTH_CLIENT_ID_SOMEPROVIDER"));
        assert!(!known("RROUTER_PROT"));
    }
}
