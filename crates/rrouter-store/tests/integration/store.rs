use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::LazyLock;

use rrouter_store::{
    cache_key, window_start, AccountQuota, ApiKey, ApiKeyPatch, AttemptRecord, BudgetWindow,
    ComboStrategy, ConnectionScope, Credentials, Guardrails, KeyModel, KeyScope, ModelRow,
    ProviderProfile, QuotaPing, QuotaPingMode, StatusFilter, Store, UsageQuery, UsageRecord,
    API_KEY_PREFIX, KEY_FILE_NAME, MAX_CONNECTION_NAME,
};
use tokio::runtime::Runtime;
use uuid::Uuid;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("rrouter-store-{tag}-{}-{n}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn db(&self) -> PathBuf {
        self.0.join("rrouter.db")
    }

    fn store(&self) -> Store {
        Store::open(&self.db(), None).expect("open store")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

static RT: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("runtime")
});

fn rt() -> &'static Runtime {
    &RT
}

fn seed_legacy_named_rows(dir: &TempDir) {
    let conn = rusqlite::Connection::open(dir.db()).expect("create");
    conn.execute_batch(
        "CREATE TABLE combos ( \
           id TEXT PRIMARY KEY, name TEXT UNIQUE NOT NULL, models TEXT NOT NULL, \
           created_at INTEGER NOT NULL); \
         CREATE TABLE model_aliases (alias TEXT PRIMARY KEY, target TEXT NOT NULL); \
         CREATE TABLE usage ( \
           id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL, provider TEXT NOT NULL, \
           model TEXT NOT NULL, status INTEGER NOT NULL); \
         CREATE INDEX idx_usage_ts ON usage(ts DESC); \
         INSERT INTO combos (id, name, models, created_at) \
         VALUES ('6f2b1c00-0000-4000-8000-000000000001', 'Main Combo', '[\"fast\"]', 0); \
         INSERT INTO model_aliases (alias, target) VALUES ('Fast Path', 'openai/gpt-4.1'); \
         INSERT INTO usage (ts, provider, model, status) VALUES (1, '', 'fast', 200); \
         ALTER TABLE usage ADD COLUMN connection_id TEXT; \
         CREATE INDEX idx_usage_connection_ts ON usage(connection_id, ts);",
    )
    .expect("seed legacy rows");
}

fn creds(token: &str) -> Credentials {
    Credentials {
        access_token: Some(token.to_string()),
        ..Credentials::default()
    }
}

#[test]
fn combo_strategies_validate_and_round_robin_is_durable() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let models = vec![
            "openai/gpt-4.1".to_string(),
            "claude/claude-sonnet-4-5".to_string(),
        ];
        let smart = s
            .upsert_combo_with(
                "smart",
                &models,
                ComboStrategy::Smart,
                Some("openai/gpt-4.1"),
            )
            .await
            .expect("smart");
        assert_eq!(smart.strategy, ComboStrategy::Smart);
        assert_eq!(smart.router_model.as_deref(), Some("openai/gpt-4.1"));
        assert_eq!(smart.cursor, 0);
        assert_eq!(
            s.get_combo("smart").await.expect("get").expect("some"),
            smart
        );

        let round = s
            .upsert_combo_with(
                "rr",
                &models,
                ComboStrategy::RoundRobin,
                Some("openai/gpt-4.1"),
            )
            .await
            .expect("rr");
        assert_eq!(round.strategy, ComboStrategy::RoundRobin);
        assert_eq!(round.router_model, None);

        for (name, router) in [
            ("needs-router", None),
            ("self", Some("self")),
            ("smart", Some("rr")),
        ] {
            let error = s
                .upsert_combo_with(name, &models, ComboStrategy::Smart, router)
                .await
                .expect_err("invalid smart combo");
            assert_eq!(error.status(), 400, "{name}: {error}");
        }
        s.upsert_alias("alias-to-combo", "rr").await.expect("alias");
        assert!(s
            .upsert_combo_with(
                "smart-alias",
                &models,
                ComboStrategy::Smart,
                Some("alias-to-combo")
            )
            .await
            .is_err());
        assert!(s
            .upsert_combo_with(
                "smart-prefix",
                &models,
                ComboStrategy::Smart,
                Some("combo:anything")
            )
            .await
            .is_err());

        s.upsert_combo_with("rotate", &models, ComboStrategy::RoundRobin, None)
            .await
            .expect("rotate");
        let starts: Vec<usize> = vec![
            s.next_combo_start("rotate")
                .await
                .expect("a")
                .expect("some"),
            s.next_combo_start("rotate")
                .await
                .expect("b")
                .expect("some"),
            s.next_combo_start("rotate")
                .await
                .expect("c")
                .expect("some"),
            s.next_combo_start("rotate")
                .await
                .expect("d")
                .expect("some"),
        ];
        assert_eq!(starts, vec![0, 1, 0, 1]);
        assert_eq!(
            s.get_combo("rotate")
                .await
                .expect("get")
                .expect("some")
                .cursor,
            0,
            "two steps around a two-model list returns the cursor to zero"
        );
        assert_eq!(s.next_combo_start("missing").await.expect("none"), None);
    });
}

#[test]
fn combo_cursor_survives_a_restart_and_concurrent_starts_do_not_collide() {
    let dir = TempDir::new("combo-cursor");
    {
        let store = dir.store();
        let models = vec![
            "a/one".to_string(),
            "b/two".to_string(),
            "c/three".to_string(),
        ];
        rt().block_on(async {
            store
                .upsert_combo_with("rr", &models, ComboStrategy::RoundRobin, None)
                .await
                .expect("combo");
            assert_eq!(store.next_combo_start("rr").await.expect("first"), Some(0));

            let mut handles = Vec::new();
            for _ in 0..12 {
                let store = store.clone();
                handles.push(tokio::spawn(async move {
                    store
                        .next_combo_start("rr")
                        .await
                        .expect("start")
                        .expect("some")
                }));
            }
            let mut starts = Vec::new();
            for handle in handles {
                starts.push(handle.await.expect("join"));
            }
            starts.sort_unstable();
            assert_eq!(
                starts,
                vec![0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2],
                "one durable slot per request"
            );
        });
    }
    let store = dir.store();
    let next = rt()
        .block_on(store.next_combo_start("rr"))
        .expect("persisted cursor");
    assert_eq!(
        next,
        Some(1),
        "the cursor continues after a reopen: one previous call plus 12 concurrent ones"
    );
}

const UNDO_AFTER_V24: &str = "\
    DROP TABLE IF EXISTS quota_ping_samples; \
    DROP TABLE IF EXISTS quota_pings; \
    DROP TABLE IF EXISTS model_preferences; \
    DROP TABLE IF EXISTS user_model_preferences; \
    DROP TABLE IF EXISTS model_preset_versions; DROP TABLE IF EXISTS model_presets; \
    DROP TABLE IF EXISTS semantic_cache; \
    DROP TABLE IF EXISTS eval_results; DROP TABLE IF EXISTS eval_runs; \
    DROP TABLE IF EXISTS eval_cases; DROP TABLE IF EXISTS eval_suites; \
    DROP TABLE IF EXISTS events_outbox; DROP TABLE IF EXISTS webhook_endpoints; \
    DROP INDEX IF EXISTS idx_usage_trace; ALTER TABLE usage DROP COLUMN trace_id; \
    DROP INDEX IF EXISTS idx_usage_session_ts; DROP INDEX IF EXISTS idx_usage_end_user_ts; DROP INDEX IF EXISTS idx_usage_tag_ts; \
    ALTER TABLE usage DROP COLUMN end_user; ALTER TABLE usage DROP COLUMN tag; \
    ALTER TABLE usage DROP COLUMN requested_model; ALTER TABLE usage DROP COLUMN finish_reason; \
    ALTER TABLE usage DROP COLUMN reasoning_effort; ALTER TABLE usage DROP COLUMN reasoning_tokens; \
    ALTER TABLE usage DROP COLUMN session_id; ALTER TABLE usage DROP COLUMN fallback_reason; \
    ALTER TABLE usage DROP COLUMN unrouted_reason; \
    ALTER TABLE usage DROP COLUMN resolved_ref; \
    ALTER TABLE usage DROP COLUMN route_trail; \
    DROP INDEX IF EXISTS idx_connections_team; \
    ALTER TABLE connections DROP COLUMN refusal; \
    ALTER TABLE connections DROP COLUMN owner_user_id; \
    ALTER TABLE connections DROP COLUMN team_id; \
    ALTER TABLE user_sessions DROP COLUMN user_agent; \
    ALTER TABLE user_sessions DROP COLUMN ip; \
    ALTER TABLE api_keys DROP COLUMN last_used_at; ALTER TABLE api_keys DROP COLUMN default_group; \
    ALTER TABLE combos DROP COLUMN strategy; \
    ALTER TABLE combos DROP COLUMN router_model; \
    ALTER TABLE combos DROP COLUMN cursor; \
    ALTER TABLE combos DROP COLUMN tier; \
    ALTER TABLE combos DROP COLUMN legacy_names; \
    ALTER TABLE model_aliases DROP COLUMN legacy_names; \
    ALTER TABLE usage DROP COLUMN legacy_names; \
    ALTER TABLE teams DROP COLUMN allowed_models; ";

fn rewind_past_v24(conn: &rusqlite::Connection) {
    conn.execute_batch(UNDO_AFTER_V24)
        .expect("strip post-v24 schema");
}

#[test]
fn encryption_roundtrip_distinct_ciphertexts_and_tamper_error() {
    let dir = TempDir::new("tamper");
    let store = dir.store();

    let c = rt()
        .block_on(store.create_connection("claude", "oauth", creds("tok-A"), None))
        .expect("create");
    let got = rt()
        .block_on(store.get_connection(c.id))
        .expect("get")
        .expect("row");
    assert_eq!(got.credentials.access_token.as_deref(), Some("tok-A"));

    let blob_a = read_blob(&dir.db(), c.id);
    rt().block_on(store.merge_credentials(c.id, creds("tok-A")))
        .expect("merge");
    let blob_b = read_blob(&dir.db(), c.id);
    assert_eq!(blob_a.len(), blob_b.len(), "same plaintext length");
    assert_ne!(blob_a, blob_b, "two encryptions of one value must differ");

    flip_last_byte(&dir.db(), c.id);
    let err = rt().block_on(store.get_connection(c.id));
    assert!(err.is_err(), "tampered blob must error, got {err:?}");
    assert!(rt().block_on(store.list_connections(None)).is_err());
}

#[test]
fn key_file_is_0600_and_reused_across_opens() {
    let dir = TempDir::new("keyfile");
    {
        let s = dir.store();
        rt().block_on(s.create_connection("openai", "apikey", creds("tok"), None))
            .expect("create");
    }
    let key_path = dir.path().join(KEY_FILE_NAME);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key_path)
            .expect("stat key")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "key file must be created 0600");
    }
    let first = std::fs::read(&key_path).expect("read key");
    assert_eq!(first.len(), 32, "key file holds 32 raw bytes");

    {
        let s = dir.store();
        let n = rt().block_on(s.count_api_keys()).expect("count");
        assert_eq!(n, 0);
        rt().block_on(s.create_connection("openai", "apikey", creds("tok2"), None))
            .expect("create");
    }
    assert_eq!(
        std::fs::read(&key_path).expect("reread"),
        first,
        "key reused"
    );

    let bad = Store::open(&dir.db(), Some("abc123".to_string()));
    match bad {
        Err(e) => assert!(e.to_string().contains("master key"), "unexpected: {e}"),
        Ok(_) => panic!("short hex master key must be rejected"),
    }
    let hexkey = "11".repeat(32);
    let alt = TempDir::new("hexkey");
    Store::open(&alt.db(), Some(hexkey.clone())).expect("hex key");
    assert!(!alt.path().join(KEY_FILE_NAME).exists());
    let s = Store::open(&alt.db(), Some(hexkey)).expect("reopen");
    assert!(rt().block_on(s.list_connections(None)).is_ok());
}

#[test]
fn concurrent_merges_do_not_lose_updates() {
    let dir = TempDir::new("merge");
    let store = dir.store();
    let c = rt()
        .block_on(store.create_connection("claude", "oauth", Credentials::default(), None))
        .expect("create");
    let id = c.id;
    let store = &store;

    let expected_extra: Vec<String> = (9..20).map(|n| format!("field_{n}")).collect();
    rt().block_on(async {
        let setter = |i: usize, s: Store| async move {
            let mut patch = Credentials::default();
            match i {
                0 => patch.access_token = Some("AT".into()),
                1 => patch.refresh_token = Some("RT".into()),
                2 => patch.api_key = Some("AK".into()),
                3 => patch.id_token = Some("ID".into()),
                4 => patch.expires_at = Some(1_700_000_000),
                5 => patch.copilot_token = Some("CP".into()),
                6 => patch.copilot_expires_at = Some(1_700_000_100),
                7 => patch.account_label = Some("a@b.c".into()),
                8 => patch.base_url_override = Some("http://127.0.0.1:11434".into()),
                n => {
                    patch
                        .extra
                        .insert(format!("field_{n}"), serde_json::json!(n));
                }
            }
            s.merge_credentials(id, patch).await
        };

        let mut handles = Vec::with_capacity(20);
        for i in 0..20 {
            let s = store.clone();
            handles.push(tokio::spawn(setter(i, s)));
        }
        for h in handles {
            h.await.expect("task join").expect("merge");
        }
    });

    let final_row = rt()
        .block_on(store.get_connection(id))
        .expect("get")
        .expect("row");
    let k = &final_row.credentials;
    assert_eq!(k.access_token.as_deref(), Some("AT"));
    assert_eq!(k.refresh_token.as_deref(), Some("RT"));
    assert_eq!(k.api_key.as_deref(), Some("AK"));
    assert_eq!(k.id_token.as_deref(), Some("ID"));
    assert_eq!(k.expires_at, Some(1_700_000_000));
    assert_eq!(k.copilot_token.as_deref(), Some("CP"));
    assert_eq!(k.copilot_expires_at, Some(1_700_000_100));
    assert_eq!(k.account_label.as_deref(), Some("a@b.c"));
    assert_eq!(
        k.base_url_override.as_deref(),
        Some("http://127.0.0.1:11434")
    );
    assert_eq!(k.extra.len(), expected_extra.len(), "extra: {:?}", k.extra);
    for field in &expected_extra {
        assert!(k.extra.contains_key(field), "lost update on {field}");
    }
    assert_eq!(final_row.email.as_deref(), Some("a@b.c"));
}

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
fn v15_database_migrates_to_current_with_the_scope_column() {
    let dir = TempDir::new("v15");
    let id = Uuid::new_v4();
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("open raw");
        drop(Store::open(&dir.db(), None).expect("current schema"));
        rewind_past_v24(&conn);
        conn.execute_batch("ALTER TABLE api_keys DROP COLUMN scope; ALTER TABLE usage DROP COLUMN upstream_ms; ALTER TABLE user_sessions DROP COLUMN remember; DROP TABLE IF EXISTS team_members; DROP TABLE IF EXISTS teams; DROP INDEX IF EXISTS idx_usage_team_ts; DROP INDEX IF EXISTS idx_usage_connection_ts; ALTER TABLE api_keys DROP COLUMN team_id; ALTER TABLE usage DROP COLUMN team_id; DROP INDEX IF EXISTS idx_api_keys_system_kind; ALTER TABLE api_keys DROP COLUMN kind; ALTER TABLE api_keys DROP COLUMN sealed_secret; ALTER TABLE api_keys DROP COLUMN owner_user_id; ALTER TABLE provider_profiles DROP COLUMN currency; ALTER TABLE provider_profiles DROP COLUMN usd_rate; PRAGMA user_version = 15;")
            .expect("rewind to v15");
        conn.execute(
            "INSERT INTO api_keys (id, key_hash, name, is_active, created_at) \
             VALUES (?1, 'h', 'legacy', 1, 1)",
            [id.to_string()],
        )
        .expect("legacy key");
    }

    let store = Store::open(&dir.db(), None).expect("open runs the v16 step");
    let key = rt()
        .block_on(store.get_api_key(id))
        .expect("read")
        .expect("legacy key survives");
    assert_eq!(
        key.scope,
        KeyScope::Inference,
        "a v15 key may spend, not administer"
    );
    let patched = rt()
        .block_on(store.update_api_key(
            id,
            &ApiKeyPatch {
                scope: Some(KeyScope::Admin),
                ..Default::default()
            },
        ))
        .expect("patch")
        .expect("exists");
    assert_eq!(patched.scope, KeyScope::Admin);
    drop(store);

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version");
    assert_eq!(version, rrouter_store::SCHEMA_VERSION);
    let columns: i64 = conn
        .query_row(
            "SELECT count(*) FROM pragma_table_info('api_keys') WHERE name = 'scope'",
            [],
            |r| r.get(0),
        )
        .expect("column");
    assert_eq!(columns, 1, "the scope column exists after the migration");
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
fn model_costs_returns_published_rows_for_the_named_providers() {
    let store = Store::open_in_memory().expect("mem");
    let row =
        |provider: &str, model: &str, source: &str, cost: Option<serde_json::Value>| ModelRow {
            provider: provider.to_string(),
            model: model.to_string(),
            display: None,
            context: None,
            max_output: None,
            caps: serde_json::json!({}),
            cost,
            source: source.to_string(),
            updated_at: 0,
        };
    rt().block_on(async {
        store
            .upsert_model(&row(
                "openai",
                "gpt-test",
                "synced",
                Some(serde_json::json!({"input": 1.0, "output": 2.0})),
            ))
            .await
            .expect("priced row");
        store
            .upsert_model(&row("codex", "gpt-test", "upstream", None))
            .await
            .expect("unpriced row");
        store
            .upsert_model(&row(
                "anthropic",
                "other-model",
                "synced",
                Some(serde_json::json!({"input": 3.0, "output": 4.0})),
            ))
            .await
            .expect("other model");

        let rows = store
            .model_costs("gpt-test", &["codex", "openai"])
            .await
            .expect("costs");
        assert_eq!(
            rows.len(),
            1,
            "the unpriced row and the other model are not prices"
        );
        assert_eq!(rows[0].provider, "openai");
        assert_eq!(rows[0].source, "synced");
        assert_eq!(rows[0].cost["input"], 1.0);

        assert!(store
            .model_costs("gpt-test", &[])
            .await
            .expect("none")
            .is_empty());
    });
}

#[test]
fn v6_database_migrates_to_current() {
    let dir = TempDir::new("v6");
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("open raw");
        conn.execute_batch(
            "CREATE TABLE connections (
               id              TEXT PRIMARY KEY,
               provider        TEXT NOT NULL,
               auth_type       TEXT NOT NULL,
               name            TEXT,
               email           TEXT,
               priority        INTEGER NOT NULL DEFAULT 0,
               is_active       INTEGER NOT NULL DEFAULT 1,
               data            BLOB NOT NULL,
               backoff_level   INTEGER NOT NULL DEFAULT 0,
               last_error      TEXT,
               last_error_code INTEGER,
               last_error_at   INTEGER,
               created_at      INTEGER NOT NULL,
               updated_at      INTEGER NOT NULL
             );

             CREATE TABLE api_keys (
               id         TEXT PRIMARY KEY,
               key_hash   TEXT NOT NULL UNIQUE,
               name       TEXT,
               is_active  INTEGER NOT NULL DEFAULT 1,
               created_at INTEGER NOT NULL
             );
             INSERT INTO api_keys (id, key_hash, name, is_active, created_at)
             VALUES ('11111111-1111-4111-8111-111111111111', 'deadbeef', 'legacy', 1, 1700000000);

             CREATE TABLE usage (
               id                 INTEGER PRIMARY KEY AUTOINCREMENT,
               ts                 INTEGER NOT NULL,
               provider           TEXT NOT NULL,
               model              TEXT NOT NULL,
               connection_id      TEXT,
               input_tokens       INTEGER NOT NULL DEFAULT 0,
               output_tokens      INTEGER NOT NULL DEFAULT 0,
               latency_ms         INTEGER NOT NULL DEFAULT 0,
               status             INTEGER NOT NULL,
               streamed           INTEGER NOT NULL DEFAULT 0,
               error              TEXT,
               cache_read_tokens  INTEGER NOT NULL DEFAULT 0,
               cache_write_tokens INTEGER NOT NULL DEFAULT 0,
               ttft_ms            INTEGER NOT NULL DEFAULT 0,
               endpoint           TEXT
             );
             INSERT INTO usage (ts, provider, model, status, input_tokens)
             VALUES (1700000000, 'claude', 'haiku', 200, 42);

             CREATE TABLE model_aliases (
               alias  TEXT PRIMARY KEY,
               target TEXT NOT NULL
             );
             CREATE TABLE combos (
               id         TEXT PRIMARY KEY,
               name       TEXT UNIQUE NOT NULL,
               models     TEXT NOT NULL,
               created_at INTEGER NOT NULL
             );
             PRAGMA user_version = 6;",
        )
        .expect("v6 schema");
    }

    let store = Store::open(&dir.db(), None).expect("open store runs the v7-v10 steps");
    let keys = rt().block_on(store.list_api_keys()).expect("list");
    assert_eq!(keys.len(), 1);
    let legacy = &keys[0];
    assert_eq!(legacy.name.as_deref(), Some("legacy"));
    assert_eq!(
        (legacy.rpm, legacy.tpm, legacy.budget_tokens),
        (0, 0, 0),
        "existing keys stay unlimited after the migration"
    );
    assert_eq!(legacy.allowed_models, None);
    assert_eq!(legacy.expires_at, None);
    assert_eq!(
        legacy.budget_micros, 0,
        "a pre-v10 key has no money budget: unlimited, exactly as before"
    );

    let recent = rt()
        .block_on(store.recent_usage(&query(10)))
        .expect("recent");
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].input_tokens, 42, "pre-v7 rows are untouched");
    assert_eq!(
        recent[0].cost_micros, 0,
        "a pre-v10 row has no recorded price, and none is invented for it"
    );
    assert_eq!(recent[0].key_id, None, "pre-v7 rows are anonymous");
    assert_eq!(
        recent[0].request_id, None,
        "rows from before request ids existed read back as unknown, not as a bogus id"
    );
    assert_eq!(
        rt().block_on(store.attempts_for(Uuid::new_v4()))
            .expect("attempts")
            .len(),
        0
    );
    drop(store);

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version");
    assert_eq!(version, rrouter_store::SCHEMA_VERSION);
    for (index, why) in [
        ("idx_usage_key_ts", "per-key spend must be indexed"),
        (
            "idx_usage_request",
            "the usage row is looked up by request id",
        ),
        (
            "idx_attempts_request",
            "attempts are read per request, in order",
        ),
    ] {
        let found: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                [index],
                |r| r.get(0),
            )
            .expect("index");
        assert_eq!(found, 1, "{why}: {index}");
    }
}

#[test]
fn v8_database_migrates_to_current() {
    let dir = TempDir::new("v8");
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("open raw");
        conn.execute_batch(
            "CREATE TABLE connections (
               id              TEXT PRIMARY KEY,
               provider        TEXT NOT NULL,
               auth_type       TEXT NOT NULL,
               name            TEXT,
               email           TEXT,
               priority        INTEGER NOT NULL DEFAULT 0,
               is_active       INTEGER NOT NULL DEFAULT 1,
               data            BLOB NOT NULL,
               backoff_level   INTEGER NOT NULL DEFAULT 0,
               last_error      TEXT,
               last_error_code INTEGER,
               last_error_at   INTEGER,
               created_at      INTEGER NOT NULL,
               updated_at      INTEGER NOT NULL
             );
             INSERT INTO connections (id, provider, auth_type, data, created_at, updated_at)
             VALUES ('11111111-1111-4111-8111-111111111111', 'openai', 'api_key', x'00',
                     1700000000, 1700000000);

             -- v7/v8 shape: the later steps only add columns, and a real v8 database
             -- always has both tables.
             CREATE TABLE api_keys (
               id             TEXT PRIMARY KEY,
               key_hash       TEXT NOT NULL UNIQUE,
               name           TEXT,
               is_active      INTEGER NOT NULL DEFAULT 1,
               created_at     INTEGER NOT NULL,
               rpm            INTEGER NOT NULL DEFAULT 0,
               tpm            INTEGER NOT NULL DEFAULT 0,
               budget_tokens  INTEGER NOT NULL DEFAULT 0,
               allowed_models TEXT,
               expires_at     INTEGER
             );
             CREATE TABLE attempts (
               id            INTEGER PRIMARY KEY AUTOINCREMENT,
               request_id    TEXT NOT NULL,
               ts            INTEGER NOT NULL,
               attempt       INTEGER NOT NULL,
               provider      TEXT NOT NULL,
               model         TEXT NOT NULL,
               connection_id TEXT,
               status        INTEGER NOT NULL DEFAULT 0,
               error         TEXT,
               latency_ms    INTEGER NOT NULL DEFAULT 0,
               key_id        TEXT
             );
             CREATE TABLE usage (
               id                 INTEGER PRIMARY KEY AUTOINCREMENT,
               ts                 INTEGER NOT NULL,
               request_id         TEXT NOT NULL DEFAULT '',
               provider           TEXT NOT NULL,
               model              TEXT NOT NULL,
               connection_id      TEXT,
               endpoint           TEXT,
               input_tokens       INTEGER NOT NULL DEFAULT 0,
               output_tokens      INTEGER NOT NULL DEFAULT 0,
               cache_read_tokens  INTEGER NOT NULL DEFAULT 0,
               cache_write_tokens INTEGER NOT NULL DEFAULT 0,
               latency_ms         INTEGER NOT NULL DEFAULT 0,
               ttft_ms            INTEGER NOT NULL DEFAULT 0,
               status             INTEGER NOT NULL,
               streamed           INTEGER NOT NULL DEFAULT 0,
               error              TEXT,
               key_id             TEXT
             );
             CREATE TABLE model_aliases (
               alias  TEXT PRIMARY KEY,
               target TEXT NOT NULL
             );
             CREATE TABLE combos (
               id         TEXT PRIMARY KEY,
               name       TEXT UNIQUE NOT NULL,
               models     TEXT NOT NULL,
               created_at INTEGER NOT NULL
             );
             PRAGMA user_version = 8;",
        )
        .expect("v8 schema");
    }

    drop(Store::open(&dir.db(), None).expect("open store runs the v9-v10 steps"));

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version");
    assert_eq!(version, rrouter_store::SCHEMA_VERSION);

    let weight: i64 = conn
        .query_row("SELECT weight FROM connections", [], |r| r.get(0))
        .expect("weight");
    assert_eq!(
        weight, 100,
        "existing connections join the weighted cycle evenly"
    );

    for (table, why) in [
        (
            "connection_stats",
            "least_latency needs a place to keep its EWMA",
        ),
        ("key_models", "per-key model mapping needs its table"),
    ] {
        let found: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |r| r.get(0),
            )
            .expect("table");
        assert_eq!(found, 1, "{why}: {table}");
    }
}

#[test]
fn v9_database_migrates_to_current() {
    let dir = TempDir::new("v9");
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("open raw");
        conn.execute_batch(
            "CREATE TABLE connections (
               id              TEXT PRIMARY KEY,
               provider        TEXT NOT NULL,
               auth_type       TEXT NOT NULL,
               name            TEXT,
               email           TEXT,
               priority        INTEGER NOT NULL DEFAULT 0,
               is_active       INTEGER NOT NULL DEFAULT 1,
               data            BLOB NOT NULL,
               backoff_level   INTEGER NOT NULL DEFAULT 0,
               last_error      TEXT,
               last_error_code INTEGER,
               last_error_at   INTEGER,
               created_at      INTEGER NOT NULL,
               updated_at      INTEGER NOT NULL,
               weight          INTEGER NOT NULL DEFAULT 100
             );
             CREATE INDEX idx_conn_provider ON connections(provider, is_active, priority);

             CREATE TABLE api_keys (
               id             TEXT PRIMARY KEY,
               key_hash       TEXT NOT NULL UNIQUE,
               name           TEXT,
               is_active      INTEGER NOT NULL DEFAULT 1,
               created_at     INTEGER NOT NULL,
               rpm            INTEGER NOT NULL DEFAULT 0,
               tpm            INTEGER NOT NULL DEFAULT 0,
               budget_tokens  INTEGER NOT NULL DEFAULT 0,
               allowed_models TEXT,
               expires_at     INTEGER
             );
             INSERT INTO api_keys (id, key_hash, name, is_active, created_at, budget_tokens)
             VALUES ('11111111-1111-4111-8111-111111111111', 'deadbeef', 'v9', 1, 1700000000, 500);

             CREATE TABLE attempts (
               id            INTEGER PRIMARY KEY AUTOINCREMENT,
               request_id    TEXT NOT NULL,
               ts            INTEGER NOT NULL,
               attempt       INTEGER NOT NULL,
               provider      TEXT NOT NULL,
               model         TEXT NOT NULL,
               connection_id TEXT,
               status        INTEGER NOT NULL DEFAULT 0,
               error         TEXT,
               latency_ms    INTEGER NOT NULL DEFAULT 0,
               key_id        TEXT
             );
             CREATE TABLE usage (
               id                 INTEGER PRIMARY KEY AUTOINCREMENT,
               ts                 INTEGER NOT NULL,
               request_id         TEXT NOT NULL DEFAULT '',
               provider           TEXT NOT NULL,
               model              TEXT NOT NULL,
               connection_id      TEXT,
               endpoint           TEXT,
               input_tokens       INTEGER NOT NULL DEFAULT 0,
               output_tokens      INTEGER NOT NULL DEFAULT 0,
               cache_read_tokens  INTEGER NOT NULL DEFAULT 0,
               cache_write_tokens INTEGER NOT NULL DEFAULT 0,
               latency_ms         INTEGER NOT NULL DEFAULT 0,
               ttft_ms            INTEGER NOT NULL DEFAULT 0,
               status             INTEGER NOT NULL,
               streamed           INTEGER NOT NULL DEFAULT 0,
               error              TEXT,
               key_id             TEXT
             );
             INSERT INTO usage (ts, request_id, provider, model, input_tokens, output_tokens,
                                status, key_id)
             VALUES (1700000000, '', 'claude', 'haiku', 42, 8, 200,
                     '11111111-1111-4111-8111-111111111111');

             CREATE TABLE model_aliases (
               alias  TEXT PRIMARY KEY,
               target TEXT NOT NULL
             );
             CREATE TABLE combos (
               id         TEXT PRIMARY KEY,
               name       TEXT UNIQUE NOT NULL,
               models     TEXT NOT NULL,
               created_at INTEGER NOT NULL
             );
             PRAGMA user_version = 9;",
        )
        .expect("v9 schema");
    }

    let store = Store::open(&dir.db(), None).expect("open store runs the v10 and v11 steps");
    let keys = rt().block_on(store.list_api_keys()).expect("keys");
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].budget_tokens, 500, "the token budget survives");
    assert_eq!(keys[0].budget_micros, 0, "no money budget means unlimited");
    assert_eq!(
        rt().block_on(store.api_key_cost_spend(keys[0].id, None))
            .expect("spend"),
        0
    );

    let rows = rt()
        .block_on(store.recent_usage(&query(10)))
        .expect("usage");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].input_tokens, 42);
    assert_eq!(rows[0].cost_micros, 0);
    drop(store);

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version");
    assert_eq!(version, rrouter_store::SCHEMA_VERSION);
}

#[test]
fn v10_database_migrates_to_current() {
    let dir = TempDir::new("v10");
    {
        drop(Store::open(&dir.db(), None).expect("current schema"));
        let conn = rusqlite::Connection::open(dir.db()).expect("open raw");
        rewind_past_v24(&conn);
        conn.execute_batch(
            "DROP TABLE response_cache; ALTER TABLE api_keys DROP COLUMN budget_window; \
             ALTER TABLE api_keys DROP COLUMN guardrails; \
             ALTER TABLE api_keys DROP COLUMN scope; ALTER TABLE usage DROP COLUMN upstream_ms; ALTER TABLE user_sessions DROP COLUMN remember; DROP TABLE IF EXISTS team_members; DROP TABLE IF EXISTS teams; DROP INDEX IF EXISTS idx_usage_team_ts; DROP INDEX IF EXISTS idx_usage_connection_ts; ALTER TABLE api_keys DROP COLUMN team_id; ALTER TABLE usage DROP COLUMN team_id; DROP INDEX IF EXISTS idx_api_keys_system_kind; ALTER TABLE api_keys DROP COLUMN kind; ALTER TABLE api_keys DROP COLUMN sealed_secret; ALTER TABLE api_keys DROP COLUMN owner_user_id; ALTER TABLE provider_profiles DROP COLUMN currency; ALTER TABLE provider_profiles DROP COLUMN usd_rate; PRAGMA user_version = 10;",
        )
        .expect("rewind to v10");
    }

    let store =
        Store::open(&dir.db(), None).expect("open store runs the v11, v12, v13 and v14 steps");
    assert!(
        rt().block_on(store.cache_entries())
            .expect("cache readable")
            .is_empty(),
        "a fresh v11 cache starts empty"
    );
    drop(store);

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version");
    assert_eq!(version, rrouter_store::SCHEMA_VERSION);
    for (kind, name) in [("table", "response_cache"), ("index", "idx_cache_expiry")] {
        let found: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = ?1 AND name = ?2",
                [kind, name],
                |r| r.get(0),
            )
            .expect("sqlite_master");
        assert_eq!(found, 1, "v11 must create the {kind} {name}");
    }
}

#[test]
fn connection_weight_is_clamped_into_the_supported_range() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let c = store
            .create_connection("openai", "api_key", creds("k"), Some("w"))
            .await
            .expect("connection");
        assert_eq!(
            c.weight, 100,
            "new connections join the weighted cycle evenly"
        );

        store
            .set_connection_weight(c.id, 0)
            .await
            .expect("clamp low");
        let read = store
            .get_connection(c.id)
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(
            read.weight, 1,
            "zero would starve an account that must still serve"
        );

        store
            .set_connection_weight(c.id, 10_000)
            .await
            .expect("clamp high");
        let read = store
            .get_connection(c.id)
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(read.weight, 1000);

        assert!(
            store
                .set_connection_weight(Uuid::new_v4(), 5)
                .await
                .is_err(),
            "an unknown connection is reported, not silently ignored"
        );
    });
}

#[test]
fn connection_name_is_trimmed_cleared_and_bounded() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let c = store
            .create_connection("openai", "api_key", creds("k"), None)
            .await
            .expect("connection");
        assert_eq!(c.name, None, "an unnamed account starts without a label");

        store
            .set_connection_name(c.id, Some("  My Claude  "))
            .await
            .expect("rename");
        let read = store
            .get_connection(c.id)
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(
            read.name.as_deref(),
            Some("My Claude"),
            "the value is trimmed"
        );

        store
            .set_connection_name(c.id, Some("   "))
            .await
            .expect("blank clears");
        let read = store
            .get_connection(c.id)
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(read.name, None, "whitespace stores NULL, not a blank label");

        store
            .set_connection_name(c.id, Some("Team key"))
            .await
            .expect("rename");
        store
            .set_connection_name(c.id, None)
            .await
            .expect("none clears");
        let read = store
            .get_connection(c.id)
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(read.name, None);

        let exact = "y".repeat(MAX_CONNECTION_NAME);
        store
            .set_connection_name(c.id, Some(&exact))
            .await
            .expect("a name at the limit is accepted");
        let read = store
            .get_connection(c.id)
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(read.name.as_deref(), Some(exact.as_str()));

        let long = "x".repeat(MAX_CONNECTION_NAME + 1);
        assert!(
            store.set_connection_name(c.id, Some(&long)).await.is_err(),
            "an over-long name is refused, not truncated"
        );
        let read = store
            .get_connection(c.id)
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(
            read.name.as_deref(),
            Some(exact.as_str()),
            "a refused rename leaves the stored name alone"
        );

        assert!(
            store
                .set_connection_name(Uuid::new_v4(), Some("ghost"))
                .await
                .is_err(),
            "an unknown connection is reported, not silently ignored"
        );
    });
}

#[test]
fn latency_ewma_is_old_times_zero_point_eight_plus_sample_times_zero_point_two() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let c = store
            .create_connection("openai", "api_key", creds("k"), Some("fast"))
            .await
            .expect("connection");

        store
            .record_connection_latency(c.id, 100)
            .await
            .expect("first");
        let ewma = store.connection_latencies().await.expect("latencies");
        assert_eq!(ewma.get(&c.id).copied(), Some(100.0));

        store
            .record_connection_latency(c.id, 200)
            .await
            .expect("second");
        let ewma = store.connection_latencies().await.expect("latencies");
        assert_eq!(ewma.get(&c.id).copied(), Some(120.0), "100*0.8 + 200*0.2");

        store
            .record_connection_latency(c.id, 300)
            .await
            .expect("third");
        let ewma = store.connection_latencies().await.expect("latencies");
        assert_eq!(ewma.get(&c.id).copied(), Some(156.0), "120*0.8 + 300*0.2");

        assert!(store.delete_connection(c.id).await.expect("delete"));
        assert!(store
            .connection_latencies()
            .await
            .expect("latencies")
            .is_empty());
    });
}

#[test]
fn delete_connection_removes_configuration_rows_atomically() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let c = store
            .create_connection("claude", "oauth", Credentials::default(), Some("gone"))
            .await
            .expect("connection");
        store
            .set_account_quota(&AccountQuota {
                connection_id: c.id,
                window: BudgetWindow::Daily,
                max_requests: 10,
                max_tokens: 1_000,
                max_cost_micros: 5_000,
            })
            .await
            .expect("quota");
        let mut ping = QuotaPing::defaults(c.id);
        ping.mode = QuotaPingMode::Schedule;
        store.upsert_quota_ping(&ping).await.expect("ping");
        store
            .insert_quota_ping_sample(c.id, "window-1", 42.0, None, 1)
            .await
            .expect("sample");

        assert!(store.delete_connection(c.id).await.expect("delete"));
        assert!(store.account_quotas().await.expect("quotas").is_empty());
        assert!(store.quota_pings().await.expect("pings").is_empty());
        assert!(store
            .connection_latencies()
            .await
            .expect("latencies")
            .is_empty());
        assert!(!store.delete_connection(c.id).await.expect("delete again"));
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
fn credentials_never_stored_in_plaintext() {
    let dir = TempDir::new("secret");
    let store = dir.store();
    let c = rt()
        .block_on(store.create_connection(
            "claude",
            "oauth",
            Credentials {
                access_token: Some("SECRET-XYZ".to_string()),
                refresh_token: Some("REFRESH-SECRET-ABC".to_string()),
                ..Credentials::default()
            },
            Some("acct"),
        ))
        .expect("create");
    let back = rt()
        .block_on(store.get_connection(c.id))
        .expect("get")
        .expect("row");
    assert_eq!(back.credentials.access_token.as_deref(), Some("SECRET-XYZ"));

    drop(store);
    let bytes = std::fs::read(dir.db()).expect("read db");
    assert!(
        !contains(&bytes, b"SECRET-XYZ"),
        "access_token leaked to disk"
    );
    assert!(
        !contains(&bytes, b"REFRESH-SECRET-ABC"),
        "refresh token leaked"
    );
    let key = std::fs::read(dir.path().join(KEY_FILE_NAME)).expect("key");
    assert!(!contains(&key, b"SECRET-XYZ"));
}

#[test]
fn aliases_and_disabled_models_upsert_list_delete() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        s.upsert_alias("fast", "groq/llama-3.1-8b")
            .await
            .expect("a1");
        s.upsert_alias("smart", "anthropic/claude-sonnet-4")
            .await
            .expect("a2");
        s.upsert_alias("fast", "cerebras/llama-3.1-8b")
            .await
            .expect("a1 update");
        let aliases = s.list_aliases().await.expect("list");
        assert_eq!(aliases.len(), 2);
        assert_eq!(aliases[0].alias, "fast");
        assert_eq!(
            aliases[0].target, "cerebras/llama-3.1-8b",
            "upsert replaces target"
        );
        assert!(s.delete_alias("fast").await.expect("del"));
        assert!(!s.delete_alias("fast").await.expect("del again"));
        assert_eq!(s.list_aliases().await.expect("list").len(), 1);

        s.set_disabled("gpt-4o", true).await.expect("disable");
        s.set_disabled("gpt-4o", true).await.expect("disable twice");
        s.set_disabled("o3", true).await.expect("disable");
        assert_eq!(
            s.disabled_models().await.expect("dis"),
            vec!["gpt-4o", "o3"]
        );
        s.set_disabled("gpt-4o", false).await.expect("enable");
        assert_eq!(s.disabled_models().await.expect("dis"), vec!["o3"]);
    });
}

#[test]
fn combo_and_alias_names_are_canonical_and_lookups_tolerate_case() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let combo = s
            .upsert_combo("  Main  Combo ", &["fast".to_string()])
            .await
            .expect("combo");
        assert_eq!(combo.name, "main-combo");
        assert_eq!(combo.stored_name, "main-combo");
        for spelling in ["Main  Combo", "MAIN-COMBO", "main-combo"] {
            let hit = s.get_combo(spelling).await.expect("get").expect(spelling);
            assert_eq!(hit.id, combo.id, "{spelling} resolves to the one row");
        }
        assert!(s.get_combo("main combs").await.expect("miss").is_none());
        assert_eq!(
            s.list_combos().await.expect("list"),
            vec![combo.clone()],
            "no second spelling of one combo"
        );

        let again = s
            .upsert_combo("main combo", &["fast".to_string(), "slow".to_string()])
            .await
            .expect("update");
        assert_eq!(again.id, combo.id);
        assert_eq!(s.list_combos().await.expect("list").len(), 1);

        s.upsert_alias("  Fast Path ", "openai/gpt-4.1")
            .await
            .expect("alias");
        let aliases = s.list_aliases().await.expect("aliases");
        assert_eq!(aliases.len(), 1);
        assert_eq!(aliases[0].alias, "fast-path");
        for spelling in ["Fast Path", "FAST-PATH", "fast-path"] {
            assert_eq!(
                s.alias_target(spelling).await.expect("target").as_deref(),
                Some("openai/gpt-4.1"),
                "{spelling} resolves"
            );
        }
        assert!(s.delete_alias("Fast Path").await.expect("delete"));
        assert!(s.list_aliases().await.expect("aliases").is_empty());

        assert!(s.upsert_combo("///", &["fast".to_string()]).await.is_err());
        assert!(s.upsert_alias(" - ", "openai/gpt-4.1").await.is_err());
    });
}

#[test]
fn legacy_rows_are_rewritten_by_the_backfill_and_their_old_names_still_resolve() {
    let dir = TempDir::new("legacy-rows");
    seed_legacy_named_rows(&dir);
    let store = Store::open(&dir.db(), None).expect("open");
    let s = &store;

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    let combo: (String, String) = conn
        .query_row("SELECT name, legacy_names FROM combos", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("combo row");
    assert_eq!(
        combo,
        ("main-combo".to_string(), r#"["Main Combo"]"#.to_string())
    );
    let alias: (String, String) = conn
        .query_row("SELECT alias, legacy_names FROM model_aliases", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("alias");
    assert_eq!(
        alias,
        ("fast-path".to_string(), r#"["Fast Path"]"#.to_string())
    );
    drop(conn);

    rt().block_on(async {
        for spelling in ["Main Combo", "main combo", "MAIN-COMBO", "main-combo"] {
            let hit = s.get_combo(spelling).await.expect("get").expect(spelling);
            assert_eq!(hit.name, "main-combo", "{spelling} resolves");
        }
        for spelling in ["Fast Path", "fast path", "FAST-PATH"] {
            assert_eq!(
                s.alias_target(spelling).await.expect("alias").as_deref(),
                Some("openai/gpt-4.1"),
                "{spelling} resolves"
            );
        }
        assert_eq!(
            s.list_aliases().await.expect("list")[0].alias,
            "fast-path",
            "the routing list is canonical"
        );

        s.upsert_combo(" Main Combo ", &["slow".to_string()])
            .await
            .expect("repost");
        assert_eq!(s.list_combos().await.expect("list").len(), 1);
        assert_eq!(
            s.next_combo_start("Main Combo").await.expect("start"),
            Some(0)
        );

        assert!(s.delete_alias("Fast Path").await.expect("delete"));
        assert!(s.alias_target("fast-path").await.expect("gone").is_none());
    });
}

#[test]
fn backfill_refuses_names_that_collide_instead_of_dropping_one() {
    let dir = TempDir::new("collide");
    seed_legacy_named_rows(&dir);
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
        conn.execute_batch(
            "INSERT INTO combos (id, name, models, created_at) \
             VALUES ('6f2b1c00-0000-4000-8000-000000000002', 'main-combo', '[\"b\"]', 0);",
        )
        .expect("second spelling");
    }
    let err = Store::open(&dir.db(), None).expect_err("collision must fail the upgrade");
    let text = err.to_string();
    assert!(
        text.contains("Main Combo") && text.contains("main-combo"),
        "both names reported: {text}"
    );
}

#[test]
fn preset_and_group_names_are_canonical_and_legacy_spellings_resolve() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let layout = rrouter_store::LayoutDocument {
            schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
            auto_include_new: false,
            items: Vec::new(),
            groups: vec![rrouter_store::LayoutGroup {
                id: "g-1".into(),
                name: "Main Board".into(),
                slug: None,
                provider: None,
                visible: true,
                access: None,
            }],
        };
        let preset = s
            .create_model_preset("Ops Board", None, &layout, "test")
            .await
            .expect("create");
        assert_eq!(preset.name, "ops-board");
        assert_eq!(preset.layout.groups[0].name, "main-board");
        assert_eq!(preset.layout.groups[0].slug.as_deref(), Some("main-board"));

        let found = s.model_presets_named("Ops Board").await.expect("lookup");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, preset.id);
        assert_eq!(
            s.model_presets_named("OPS-BOARD")
                .await
                .expect("lookup")
                .len(),
            1
        );

        let copy = s
            .duplicate_model_preset(preset.id, "Copy", "test")
            .await
            .expect("duplicate");
        assert_eq!(copy.name, "copy");
        let err = s
            .update_model_preset_meta(copy.id, Some("Ops Board"), None, "test")
            .await
            .expect_err("name taken");
        assert!(err.to_string().contains("ops-board"), "{err}");

        let renamed = s
            .update_model_preset_meta(copy.id, Some("Copied Board"), None, "test")
            .await
            .expect("rename")
            .expect("found");
        assert_eq!(renamed.name, "copied-board");
        let by_old = s.model_presets_named("copy").await.expect("legacy lookup");
        assert_eq!(by_old.len(), 1);
        assert_eq!(by_old[0].id, copy.id);
    });
}

#[test]
fn usage_model_columns_are_stored_folded() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let mut row = rrouter_store::UsageRecord {
            id: None,
            ts: 1,
            request_id: None,
            trace_id: None,
            provider: "openai".into(),
            model: "  DeepSeek-V4.1-Flash-1017 ".into(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".into()),
            key_id: None,
            cost_micros: 0,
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
            requested_model: Some("Main  Combo".into()),
            finish_reason: None,
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            end_user: None,
            tag: None,
            fallback_reason: None,
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        };
        s.record_usage(&row).await.expect("record");
        let events = s
            .recent_usage(&rrouter_store::UsageQuery {
                limit: 5,
                ..Default::default()
            })
            .await
            .expect("usage");
        assert_eq!(events[0].model, "deepseek-v4.1-flash-1017");
        assert_eq!(events[0].requested_model.as_deref(), Some("main combo"));

        row.ts = 2;
        row.model = "openai/gpt-4.1".into();
        row.requested_model = None;
        s.record_usage(&row).await.expect("record again");
        let events = s
            .recent_usage(&rrouter_store::UsageQuery {
                limit: 5,
                ..Default::default()
            })
            .await
            .expect("usage");
        assert_eq!(events[0].model, "openai/gpt-4.1");
        assert_eq!(events[0].requested_model, None);
    });
}

#[test]
fn quota_ping_config_round_trips_validates_and_samples_prune() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let id = Uuid::new_v4();
        assert!(s.quota_ping(id).await.expect("none").is_none());
        let mut ping = rrouter_store::QuotaPing::defaults(id);
        ping.mode = rrouter_store::QuotaPingMode::Smart;
        ping.anchor = "07:15".into();
        ping.timezone = "Europe/Berlin".into();
        ping.window_hours = 5.0;
        ping.slots_per_day = 4;
        ping.ping_model = Some("claude-haiku-4-5".into());
        let saved = s.upsert_quota_ping(&ping).await.expect("upsert");
        assert_eq!(saved.mode, rrouter_store::QuotaPingMode::Smart);
        assert_eq!(saved.anchor, "07:15");
        assert_eq!(saved.timezone, "Europe/Berlin");
        assert_eq!(saved.slots_per_day, 4);
        assert!(saved.updated_at > 0);
        assert_eq!(s.quota_pings().await.expect("list"), vec![saved.clone()]);

        s.record_quota_ping(id, Some(10), None, Some("slot:1"), None)
            .await
            .expect("record");
        let mut changed = saved.clone();
        changed.mode = rrouter_store::QuotaPingMode::Off;
        let changed = s.upsert_quota_ping(&changed).await.expect("update");
        assert_eq!(changed.mode, rrouter_store::QuotaPingMode::Off);
        assert_eq!(changed.last_ping_at, Some(10));
        assert_eq!(changed.last_ping_slot.as_deref(), Some("slot:1"));

        for invalid in [
            {
                let mut p = ping.clone();
                p.anchor = "9:30".into();
                p
            },
            {
                let mut p = ping.clone();
                p.window_hours = 0.4;
                p
            },
            {
                let mut p = ping.clone();
                p.slots_per_day = 5;
                p
            },
        ] {
            assert!(s.upsert_quota_ping(&invalid).await.is_err());
        }

        let now = 1_800_000_000;
        for at in [now - 31 * 86_400, now - 10] {
            s.insert_quota_ping_sample(id, "five_hour", 42.0, Some(now + 60), at)
                .await
                .expect("sample");
        }
        assert_eq!(
            s.prune_quota_ping_samples(now - 30 * 86_400)
                .await
                .expect("prune"),
            1
        );
        assert!(
            s.prune_quota_ping_samples(now - 30 * 86_400)
                .await
                .expect("again")
                == 0
        );

        s.clear_quota_ping_schedule(id).await.expect("clear");
        let cleared = s.quota_ping(id).await.expect("get").expect("row");
        assert_eq!(cleared.last_ping_slot, None);
        assert_eq!(cleared.last_ping_reset_at, None);
    });
}

#[test]
fn combos_upsert_preserve_order_and_identity() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let models = vec![
            "claude/claude-sonnet-4".to_string(),
            "codex/gpt-5".to_string(),
            "openai/gpt-4o".to_string(),
        ];
        let created = s.upsert_combo("best", &models).await.expect("create");
        assert_eq!(created.models, models);
        assert_eq!(created.name, "best");

        let updated = s
            .upsert_combo("best", &["gemini/gemini-2.5-pro".to_string()])
            .await
            .expect("update");
        assert_eq!(updated.id, created.id, "upsert keeps the row id");
        assert_eq!(updated.created_at, created.created_at);
        assert_eq!(updated.models, vec!["gemini/gemini-2.5-pro".to_string()]);

        s.upsert_combo("cheap", &["groq/llama-3.1-8b".to_string()])
            .await
            .expect("second");
        let all = s.list_combos().await.expect("list");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, "best");

        let got = s.get_combo("best").await.expect("get").expect("some");
        assert_eq!(got.models, vec!["gemini/gemini-2.5-pro".to_string()]);
        assert!(s.get_combo("missing").await.expect("get").is_none());

        assert!(s.delete_combo("best").await.expect("del"));
        assert!(!s.delete_combo("best").await.expect("del again"));
        assert_eq!(s.list_combos().await.expect("list").len(), 1);
    });
}

#[test]
fn usage_records_summary_and_recent_order() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    let conn_id = Uuid::new_v4();
    let rec =
        |ts: i64, provider: &str, model: &str, inp: u32, out: u32, ms: u32, st: u16| UsageRecord {
            id: None,
            ts,
            request_id: Some(Uuid::from_u128(ts as u128)),
            trace_id: None,
            provider: provider.to_string(),
            model: model.to_string(),
            connection_id: Some(conn_id),
            endpoint: Some("/v1/chat/completions".to_string()),
            key_id: None,
            cost_micros: 0,
            input_tokens: inp,
            output_tokens: out,
            cache_read_tokens: if ts == 100 { 900 } else { 0 },
            cache_write_tokens: if ts == 100 { 100 } else { 0 },
            latency_ms: ms,
            ttft_ms: if st == 200 { ms / 2 } else { 0 },
            upstream_ms: 0,
            status: st,
            streamed: true,
            error: (st >= 400).then(|| "upstream 429".to_string()),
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
    rt().block_on(async {
        s.record_usage(&rec(100, "claude", "sonnet", 10, 20, 100, 200))
            .await
            .expect("r1");
        s.record_usage(&rec(300, "claude", "sonnet", 30, 40, 300, 200))
            .await
            .expect("r2");
        s.record_usage(&rec(200, "claude", "sonnet", 0, 0, 200, 429))
            .await
            .expect("r3");
        s.record_usage(&rec(400, "groq", "llama", 5, 5, 400, 200))
            .await
            .expect("r4");

        let recent = s.recent_usage(&query(3)).await.expect("recent");
        assert_eq!(recent.len(), 3);
        assert_eq!(recent[0].ts, 400, "newest first");
        assert_eq!(recent[1].ts, 300);
        assert_eq!(recent[2].ts, 200);
        assert_eq!(recent[2].status, 429);
        assert!(recent[2].streamed);
        assert_eq!(recent[2].error.as_deref(), Some("upstream 429"));
        assert_eq!(recent[0].connection_id, Some(conn_id));
        let cached = s
            .recent_usage(&query(4))
            .await
            .expect("recent all")
            .into_iter()
            .find(|r| r.ts == 100)
            .expect("row 100");
        assert_eq!(cached.cache_read_tokens, 900);
        assert_eq!(cached.cache_write_tokens, 100);
        assert_eq!(cached.ttft_ms, 50, "first-output time round-trips");

        let sum = s.usage_summary(None).await.expect("summary");
        assert_eq!(sum.len(), 2);
        let claude = &sum[0];
        assert_eq!(
            (claude.provider.as_str(), claude.model.as_str()),
            ("claude", "sonnet")
        );
        assert_eq!(claude.requests, 3);
        assert_eq!(claude.errors, 1, "status >= 400 counts as an error");
        assert_eq!(claude.input_tokens, 40);
        assert_eq!(claude.output_tokens, 60);
        assert_eq!(claude.cache_read_tokens, 900);
        assert_eq!(claude.cache_write_tokens, 100);
        assert_eq!(claude.avg_latency_ms, 200, "(100+300+200)/3");
        let groq = &sum[1];
        assert_eq!(
            (groq.requests, groq.errors, groq.avg_latency_ms),
            (1, 0, 400)
        );

        let recent_only = s.usage_summary(Some(250)).await.expect("scoped");
        assert_eq!(recent_only.len(), 2);
        assert_eq!(recent_only[0].requests, 1, "claude rows at 300 only");
        assert_eq!(recent_only[1].requests, 1, "groq row at 400 only");

        let newest = &recent[0];
        assert!(
            newest.id.is_some(),
            "usage ids are exposed for the request log"
        );
        assert_eq!(newest.endpoint.as_deref(), Some("/v1/chat/completions"));
        assert_eq!(
            cached.request_id,
            Some(Uuid::from_u128(100)),
            "the request id the client saw round-trips"
        );

        let by_model = s.usage_series_by_model(0, 200).await.expect("by model");
        assert_eq!(by_model.len(), 3, "claude@0, claude@200+300, groq@400");
        let claude_bucket = by_model
            .iter()
            .find(|b| b.provider == "claude" && b.start == 200)
            .expect("bucket 200");
        assert_eq!((claude_bucket.requests, claude_bucket.errors), (2, 1));
        assert_eq!(claude_bucket.input_tokens, 30);
        assert_eq!(claude_bucket.output_tokens, 40);
    });
}

#[test]
fn usage_record_keeps_request_context() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    let request_id = Uuid::new_v4();
    rt().block_on(async {
        s.record_usage(&UsageRecord {
            id: None,
            ts: 1_700_000_000,
            request_id: Some(request_id),
            trace_id: Some("0123456789abcdef0123456789abcdef".into()),
            provider: "openai".into(),
            model: "gpt-4.1".into(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".into()),
            key_id: None,
            cost_micros: 0,
            input_tokens: 7,
            output_tokens: 3,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 12,
            ttft_ms: 4,
            upstream_ms: 0,
            status: 200,
            streamed: false,
            error: None,
            requested_model: Some("my-alias".into()),
            finish_reason: Some("tool_calls".into()),
            reasoning_effort: Some("minimal".into()),
            reasoning_tokens: 2,
            session_id: Some("ses_abc123".into()),
            end_user: None,
            tag: None,
            fallback_reason: Some("quota".into()),
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        })
        .await
        .expect("record");

        let row = s
            .usage_by_request(request_id)
            .await
            .expect("lookup")
            .expect("row");
        assert_eq!(row.model, "gpt-4.1");
        assert_eq!(row.requested_model.as_deref(), Some("my-alias"));
        assert_eq!(row.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(row.reasoning_effort.as_deref(), Some("minimal"));
        assert_eq!(row.reasoning_tokens, 2);
        assert_eq!(row.session_id.as_deref(), Some("ses_abc123"));
        assert_eq!(row.fallback_reason.as_deref(), Some("quota"));

        let recent = s.recent_usage(&query(10)).await.expect("recent");
        assert_eq!(recent[0].fallback_reason.as_deref(), Some("quota"));

        let scoped = s
            .recent_usage_in_teams(&query(10), None)
            .await
            .expect("recent in teams");
        assert_eq!(scoped[0].fallback_reason.as_deref(), Some("quota"));
    });
}

#[test]
fn attempts_round_trip_under_the_request_id() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    let request_id = Uuid::new_v4();
    let first_conn = Uuid::new_v4();
    let second_conn = Uuid::new_v4();
    let key = Uuid::new_v4();
    rt().block_on(async {
        for (attempt, conn, model, status, error, latency) in [
            (
                1u32,
                first_conn,
                "gpt-4.1",
                503u16,
                Some("upstream openai returned 503: overloaded"),
                12u32,
            ),
            (2, second_conn, "gpt-4.1-mini", 200, None, 40),
        ] {
            s.record_attempt(&AttemptRecord {
                id: None,
                request_id,
                ts: 1_700_000_000 + i64::from(attempt),
                attempt,
                provider: "openai".to_string(),
                model: model.to_string(),
                connection_id: Some(conn),
                status,
                error: error.map(str::to_string),
                latency_ms: latency,
                key_id: if attempt == 2 { Some(key) } else { None },
            })
            .await
            .expect("attempt");
        }
        s.record_attempt(&AttemptRecord {
            id: None,
            request_id: Uuid::new_v4(),
            ts: 1,
            attempt: 1,
            provider: "groq".to_string(),
            model: "llama".to_string(),
            connection_id: None,
            status: 0,
            error: Some("transport failure: connection refused".to_string()),
            latency_ms: 3,
            key_id: None,
        })
        .await
        .expect("other attempt");

        let rows = s.attempts_for(request_id).await.expect("attempts");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].attempt, 1);
        assert_eq!(
            rows[0].status, 503,
            "the failing attempt keeps its upstream status"
        );
        assert_eq!(
            rows[0].error.as_deref(),
            Some("upstream openai returned 503: overloaded"),
            "the client-visible message is what the log keeps"
        );
        assert_eq!(rows[0].connection_id, Some(first_conn));
        assert_eq!(rows[0].latency_ms, 12);
        assert_eq!(rows[0].key_id, None, "anonymous traffic has no key");
        assert_eq!(rows[1].attempt, 2);
        assert_eq!(rows[1].status, 200);
        assert_eq!(rows[1].error, None);
        assert_eq!(rows[1].key_id, Some(key));
        assert_eq!(rows[1].connection_id, Some(second_conn));
        assert!(rows.iter().all(|r| r.request_id == request_id));

        s.record_usage(&UsageRecord {
            id: None,
            ts: 1_700_000_010,
            request_id: Some(request_id),
            trace_id: None,
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            connection_id: Some(second_conn),
            endpoint: Some("/v1/chat/completions".to_string()),
            key_id: Some(key),
            cost_micros: 0,
            input_tokens: 7,
            output_tokens: 3,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 52,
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
        })
        .await
        .expect("usage");

        let found = s
            .usage_by_request(request_id)
            .await
            .expect("usage by request")
            .expect("row for this request");
        assert_eq!(found.request_id, Some(request_id));
        assert_eq!(found.provider, "openai");
        assert!(
            s.usage_by_request(Uuid::new_v4())
                .await
                .expect("missing")
                .is_none(),
            "an unknown request id has no usage row"
        );
    });
}

#[test]
fn connection_crud_status_and_list_filter() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let a = s
            .create_connection("claude", "oauth", creds("a"), Some("one"))
            .await
            .expect("a");
        let b = s
            .create_connection("groq", "apikey", creds("b"), None)
            .await
            .expect("b");
        assert!(a.is_active);
        assert_eq!(a.priority, 0);
        assert_eq!(a.backoff_level, 0);
        assert!(a.last_error.is_none());
        assert!(a.created_at > 0);

        assert_eq!(s.list_connections(None).await.expect("all").len(), 2);
        let claude = s.list_connections(Some("claude")).await.expect("filtered");
        assert_eq!(claude.len(), 1);
        assert_eq!(claude[0].id, a.id);
        assert_eq!(claude[0].name.as_deref(), Some("one"));
        assert!(s
            .list_connections(Some("nope"))
            .await
            .expect("none")
            .is_empty());

        s.update_connection_status(a.id, 2, Some("rate limited"), Some(429))
            .await
            .expect("status");
        let a2 = s.get_connection(a.id).await.expect("get").expect("row");
        assert_eq!(a2.backoff_level, 2);
        assert_eq!(a2.last_error.as_deref(), Some("rate limited"));
        assert_eq!(a2.last_error_code, Some(429));
        assert!(a2.last_error_at.is_some());
        assert!(s
            .update_connection_status(Uuid::new_v4(), 1, None, None)
            .await
            .is_err());

        s.merge_credentials(b.id, Credentials::default())
            .await
            .expect("noop merge");
        let b2 = s.get_connection(b.id).await.expect("get").expect("row");
        assert_eq!(b2.credentials.access_token.as_deref(), Some("b"));

        assert!(s.delete_connection(a.id).await.expect("del"));
        assert!(!s.delete_connection(a.id).await.expect("del again"));
        assert!(s.get_connection(a.id).await.expect("get").is_none());
    });
}

#[test]
fn a_terminated_connection_records_why_it_left_rotation() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let conn = s
            .create_connection("google-antigravity", "oauth", creds("a"), None)
            .await
            .expect("connection");
        assert_eq!(conn.refusal, None, "a fresh account has no refusal");
        assert!(conn.is_active);

        s.terminate_connection(
            conn.id,
            "account_suspended",
            Some("upstream account suspended: disabled for a terms-of-service violation"),
            Some(403),
        )
        .await
        .expect("terminate");

        let retired = s.get_connection(conn.id).await.expect("get").expect("row");
        assert!(!retired.is_active, "a terminated account leaves routing");
        assert_eq!(
            retired.refusal.as_deref(),
            Some("account_suspended"),
            "the class is stored, not inferred from is_active"
        );
        assert_eq!(retired.last_error_code, Some(403));
        assert!(
            retired
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("terms-of-service")),
            "the provider's own wording is what makes the row actionable"
        );
        assert_eq!(retired.backoff_level, 0, "a retired row needs no cooldown");
        assert_eq!(s.list_connections(None).await.expect("list").len(), 1);

        s.set_connection_active(conn.id, true)
            .await
            .expect("enable");
        let back = s.get_connection(conn.id).await.expect("get").expect("row");
        assert!(back.is_active);
        assert_eq!(back.refusal, None);

        s.set_connection_active(conn.id, false)
            .await
            .expect("disable");
        let off = s.get_connection(conn.id).await.expect("get").expect("row");
        assert!(!off.is_active);
        assert_eq!(off.refusal, None);

        assert!(s
            .terminate_connection(Uuid::new_v4(), "account_suspended", None, Some(403))
            .await
            .is_err());
    });
}

#[test]
fn a_recoverable_refusal_records_its_reason_and_keeps_routing() {
    let dir = TempDir::new("refusal-reason");
    let store = dir.store();
    let s = &store;
    rt().block_on(async {
        let conn = s
            .create_connection("google-antigravity", "oauth", creds("a"), None)
            .await
            .expect("connection");
        let reason = "upstream account needs verification: verify your account to continue";

        s.record_connection_refusal_reason(
            conn.id,
            "account_verification_required",
            Some(reason),
            Some(403),
        )
        .await
        .expect("record");

        let row = s.get_connection(conn.id).await.expect("get").expect("row");
        assert!(
            row.is_active,
            "a verification prompt is a cooldown, not a retirement"
        );
        assert_eq!(
            row.refusal, None,
            "`refusal` is the permanent verdict's column and must stay NULL"
        );
        assert_eq!(
            row.backoff_level, 0,
            "the breaker owns the cooldown; this write must not touch it"
        );
        let stored = row
            .last_error
            .as_deref()
            .expect("the reason survives a restart");
        assert!(
            stored.starts_with("account_verification_required: "),
            "the token leads, so the class is readable without `refusal`: {stored}"
        );
        assert!(
            stored.contains("verify your account to continue"),
            "the provider's own wording makes the row actionable: {stored}"
        );
        assert_eq!(row.last_error_code, Some(403));
        assert!(row.last_error_at.is_some());

        let listed = s
            .list_connections(Some("google-antigravity"))
            .await
            .expect("list");
        assert_eq!(listed.len(), 1);
        assert!(listed[0].is_active, "the account still serves the planner");

        let first = row.last_error_at;
        assert!(first.is_some(), "a fresh reason is stamped");
        {
            let raw = rusqlite::Connection::open(dir.db()).expect("raw");
            raw.execute(
                "UPDATE connections SET last_error_at = 1_000 WHERE id = ?1",
                [conn.id.to_string()],
            )
            .expect("age the refusal stamp");
        }
        s.record_connection_refusal_reason(
            conn.id,
            "account_verification_required",
            Some(reason),
            Some(403),
        )
        .await
        .expect("record again");
        let again = s.get_connection(conn.id).await.expect("get").expect("row");
        assert_eq!(
            again.last_error_at,
            Some(1_000),
            "an unchanged refusal must write nothing"
        );
        assert_eq!(
            again.last_error, row.last_error,
            "and must not pile the token up twice"
        );

        s.record_connection_refusal_reason(
            conn.id,
            "account_verification_required",
            Some("verify with a phone number"),
            Some(403),
        )
        .await
        .expect("record changed");
        let changed = s.get_connection(conn.id).await.expect("get").expect("row");
        assert!(
            changed
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("phone number")),
            "a refreshed reason replaces the old one"
        );
        assert!(changed.last_error_at >= first);
        assert!(changed.is_active, "a rewritten reason still keeps routing");

        assert!(
            s.record_connection_refusal_reason(
                Uuid::new_v4(),
                "account_verification_required",
                Some("verify your account to continue"),
                Some(403),
            )
            .await
            .is_err(),
            "an unknown row still fails like every other connection write"
        );
    });
}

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
fn prune_usage_deletes_history_older_than_the_cutoff() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    let row = |ts: i64| UsageRecord {
        id: None,
        ts,
        request_id: Some(Uuid::from_u128(ts as u128)),
        trace_id: None,
        provider: "openai".to_string(),
        model: "gpt-4.1".to_string(),
        connection_id: None,
        endpoint: None,
        key_id: None,
        cost_micros: 0,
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
    let attempt_request = |ts: i64| Uuid::from_u128(0xa000 + ts as u128);
    rt().block_on(async {
        for ts in [100i64, 200, 300] {
            s.record_usage(&row(ts)).await.expect("usage");
            s.record_attempt(&AttemptRecord {
                id: None,
                request_id: attempt_request(ts),
                ts,
                attempt: 1,
                provider: "openai".to_string(),
                model: "gpt-4.1".to_string(),
                connection_id: None,
                status: 200,
                error: None,
                latency_ms: 1,
                key_id: None,
            })
            .await
            .expect("attempt");
        }

        assert_eq!(s.prune_usage(200).await.expect("prune"), 1);
        assert_eq!(
            s.prune_attempts(200).await.expect("attempts"),
            1,
            "attempts are pruned by their own cutoff"
        );

        let remaining: Vec<i64> = s
            .recent_usage(&UsageQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .expect("usage")
            .into_iter()
            .map(|r| r.ts)
            .collect();
        assert_eq!(
            remaining,
            vec![300, 200],
            "the cutoff row and newer survive"
        );
        assert!(s
            .attempts_for(attempt_request(100))
            .await
            .expect("old")
            .is_empty());
        assert_eq!(
            s.attempts_for(attempt_request(200))
                .await
                .expect("boundary")
                .len(),
            1
        );
        assert_eq!(
            s.attempts_for(attempt_request(300))
                .await
                .expect("new")
                .len(),
            1
        );

        assert_eq!(
            s.prune_usage(200).await.expect("second sweep"),
            0,
            "a repeated sweep is a no-op"
        );
        assert_eq!(s.prune_attempts(200).await.expect("attempts again"), 0);
        assert_eq!(
            s.recent_usage(&UsageQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .expect("usage")
            .len(),
            2
        );

        s.optimize().await.expect("optimize");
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

fn read_blob(db: &Path, id: Uuid) -> Vec<u8> {
    let c = rusqlite::Connection::open(db).expect("open");
    c.query_row(
        "SELECT data FROM connections WHERE id = ?1",
        [id.to_string()],
        |r| r.get(0),
    )
    .expect("blob")
}

fn flip_last_byte(db: &Path, id: Uuid) {
    let mut blob = read_blob(db, id);
    let last = blob.len() - 1;
    blob[last] ^= 0x01;
    let c = rusqlite::Connection::open(db).expect("open");
    c.execute(
        "UPDATE connections SET data = ?2 WHERE id = ?1",
        rusqlite::params![id.to_string(), blob],
    )
    .expect("tamper");
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn v11_database_migrates_to_current_with_total_windows() {
    let dir = TempDir::new("v11");
    let id = Uuid::new_v4();
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("open raw");
        drop(Store::open(&dir.db(), None).expect("current schema"));
        rewind_past_v24(&conn);
        conn.execute_batch(
            "ALTER TABLE api_keys DROP COLUMN budget_window; \
             ALTER TABLE api_keys DROP COLUMN guardrails; \
             ALTER TABLE api_keys DROP COLUMN scope; ALTER TABLE usage DROP COLUMN upstream_ms; ALTER TABLE user_sessions DROP COLUMN remember; DROP TABLE IF EXISTS team_members; DROP TABLE IF EXISTS teams; DROP INDEX IF EXISTS idx_usage_team_ts; DROP INDEX IF EXISTS idx_usage_connection_ts; ALTER TABLE api_keys DROP COLUMN team_id; ALTER TABLE usage DROP COLUMN team_id; DROP INDEX IF EXISTS idx_api_keys_system_kind; ALTER TABLE api_keys DROP COLUMN kind; ALTER TABLE api_keys DROP COLUMN sealed_secret; ALTER TABLE api_keys DROP COLUMN owner_user_id; ALTER TABLE provider_profiles DROP COLUMN currency; ALTER TABLE provider_profiles DROP COLUMN usd_rate; PRAGMA user_version = 11;",
        )
        .expect("rewind to v11");
        conn.execute(
            "INSERT INTO api_keys (id, key_hash, name, is_active, created_at, budget_micros, \
             budget_tokens) VALUES (?1, 'h', 'legacy', 1, 1, 5000000, 100)",
            [id.to_string()],
        )
        .expect("legacy key");
    }

    let store = Store::open(&dir.db(), None).expect("open runs the v12 step");
    let key = rt()
        .block_on(store.get_api_key(id))
        .expect("read")
        .expect("legacy key survives");
    assert_eq!(key.budget_window, rrouter_store::BudgetWindow::Total);
    assert_eq!(key.budget_tokens, 100, "existing caps are untouched");
    assert_eq!(key.budget_micros, 5_000_000);
    drop(store);

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version");
    assert_eq!(version, rrouter_store::SCHEMA_VERSION);
}

#[test]
fn v12_database_migrates_to_current_with_the_attempt_ts_index() {
    let dir = TempDir::new("v12");
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("open raw");
        drop(Store::open(&dir.db(), None).expect("current schema"));
        rewind_past_v24(&conn);
        conn.execute_batch(
            "DROP INDEX idx_attempts_ts; ALTER TABLE api_keys DROP COLUMN guardrails; \
             ALTER TABLE api_keys DROP COLUMN scope; ALTER TABLE usage DROP COLUMN upstream_ms; ALTER TABLE user_sessions DROP COLUMN remember; DROP TABLE IF EXISTS team_members; DROP TABLE IF EXISTS teams; DROP INDEX IF EXISTS idx_usage_team_ts; DROP INDEX IF EXISTS idx_usage_connection_ts; ALTER TABLE api_keys DROP COLUMN team_id; ALTER TABLE usage DROP COLUMN team_id; DROP INDEX IF EXISTS idx_api_keys_system_kind; ALTER TABLE api_keys DROP COLUMN kind; ALTER TABLE api_keys DROP COLUMN sealed_secret; ALTER TABLE api_keys DROP COLUMN owner_user_id; ALTER TABLE provider_profiles DROP COLUMN currency; ALTER TABLE provider_profiles DROP COLUMN usd_rate; PRAGMA user_version = 12;",
        )
        .expect("rewind to v12");
    }

    drop(Store::open(&dir.db(), None).expect("open runs the v13 and v14 steps"));

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version");
    assert_eq!(version, rrouter_store::SCHEMA_VERSION);
    let indexes: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'index' \
             AND name = 'idx_attempts_ts'",
            [],
            |r| r.get(0),
        )
        .expect("index");
    assert_eq!(
        indexes, 1,
        "the retention sweep needs the attempts ts index"
    );
}

#[test]
fn spend_since_counts_only_rows_inside_the_window() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let (_, a) = s.create_api_key(Some("a")).await.expect("a");
        let rec = |key: Uuid, ts: i64, tokens: u32, micros: u64| UsageRecord {
            id: None,
            ts,
            request_id: Some(Uuid::new_v4()),
            trace_id: None,
            provider: "claude".to_string(),
            model: "haiku".to_string(),
            connection_id: None,
            endpoint: Some("/v1/messages".to_string()),
            key_id: Some(key),
            cost_micros: micros,
            input_tokens: tokens,
            output_tokens: 0,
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
        let since = 1_000;
        s.record_usage(&rec(a.id, 999, 40, 400))
            .await
            .expect("before");
        s.record_usage(&rec(a.id, 1_000, 10, 100))
            .await
            .expect("at boundary");
        s.record_usage(&rec(a.id, 2_000, 5, 50))
            .await
            .expect("inside");

        assert_eq!(
            s.api_key_spend(a.id, Some(since)).await.expect("tokens"),
            15
        );
        assert_eq!(
            s.api_key_cost_spend(a.id, Some(since))
                .await
                .expect("micros"),
            150
        );
        assert_eq!(s.api_key_spend(a.id, None).await.expect("all tokens"), 55);
        assert_eq!(
            s.api_key_cost_spend(a.id, None).await.expect("all micros"),
            550
        );

        let tokens_all = s.api_key_spend_all(Some(since)).await.expect("tokens all");
        assert_eq!(tokens_all.get(&a.id).copied(), Some(15));
        let micros_all = s
            .api_key_cost_spend_all(Some(since))
            .await
            .expect("micros all");
        assert_eq!(micros_all.get(&a.id).copied(), Some(150));
    });
}

#[test]
fn budget_window_round_trips_through_patch() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let (_, key) = s.create_api_key(Some("w")).await.expect("create");
        assert_eq!(key.budget_window, rrouter_store::BudgetWindow::Total);
        let patched = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    budget_window: Some(rrouter_store::BudgetWindow::Monthly),
                    ..Default::default()
                },
            )
            .await
            .expect("patch")
            .expect("exists");
        assert_eq!(patched.budget_window, rrouter_store::BudgetWindow::Monthly);
        let read = s.get_api_key(key.id).await.expect("read").expect("row");
        assert_eq!(read.budget_window, rrouter_store::BudgetWindow::Monthly);
    });
}

#[test]
fn guardrails_round_trip_through_patch_and_clear() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let (_, key) = s.create_api_key(Some("team")).await.expect("create");
        assert_eq!(key.guardrails, None, "a new key has no policy");

        let policy = Guardrails {
            max_prompt_chars: Some(20_000),
            blocked: vec!["secret".into(), "ssn:".into()],
            scan_output: true,
            ..Guardrails::default()
        };
        let patched = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    guardrails: Some(Some(policy.clone())),
                    ..Default::default()
                },
            )
            .await
            .expect("patch")
            .expect("exists");
        assert_eq!(patched.guardrails, Some(policy.clone()));
        let read = s.get_api_key(key.id).await.expect("read").expect("row");
        assert_eq!(read.guardrails, Some(policy.clone()));
        assert_eq!(s.list_api_keys().await.expect("list"), vec![read]);

        let patched = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    guardrails: Some(Some(Guardrails {
                        max_prompt_chars: Some(500),
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .await
            .expect("patch")
            .expect("exists");
        assert_eq!(
            patched.guardrails,
            Some(Guardrails {
                max_prompt_chars: Some(500),
                ..Default::default()
            }),
            "an empty document replaces the policy, it does not merge into it"
        );

        let cleared = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    guardrails: Some(Some(Guardrails::default())),
                    ..Default::default()
                },
            )
            .await
            .expect("empty")
            .expect("exists");
        assert_eq!(cleared.guardrails, None);
        assert_eq!(
            s.get_api_key(key.id)
                .await
                .expect("read")
                .expect("row")
                .guardrails,
            None
        );

        s.update_api_key(
            key.id,
            &ApiKeyPatch {
                guardrails: Some(Some(policy)),
                ..Default::default()
            },
        )
        .await
        .expect("restore")
        .expect("exists");
        let cleared = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    guardrails: Some(None),
                    ..Default::default()
                },
            )
            .await
            .expect("clear")
            .expect("exists");
        assert_eq!(cleared.guardrails, None);
    });
}

#[test]
fn guardrails_reject_an_unenforceable_policy() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let (_, key) = s.create_api_key(Some("team")).await.expect("create");
        let reject = |policy: Guardrails| {
            let id = key.id;
            async move {
                let err = s
                    .update_api_key(
                        id,
                        &ApiKeyPatch {
                            guardrails: Some(Some(policy)),
                            ..Default::default()
                        },
                    )
                    .await
                    .expect_err("a bad policy is a client error");
                assert!(
                    matches!(err, rrouter_core::Error::BadRequest(_)),
                    "not a 400: {err:?}"
                );
                err.to_string()
            }
        };

        let message = reject(Guardrails {
            blocked: vec!["x".into(); Guardrails::MAX_BLOCKED_TERMS + 1],
            ..Default::default()
        })
        .await;
        assert!(message.contains("at most 200"), "{message}");

        let message = reject(Guardrails {
            blocked: vec!["x".repeat(Guardrails::MAX_TERM_CHARS + 1)],
            ..Default::default()
        })
        .await;
        assert!(message.contains("200 characters"), "{message}");

        let message = reject(Guardrails {
            blocked: vec![String::new()],
            ..Default::default()
        })
        .await;
        assert!(message.contains("must not be empty"), "{message}");

        assert_eq!(
            s.get_api_key(key.id)
                .await
                .expect("read")
                .expect("row")
                .guardrails,
            None,
            "nothing was stored"
        );

        let ok = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    guardrails: Some(Some(Guardrails {
                        blocked: vec!["x".repeat(Guardrails::MAX_TERM_CHARS)],
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .await
            .expect("patch")
            .expect("exists");
        assert!(ok.guardrails.is_some());
    });
}

#[test]
fn malformed_guardrails_blob_is_a_storage_failure() {
    let dir = TempDir::new("badpolicy");
    let store = dir.store();
    let id = Uuid::new_v4();
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("open raw");
        conn.execute(
            "INSERT INTO api_keys (id, key_hash, name, is_active, created_at, guardrails) \
             VALUES (?1, 'h', 'broken', 1, 1, '{\"blocked\": \"not-a-list\"}')",
            [id.to_string()],
        )
        .expect("broken row");
    }
    let err = rt()
        .block_on(store.get_api_key(id))
        .expect_err("a malformed policy cannot be read");
    assert!(
        matches!(err, rrouter_core::Error::Store(_)),
        "not a storage failure: {err:?}"
    );
}

#[test]
fn guardrails_match_case_insensitively_and_name_the_term() {
    let policy = Guardrails {
        blocked: vec!["Secret".into(), "ärger".into()],
        ..Default::default()
    };
    assert_eq!(policy.hit("my SECRET token"), Some("Secret"));
    assert_eq!(policy.hit("kein ÄRGER hier"), Some("ärger"));
    assert_eq!(policy.hit("nothing to see"), None);
    assert_eq!(
        policy.hit("CLASSIFIED secret"),
        Some("Secret"),
        "the policy's spelling is what the refusal names"
    );

    let none = Guardrails::default();
    assert_eq!(none.hit("anything"), None);
    assert!(none.is_empty());
    assert!(!none.scans_output(), "scan_output without terms is a no-op");
    let scan_only = Guardrails {
        scan_output: true,
        ..Default::default()
    };
    assert!(!scan_only.is_empty());
    assert!(!scan_only.scans_output(), "nothing to scan for");
    assert!(policy_with_term().scans_output());
}

fn policy_with_term() -> Guardrails {
    Guardrails {
        blocked: vec!["x".into()],
        scan_output: true,
        ..Default::default()
    }
}

#[test]
fn v13_database_migrates_to_current_with_the_guardrails_column() {
    let dir = TempDir::new("v13");
    let id = Uuid::new_v4();
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("open raw");
        drop(Store::open(&dir.db(), None).expect("current schema"));
        rewind_past_v24(&conn);
        conn.execute_batch(
            "ALTER TABLE api_keys DROP COLUMN guardrails; \
             ALTER TABLE api_keys DROP COLUMN scope; ALTER TABLE usage DROP COLUMN upstream_ms; ALTER TABLE user_sessions DROP COLUMN remember; DROP TABLE IF EXISTS team_members; DROP TABLE IF EXISTS teams; DROP INDEX IF EXISTS idx_usage_team_ts; DROP INDEX IF EXISTS idx_usage_connection_ts; ALTER TABLE api_keys DROP COLUMN team_id; ALTER TABLE usage DROP COLUMN team_id; DROP INDEX IF EXISTS idx_api_keys_system_kind; ALTER TABLE api_keys DROP COLUMN kind; ALTER TABLE api_keys DROP COLUMN sealed_secret; ALTER TABLE api_keys DROP COLUMN owner_user_id; ALTER TABLE provider_profiles DROP COLUMN currency; ALTER TABLE provider_profiles DROP COLUMN usd_rate; PRAGMA user_version = 13;",
        )
        .expect("rewind to v13");
        conn.execute(
            "INSERT INTO api_keys (id, key_hash, name, is_active, created_at) \
             VALUES (?1, 'h', 'legacy', 1, 1)",
            [id.to_string()],
        )
        .expect("legacy key");
    }

    let store = Store::open(&dir.db(), None).expect("open runs the v14 step");
    let key = rt()
        .block_on(store.get_api_key(id))
        .expect("read")
        .expect("legacy key survives");
    assert_eq!(key.guardrails, None, "a legacy key has no policy");
    assert_eq!(key.allowed_models, None, "and no other column changed");
    drop(store);

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version");
    assert_eq!(version, rrouter_store::SCHEMA_VERSION);
    let columns: i64 = conn
        .query_row(
            "SELECT count(*) FROM pragma_table_info('api_keys') WHERE name = 'guardrails'",
            [],
            |r| r.get(0),
        )
        .expect("column");
    assert_eq!(columns, 1, "the policy column exists after the migration");
}

#[test]
fn v14_database_migrates_to_current_with_the_template_tables() {
    let dir = TempDir::new("v14");
    let key = Uuid::new_v4();
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("open raw");
        drop(Store::open(&dir.db(), None).expect("current schema"));
        rewind_past_v24(&conn);
        conn.execute_batch(
            "DROP TABLE prompt_template_versions; DROP TABLE prompt_templates; \
             ALTER TABLE api_keys DROP COLUMN scope; ALTER TABLE usage DROP COLUMN upstream_ms; ALTER TABLE user_sessions DROP COLUMN remember; DROP TABLE IF EXISTS team_members; DROP TABLE IF EXISTS teams; DROP INDEX IF EXISTS idx_usage_team_ts; DROP INDEX IF EXISTS idx_usage_connection_ts; ALTER TABLE api_keys DROP COLUMN team_id; ALTER TABLE usage DROP COLUMN team_id; DROP INDEX IF EXISTS idx_api_keys_system_kind; ALTER TABLE api_keys DROP COLUMN kind; ALTER TABLE api_keys DROP COLUMN sealed_secret; ALTER TABLE api_keys DROP COLUMN owner_user_id; ALTER TABLE provider_profiles DROP COLUMN currency; ALTER TABLE provider_profiles DROP COLUMN usd_rate; PRAGMA user_version = 14;",
        )
        .expect("rewind to v14");
        conn.execute(
            "INSERT INTO api_keys (id, key_hash, name, is_active, created_at) \
             VALUES (?1, 'h', 'legacy', 1, 1)",
            [key.to_string()],
        )
        .expect("legacy key");
    }

    let store = Store::open(&dir.db(), None).expect("open runs the v15 step");
    rt().block_on(async {
        let created = store
            .create_template("legacy-app", "You are legacy.")
            .await
            .expect("templates table is writable");
        assert_eq!(created.version, 1);
        assert_eq!(
            store
                .template_versions(&created.id)
                .await
                .expect("history")
                .len(),
            1,
            "the history table is writable"
        );
        assert!(
            store.get_api_key(key).await.expect("read").is_some(),
            "a v14 key survives"
        );
    });
    drop(store);

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version");
    assert_eq!(version, rrouter_store::SCHEMA_VERSION);
    for table in ["prompt_templates", "prompt_template_versions"] {
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table' AND name = ?1",
                [table],
                |r| r.get(0),
            )
            .expect("table");
        assert_eq!(n, 1, "{table} exists after the migration");
    }
}

fn page_row(ts: i64, marker: &str) -> UsageRecord {
    UsageRecord {
        id: None,
        ts,
        request_id: Some(Uuid::from_u128(ts as u128)),
        trace_id: None,
        provider: "claude".to_string(),
        model: marker.to_string(),
        connection_id: None,
        endpoint: None,
        key_id: None,
        cost_micros: 0,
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
    }
}

fn walk_pages(s: &Store, limit: usize, since: Option<i64>) -> Vec<UsageRecord> {
    rt().block_on(async {
        let mut all = Vec::new();
        let mut cursor: Option<(i64, i64)> = None;
        loop {
            let (bt, bi) = match cursor {
                Some((t, i)) => (Some(t), Some(i)),
                None => (None, None),
            };
            let q = UsageQuery {
                limit,
                since,
                before_ts: bt,
                before_id: bi,
                ..Default::default()
            };
            let page = s.recent_usage(&q).await.expect("page");
            let short = page.len() < limit;
            cursor = page.last().map(|r| (r.ts, r.id.expect("id read back")));
            all.extend(page);
            if short {
                break;
            }
        }
        all
    })
}

#[test]
fn usage_cursor_pages_disjoint_and_ordered() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        for (ts, m) in [(10, "a"), (20, "b"), (30, "c"), (40, "d"), (50, "e")] {
            store.record_usage(&page_row(ts, m)).await.expect("insert");
        }
        let first = store.recent_usage(&query(2)).await.expect("first");
        assert_eq!(first.iter().map(|r| r.ts).collect::<Vec<_>>(), vec![50, 40]);
        let cursor_ts = first.last().expect("row").ts;
        let cursor_id = first.last().expect("row").id.expect("id");
        let second = store
            .recent_usage(&UsageQuery {
                limit: 2,
                before_ts: Some(cursor_ts),
                before_id: Some(cursor_id),
                ..Default::default()
            })
            .await
            .expect("second");
        assert_eq!(
            second.iter().map(|r| r.ts).collect::<Vec<_>>(),
            vec![30, 20]
        );
    });
    let all = walk_pages(&store, 2, None);
    let ts: Vec<i64> = all.iter().map(|r| r.ts).collect();
    assert_eq!(ts, vec![50, 40, 30, 20, 10], "every row once, newest first");
    let mut ids: Vec<i64> = all.iter().map(|r| r.id.expect("id")).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 5, "no id repeats across pages");
}

#[test]
fn usage_cursor_equal_timestamps_neither_drop_nor_repeat() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        for m in ["a", "b", "c", "d", "e"] {
            store.record_usage(&page_row(100, m)).await.expect("insert");
        }
        store
            .record_usage(&page_row(200, "newer"))
            .await
            .expect("insert");
    });
    let all = walk_pages(&store, 2, None);
    assert_eq!(all.len(), 6, "all rows returned: {all:?}");
    let mut ids: Vec<i64> = all.iter().map(|r| r.id.expect("id")).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 6, "no row repeats across pages");
    assert_eq!(all[0].model, "newer");
    let tied: Vec<i64> = all
        .iter()
        .filter(|r| r.ts == 100)
        .map(|r| r.id.expect("id"))
        .collect();
    assert!(
        tied.windows(2).all(|w| w[0] > w[1]),
        "tied rows in id-desc order: {tied:?}"
    );
}

#[test]
fn usage_cursor_composes_with_hours_window() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        for ts in [100, 200, 300, 400, 500] {
            store
                .record_usage(&page_row(ts, "x"))
                .await
                .expect("insert");
        }
        let at_400 = store
            .recent_usage(&UsageQuery {
                limit: 10,
                since: Some(400),
                ..Default::default()
            })
            .await
            .expect("400");
        let row_400 = at_400
            .iter()
            .find(|r| r.ts == 400)
            .expect("row 400")
            .id
            .expect("id");
        let page = store
            .recent_usage(&UsageQuery {
                limit: 2,
                since: Some(200),
                before_ts: Some(400),
                before_id: Some(row_400),
                ..Default::default()
            })
            .await
            .expect("page");
        assert_eq!(
            page.iter().map(|r| r.ts).collect::<Vec<_>>(),
            vec![300, 200]
        );
        let none = store
            .recent_usage(&UsageQuery {
                limit: 10,
                since: Some(600),
                before_ts: Some(600),
                ..Default::default()
            })
            .await
            .expect("none");
        assert!(none.is_empty(), "cursor and window agree on empty");
        let below = store
            .recent_usage(&UsageQuery {
                limit: 10,
                since: Some(200),
                before_ts: Some(200),
                before_id: Some(0),
                ..Default::default()
            })
            .await
            .expect("below");
        assert!(
            below.is_empty(),
            "nothing in the window is older than ts 200: {below:?}"
        );
    });
}

fn query(limit: usize) -> UsageQuery {
    UsageQuery {
        limit,
        ..Default::default()
    }
}

fn filter_row(
    ts: i64,
    provider: &str,
    model: &str,
    key: Option<Uuid>,
    status: u16,
    error: Option<&str>,
) -> UsageRecord {
    UsageRecord {
        provider: provider.to_string(),
        model: model.to_string(),
        key_id: key,
        status,
        error: error.map(str::to_string),
        ..page_row(ts, model)
    }
}

fn ts_of(s: &Store, q: &UsageQuery) -> Vec<i64> {
    rt().block_on(s.recent_usage(q))
        .expect("recent")
        .iter()
        .map(|r| r.ts)
        .collect()
}

fn walk_filtered(s: &Store, limit: usize, base: UsageQuery) -> Vec<UsageRecord> {
    rt().block_on(async {
        let mut all = Vec::new();
        let mut q = UsageQuery { limit, ..base };
        loop {
            let page = s.recent_usage(&q).await.expect("page");
            let short = page.len() < limit;
            if let Some(last) = page.last() {
                q.before_ts = Some(last.ts);
                q.before_id = last.id;
            }
            all.extend(page);
            if short {
                break;
            }
        }
        all
    })
}

#[test]
fn usage_filters_select_provider_model_key_and_status() {
    let store = Store::open_in_memory().expect("mem");
    let key = Uuid::new_v4();
    let other = Uuid::new_v4();
    rt().block_on(async {
        let rows = [
            filter_row(10, "openai", "gpt-4.1", Some(key), 200, None),
            filter_row(20, "openai", "gpt-4.1", Some(other), 500, None),
            filter_row(
                30,
                "anthropic",
                "claude",
                Some(key),
                200,
                Some("stream dropped"),
            ),
            filter_row(40, "openai", "gpt-4.1-mini", None, 200, None),
            filter_row(50, "openai", "openai/gpt-4.1", Some(key), 200, None),
        ];
        for r in &rows {
            store.record_usage(r).await.expect("insert");
        }
    });

    let openai = UsageQuery {
        provider: Some("openai".into()),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &openai), vec![50, 40, 20, 10]);
    let exact = UsageQuery {
        model: Some("gpt-4.1".into()),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &exact), vec![20, 10]);
    let both = UsageQuery {
        model: Some("openai/gpt-4.1".into()),
        bare_model: Some("gpt-4.1".into()),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &both), vec![50, 20, 10]);
    let by_key = UsageQuery {
        key_id: Some(key),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &by_key), vec![50, 30, 10]);
    let errors = UsageQuery {
        status: Some(StatusFilter::Error),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &errors), vec![30, 20]);
    let success = UsageQuery {
        status: Some(StatusFilter::Success),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &success), vec![50, 40, 10]);
    let openai_key = UsageQuery {
        provider: Some("openai".into()),
        key_id: Some(key),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &openai_key), vec![50, 10]);
    let key_error = UsageQuery {
        key_id: Some(key),
        status: Some(StatusFilter::Error),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &key_error), vec![30]);
    let openai_error = UsageQuery {
        provider: Some("openai".into()),
        status: Some(StatusFilter::Error),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &openai_error), vec![20]);
    let since_key = UsageQuery {
        since: Some(25),
        key_id: Some(key),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &since_key), vec![50, 30]);
    let model_success_key = UsageQuery {
        model: Some("gpt-4.1".into()),
        key_id: Some(key),
        status: Some(StatusFilter::Success),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &model_success_key), vec![10]);
    let mismatch = UsageQuery {
        provider: Some("anthropic".into()),
        model: Some("gpt-4.1".into()),
        ..query(10)
    };
    assert!(
        ts_of(&store, &mismatch).is_empty(),
        "provider and model must agree"
    );
}

#[test]
fn usage_filters_compose_with_the_cursor() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        for (i, ts) in [100, 100, 100, 200, 200, 300, 300, 300]
            .into_iter()
            .enumerate()
        {
            let status = if i % 2 == 1 { 500 } else { 200 };
            store
                .record_usage(&filter_row(ts, "openai", "gpt-4.1", None, status, None))
                .await
                .expect("insert");
        }
    });
    let errors = UsageQuery {
        status: Some(StatusFilter::Error),
        ..query(2)
    };
    let first = rt().block_on(store.recent_usage(&errors)).expect("first");
    assert_eq!(first.len(), 2, "a full filtered page");
    let last = first.last().expect("row");
    let second = rt()
        .block_on(store.recent_usage(&UsageQuery {
            before_ts: Some(last.ts),
            before_id: last.id,
            ..errors.clone()
        }))
        .expect("second");
    assert_eq!(
        second.len(),
        2,
        "the filtered walk continues past the first page"
    );
    let first_ids: Vec<i64> = first.iter().map(|r| r.id.expect("id")).collect();
    let second_ids: Vec<i64> = second.iter().map(|r| r.id.expect("id")).collect();
    assert!(
        first_ids.iter().all(|i| !second_ids.contains(i)),
        "pages are disjoint"
    );
    assert!(
        first.iter().chain(&second).all(|r| r.status == 500),
        "every page stays filtered"
    );

    let filtered: Vec<i64> = walk_filtered(
        &store,
        2,
        UsageQuery {
            status: Some(StatusFilter::Error),
            ..Default::default()
        },
    )
    .iter()
    .map(|r| r.id.expect("id"))
    .collect();
    let oracle: Vec<i64> = walk_filtered(&store, 3, Default::default())
        .iter()
        .filter(|r| r.status == 500)
        .map(|r| r.id.expect("id"))
        .collect();
    assert_eq!(filtered, oracle, "same rows, same order");
    assert_eq!(filtered.len(), 4);
}

#[test]
fn templates_create_list_get_rename_delete() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let support = s
            .create_template("support", "You are support.")
            .await
            .expect("create");
        assert_eq!(support.name, "support");
        assert_eq!(support.body, "You are support.");
        assert_eq!(support.version, 1);
        assert!(support.created_at > 0);
        assert_eq!(support.created_at, support.updated_at);
        assert_eq!(
            Uuid::parse_str(&support.id).expect("uuid id").to_string(),
            support.id,
            "template ids are UUID strings"
        );

        s.create_template("billing", "You are billing.")
            .await
            .expect("second");
        let all = s.list_templates().await.expect("list");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, "billing", "list is ordered by name");

        let got = s
            .get_template(&support.id)
            .await
            .expect("get")
            .expect("row");
        assert_eq!(got.body, "You are support.");
        assert!(s.get_template("no-such-id").await.expect("get").is_none());
        assert_eq!(
            s.get_template_by_name("support")
                .await
                .expect("by name")
                .expect("row")
                .id,
            support.id
        );

        let renamed = s
            .update_template(&support.id, Some("helpdesk"), "You are support.")
            .await
            .expect("rename");
        assert_eq!(renamed.name, "helpdesk");
        assert_eq!(renamed.body, "You are support.");
        assert_eq!(renamed.version, 1, "a rename does not create a revision");
        assert!(s
            .get_template_by_name("support")
            .await
            .expect("by name")
            .is_none());

        assert!(s.delete_template(&support.id).await.expect("delete"));
        assert!(!s.delete_template(&support.id).await.expect("delete again"));
        assert!(s.get_template(&support.id).await.expect("get").is_none());
        assert_eq!(s.list_templates().await.expect("list").len(), 1);
    });
}

#[test]
fn template_body_change_bumps_version_and_history_is_newest_first() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let t = s.create_template("agent", "one").await.expect("create");

        let same = s
            .update_template(&t.id, None, "one")
            .await
            .expect("same body");
        assert_eq!(same.version, 1, "an unchanged body is not a new revision");
        assert_eq!(same.updated_at, t.updated_at);
        assert_eq!(s.template_versions(&t.id).await.expect("history").len(), 1);

        let two = s
            .update_template(&t.id, None, "two")
            .await
            .expect("body change");
        assert_eq!(two.version, 2);
        assert_eq!(two.body, "two");
        assert_eq!(two.name, "agent");
        assert_eq!(two.created_at, t.created_at, "the first timestamp is kept");
        assert!(two.updated_at >= t.updated_at);

        let three = s
            .update_template(&t.id, Some("agent-v2"), "three")
            .await
            .expect("rename + body");
        assert_eq!(three.version, 3);
        assert_eq!(three.name, "agent-v2");

        let history = s.template_versions(&t.id).await.expect("history");
        let versions: Vec<i64> = history.iter().map(|v| v.version).collect();
        assert_eq!(versions, vec![3, 2, 1], "newest first");
        let bodies: Vec<&str> = history.iter().map(|v| v.body.as_str()).collect();
        assert_eq!(bodies, vec!["three", "two", "one"]);
        assert!(s
            .template_versions("no-such-id")
            .await
            .expect("history")
            .is_empty());
    });
}

#[test]
fn deleting_a_template_removes_its_versions() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let t = s.create_template("auditor", "v1").await.expect("create");
        s.update_template(&t.id, None, "v2").await.expect("bump");
        assert_eq!(s.template_versions(&t.id).await.expect("history").len(), 2);

        assert!(s.delete_template(&t.id).await.expect("delete"));
        assert!(
            s.template_versions(&t.id)
                .await
                .expect("history")
                .is_empty(),
            "the history rows go with the template"
        );

        let again = s
            .create_template("auditor", "fresh")
            .await
            .expect("recreate");
        assert_eq!(again.version, 1);
        assert_eq!(
            s.template_versions(&again.id).await.expect("history").len(),
            1
        );
    });
}

#[test]
fn template_duplicate_names_and_lengths_are_rejected() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let first = s.create_template("dup", "body").await.expect("create");
        let err = s
            .create_template("dup", "other")
            .await
            .expect_err("duplicate name");
        assert_eq!(err.status(), 400, "{err}");

        let other = s.create_template("other", "body").await.expect("second");
        let err = s
            .update_template(&other.id, Some("dup"), "body")
            .await
            .expect_err("rename onto a taken name");
        assert_eq!(err.status(), 400, "{err}");
        s.update_template(&first.id, Some("dup"), "body")
            .await
            .expect("same name");

        let err = s
            .update_template("missing", None, "body")
            .await
            .expect_err("unknown id");
        assert_eq!(err.status(), 404, "{err}");

        assert_eq!(
            s.create_template("", "b")
                .await
                .expect_err("empty")
                .status(),
            400
        );
        assert_eq!(
            s.create_template("   ", "b")
                .await
                .expect_err("blank")
                .status(),
            400
        );
        let long_name = "n".repeat(101);
        assert_eq!(
            s.create_template(&long_name, "b")
                .await
                .expect_err("long")
                .status(),
            400
        );
        s.create_template(&"n".repeat(100), "b")
            .await
            .expect("100-char name");

        s.create_template("max-body", &"x".repeat(100_000))
            .await
            .expect("max body");
        let err = s
            .create_template("over-body", &"x".repeat(100_001))
            .await
            .expect_err("over max body");
        assert_eq!(err.status(), 400, "{err}");
        assert!(
            s.get_template_by_name("over-body")
                .await
                .expect("lookup")
                .is_none(),
            "a rejected create writes nothing"
        );
    });
}

#[test]
fn account_quota_round_trips_and_unknown_windows_read_as_total() {
    let dir = TempDir::new("quota-crud");
    let store = dir.store();
    rt().block_on(async {
        let conn = store
            .create_connection("claude", "oauth", creds("t"), Some("acct"))
            .await
            .expect("connection");
        let quota = AccountQuota {
            connection_id: conn.id,
            window: BudgetWindow::Weekly,
            max_requests: 10,
            max_tokens: 1_000,
            max_cost_micros: 2_000,
        };
        store.set_account_quota(&quota).await.expect("set");
        assert_eq!(
            store.account_quotas().await.expect("read"),
            vec![quota.clone()]
        );

        let replaced = AccountQuota {
            window: BudgetWindow::Monthly,
            ..quota
        };
        store.set_account_quota(&replaced).await.expect("replace");
        assert_eq!(store.account_quotas().await.expect("read").len(), 1);
        assert_eq!(
            store.account_quotas().await.expect("read")[0].window,
            BudgetWindow::Monthly
        );

        store.clear_account_quota(conn.id).await.expect("clear");
        assert!(store.account_quotas().await.expect("read").is_empty());
        store
            .clear_account_quota(conn.id)
            .await
            .expect("clear is idempotent");
    });

    {
        let conn = rusqlite::Connection::open(dir.db()).expect("raw");
        conn.execute(
            "INSERT INTO account_quotas \n             (connection_id, window, max_requests, max_tokens, max_cost_micros, updated_at) \n             VALUES (?1, 'fortnight', 1, 0, 0, 1)",
            [Uuid::new_v4().to_string()],
        )
        .expect("insert unknown window");
    }
    let store = dir.store();
    let quotas = rt().block_on(store.account_quotas()).expect("read");
    assert_eq!(quotas[0].window, BudgetWindow::Total);
}

#[test]
fn account_quota_exhausts_only_on_usage_inside_its_window() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let daily = store
            .create_connection("claude", "oauth", creds("d"), Some("daily"))
            .await
            .expect("daily");
        let weekly = store
            .create_connection("claude", "oauth", creds("w"), Some("weekly"))
            .await
            .expect("weekly");
        let free = store
            .create_connection("claude", "oauth", creds("f"), Some("free"))
            .await
            .expect("free");

        store
            .set_account_quota(&AccountQuota {
                connection_id: daily.id,
                window: BudgetWindow::Daily,
                max_requests: 1,
                max_tokens: 0,
                max_cost_micros: 0,
            })
            .await
            .expect("daily quota");
        store
            .set_account_quota(&AccountQuota {
                connection_id: weekly.id,
                window: BudgetWindow::Weekly,
                max_requests: 1,
                max_tokens: 0,
                max_cost_micros: 0,
            })
            .await
            .expect("weekly quota");
        let starts = store.account_quota_states().await.expect("states");
        let reset_of = |connection: Uuid| -> i64 {
            starts
                .iter()
                .find(|s| s.quota.connection_id == connection)
                .and_then(|s| s.resets_at)
                .expect("a windowed quota advertises its reset")
        };
        const DAY: i64 = 86_400;
        let day_start = reset_of(daily.id) - DAY;
        let week_start = reset_of(weekly.id) - 7 * DAY;
        assert_eq!(
            window_start(BudgetWindow::Daily, day_start + 1),
            Some(day_start),
            "the store's reset settles on a daily window start"
        );

        let rec = |connection: Uuid, ts: i64| UsageRecord {
            id: None,
            ts,
            request_id: Some(Uuid::new_v4()),
            trace_id: None,
            provider: "claude".to_string(),
            model: "haiku".to_string(),
            connection_id: Some(connection),
            endpoint: Some("/v1/messages".to_string()),
            key_id: None,
            cost_micros: 0,
            input_tokens: 5,
            output_tokens: 5,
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

        store
            .record_usage(&rec(daily.id, day_start - 1))
            .await
            .expect("old daily row");
        let states = store.account_quota_states().await.expect("states");
        let daily_state = states
            .iter()
            .find(|s| s.quota.connection_id == daily.id)
            .expect("daily");
        assert_eq!(
            daily_state.usage.requests, 0,
            "a row before the window start is not spend"
        );
        assert!(!daily_state.exhausted);

        store
            .record_usage(&rec(daily.id, day_start + 1))
            .await
            .expect("today row");
        let states = store.account_quota_states().await.expect("states");
        let daily_state = states
            .iter()
            .find(|s| s.quota.connection_id == daily.id)
            .expect("daily");
        assert_eq!(daily_state.usage.requests, 1);
        assert!(daily_state.exhausted, "1 request against a limit of 1");
        assert!(
            daily_state
                .resets_at
                .is_some_and(|reset| reset > day_start + 1),
            "the reset lies past the usage inside the window"
        );

        let exhausted = store.exhausted_accounts().await.expect("exhausted");
        assert!(exhausted.connections.contains(&daily.id));
        assert!(
            !exhausted.connections.contains(&weekly.id),
            "a row outside the week is no spend"
        );
        assert!(
            !exhausted.connections.contains(&free.id),
            "no quota is unlimited"
        );
        assert!(exhausted.retry_after_secs.is_some_and(|wait| wait > 0));

        store
            .record_usage(&rec(weekly.id, week_start + 1))
            .await
            .expect("week row");
        let exhausted = store.exhausted_accounts().await.expect("exhausted");
        assert!(exhausted.connections.contains(&weekly.id));
    });
}

#[test]
fn account_quota_enforces_token_and_cost_limits() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let cost = store
            .create_connection("claude", "oauth", creds("c"), Some("cost"))
            .await
            .expect("cost");
        let tokens = store
            .create_connection("claude", "oauth", creds("t"), Some("tokens"))
            .await
            .expect("tokens");
        store
            .set_account_quota(&AccountQuota {
                connection_id: cost.id,
                window: BudgetWindow::Daily,
                max_requests: 0,
                max_tokens: 0,
                max_cost_micros: 1_000,
            })
            .await
            .expect("cost quota");
        store
            .set_account_quota(&AccountQuota {
                connection_id: tokens.id,
                window: BudgetWindow::Daily,
                max_requests: 0,
                max_tokens: 100,
                max_cost_micros: 0,
            })
            .await
            .expect("token quota");
        let states = store.account_quota_states().await.expect("states");
        let day_start = states
            .iter()
            .find(|s| s.quota.connection_id == cost.id)
            .and_then(|s| s.resets_at)
            .expect("a daily quota advertises its reset")
            - 86_400;
        let rec = |connection: Uuid, cost_micros: u64, input: u32, output: u32| UsageRecord {
            id: None,
            ts: day_start + 10,
            request_id: Some(Uuid::new_v4()),
            trace_id: None,
            provider: "claude".to_string(),
            model: "haiku".to_string(),
            connection_id: Some(connection),
            endpoint: Some("/v1/messages".to_string()),
            key_id: None,
            cost_micros,
            input_tokens: input,
            output_tokens: output,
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
        store
            .record_usage(&rec(cost.id, 600, 1, 1))
            .await
            .expect("cost row 1");
        store
            .record_usage(&rec(tokens.id, 0, 60, 40))
            .await
            .expect("token row");
        let exhausted = store.exhausted_accounts().await.expect("exhausted");
        assert!(
            !exhausted.connections.contains(&cost.id),
            "600 of 1000 micros is not spent up"
        );
        assert!(
            exhausted.connections.contains(&tokens.id),
            "100 tokens of 100"
        );

        store
            .record_usage(&rec(cost.id, 600, 1, 1))
            .await
            .expect("cost row 2");
        let exhausted = store.exhausted_accounts().await.expect("exhausted");
        assert!(exhausted.connections.contains(&cost.id));
        let costs = store
            .account_usage_by_connection(None)
            .await
            .expect("costs");
        assert_eq!(costs[&cost.id].cost_micros, 1_200);
        assert_eq!(costs[&tokens.id].tokens, 100);
    });
}

#[test]
fn v16_database_migrates_to_current_with_account_quotas() {
    let dir = TempDir::new("v16-quotas");
    drop(Store::open(&dir.db(), None).expect("current schema"));
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("raw");
        rewind_past_v24(&conn);
        conn.execute_batch("DROP TABLE account_quotas; ALTER TABLE usage DROP COLUMN upstream_ms; ALTER TABLE user_sessions DROP COLUMN remember; DROP TABLE IF EXISTS team_members; DROP TABLE IF EXISTS teams; DROP INDEX IF EXISTS idx_usage_team_ts; DROP INDEX IF EXISTS idx_usage_connection_ts; ALTER TABLE api_keys DROP COLUMN team_id; ALTER TABLE usage DROP COLUMN team_id; DROP INDEX IF EXISTS idx_api_keys_system_kind; ALTER TABLE api_keys DROP COLUMN kind; ALTER TABLE api_keys DROP COLUMN sealed_secret; ALTER TABLE api_keys DROP COLUMN owner_user_id; ALTER TABLE provider_profiles DROP COLUMN currency; ALTER TABLE provider_profiles DROP COLUMN usd_rate; PRAGMA user_version = 16;")
            .expect("rewind to v16");
    }
    let store = Store::open(&dir.db(), None).expect("open runs the v17 step");
    assert!(rt()
        .block_on(store.account_quotas())
        .expect("quota read")
        .is_empty());
    let connection = rt()
        .block_on(store.create_connection("claude", "oauth", creds("t"), Some("acct")))
        .expect("connection");
    rt().block_on(store.set_account_quota(&AccountQuota {
        connection_id: connection.id,
        window: BudgetWindow::Daily,
        max_requests: 5,
        max_tokens: 0,
        max_cost_micros: 0,
    }))
    .expect("quota write works after the migration");
    drop(store);

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version");
    assert_eq!(version, rrouter_store::SCHEMA_VERSION);
    let columns: i64 = conn
        .query_row(
            "SELECT count(*) FROM pragma_table_info('account_quotas')",
            [],
            |r| r.get(0),
        )
        .expect("columns");
    assert_eq!(columns, 6);
}

#[test]
fn v17_database_migrates_to_current_with_users() {
    let dir = TempDir::new("v17-users");
    drop(Store::open(&dir.db(), None).expect("current schema"));
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("raw");
        rewind_past_v24(&conn);
        conn.execute_batch(
            "DROP TABLE invites; DROP TABLE user_recovery_codes; DROP TABLE user_sessions; \
             DROP TABLE users; ALTER TABLE usage DROP COLUMN upstream_ms; DROP TABLE IF EXISTS team_members; DROP TABLE IF EXISTS teams; DROP INDEX IF EXISTS idx_usage_team_ts; DROP INDEX IF EXISTS idx_usage_connection_ts; ALTER TABLE api_keys DROP COLUMN team_id; ALTER TABLE usage DROP COLUMN team_id; DROP INDEX IF EXISTS idx_api_keys_system_kind; ALTER TABLE api_keys DROP COLUMN kind; ALTER TABLE api_keys DROP COLUMN sealed_secret; ALTER TABLE api_keys DROP COLUMN owner_user_id; ALTER TABLE provider_profiles DROP COLUMN currency; ALTER TABLE provider_profiles DROP COLUMN usd_rate; PRAGMA user_version = 17;",
        )
        .expect("rewind to v17");
    }
    let store = Store::open(&dir.db(), None).expect("open runs the v18 step");
    assert!(
        !rt().block_on(store.users_exist()).expect("users"),
        "a fresh v18 has no users"
    );
    let user = rt()
        .block_on(store.create_user(
            "Ada",
            "Ada@Example.com",
            "hash",
            rrouter_store::UserRole::Admin,
            true,
        ))
        .expect("create after migration");
    assert_eq!(user.email, "ada@example.com", "email normalised");
    assert_eq!(user.role, rrouter_store::UserRole::Admin);
    drop(store);

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version");
    assert_eq!(version, rrouter_store::SCHEMA_VERSION);
    for table in ["users", "user_sessions", "user_recovery_codes", "invites"] {
        let exists: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |r| r.get(0),
            )
            .expect("table");
        assert_eq!(exists, 1, "{table} exists");
    }
}

#[test]
fn ephemeral_sessions_are_pruned_on_boot_but_remember_me_survives() {
    let dir = TempDir::new("session-prune");
    let store = Store::open(&dir.db(), None).expect("store");
    let user = Uuid::new_v4();
    let now = 4_000_000_000i64;
    rt().block_on(async {
        store
            .create_session("ephemeral", user, now + 3600, false, None, None)
            .await
            .expect("ephemeral");
        store
            .create_session("remembered", user, now + 3600, true, None, None)
            .await
            .expect("remembered");
        assert_eq!(store.prune_ephemeral_sessions().await.expect("prune"), 1);
        let left = store.sessions_for_user(user).await.expect("sessions");
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].token_hash, "remembered");
    });
}

#[test]
fn session_device_metadata_is_bounded_and_optional() {
    let dir = TempDir::new("session-device");
    let store = Store::open(&dir.db(), None).expect("store");
    let user = Uuid::new_v4();
    let now = 4_000_000_000i64;
    let ua = "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) AppleWebKit/537.36 \
              (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
    let long_ip = "7".repeat(200);
    let long_ua = "A".repeat(2000);
    rt().block_on(async {
        store
            .create_session(
                "with-device",
                user,
                now,
                false,
                Some("203.0.113.7"),
                Some(ua),
            )
            .await
            .expect("device session");
        store
            .create_session("without-device", user, now, false, None, None)
            .await
            .expect("legacy-shaped session");
        store
            .create_session("bounded", user, now, false, Some(&long_ip), Some(&long_ua))
            .await
            .expect("oversized metadata");
        let rows = store.sessions_for_user(user).await.expect("sessions");
        let by_hash = |hash: &str| {
            rows.iter()
                .find(|row| row.token_hash == hash)
                .unwrap_or_else(|| panic!("{hash}"))
        };
        let device = by_hash("with-device");
        assert_eq!(device.ip.as_deref(), Some("203.0.113.7"));
        assert_eq!(device.user_agent.as_deref(), Some(ua));
        let none = by_hash("without-device");
        assert_eq!(none.ip, None);
        assert_eq!(none.user_agent, None);
        let bounded = by_hash("bounded");
        assert_eq!(
            bounded.ip.as_deref().map(str::len),
            Some(rrouter_store::MAX_SESSION_IP)
        );
        assert_eq!(
            bounded.user_agent.as_deref().map(str::len),
            Some(rrouter_store::MAX_SESSION_USER_AGENT)
        );
        assert!(!rows.is_empty());
    });
}

#[test]
fn v24_database_upgrades_with_legacy_rows_shared() {
    let dir = TempDir::new("v24-legacy");
    let (connection_id, key_id) = {
        let store = dir.store();
        let connection = rt()
            .block_on(store.create_connection("openai", "api_key", creds("tok"), Some("legacy")))
            .expect("connection");
        let (_, key) = rt()
            .block_on(store.create_api_key(Some("legacy")))
            .expect("key");
        (connection.id, key.id)
    };
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("raw");
        rewind_past_v24(&conn);
        conn.execute_batch(
            "DROP INDEX IF EXISTS idx_api_keys_system_kind; ALTER TABLE api_keys DROP COLUMN kind; ALTER TABLE api_keys DROP COLUMN sealed_secret; ALTER TABLE api_keys DROP COLUMN owner_user_id; ALTER TABLE provider_profiles DROP COLUMN currency; ALTER TABLE provider_profiles DROP COLUMN usd_rate; PRAGMA user_version = 24;",
        )
        .expect("rewind to v24");
        conn.execute(
            "INSERT INTO usage (ts, provider, model, status, connection_id) \
             VALUES (1, 'openai', 'gpt-4.1', 200, ?1)",
            [connection_id.to_string()],
        )
        .expect("legacy usage row");
    }

    let store = dir.store();
    let connection = rt()
        .block_on(store.get_connection(connection_id))
        .expect("connection read")
        .expect("the legacy connection still loads");
    assert_eq!(connection.provider, "openai");
    assert_eq!(connection.name.as_deref(), Some("legacy"));
    assert_eq!(connection.credentials.access_token.as_deref(), Some("tok"));
    let keys = rt().block_on(store.list_api_keys()).expect("keys");
    assert!(
        keys.iter().any(|k| k.id == key_id),
        "the legacy key still loads"
    );
    drop(store);

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version");
    assert_eq!(version, rrouter_store::SCHEMA_VERSION);
    let ownership: (Option<String>, Option<String>) = conn
        .query_row(
            "SELECT team_id, owner_user_id FROM connections WHERE id = ?1",
            [connection_id.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("ownership");
    assert_eq!(
        ownership,
        (None, None),
        "a v24 connection stays shared and unowned"
    );
    let usage_rows: i64 = conn
        .query_row(
            "SELECT count(*) FROM usage WHERE connection_id = ?1",
            [connection_id.to_string()],
            |r| r.get(0),
        )
        .expect("usage rows");
    assert_eq!(usage_rows, 1, "the legacy usage row survives");
    for table in [
        "events_outbox",
        "webhook_endpoints",
        "eval_suites",
        "eval_cases",
        "eval_runs",
        "eval_results",
    ] {
        let exists: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |r| r.get(0),
            )
            .expect("table");
        assert_eq!(exists, 1, "{table} exists after the upgrade");
    }
}

fn owned_connection(
    store: &Store,
    provider: &str,
    team: Option<Uuid>,
    token: &str,
) -> rrouter_store::Connection {
    rt().block_on(store.create_connection_owned(
        provider,
        "api_key",
        creds(token),
        None,
        team,
        None,
    ))
    .expect("connection")
}

#[test]
fn connection_scope_global_sees_shared_and_team_owned_accounts() {
    let dir = TempDir::new("conn-scope-global");
    let store = dir.store();
    let team = rt()
        .block_on(store.create_team("alpha", 0, 0, BudgetWindow::Total))
        .expect("team");
    let shared = owned_connection(&store, "openai", None, "shared");
    let owned = owned_connection(&store, "claude", Some(team.id), "owned");

    assert_eq!(shared.team_id, None, "an unowned account is shared");
    assert_eq!(owned.team_id, Some(team.id), "the insert keeps its owner");
    assert_eq!(owned.owner_user_id, None);

    let all = rt().block_on(store.list_connections(None)).expect("list");
    assert_eq!(all.len(), 2, "global sees both accounts");
    let scoped = rt()
        .block_on(store.list_connections_scoped(ConnectionScope::Global, None))
        .expect("scoped list");
    assert_eq!(scoped.len(), 2, "Global is the admin/reporting view");
    let reread = rt()
        .block_on(store.get_connection(owned.id))
        .expect("read")
        .expect("row");
    assert_eq!(
        reread.team_id,
        Some(team.id),
        "team survives the read mapping"
    );
}

#[test]
fn connection_scope_team_isolates_tenants() {
    let dir = TempDir::new("conn-scope-team");
    let store = dir.store();
    let alpha = rt()
        .block_on(store.create_team("alpha", 0, 0, BudgetWindow::Total))
        .expect("alpha");
    let beta = rt()
        .block_on(store.create_team("beta", 0, 0, BudgetWindow::Total))
        .expect("beta");
    let alpha_conn = owned_connection(&store, "openai", Some(alpha.id), "a");
    let beta_conn = owned_connection(&store, "openai", Some(beta.id), "b");
    let _shared = owned_connection(&store, "openai", None, "shared");

    let alpha_view = rt()
        .block_on(store.list_connections_scoped(ConnectionScope::Team(alpha.id), None))
        .expect("alpha");
    assert_eq!(
        alpha_view.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![alpha_conn.id],
        "alpha sees its own account and neither beta's nor the shared one"
    );
    let beta_view = rt()
        .block_on(store.list_connections_scoped(ConnectionScope::Team(beta.id), None))
        .expect("beta");
    assert_eq!(
        beta_view.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![beta_conn.id]
    );

    let alpha_claude = rt()
        .block_on(store.list_connections_scoped(ConnectionScope::Team(alpha.id), Some("claude")))
        .expect("alpha/claude");
    assert!(alpha_claude.is_empty());
    assert_eq!(
        rt().block_on(
            store.list_connections_scoped(ConnectionScope::Team(alpha.id), Some("openai"))
        )
        .expect("alpha/openai")
        .len(),
        1
    );
}

#[test]
fn connection_owner_can_be_reassigned_and_cleared() {
    let dir = TempDir::new("conn-scope-update");
    let store = dir.store();
    let team = rt()
        .block_on(store.create_team("alpha", 0, 0, BudgetWindow::Total))
        .expect("team");
    let user = Uuid::new_v4();
    let conn = owned_connection(&store, "openai", None, "k");

    rt().block_on(store.set_connection_owner(conn.id, Some(team.id), Some(user)))
        .expect("assign");
    let read = rt()
        .block_on(store.get_connection(conn.id))
        .expect("read")
        .expect("row");
    assert_eq!(read.team_id, Some(team.id));
    assert_eq!(read.owner_user_id, Some(user), "attribution is stored");
    assert_eq!(
        rt().block_on(store.list_connections_scoped(ConnectionScope::Team(team.id), None))
            .expect("team view")
            .len(),
        1
    );

    rt().block_on(store.set_connection_owner(conn.id, None, None))
        .expect("clear");
    let read = rt()
        .block_on(store.get_connection(conn.id))
        .expect("read")
        .expect("row");
    assert_eq!(read.team_id, None, "cleared to shared/instance-wide");
    assert_eq!(read.owner_user_id, None);
    assert!(
        rt().block_on(store.list_connections_scoped(ConnectionScope::Team(team.id), None))
            .expect("team view")
            .is_empty(),
        "a cleared account leaves the team view"
    );

    let missing = rt().block_on(store.set_connection_owner(conn.id, Some(Uuid::new_v4()), None));
    assert!(
        missing.is_err(),
        "a connection cannot point at a missing team"
    );
}

#[test]
fn deleting_a_team_releases_its_provider_accounts() {
    let dir = TempDir::new("conn-scope-delete");
    let store = dir.store();
    let team = rt()
        .block_on(store.create_team("alpha", 0, 0, BudgetWindow::Total))
        .expect("team");
    let conn = owned_connection(&store, "openai", Some(team.id), "k");

    assert!(rt().block_on(store.delete_team(team.id)).expect("delete"));
    let read = rt()
        .block_on(store.get_connection(conn.id))
        .expect("read")
        .expect("the account survives");
    assert_eq!(read.team_id, None, "released to shared/instance-wide");
    assert_eq!(
        rt().block_on(store.list_connections(None))
            .expect("global")
            .len(),
        1
    );
}

#[test]
fn usage_trace_id_roundtrips_and_absent_stays_null() {
    let dir = TempDir::new("usage-trace");
    let store = dir.store();
    let traced = Uuid::new_v4();
    let untraced = Uuid::new_v4();
    let trace = "4bf92f3577b34da6a3ce929d0e0e4736";
    for (request_id, trace_id) in [(traced, Some(trace)), (untraced, None)] {
        rt().block_on(store.record_usage(&UsageRecord {
            id: None,
            ts: 1_700_000_000,
            request_id: Some(request_id),
            trace_id: trace_id.map(str::to_owned),
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".to_string()),
            key_id: None,
            cost_micros: 0,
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
        }))
        .expect("record");
    }

    let row = rt()
        .block_on(store.usage_by_request(traced))
        .expect("read")
        .expect("row");
    assert_eq!(row.trace_id.as_deref(), Some(trace));
    let row = rt()
        .block_on(store.usage_by_request(untraced))
        .expect("read")
        .expect("row");
    assert_eq!(row.trace_id, None, "no trace context means NULL");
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

#[test]
fn usage_summary_by_connection_splits_and_sums() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let rec = |ts: i64, connection: Option<Uuid>, inp: u32, out: u32, st: u16| UsageRecord {
        id: None,
        ts,
        request_id: Some(Uuid::from_u128(ts as u128)),
        trace_id: None,
        provider: "claude".to_string(),
        model: "sonnet".to_string(),
        connection_id: connection,
        endpoint: Some("/v1/messages".to_string()),
        key_id: None,
        cost_micros: 10,
        input_tokens: inp,
        output_tokens: out,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        latency_ms: 100,
        ttft_ms: 0,
        upstream_ms: 0,
        status: st,
        streamed: false,
        error: (st >= 400).then(|| "upstream 500".to_string()),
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
    rt().block_on(async {
        s.record_usage(&rec(100, Some(first), 10, 20, 200))
            .await
            .expect("first 1");
        s.record_usage(&rec(200, Some(first), 30, 40, 200))
            .await
            .expect("first 2");
        s.record_usage(&rec(300, Some(second), 5, 6, 200))
            .await
            .expect("second");
        s.record_usage(&rec(400, None, 7, 8, 429))
            .await
            .expect("unattributed");

        let rows = s
            .usage_summary_by_connection(None, None)
            .await
            .expect("summary by connection");
        assert_eq!(rows.len(), 3, "one row per (connection, provider, model)");

        assert_eq!(rows[0].connection_id, None);
        assert_eq!((rows[0].requests, rows[0].errors), (1, 1));
        assert_eq!((rows[0].input_tokens, rows[0].output_tokens), (7, 8));

        let first_row = rows
            .iter()
            .find(|r| r.connection_id == Some(first))
            .expect("first connection row");
        assert_eq!(first_row.provider, "claude");
        assert_eq!(first_row.model, "sonnet");
        assert_eq!(first_row.requests, 2);
        assert_eq!(first_row.errors, 0);
        assert_eq!((first_row.input_tokens, first_row.output_tokens), (40, 60));
        assert_eq!(first_row.cost_micros, 20);
        assert_eq!(first_row.avg_latency_ms, 100);

        let second_row = rows
            .iter()
            .find(|r| r.connection_id == Some(second))
            .expect("second connection row");
        assert_eq!((second_row.requests, second_row.input_tokens), (1, 5));

        let recent = s
            .usage_summary_by_connection(Some(250), None)
            .await
            .expect("since");
        assert_eq!(recent.len(), 2);
        assert!(recent.iter().all(|r| r.requests == 1));
    });
}

#[test]
fn unrouted_reasons_buckets_pre_dispatch_failures_by_reason() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    let rec = |ts: i64, provider: &str, reason: Option<&str>| UsageRecord {
        id: None,
        ts,
        request_id: Some(Uuid::from_u128(ts as u128)),
        trace_id: None,
        provider: provider.to_string(),
        model: "gpt-4.1".to_string(),
        connection_id: None,
        endpoint: Some("/v1/chat/completions".to_string()),
        key_id: None,
        cost_micros: 0,
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        latency_ms: 1,
        ttft_ms: 0,
        upstream_ms: 0,
        status: 404,
        streamed: false,
        error: Some("no eligible upstream".to_string()),
        finish_reason: None,
        reasoning_effort: None,
        reasoning_tokens: 0,
        session_id: None,
        end_user: None,
        tag: None,
        requested_model: Some("gpt-4.1".to_string()),
        fallback_reason: None,
        unrouted_reason: reason.map(str::to_string),
        resolved_ref: None,
        route_trail: None,
    };
    rt().block_on(async {
        s.record_usage(&rec(100, "", Some("unknown_model")))
            .await
            .expect("unknown_model 1");
        s.record_usage(&rec(200, "", Some("unknown_model")))
            .await
            .expect("unknown_model 2");
        s.record_usage(&rec(300, "", Some("auth")))
            .await
            .expect("auth");
        s.record_usage(&rec(400, "", None)).await.expect("legacy");
        s.record_usage(&rec(500, "openai", None))
            .await
            .expect("served");

        let rows = s
            .unrouted_reasons_in_teams(None, None)
            .await
            .expect("breakdown");
        assert_eq!(rows.len(), 3, "rows: {rows:?}");
        let by_reason = |reason: &str| {
            rows.iter()
                .find(|r| r.reason == reason)
                .map(|r| r.requests)
                .unwrap_or(0)
        };
        assert_eq!(by_reason("unknown_model"), 2);
        assert_eq!(by_reason("auth"), 1);
        assert_eq!(by_reason("other"), 1, "legacy NULL reason folds into other");

        let unknown = rows.iter().find(|r| r.reason == "unknown_model").unwrap();
        assert_eq!(unknown.last_ts, Some(200));

        let recent = s
            .unrouted_reasons_in_teams(Some(250), None)
            .await
            .expect("since");
        assert_eq!(
            recent.iter().map(|r| r.requests).sum::<u64>(),
            2,
            "only ts>=250 rows"
        );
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

#[test]
fn provider_profiles_keep_a_currency_and_usd_rate_across_edits_and_restarts() {
    let dir = TempDir::new("profile-currency");
    let profile = ProviderProfile {
        provider: "vilao".into(),
        code: "vilao".into(),
        display: Some("Vilao".into()),
        dialect: Some("openai".into()),
        base_url: Some("https://vilao.example/v1".into()),
        created_at: 1,
        currency: "USD".into(),
        usd_rate: 1.0,
    };
    {
        let store = dir.store();
        rt().block_on(store.create_custom_provider(&profile))
            .expect("create");
        let found = rt()
            .block_on(store.provider_profile("vilao"))
            .expect("read")
            .expect("row");
        assert_eq!((found.currency.as_str(), found.usd_rate), ("USD", 1.0));
        let rate = 1.0 / 26000.0;
        assert!(rt()
            .block_on(store.set_provider_currency("vilao", "VND", rate))
            .expect("set"));
        assert!(!rt()
            .block_on(store.set_provider_currency("nobody", "VND", rate))
            .expect("set"));
    }
    let store = dir.store();
    let found = rt()
        .block_on(store.provider_profile("vilao"))
        .expect("read")
        .expect("row");
    assert_eq!(found.currency, "VND");
    assert_eq!(found.usd_rate, 1.0 / 26000.0);
    let edited = ProviderProfile {
        display: Some("Vilao 2".into()),
        ..found
    };
    assert!(rt()
        .block_on(store.update_custom_provider(&edited))
        .expect("update"));
    let again = rt()
        .block_on(store.provider_profile("vilao"))
        .expect("read")
        .expect("row");
    assert_eq!(
        (again.currency.as_str(), again.usd_rate),
        ("VND", 1.0 / 26000.0)
    );
}

#[test]
fn team_member_counts_batches_memberships_on_the_read_pool() {
    let dir = TempDir::new("team-member-counts");
    let store = dir.store();
    let rt = rt();
    rt.block_on(async {
        let empty = store.team_member_counts().await.expect("empty counts");
        assert!(empty.is_empty());

        let alpha = store
            .create_team("alpha", 0, 0, BudgetWindow::Total)
            .await
            .expect("alpha");
        let beta = store
            .create_team("beta", 0, 0, BudgetWindow::Daily)
            .await
            .expect("beta");
        let gamma = store
            .create_team("gamma", 0, 0, BudgetWindow::Weekly)
            .await
            .expect("gamma");

        let u1 = store
            .create_user(
                "One",
                "one@example.com",
                "hash",
                rrouter_store::UserRole::Member,
                false,
            )
            .await
            .expect("u1");
        let u2 = store
            .create_user(
                "Two",
                "two@example.com",
                "hash",
                rrouter_store::UserRole::Member,
                false,
            )
            .await
            .expect("u2");

        store
            .add_team_member(alpha.id, u1.id, rrouter_store::TeamRole::TeamAdmin)
            .await
            .expect("m1");
        store
            .add_team_member(alpha.id, u2.id, rrouter_store::TeamRole::Member)
            .await
            .expect("m2");
        store
            .add_team_member(beta.id, u1.id, rrouter_store::TeamRole::Viewer)
            .await
            .expect("m3");

        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let writer_store = store.clone();
        let holder = std::thread::spawn(move || {
            let _guard = writer_store.lock_writer_for_test();
            locked_tx.send(()).expect("signal locked");
            release_rx.recv().expect("wait release");
        });
        locked_rx.recv().expect("writer locked");

        let w0 = store.write_query_count();
        let r0 = store.read_query_count();
        let counts = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            store.team_member_counts(),
        )
        .await
        .expect("team_member_counts must not block on writer lock")
        .expect("counts");
        let members = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            store.team_members(alpha.id),
        )
        .await
        .expect("team_members must not block on writer lock")
        .expect("members");
        assert_eq!(store.write_query_count(), w0);
        assert_eq!(store.read_query_count() - r0, 2);

        release_tx.send(()).expect("release");
        holder.join().expect("join");

        assert_eq!(counts.get(&alpha.id), Some(&2));
        assert_eq!(counts.get(&beta.id), Some(&1));
        assert_eq!(counts.get(&gamma.id), None);
        assert_eq!(members.len(), 2);

        assert!(store
            .remove_team_member(alpha.id, u2.id)
            .await
            .expect("remove"));
        let after = store.team_member_counts().await.expect("after");
        assert_eq!(after.get(&alpha.id), Some(&1));
    });
}
