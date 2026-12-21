use super::{rt, TempDir};
use rrouter_store::{cache_key, Store};
use uuid::Uuid;

#[test]
fn response_cache_expires_lazily_and_evicts_the_oldest() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let key = cache_key("identical request");
        assert_eq!(s.cache_get(&key, 1_000).await.expect("empty"), None);

        s.cache_put(&key, r#"{"id":"a"}"#, 1_000, 1_100, 10)
            .await
            .expect("put");
        assert_eq!(
            s.cache_get(&key, 1_050).await.expect("hit"),
            Some(r#"{"id":"a"}"#.to_string())
        );
        let entries = s.cache_entries().await.expect("entries");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].hits, 1, "a served entry counts its hits");
        assert_eq!(entries[0].expires_at, 1_100);

        assert_eq!(s.cache_get(&key, 1_100).await.expect("expired"), None);
        assert!(
            s.cache_entries().await.expect("entries").is_empty(),
            "an expired read deletes the row"
        );

        for (i, payload) in ["a", "b", "c"].iter().enumerate() {
            s.cache_put(&cache_key(payload), payload, 2_000 + i as i64, 9_000, 2)
                .await
                .expect("put");
        }
        let keys: Vec<String> = s
            .cache_entries()
            .await
            .expect("entries")
            .into_iter()
            .map(|e| e.key)
            .collect();
        assert_eq!(
            keys,
            vec![cache_key("b"), cache_key("c")],
            "oldest created_at loses"
        );
        assert_eq!(
            s.cache_get(&cache_key("a"), 2_500).await.expect("evicted"),
            None
        );
    });
}

#[test]
fn response_cache_upsert_replaces_the_body_and_hits() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let key = cache_key("x");
        s.cache_put(&key, "one", 100, 9_000, 10)
            .await
            .expect("first");
        assert_eq!(
            s.cache_get(&key, 200).await.expect("read"),
            Some("one".into())
        );
        s.cache_put(&key, "two", 300, 9_000, 10)
            .await
            .expect("second");
        assert_eq!(
            s.cache_get(&key, 400).await.expect("read"),
            Some("two".into())
        );
        let entries = s.cache_entries().await.expect("entries");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].body, "two");
        assert_eq!(entries[0].hits, 1, "the counter restarts with the new body");
    });
}

#[test]
fn prune_expired_cache_drops_only_expired_rows() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        s.cache_put(&cache_key("expired"), "old", 100, 500, 10)
            .await
            .expect("put expired");
        s.cache_put(&cache_key("live"), "new", 100, 900, 10)
            .await
            .expect("put live");

        assert_eq!(s.prune_expired_cache(600).await.expect("prune"), 1);
        let keys: Vec<String> = s
            .cache_entries()
            .await
            .expect("entries")
            .into_iter()
            .map(|e| e.key)
            .collect();
        assert_eq!(keys, vec![cache_key("live")], "the unexpired row stays");
        assert_eq!(
            s.cache_get(&cache_key("live"), 600).await.expect("hit"),
            Some("new".to_string())
        );
        assert_eq!(
            s.prune_expired_cache(600).await.expect("second sweep"),
            0,
            "a repeated sweep deletes nothing"
        );
    });
}

#[allow(clippy::too_many_arguments)]
fn semantic_entry(
    embedding_model: &str,
    provider: &str,
    model: &str,
    scope_key: &str,
    constraint_hash: &str,
    prompt: &str,
    body: &str,
    now: i64,
) -> rrouter_store::SemanticCacheEntry {
    rrouter_store::SemanticCacheEntry {
        prompt_hash: rrouter_store::cache_key(prompt),
        embedding_model: embedding_model.to_string(),
        provider: provider.to_string(),
        model: model.to_string(),
        scope_key: scope_key.to_string(),
        constraint_hash: constraint_hash.to_string(),
        body_format: rrouter_store::SEMANTIC_BODY_FORMAT_CANONICAL.to_string(),
        embedding: vec![0, 0, 128, 63],
        body: body.to_string(),
        created_at: now,
        expires_at: now + 60,
    }
}

#[test]
fn semantic_cache_scan_is_scoped_and_expires() {
    let dir = TempDir::new("semantic-scope");
    let store = dir.store();
    let now = 1_700_000_000i64;
    let key_a = Uuid::new_v4().to_string();
    let key_b = Uuid::new_v4().to_string();
    rt().block_on(async {
        let empty_scope = rrouter_store::SemanticCacheScope {
            embedding_model: "text-embedding-3-small",
            provider: "openai",
            model: "gpt-4.1",
            scope_key: "",
            constraint_hash: "c1",
        };
        assert!(
            !store
                .semantic_cache_has_live(&empty_scope, now)
                .await
                .expect("live check"),
            "empty partition has no live rows"
        );
        store
            .semantic_cache_put(
                &semantic_entry(
                    "text-embedding-3-small",
                    "openai",
                    "gpt-4.1",
                    "",
                    "c1",
                    "hello",
                    "shared body",
                    now,
                ),
                100,
            )
            .await
            .expect("shared put");
        store
            .semantic_cache_put(
                &semantic_entry(
                    "text-embedding-3-small",
                    "openai",
                    "gpt-4.1",
                    &key_a,
                    "c1",
                    "hello",
                    "key a body",
                    now,
                ),
                100,
            )
            .await
            .expect("key a put");
        store
            .semantic_cache_put(
                &semantic_entry(
                    "text-embedding-3-small",
                    "openai",
                    "gpt-4.1",
                    &key_a,
                    "c2",
                    "hello",
                    "key a constraint 2",
                    now,
                ),
                100,
            )
            .await
            .expect("key a c2 put");
    });

    let scan = |embedding_model: &str,
                provider: &str,
                model: &str,
                scope_key: &str,
                constraint_hash: &str,
                at: i64| {
        let scope = rrouter_store::SemanticCacheScope {
            embedding_model,
            provider,
            model,
            scope_key,
            constraint_hash,
        };
        rt().block_on(store.semantic_cache_scan(&scope, at, 64))
            .expect("scan")
    };

    let has_live = |scope_key: &str, constraint_hash: &str, at: i64| {
        let scope = rrouter_store::SemanticCacheScope {
            embedding_model: "text-embedding-3-small",
            provider: "openai",
            model: "gpt-4.1",
            scope_key,
            constraint_hash,
        };
        rt().block_on(store.semantic_cache_has_live(&scope, at))
            .expect("has_live")
    };

    assert!(has_live("", "c1", now));
    assert!(has_live(&key_a, "c1", now));
    assert!(has_live(&key_a, "c2", now));
    assert!(!has_live(&key_b, "c1", now));
    assert!(!has_live(&key_a, "c3", now));
    assert!(!has_live("", "c1", now + 61));

    let shared = scan("text-embedding-3-small", "openai", "gpt-4.1", "", "c1", now);
    assert_eq!(shared.len(), 1);
    let shared_hit = rt()
        .block_on(store.semantic_cache_claim_hit(shared[0].id, now))
        .expect("claim shared")
        .expect("hit");
    assert_eq!(shared_hit.body, "shared body");
    assert_eq!(
        shared_hit.body_format,
        rrouter_store::SEMANTIC_BODY_FORMAT_CANONICAL
    );
    let expired_claim = rt()
        .block_on(store.semantic_cache_claim_hit(shared[0].id, now + 61))
        .expect("claim expired");
    assert_eq!(expired_claim, None, "expired row cannot be claimed");
    let missing_claim = rt()
        .block_on(store.semantic_cache_claim_hit(999_999, now))
        .expect("claim missing");
    assert_eq!(missing_claim, None, "missing row returns None");

    let key_a_rows = scan(
        "text-embedding-3-small",
        "openai",
        "gpt-4.1",
        &key_a,
        "c1",
        now,
    );
    assert_eq!(key_a_rows.len(), 1, "key a sees only its c1 row");
    let key_a_hit = rt()
        .block_on(store.semantic_cache_claim_hit(key_a_rows[0].id, now))
        .expect("claim key a")
        .expect("hit");
    assert_eq!(key_a_hit.body, "key a body");

    let key_a_c2 = scan(
        "text-embedding-3-small",
        "openai",
        "gpt-4.1",
        &key_a,
        "c2",
        now,
    );
    assert_eq!(key_a_c2.len(), 1, "key a sees its c2 row separately");
    let key_a_c2_hit = rt()
        .block_on(store.semantic_cache_claim_hit(key_a_c2[0].id, now))
        .expect("claim key a c2")
        .expect("hit");
    assert_eq!(key_a_c2_hit.body, "key a constraint 2");

    assert!(
        scan(
            "text-embedding-3-small",
            "openai",
            "gpt-4.1",
            &key_b,
            "c1",
            now
        )
        .is_empty(),
        "key b never sees key a rows"
    );
    assert!(
        scan("text-embedding-3-large", "openai", "gpt-4.1", "", "c1", now).is_empty(),
        "a different embedding model is a different vector space"
    );
    assert!(scan(
        "text-embedding-3-small",
        "together",
        "gpt-4.1",
        "",
        "c1",
        now
    )
    .is_empty());
    assert!(scan("text-embedding-3-small", "openai", "gpt-4o", "", "c1", now).is_empty());
    assert!(
        scan(
            "text-embedding-3-small",
            "openai",
            "gpt-4.1",
            "",
            "c1",
            now + 61
        )
        .is_empty(),
        "an expired row never wins a scan"
    );
}

#[test]
fn semantic_cache_refreshes_and_prunes_expired_rows() {
    let dir = TempDir::new("semantic-prune");
    let store = dir.store();
    let now = 1_700_000_000i64;
    rt().block_on(async {
        store
            .semantic_cache_put(
                &semantic_entry(
                    "text-embedding-3-small",
                    "openai",
                    "gpt-4.1",
                    "",
                    "c1",
                    "hello",
                    "first",
                    now,
                ),
                100,
            )
            .await
            .expect("first");
        store
            .semantic_cache_put(
                &semantic_entry(
                    "text-embedding-3-small",
                    "openai",
                    "gpt-4.1",
                    "",
                    "c1",
                    "hello",
                    "second",
                    now,
                ),
                100,
            )
            .await
            .expect("refresh");
        assert_eq!(
            store.semantic_cache_entries().await.expect("entries").len(),
            1,
            "one row per prompt and scope"
        );
        let scope = rrouter_store::SemanticCacheScope {
            embedding_model: "text-embedding-3-small",
            provider: "openai",
            model: "gpt-4.1",
            scope_key: "",
            constraint_hash: "c1",
        };
        let row = store
            .semantic_cache_scan(&scope, now, 8)
            .await
            .expect("scan");
        let hit = store
            .semantic_cache_claim_hit(row[0].id, now)
            .await
            .expect("claim")
            .expect("hit");
        assert_eq!(hit.body, "second", "the latest response wins");

        store.prune_expired_cache(now + 61).await.expect("prune");
        assert!(
            store
                .semantic_cache_entries()
                .await
                .expect("entries")
                .is_empty(),
            "the sweep drops expired semantic rows"
        );
    });
}

#[test]
fn semantic_cache_scan_uses_index_without_temp_btree() {
    let dir = TempDir::new("semantic-eqp");
    let _store = dir.store();
    let conn = rusqlite::Connection::open(dir.db()).expect("open db");
    let explain = |sql: &str| -> Vec<String> {
        let mut stmt = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .expect("prepare explain");
        stmt.query_map([], |r| r.get::<_, String>(3))
            .expect("query explain")
            .map(|r| r.expect("row"))
            .collect()
    };

    let scan_plan = explain(
        "SELECT id, embedding FROM semantic_cache \
         WHERE embedding_model = 'text-embedding-3-small' AND provider = 'openai' \
           AND model = 'gpt-4.1' AND scope_key = '' AND constraint_hash = 'c1' \
           AND expires_at > 1700000000 \
         ORDER BY id DESC LIMIT 512",
    );
    assert!(
        scan_plan
            .iter()
            .any(|detail| detail.contains("idx_semantic_cache_scan")),
        "expected scan to use idx_semantic_cache_scan, got: {scan_plan:?}"
    );
    assert!(
        !scan_plan
            .iter()
            .any(|detail| detail.contains("TEMP B-TREE FOR ORDER BY")),
        "expected scan to avoid TEMP B-TREE FOR ORDER BY, got: {scan_plan:?}"
    );

    let expire_plan = explain("DELETE FROM semantic_cache WHERE expires_at <= 1700000000");
    assert!(
        expire_plan
            .iter()
            .any(|detail| detail.contains("idx_semantic_cache_expires")),
        "expected expiry delete to use idx_semantic_cache_expires, got: {expire_plan:?}"
    );

    let fifo_plan = explain(
        "DELETE FROM semantic_cache WHERE id IN ( \
         SELECT id FROM semantic_cache ORDER BY created_at ASC, id ASC LIMIT 5)",
    );
    assert!(
        fifo_plan
            .iter()
            .any(|detail| detail.contains("idx_semantic_cache_fifo")),
        "expected fifo eviction to use idx_semantic_cache_fifo, got: {fifo_plan:?}"
    );
    assert!(
        !fifo_plan
            .iter()
            .any(|detail| detail.contains("TEMP B-TREE FOR ORDER BY")),
        "expected fifo eviction to avoid TEMP B-TREE FOR ORDER BY, got: {fifo_plan:?}"
    );
}

#[test]
fn semantic_cache_evicts_over_the_entry_cap() {
    let dir = TempDir::new("semantic-cap");
    let store = dir.store();
    let now = 1_700_000_000i64;
    rt().block_on(async {
        for (index, prompt) in ["one", "two", "three"].iter().enumerate() {
            store
                .semantic_cache_put(
                    &semantic_entry(
                        "text-embedding-3-small",
                        "openai",
                        "gpt-4.1",
                        "",
                        "c1",
                        prompt,
                        &format!("body {index}"),
                        now + index as i64,
                    ),
                    2,
                )
                .await
                .expect("put");
        }
        let entries = store.semantic_cache_entries().await.expect("entries");
        assert_eq!(entries.len(), 2, "the cap is enforced on write");
    });
}
