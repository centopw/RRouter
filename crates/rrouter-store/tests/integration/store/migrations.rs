use super::{creds, query, rt, TempDir};
use rrouter_store::{AccountQuota, ApiKeyPatch, BudgetWindow, KeyScope, Store};
use uuid::Uuid;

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

fn user_version(conn: &rusqlite::Connection) -> i64 {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version")
}

fn compatibility(conn: &rusqlite::Connection) -> Option<i64> {
    conn.query_row(
        "SELECT oldest_compatible FROM schema_compat WHERE id = 1",
        [],
        |r| r.get(0),
    )
    .ok()
}

#[test]
fn a_newer_database_with_a_compatible_record_reads_and_writes_at_its_own_version() {
    let dir = TempDir::new("compat-ahead");
    let (key_id, connection_id) = {
        let store = dir.store();
        let (_, key) = rt()
            .block_on(store.create_api_key(Some("before the upgrade")))
            .expect("key");
        let connection = rt()
            .block_on(store.create_connection("openai", "api_key", creds("tok"), Some("kept")))
            .expect("connection");
        (key.id, connection.id)
    };
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("raw");
        conn.execute_batch(&format!(
            "PRAGMA user_version = {}",
            rrouter_store::SCHEMA_VERSION + 1
        ))
        .expect("a newer build raised the version");
    }

    let store = dir.store();
    assert!(
        rt().block_on(store.get_api_key(key_id))
            .expect("read")
            .is_some(),
        "a row written before the upgrade still reads"
    );
    assert_eq!(
        rt().block_on(store.get_connection(connection_id))
            .expect("read")
            .expect("the connection still loads")
            .name
            .as_deref(),
        Some("kept")
    );
    let (_, fresh) = rt()
        .block_on(store.create_api_key(Some("after the upgrade")))
        .expect("write");
    rt().block_on(store.drain()).expect("drain");
    assert!(
        rt().block_on(store.get_api_key(fresh.id))
            .expect("read back")
            .is_some(),
        "a write at the newer version lands"
    );
    drop(store);

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    assert_eq!(
        user_version(&conn),
        rrouter_store::SCHEMA_VERSION + 1,
        "opening must not move the version"
    );
    assert_eq!(
        compatibility(&conn),
        Some(rrouter_store::SCHEMA_VERSION),
        "opening must not touch the record"
    );
}

#[test]
fn a_fresh_database_and_an_upgraded_one_both_record_the_oldest_compatible_schema() {
    let fresh = TempDir::new("compat-fresh");
    drop(fresh.store());
    let conn = rusqlite::Connection::open(fresh.db()).expect("reopen");
    assert_eq!(
        compatibility(&conn),
        Some(rrouter_store::SCHEMA_VERSION),
        "a fresh database records the oldest compatible schema"
    );
    assert_eq!(user_version(&conn), rrouter_store::SCHEMA_VERSION);

    let upgraded = TempDir::new("compat-upgraded");
    drop(upgraded.store());
    let conn = rusqlite::Connection::open(upgraded.db()).expect("raw");
    conn.execute_batch("DROP TABLE schema_compat; PRAGMA user_version = 62;")
        .expect("the old build's database");
    drop(conn);
    drop(upgraded.store());
    let conn = rusqlite::Connection::open(upgraded.db()).expect("reopen");
    assert_eq!(
        compatibility(&conn),
        Some(rrouter_store::SCHEMA_VERSION),
        "the upgrade writes the record"
    );
    assert_eq!(user_version(&conn), rrouter_store::SCHEMA_VERSION);
}
