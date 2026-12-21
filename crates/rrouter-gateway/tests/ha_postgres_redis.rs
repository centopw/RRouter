use std::sync::Arc;
use std::time::{Duration, Instant};

use rrouter_auth::Credentials;
use rrouter_gateway::config::RedisFailurePolicy;
use rrouter_gateway::limits::Cap;
use rrouter_gateway::redis_coord::RedisCoord;
use rrouter_gateway::state::KeyCounters;
use rrouter_router::Breaker;
use rrouter_store::{SemanticCacheEntry, SemanticCacheScope, Store};
use tokio::net::TcpListener;
use uuid::Uuid;

const TEST_MASTER_KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn pg_url() -> Option<String> {
    std::env::var("RROUTER_TEST_POSTGRES_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
}

fn redis_url() -> Option<String> {
    std::env::var("RROUTER_TEST_REDIS_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
}

#[tokio::test]
async fn postgres_store_requires_master_key_and_shares_state_across_replicas() {
    let Some(url) = pg_url() else {
        return;
    };

    let missing_key = Store::open_postgres(&url, None, 4);
    assert!(
        missing_key.is_err(),
        "postgres backend must refuse startup without RROUTER_MASTER_KEY"
    );

    let replica_a =
        Store::open_postgres(&url, Some(TEST_MASTER_KEY.to_string()), 8).expect("replica a");
    let replica_b =
        Store::open_postgres(&url, Some(TEST_MASTER_KEY.to_string()), 8).expect("replica b");
    assert!(replica_a.is_postgres());
    assert!(replica_b.is_postgres());

    let creds = Credentials {
        api_key: Some("sk-ha-secret-token".to_string()),
        account_label: Some("ha-account".to_string()),
        ..Default::default()
    };
    let conn = replica_a
        .create_connection("openai", "api_key", creds, Some("ha-conn"))
        .await
        .expect("create connection on replica a");

    let loaded = replica_b
        .get_connection(conn.id)
        .await
        .expect("read connection on replica b")
        .expect("connection exists on replica b");
    assert_eq!(loaded.name.as_deref(), Some("ha-conn"));
    assert_eq!(
        loaded.credentials.api_key.as_deref(),
        Some("sk-ha-secret-token")
    );

    let (raw_key, created_key) = replica_a
        .create_api_key(Some("ha-key"))
        .await
        .expect("create api key");
    let verified = replica_b
        .verify_api_key(&raw_key)
        .await
        .expect("verify on replica b")
        .expect("key verified");
    assert_eq!(verified.id, created_key.id);

    replica_a
        .set_kv_setting("ui", r#"{"brand_name":"HA Router"}"#)
        .await
        .expect("write kv setting on replica a");
    let ui = replica_b
        .get_kv_setting("ui")
        .await
        .expect("read kv setting on replica b");
    assert_eq!(ui.as_deref(), Some(r#"{"brand_name":"HA Router"}"#));

    replica_b
        .delete_api_key(created_key.id)
        .await
        .expect("cleanup api key");
    replica_b
        .delete_connection(conn.id)
        .await
        .expect("cleanup connection");
}

#[tokio::test]
async fn migrate_sqlite_to_postgres_exports_encrypted_data_and_metadata() {
    let Some(url) = pg_url() else {
        return;
    };

    let tmp_dir = std::env::temp_dir().join(format!("rrouter-mig-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&tmp_dir).expect("temp dir");
    let sqlite_path = tmp_dir.join("rrouter.db");

    let sqlite_store =
        Store::open(&sqlite_path, Some(TEST_MASTER_KEY.to_string())).expect("open sqlite");
    let creds = Credentials {
        api_key: Some("sk-migrated-key-42".to_string()),
        ..Default::default()
    };
    let conn = sqlite_store
        .create_connection("openai", "api_key", creds, Some("migrated-conn"))
        .await
        .expect("seed sqlite connection");
    let alias_name = format!("mig-alias-{}", Uuid::new_v4());
    sqlite_store
        .upsert_alias(&alias_name, "openai/gpt-4o")
        .await
        .expect("seed sqlite alias");
    drop(sqlite_store);

    let pg_url_clone = url.clone();
    let sqlite_path_clone = sqlite_path.clone();
    let report = tokio::task::spawn_blocking(move || {
        rrouter_store::migrate_sqlite_to_postgres(
            &sqlite_path_clone,
            &pg_url_clone,
            Some(TEST_MASTER_KEY),
        )
    })
    .await
    .expect("join migration")
    .expect("migrate sqlite to postgres");
    assert!(!report.tables.is_empty());
    assert!(report.total_rows >= 2);

    let pg_store = Store::open_postgres(&url, Some(TEST_MASTER_KEY.to_string()), 4).expect("pg");
    let migrated_conn = pg_store
        .get_connection(conn.id)
        .await
        .expect("read migrated connection")
        .expect("migrated connection exists");
    assert_eq!(
        migrated_conn.credentials.api_key.as_deref(),
        Some("sk-migrated-key-42")
    );
    let aliases = pg_store.list_aliases().await.expect("list aliases");
    assert!(
        aliases
            .iter()
            .any(|a| a.alias == alias_name && a.target == "openai/gpt-4o"),
        "migrated alias should exist in postgres"
    );

    let _ = pg_store.delete_connection(conn.id).await;
    let _ = pg_store.delete_alias(&alias_name).await;
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn redis_multi_replica_rate_limits_locks_concurrency_caching_and_breaker_sync() {
    let Some(url) = redis_url() else {
        return;
    };

    let prefix = format!("rrouter_test_{}", Uuid::new_v4().simple());
    let coord_a = RedisCoord::connect(
        &url,
        prefix.clone(),
        "replica-a".to_string(),
        RedisFailurePolicy::FailOpen,
    )
    .await
    .expect("connect replica a");
    let coord_b = RedisCoord::connect(
        &url,
        prefix.clone(),
        "replica-b".to_string(),
        RedisFailurePolicy::FailOpen,
    )
    .await
    .expect("connect replica b");

    coord_a.ping().await.expect("ping a");
    coord_b.ping().await.expect("ping b");

    let counters_a = KeyCounters::with_redis(Arc::clone(&coord_a));
    let counters_b = KeyCounters::with_redis(Arc::clone(&coord_b));
    let key_id = Uuid::new_v4();

    assert_eq!(
        counters_a
            .try_admit_async(key_id, 3, 100)
            .await
            .expect("admit 1"),
        Ok(())
    );
    assert_eq!(
        counters_b
            .try_admit_async(key_id, 3, 100)
            .await
            .expect("admit 2"),
        Ok(())
    );
    assert_eq!(
        counters_a
            .try_admit_async(key_id, 3, 100)
            .await
            .expect("admit 3"),
        Ok(())
    );
    assert_eq!(
        counters_b
            .try_admit_async(key_id, 3, 100)
            .await
            .expect("admit 4"),
        Err(Cap::Rpm { limit: 3 })
    );

    let tpm_key = Uuid::new_v4();
    coord_a.record_tokens(tpm_key, 120).await;
    assert_eq!(
        counters_b
            .try_admit_async(tpm_key, 0, 100)
            .await
            .expect("tpm check"),
        Err(Cap::Tpm {
            limit: 100,
            used: 120
        })
    );

    let slot_1 = coord_a
        .try_acquire_slot(2, Duration::from_secs(30))
        .await
        .expect("slot 1")
        .expect("granted 1");
    let slot_2 = coord_b
        .try_acquire_slot(2, Duration::from_secs(30))
        .await
        .expect("slot 2")
        .expect("granted 2");
    assert!(
        coord_a
            .try_acquire_slot(2, Duration::from_secs(30))
            .await
            .expect("slot 3")
            .is_none(),
        "3rd slot must be rejected across replicas"
    );
    drop(slot_1);
    drop(slot_2);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(coord_a
        .try_acquire_slot(2, Duration::from_secs(30))
        .await
        .expect("slot after release")
        .is_some());

    let lock_id = Uuid::new_v4();
    let guard_a = coord_a
        .acquire_lock(
            "budget",
            lock_id,
            Duration::from_secs(5),
            Duration::from_secs(2),
        )
        .await
        .expect("lock a")
        .expect("guard a");
    let coord_b_clone = Arc::clone(&coord_b);
    let waiter = tokio::spawn(async move {
        let start = Instant::now();
        let _g = coord_b_clone
            .acquire_lock(
                "budget",
                lock_id,
                Duration::from_secs(5),
                Duration::from_secs(2),
            )
            .await
            .expect("lock b")
            .expect("guard b");
        start.elapsed()
    });
    tokio::time::sleep(Duration::from_millis(120)).await;
    drop(guard_a);
    let waited = waiter.await.expect("join waiter");
    assert!(
        waited >= Duration::from_millis(100),
        "replica b must wait for replica a budget lock (waited {:?})",
        waited
    );

    coord_a
        .cache_put("exact-hash-1", r#"{"ok":true}"#, 60)
        .await
        .expect("cache put");
    assert_eq!(
        coord_b
            .cache_get("exact-hash-1")
            .await
            .expect("cache get")
            .as_deref(),
        Some(r#"{"ok":true}"#)
    );

    let now = rrouter_gateway::now_unix();
    let sem_entry = SemanticCacheEntry {
        prompt_hash: "p-hash-1".to_string(),
        embedding_model: "openai/text-embedding-3-small".to_string(),
        provider: "openai".to_string(),
        model: "gpt-4o".to_string(),
        scope_key: String::new(),
        constraint_hash: "c-hash-1".to_string(),
        body_format: rrouter_store::SEMANTIC_BODY_FORMAT_CANONICAL.to_string(),
        embedding: rrouter_gateway::semantic::encode_embedding(&[1.0, 0.0, 0.0]),
        body: r#"{"cached":"semantic"}"#.to_string(),
        created_at: now,
        expires_at: now + 300,
    };
    coord_a
        .semantic_cache_put(&sem_entry, 300, 100)
        .await
        .expect("sem put");
    let scope = SemanticCacheScope {
        embedding_model: "openai/text-embedding-3-small",
        provider: "openai",
        model: "gpt-4o",
        scope_key: "",
        constraint_hash: "c-hash-1",
    };
    let scanned = coord_b
        .semantic_cache_scan(&scope, now, 10)
        .await
        .expect("sem scan");
    assert_eq!(scanned.len(), 1);
    assert_eq!(scanned[0].2, r#"{"cached":"semantic"}"#);

    assert!(
        coord_a
            .try_acquire_or_renew_lease("webhooks", Duration::from_secs(5))
            .await
    );
    assert!(
        !coord_b
            .try_acquire_or_renew_lease("webhooks", Duration::from_secs(5))
            .await,
        "only one replica may hold the leader lease"
    );

    let breaker_a = Arc::new(Breaker::with_policy(1, Duration::from_secs(60), 1));
    let breaker_b = Arc::new(Breaker::with_policy(1, Duration::from_secs(60), 1));
    breaker_a.set_sync_hook(Some(coord_a.breaker_hook()));
    breaker_b.set_sync_hook(Some(coord_b.breaker_hook()));
    coord_a.spawn_breaker_sync(Arc::clone(&breaker_a));
    coord_b.spawn_breaker_sync(Arc::clone(&breaker_b));
    tokio::time::sleep(Duration::from_millis(150)).await;

    let conn_429 = Uuid::new_v4();
    let conn_open = Uuid::new_v4();
    let start = Instant::now();
    breaker_a.record_failure_for(conn_429, "gpt-4o", 429, Some(Duration::from_secs(30)));
    breaker_a.record_failure(conn_open, 500, None);

    let mut synced = false;
    while start.elapsed() < Duration::from_secs(1) {
        if breaker_b.check_model(conn_429, "gpt-4o").is_some()
            && breaker_b.check(conn_open).is_some()
        {
            synced = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        synced,
        "breaker and 429 cooldown must propagate across replicas in <1s"
    );

    breaker_a.record_success(conn_open);
    let close_start = Instant::now();
    let mut closed = false;
    while close_start.elapsed() < Duration::from_secs(1) {
        if breaker_b.check(conn_open).is_none() {
            closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        closed,
        "breaker close must propagate across replicas in <1s"
    );
}

#[tokio::test]
async fn redis_outage_honors_fail_open_and_fail_closed_policies() {
    let Some(target_url) = redis_url() else {
        return;
    };
    let target_addr = target_url
        .trim_start_matches("redis://")
        .split('/')
        .next()
        .unwrap_or("127.0.0.1:6379")
        .to_string();

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind proxy");
    let proxy_addr = listener.local_addr().expect("proxy addr");
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    let proxy_task = tokio::spawn(async move {
        let mut active = Vec::new();
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    for h in active {
                        let h: tokio::task::JoinHandle<()> = h;
                        h.abort();
                    }
                    break;
                }
                accepted = listener.accept() => {
                    let Ok((mut inbound, _)) = accepted else { break };
                    let target = target_addr.clone();
                    active.push(tokio::spawn(async move {
                        if let Ok(mut outbound) = tokio::net::TcpStream::connect(&target).await {
                            let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                        }
                    }));
                }
            }
        }
    });

    let proxy_url = format!("redis://{proxy_addr}/0");
    let open = RedisCoord::connect(
        &proxy_url,
        format!("open_{}", Uuid::new_v4().simple()),
        "r-open".to_string(),
        RedisFailurePolicy::FailOpen,
    )
    .await
    .expect("connect open");
    let closed = RedisCoord::connect(
        &proxy_url,
        format!("closed_{}", Uuid::new_v4().simple()),
        "r-closed".to_string(),
        RedisFailurePolicy::FailClosed,
    )
    .await
    .expect("connect closed");

    let _ = shutdown_tx.send(true);
    let _ = proxy_task.await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    let key = Uuid::new_v4();
    assert!(
        open.try_admit(key, 10, 0).await.is_ok(),
        "fail_open must not return error during Redis outage"
    );
    assert!(
        open.cache_get("k").await.is_ok(),
        "fail_open cache_get must degrade to miss during Redis outage"
    );

    let err = closed
        .try_admit(key, 10, 0)
        .await
        .expect_err("fail_closed must return 503 during Redis outage");
    assert_eq!(err.status(), 503);
    let cache_err = closed
        .cache_get("k")
        .await
        .expect_err("fail_closed cache_get must return 503 during Redis outage");
    assert_eq!(cache_err.status(), 503);
}
