use rrouter_store::Store;
use uuid::Uuid;

const TEST_MASTER_KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn pg_url() -> Option<String> {
    std::env::var("RROUTER_TEST_POSTGRES_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn storage_stats_measure_a_live_postgres_database() {
    let Some(url) = pg_url() else {
        return;
    };
    let store =
        Store::open_postgres(&url, Some(TEST_MASTER_KEY.to_string()), 2).expect("open postgres");

    let name = format!("resources-stats-{}", &Uuid::new_v4().to_string()[..8]);
    let (_, key) = store.create_api_key(Some(&name)).await.expect("create key");
    store.drain().await.expect("drain writer");

    let fresh = store.storage_stats().await.expect("storage stats");

    assert_eq!(fresh.backend, "postgres");
    let total = fresh.total_bytes.expect("database size");
    assert!(total > 0, "pg_database_size returned {total}");
    let connections = fresh.connections.expect("connections");
    assert!(connections >= 1, "pg_stat_activity counted {connections}");
    let max = fresh.max_connections.expect("max_connections");
    assert!(max >= connections, "max_connections {max} < {connections}");

    let names: Vec<&str> = fresh.tables.iter().map(|t| t.name.as_str()).collect();
    for expected in ["api_keys", "usage"] {
        assert!(names.contains(&expected), "{expected} missing: {names:?}");
    }
    let api_keys = fresh
        .tables
        .iter()
        .find(|table| table.name == "api_keys")
        .expect("api_keys row");
    let bytes = api_keys.bytes.expect("pg_total_relation_size");
    assert!(bytes > 0, "api_keys occupies {bytes} bytes");

    for table in &fresh.tables {
        assert_ne!(
            table.rows,
            Some(u64::MAX),
            "{} exposed -1 reltuples as u64::MAX",
            table.name
        );
    }
    assert!(
        api_keys.rows.is_none() || api_keys.rows.unwrap_or(0) >= 1,
        "never-analyzed reltuples must be null, not a wrapped -1: {api_keys:?}"
    );

    store.optimize().await.expect("analyze");
    let analyzed = store
        .storage_stats()
        .await
        .expect("storage stats after analyze");
    let api_keys = analyzed
        .tables
        .iter()
        .find(|table| table.name == "api_keys")
        .expect("api_keys row");
    let rows = api_keys.rows.expect("reltuples after ANALYZE");
    assert!(rows >= 1, "ANALYZE should give a real count, got {rows}");
    assert!(rows < 1_000_000, "row estimate looks wrong: {rows}");

    let _ = store.delete_api_key(key.id).await;
}
