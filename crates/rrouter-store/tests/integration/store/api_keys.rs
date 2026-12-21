use super::{contains, query, rt, TempDir};
use rrouter_store::{ApiKey, ApiKeyPatch, KeyModel, KeyScope, Store, UsageRecord, API_KEY_PREFIX};
use uuid::Uuid;

#[test]
fn api_key_lifecycle_and_no_plaintext_in_db_file() {
    let dir = TempDir::new("apikey");
    let store = dir.store();

    let (plain, key) = rt()
        .block_on(store.create_api_key(Some("cli")))
        .expect("create key");
    assert!(plain.starts_with(API_KEY_PREFIX), "prefix: {plain}");
    assert_eq!(plain.len(), API_KEY_PREFIX.len() + 32);
    assert!(plain[API_KEY_PREFIX.len()..]
        .bytes()
        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    assert_eq!(key.key_hash.len(), 64, "SHA-256 hex is 64 chars");
    assert_eq!(key.name.as_deref(), Some("cli"));

    let hit = rt().block_on(store.verify_api_key(&plain)).expect("verify");
    assert_eq!(hit.as_ref().map(|k| k.id), Some(key.id));
    assert_eq!(
        rt().block_on(store.verify_api_key("sk-rr-00000000000000000000000000000000"))
            .expect("verify miss"),
        None
    );
    assert_eq!(
        rt().block_on(store.verify_api_key("")).expect("empty"),
        None
    );

    let (plain2, key2) = rt().block_on(store.create_api_key(None)).expect("create");
    assert_ne!(plain, plain2);
    let listed: Vec<ApiKey> = rt().block_on(store.list_api_keys()).expect("list");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[1].id, key2.id);
    assert_eq!(rt().block_on(store.count_api_keys()).expect("count"), 2);

    assert!(rt().block_on(store.delete_api_key(key.id)).expect("delete"));
    assert!(!rt()
        .block_on(store.delete_api_key(key.id))
        .expect("re-delete"));
    assert_eq!(
        rt().block_on(store.verify_api_key(&plain)).expect("verify"),
        None
    );
    assert_eq!(rt().block_on(store.count_api_keys()).expect("count"), 1);

    drop(store);
    let bytes = std::fs::read(dir.db()).expect("read db file");
    assert!(
        !contains(&bytes, plain.as_bytes()),
        "plaintext key in DB file"
    );
    assert!(
        !contains(&bytes, plain2.as_bytes()),
        "plaintext key in DB file"
    );
    assert!(
        contains(&bytes, key.key_hash.as_bytes()),
        "hash should be stored"
    );
}

#[test]
fn api_key_name_can_be_renamed_trimmed_and_cleared() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let (_, key) = s.create_api_key(Some("laptop")).await.expect("key");
        let renamed = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    name: Some(Some("  production key  ".into())),
                    ..Default::default()
                },
            )
            .await
            .expect("rename")
            .expect("exists");
        assert_eq!(renamed.name.as_deref(), Some("production key"));
        assert_eq!(renamed.rpm, key.rpm, "other fields are untouched");

        let cleared = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    name: Some(None),
                    ..Default::default()
                },
            )
            .await
            .expect("clear")
            .expect("exists");
        assert_eq!(cleared.name, None);

        let named = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    name: Some(Some("edge".into())),
                    ..Default::default()
                },
            )
            .await
            .expect("rename")
            .expect("exists");
        assert_eq!(named.name.as_deref(), Some("edge"));
        let blanked = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    name: Some(Some("   ".into())),
                    ..Default::default()
                },
            )
            .await
            .expect("blank")
            .expect("exists");
        assert_eq!(blanked.name, None, "whitespace only clears the name");

        let error = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    name: Some(Some("x".repeat(rrouter_store::MAX_API_KEY_NAME + 1))),
                    ..Default::default()
                },
            )
            .await
            .expect_err("overlong name");
        assert_eq!(error.status(), 400, "{error}");
        assert_eq!(
            s.get_api_key(key.id)
                .await
                .expect("get")
                .expect("exists")
                .name,
            None,
            "a refused patch writes nothing"
        );
    });
}

#[test]
fn api_key_limits_default_then_patch_merges_and_clears() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let (plain, key) = s.create_api_key(Some("laptop")).await.expect("create");
        assert_eq!((key.rpm, key.tpm, key.budget_tokens), (0, 0, 0));
        assert_eq!(key.allowed_models, None);
        assert_eq!(key.expires_at, None);
        assert!(key.is_active);
        assert_eq!(s.api_key_spend(key.id, None).await.expect("spend"), 0);

        let patched = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    rpm: Some(60),
                    ..Default::default()
                },
            )
            .await
            .expect("patch")
            .expect("exists");
        assert_eq!(patched.rpm, 60);
        assert_eq!(patched.tpm, 0);
        assert_eq!(patched.name.as_deref(), Some("laptop"));

        let patched = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    tpm: Some(90_000),
                    budget_tokens: Some(5_000_000),
                    allowed_models: Some(Some(
                        vec!["claude/claude-haiku-4-5-20251001".to_string()],
                    )),
                    expires_at: Some(Some(1_800_000_000)),
                    ..Default::default()
                },
            )
            .await
            .expect("patch")
            .expect("exists");
        assert_eq!(patched.tpm, 90_000);
        assert_eq!(patched.budget_tokens, 5_000_000);
        assert_eq!(
            patched.allowed_models,
            Some(vec!["claude/claude-haiku-4-5-20251001".to_string()])
        );
        assert_eq!(patched.expires_at, Some(1_800_000_000));
        assert_eq!(patched.rpm, 60, "the earlier patch survived");

        assert_eq!(
            s.list_api_keys().await.expect("list"),
            vec![patched.clone()]
        );

        let cleared = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    allowed_models: Some(None),
                    expires_at: Some(None),
                    ..Default::default()
                },
            )
            .await
            .expect("clear")
            .expect("exists");
        assert_eq!(cleared.allowed_models, None);
        assert_eq!(cleared.expires_at, None);
        assert_eq!(cleared.tpm, 90_000, "clearing did not touch other fields");

        let off = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    is_active: Some(false),
                    ..Default::default()
                },
            )
            .await
            .expect("disable")
            .expect("exists");
        assert!(!off.is_active);
        let found = s
            .verify_api_key(&plain)
            .await
            .expect("verify")
            .expect("a disabled key is still a known key");
        assert!(!found.is_active);

        assert!(
            s.update_api_key(Uuid::new_v4(), &ApiKeyPatch::default())
                .await
                .expect("unknown")
                .is_none(),
            "patching a missing key reports it, it does not create it"
        );
    });
}

#[test]
fn api_key_scope_defaults_to_inference_and_patches_round_trip() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let (plain, key) = s.create_api_key(Some("dash")).await.expect("create");
        assert_eq!(
            key.scope,
            KeyScope::Inference,
            "a new key may spend, not administer"
        );
        assert_eq!(
            s.verify_api_key(&plain)
                .await
                .expect("verify")
                .expect("known")
                .scope,
            KeyScope::Inference
        );

        let admin = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    scope: Some(KeyScope::Admin),
                    ..Default::default()
                },
            )
            .await
            .expect("patch")
            .expect("exists");
        assert_eq!(admin.scope, KeyScope::Admin);
        assert_eq!(
            admin.name.as_deref(),
            Some("dash"),
            "the scope patch touched nothing else"
        );
        assert_eq!(
            s.verify_api_key(&plain)
                .await
                .expect("verify")
                .expect("known")
                .scope,
            KeyScope::Admin
        );
        assert_eq!(s.list_api_keys().await.expect("list"), vec![admin.clone()]);

        let back = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    scope: Some(KeyScope::Inference),
                    ..Default::default()
                },
            )
            .await
            .expect("patch")
            .expect("exists");
        assert_eq!(back.scope, KeyScope::Inference);
        assert_eq!(back.rpm, 0, "and the rest of the row is still untouched");
    });
}

#[test]
fn an_unknown_stored_scope_reads_as_inference() {
    assert_eq!(KeyScope::parse("root"), None, "client input is strict");
    assert_eq!(
        KeyScope::from_stored("root"),
        KeyScope::Inference,
        "a stored value from a newer build narrows to inference"
    );
    assert_eq!(KeyScope::parse("admin"), Some(KeyScope::Admin));

    let dir = TempDir::new("scope");
    let store = dir.store();
    let (_, key) = rt()
        .block_on(store.create_api_key(Some("legacy")))
        .expect("create");
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("open raw");
        conn.execute(
            "UPDATE api_keys SET scope = 'root' WHERE id = ?1",
            [key.id.to_string()],
        )
        .expect("write an unknown scope");
    }
    let read = rt()
        .block_on(store.get_api_key(key.id))
        .expect("read")
        .expect("exists");
    assert_eq!(read.scope, KeyScope::Inference);
}

#[test]
fn spent_tokens_sums_only_that_key() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let (_, a) = s.create_api_key(Some("a")).await.expect("a");
        let (_, b) = s.create_api_key(Some("b")).await.expect("b");
        let rec = |key: Option<Uuid>, ts: i64, inp: u32, out: u32, cr: u32, cw: u32| UsageRecord {
            id: None,
            ts,
            request_id: Some(Uuid::new_v4()),
            trace_id: None,
            provider: "claude".to_string(),
            model: "haiku".to_string(),
            connection_id: None,
            endpoint: Some("/v1/messages".to_string()),
            key_id: key,
            cost_micros: 0,
            input_tokens: inp,
            output_tokens: out,
            cache_read_tokens: cr,
            cache_write_tokens: cw,
            latency_ms: 1,
            ttft_ms: 0,
            upstream_ms: 0,
            status: 200,
            streamed: false,
            error: None,
            finish_reason: None,
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            end_user: None,
            tag: None,
            requested_model: None,
            fallback_reason: None,
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        };
        s.record_usage(&rec(Some(a.id), 100, 60, 10, 5, 5))
            .await
            .expect("a1");
        s.record_usage(&rec(Some(a.id), 200, 40, 10, 0, 0))
            .await
            .expect("a2");
        s.record_usage(&rec(Some(b.id), 300, 7, 0, 0, 0))
            .await
            .expect("b1");
        s.record_usage(&rec(None, 400, 99, 0, 0, 0))
            .await
            .expect("anon");

        assert_eq!(s.api_key_spend(a.id, None).await.expect("a spend"), 130);
        assert_eq!(s.api_key_spend(b.id, None).await.expect("b spend"), 7);
        assert_eq!(
            s.api_key_spend(Uuid::new_v4(), None).await.expect("none"),
            0
        );

        let all = s.api_key_spend_all(None).await.expect("all");
        assert_eq!(all.get(&a.id).copied(), Some(130));
        assert_eq!(all.get(&b.id).copied(), Some(7));
        assert_eq!(all.len(), 2, "anonymous rows belong to no key");

        let recent = s.recent_usage(&query(10)).await.expect("recent");
        assert_eq!(recent[0].key_id, None, "newest row is the anonymous one");
        assert!(recent.iter().any(|r| r.key_id == Some(a.id)));
        assert!(recent.iter().any(|r| r.key_id == Some(b.id)));
    });
}

#[test]
fn cost_micros_round_trips_and_sums_per_key() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let (_, a) = s.create_api_key(Some("a")).await.expect("a");
        let (_, b) = s.create_api_key(Some("b")).await.expect("b");
        let rec = |key: Option<Uuid>, cost: u64| UsageRecord {
            id: None,
            ts: 1_700_000_000,
            request_id: Some(Uuid::new_v4()),
            trace_id: None,
            provider: "claude".to_string(),
            model: "haiku".to_string(),
            connection_id: None,
            endpoint: Some("/v1/messages".to_string()),
            key_id: key,
            cost_micros: cost,
            input_tokens: 1,
            output_tokens: 1,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 1,
            ttft_ms: 0,
            upstream_ms: 0,
            status: 200,
            streamed: false,
            error: None,
            finish_reason: None,
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            end_user: None,
            tag: None,
            requested_model: None,
            fallback_reason: None,
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        };
        s.record_usage(&rec(Some(a.id), 1_250)).await.expect("a1");
        s.record_usage(&rec(Some(a.id), 3_000)).await.expect("a2");
        s.record_usage(&rec(Some(b.id), 500)).await.expect("b1");
        s.record_usage(&rec(None, 9_999)).await.expect("anon");

        assert_eq!(s.api_key_cost_spend(a.id, None).await.expect("a"), 4_250);
        assert_eq!(s.api_key_cost_spend(b.id, None).await.expect("b"), 500);
        assert_eq!(
            s.api_key_cost_spend(Uuid::new_v4(), None)
                .await
                .expect("unknown"),
            0,
            "a key with no rows has spent nothing"
        );

        let all = s.api_key_cost_spend_all(None).await.expect("all");
        assert_eq!(all.get(&a.id).copied(), Some(4_250));
        assert_eq!(all.get(&b.id).copied(), Some(500));
        assert_eq!(all.len(), 2, "anonymous rows belong to no key");

        let recent = s.recent_usage(&query(10)).await.expect("recent");
        assert_eq!(recent[0].cost_micros, 9_999);
        assert!(recent.iter().any(|r| r.cost_micros == 3_000));
    });
}

#[test]
fn key_models_replace_whole_map_and_reject_duplicates() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let (_, key) = store.create_api_key(Some("laptop")).await.expect("key");
        let haiku = KeyModel {
            from: "default".into(),
            to: "claude/claude-haiku-4-5-20251001".into(),
        };
        let sonnet = KeyModel {
            from: "smart".into(),
            to: "claude/claude-sonnet-4-5".into(),
        };
        assert!(store
            .replace_key_models(key.id, &[haiku.clone(), sonnet.clone()])
            .await
            .expect("put"));

        assert_eq!(
            store.key_models(key.id).await.expect("models"),
            vec![haiku.clone(), sonnet]
        );
        assert_eq!(
            store
                .key_model_target(key.id, "default")
                .await
                .expect("target")
                .as_deref(),
            Some("claude/claude-haiku-4-5-20251001")
        );
        assert_eq!(
            store
                .key_model_target(key.id, "unmapped")
                .await
                .expect("target"),
            None
        );

        let only = KeyModel {
            from: "default".into(),
            to: "openai/gpt-5".into(),
        };
        store
            .replace_key_models(key.id, std::slice::from_ref(&only))
            .await
            .expect("replace");
        assert_eq!(store.key_models(key.id).await.expect("models"), vec![only]);
        let all = store.key_models_all().await.expect("all");
        assert_eq!(all.get(&key.id).map(Vec::len), Some(1));

        store.replace_key_models(key.id, &[]).await.expect("clear");
        assert!(store.key_models(key.id).await.expect("models").is_empty());

        store
            .replace_key_models(key.id, std::slice::from_ref(&haiku))
            .await
            .expect("put");
        assert!(
            store
                .replace_key_models(key.id, &[haiku.clone(), haiku])
                .await
                .is_err(),
            "one key cannot map the same client model twice"
        );
        assert_eq!(store.key_models(key.id).await.expect("models").len(), 1);

        assert!(
            !store
                .replace_key_models(
                    Uuid::new_v4(),
                    &[KeyModel {
                        from: "a".into(),
                        to: "openai/gpt-5".into()
                    }]
                )
                .await
                .expect("unknown key"),
            "an unknown key is reported, not created"
        );

        assert!(store.delete_api_key(key.id).await.expect("delete key"));
        assert!(store.key_models_all().await.expect("all").is_empty());
    });
}

#[test]
fn api_key_last_used_stamps_at_most_once_per_minute() {
    let store = Store::open_in_memory().expect("mem");
    let (_plain, key) = rt()
        .block_on(store.create_api_key(Some("cli")))
        .expect("create key");
    assert_eq!(key.last_used_at, 0, "a fresh key was never used");

    let stamped = |s: &Store| {
        rt().block_on(s.list_api_keys())
            .expect("list")
            .into_iter()
            .find(|k| k.id == key.id)
            .expect("key row")
            .last_used_at
    };

    assert!(
        rt().block_on(store.touch_api_key_last_used(key.id, 1_000))
            .expect("first stamp"),
        "zero means never, so the first use always writes"
    );
    assert_eq!(stamped(&store), 1_000);

    assert!(
        !rt()
            .block_on(store.touch_api_key_last_used(key.id, 1_030))
            .expect("throttled"),
        "a second stamp 30 s later must not write"
    );
    assert_eq!(stamped(&store), 1_000);

    assert!(
        rt().block_on(store.touch_api_key_last_used(key.id, 1_060))
            .expect("after floor"),
        "60 s after the last stamp writes"
    );
    assert_eq!(stamped(&store), 1_060);

    let seen = rt()
        .block_on(store.verify_api_key(&_plain))
        .expect("verify")
        .expect("known key");
    assert_eq!(seen.last_used_at, 1_060);
}
