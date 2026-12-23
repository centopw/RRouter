use rusqlite::Connection;

use super::postgres::PG_MIGRATIONS;
use super::sqlite::{migrate, stored_compatibility, MIGRATIONS, V55};
use super::{breaking_change, OLDEST_COMPATIBLE_SCHEMA, SCHEMA_VERSION};

const _: () = assert!(OLDEST_COMPATIBLE_SCHEMA <= SCHEMA_VERSION);

#[test]
fn migrate_is_idempotent_and_versioned() {
    let mut c = Connection::open_in_memory().expect("open");
    migrate(&mut c).expect("first");
    let v: i64 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version");
    assert_eq!(v, SCHEMA_VERSION);
    migrate(&mut c).expect("second");
    let tables: i64 = c
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN \
             ('connections','api_keys','model_aliases','disabled_models','combos','usage',\
              'attempts','connection_stats','key_models','response_cache',\
              'prompt_templates','prompt_template_versions','events_outbox',\
              'webhook_endpoints','eval_suites','eval_cases','eval_runs','eval_results',\
              'model_presets','model_preset_versions','user_model_preferences',\
              'request_captures')",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(tables, 22);
}

#[test]
fn newer_schema_is_refused() {
    let mut c = Connection::open_in_memory().expect("open");
    c.execute_batch("PRAGMA user_version = 99").expect("set");
    assert!(migrate(&mut c).is_err());
}

fn record(c: &Connection) -> Option<i64> {
    stored_compatibility(c).expect("compatibility record")
}

fn ahead(c: &mut Connection, stored: Option<i64>) {
    migrate(c).expect("migrate");
    c.execute_batch(&format!("PRAGMA user_version = {}", SCHEMA_VERSION + 1))
        .expect("raise the version");
    match stored {
        Some(value) => {
            c.execute(
                "UPDATE schema_compat SET oldest_compatible = ?1 WHERE id = 1",
                [value],
            )
            .expect("record");
        }
        None => {
            c.execute_batch("DROP TABLE schema_compat")
                .expect("drop the record");
        }
    }
}

#[test]
fn a_fresh_database_records_the_oldest_compatible_schema() {
    let mut c = Connection::open_in_memory().expect("open");
    migrate(&mut c).expect("migrate");
    assert_eq!(record(&c), Some(OLDEST_COMPATIBLE_SCHEMA));
}

#[test]
fn a_newer_database_with_a_compatible_record_opens_untouched() {
    let mut c = Connection::open_in_memory().expect("open");
    ahead(&mut c, Some(OLDEST_COMPATIBLE_SCHEMA));
    migrate(&mut c).expect("a database this build can still read opens");
    assert_eq!(user_version(&c), SCHEMA_VERSION + 1);
    assert_eq!(record(&c), Some(OLDEST_COMPATIBLE_SCHEMA));
}

#[test]
fn a_newer_database_whose_oldest_compatible_schema_is_newer_is_refused() {
    let mut c = Connection::open_in_memory().expect("open");
    ahead(&mut c, Some(SCHEMA_VERSION + 1));
    let error = migrate(&mut c).expect_err("refused");
    assert!(
        error.to_string().contains(&format!(
            "records compatibility only back to {}",
            SCHEMA_VERSION + 1
        )),
        "{error}"
    );
    assert_eq!(user_version(&c), SCHEMA_VERSION + 1);
    assert_eq!(record(&c), Some(SCHEMA_VERSION + 1));
}

#[test]
fn a_newer_database_without_a_record_is_refused() {
    let mut c = Connection::open_in_memory().expect("open");
    ahead(&mut c, None);
    let error = migrate(&mut c).expect_err("refused");
    assert!(
        error
            .to_string()
            .contains("carries no compatibility record"),
        "{error}"
    );
    assert_eq!(user_version(&c), SCHEMA_VERSION + 1);
}

#[test]
fn the_compatibility_check_names_what_an_older_build_cannot_read() {
    for sql in [
        "DROP TABLE usage;",
        "DROP TABLE IF EXISTS usage;",
        "ALTER TABLE usage DROP COLUMN tag;",
        "ALTER TABLE usage RENAME TO usage_old;",
        "ALTER TABLE usage RENAME COLUMN tag TO label;",
        "ALTER TABLE usage ALTER COLUMN tag TYPE BIGINT;",
        "ALTER TABLE usage ALTER COLUMN tag SET DATA TYPE BIGINT;",
        "ALTER TABLE usage ADD COLUMN tag TEXT NOT NULL;",
        "ALTER TABLE usage ADD flag INTEGER NOT NULL;",
        "ALTER TABLE usage DROP tag;",
        "ALTER TABLE IF EXISTS usage DROP COLUMN tag;",
        "ALTER TABLE IF EXISTS usage ADD COLUMN b INTEGER NOT NULL;",
        "ALTER TABLE ONLY usage ALTER COLUMN tag TYPE BIGINT;",
        "ALTER TABLE IF EXISTS ONLY usage ADD COLUMN b INTEGER NOT NULL;",
        "ALTER TABLE usage ADD COLUMN a INTEGER DEFAULT 0, ADD COLUMN b INTEGER NOT NULL;",
        "ALTER TABLE usage ALTER COLUMN a SET NOT NULL;",
        "ALTER TABLE usage ADD CONSTRAINT usage_tag_unique UNIQUE (tag);",
        "ALTER TABLE usage ADD CHECK (tag IS NOT NULL);",
        "ALTER TABLE usage ADD COLUMN tag TEXT, DROP COLUMN legacy;",
        "CREATE UNIQUE INDEX idx_usage_tag ON usage(tag);",
        "CREATE OR REPLACE VIEW usage_view AS SELECT 1;",
        "CREATE TRIGGER usage_touch AFTER INSERT ON usage BEGIN SELECT 1; END;",
        "ALTER TABLE usage ADD COLUMN b INTEGER NOT NULL DEFAULT NULL;",
        "ALTER TABLE usage ADD COLUMN b INTEGER NOT /* required */ NULL;",
        "DELETE FROM usage;",
        "DROP INDEX IF EXISTS idx_usage_tag;",
        "VACUUM usage;",
        "CREATE TABLE fresh (id INTEGER); \
         ALTER TABLE usage ADD flag INTEGER NOT NULL;",
    ] {
        let reason = breaking_change(sql).expect(sql);
        assert!(
            reason.contains("is not known to be safe for an older version"),
            "{sql}: {reason}"
        );
    }
    let reason = breaking_change("DELETE FROM usage").expect("an unknown statement");
    assert!(reason.starts_with("DELETE FROM USAGE "), "{reason}");
    for sql in [
        "CREATE TABLE fresh (id INTEGER);",
        "CREATE INDEX IF NOT EXISTS idx_usage_tag ON usage(tag);",
        "INSERT INTO usage (id) VALUES (1);",
        "UPDATE usage SET tag = 'x';",
        "ALTER TABLE usage ADD COLUMN tag TEXT;",
        "ALTER TABLE usage ADD COLUMN n INTEGER NOT NULL DEFAULT 0;",
        "ALTER TABLE usage ADD COLUMN type TEXT;",
        "ALTER TABLE usage ADD COLUMN note TEXT DEFAULT 'a,b';",
        "ALTER TABLE usage ADD COLUMN a INTEGER DEFAULT 0, ADD COLUMN b INTEGER;",
        "ALTER TABLE IF EXISTS usage ADD COLUMN tag TEXT;",
        "ALTER TABLE ONLY usage ADD COLUMN n INTEGER NOT NULL DEFAULT 0;",
        "ALTER TABLE IF EXISTS ONLY usage ADD COLUMN tag TEXT;",
        MIGRATIONS[62],
        PG_MIGRATIONS[62],
    ] {
        assert_eq!(breaking_change(sql), None, "{sql}");
    }
}

#[test]
fn no_migration_above_the_compatibility_floor_breaks_older_builds() {
    for (backend, migrations) in [("sqlite", MIGRATIONS), ("postgres", PG_MIGRATIONS)] {
        for (index, sql) in migrations.iter().enumerate() {
            let version = index as i64 + 1;
            if version <= OLDEST_COMPATIBLE_SCHEMA {
                continue;
            }
            if let Some(reason) = breaking_change(sql) {
                panic!(
                    "{backend} migration {version}: {reason}; a build at \
                     {OLDEST_COMPATIBLE_SCHEMA} cannot read it, so keep the change additive or \
                     raise OLDEST_COMPATIBLE_SCHEMA to {version} and call it breaking in the \
                     release notes"
                );
            }
        }
    }
}

fn at_version(c: &mut Connection, version: i64) {
    for (index, sql) in MIGRATIONS.iter().enumerate().take(version as usize) {
        c.execute_batch(sql).expect("apply migration");
        c.execute_batch(&format!("PRAGMA user_version = {}", index + 1))
            .expect("bump version");
    }
}

fn user_version(c: &Connection) -> i64 {
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version")
}

fn has_table(c: &Connection, table: &str) -> bool {
    c.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |r| r.get::<_, i64>(0),
    )
    .expect("table lookup")
        == 1
}

fn has_column(c: &Connection, table: &str, column: &str) -> bool {
    let mut stmt = c
        .prepare(&format!("PRAGMA table_info({table})"))
        .expect("prepare");
    let names: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .expect("columns")
        .flatten()
        .collect();
    names.iter().any(|name| name == column)
}

fn has_index(c: &Connection, table: &str, index: &str) -> bool {
    let mut stmt = c
        .prepare(&format!("PRAGMA index_list({table})"))
        .expect("prepare");
    let names: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .expect("indexes")
        .flatten()
        .collect();
    names.iter().any(|name| name == index)
}

#[test]
fn upgrades_from_v21_landing_v22_and_v23() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 21);
    assert_eq!(user_version(&c), 21);

    migrate(&mut c).expect("upgrade");
    assert_eq!(user_version(&c), SCHEMA_VERSION);

    assert!(has_index(&c, "usage", "idx_usage_connection_ts"));

    let tables: i64 = c
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN \
             ('teams','team_members')",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(tables, 2);
    for column in ["team_id", "user_id", "role", "created_at"] {
        assert!(
            has_column(&c, "team_members", column),
            "team_members.{column}"
        );
    }
    for column in [
        "id",
        "name",
        "created_at",
        "budget_tokens",
        "budget_micros",
        "budget_window",
    ] {
        assert!(has_column(&c, "teams", column), "teams.{column}");
    }
    for (table, column) in [("api_keys", "team_id"), ("usage", "team_id")] {
        assert!(has_column(&c, table, column), "{table}.{column}");
    }
    assert!(has_index(&c, "usage", "idx_usage_team_ts"));
}

#[test]
fn upgrades_from_v23_landing_v24_credits() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 23);
    assert_eq!(user_version(&c), 23);

    migrate(&mut c).expect("upgrade");
    assert_eq!(user_version(&c), SCHEMA_VERSION);

    let tables: i64 = c
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN \
             ('credit_accounts','credit_ledger')",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(tables, 2);
    for column in [
        "subject_kind",
        "subject_id",
        "balance_micros",
        "reserved_micros",
        "overdraft_micros",
        "low_balance_micros",
        "updated_at",
    ] {
        assert!(
            has_column(&c, "credit_accounts", column),
            "credit_accounts.{column}"
        );
    }
    for column in [
        "id",
        "ts",
        "subject_kind",
        "subject_id",
        "kind",
        "delta_micros",
        "balance_after_micros",
        "request_id",
        "note",
        "actor",
    ] {
        assert!(
            has_column(&c, "credit_ledger", column),
            "credit_ledger.{column}"
        );
    }
    assert!(has_index(
        &c,
        "credit_ledger",
        "idx_credit_ledger_subject_ts"
    ));
    assert!(has_index(&c, "credit_ledger", "idx_credit_ledger_request"));
}

#[test]
fn v24_accepts_a_legacy_key_as_a_credit_subject() {
    let mut c = Connection::open_in_memory().expect("open");
    migrate(&mut c).expect("migrate");

    c.execute(
        "INSERT INTO api_keys (id, key_hash, is_active, created_at) VALUES ('k', 'h', 1, 1)",
        [],
    )
    .expect("legacy key");
    c.execute(
        "INSERT INTO usage (ts, provider, model, status) VALUES (1, 'openai', 'gpt-4.1', 200)",
        [],
    )
    .expect("legacy usage row");

    let team: Option<String> = c
        .query_row("SELECT team_id FROM api_keys WHERE id = 'k'", [], |r| {
            r.get(0)
        })
        .expect("team_id");
    assert_eq!(team, None, "a legacy key has no team");

    c.execute(
        "INSERT INTO credit_accounts (subject_kind, subject_id, updated_at) \
         VALUES ('key', 'k', 1)",
        [],
    )
    .expect("credit account for a key");
    let (balance, reserved, overdraft, low): (i64, i64, i64, i64) = c
        .query_row(
            "SELECT balance_micros, reserved_micros, overdraft_micros, low_balance_micros \
             FROM credit_accounts WHERE subject_kind = 'key' AND subject_id = 'k'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .expect("account defaults");
    assert_eq!(
        (balance, reserved, overdraft, low),
        (0, 0, 0, 0),
        "a new account holds nothing, reserves nothing and has no overdraft"
    );

    assert!(c
        .execute(
            "INSERT INTO credit_accounts (subject_kind, subject_id, updated_at) \
             VALUES ('key', 'k', 2)",
            [],
        )
        .is_err());

    let insert = "INSERT INTO credit_ledger \
         (id, ts, subject_kind, subject_id, kind, delta_micros, balance_after_micros, request_id) \
         VALUES (?1, 1, 'key', 'k', ?2, 1000, 1000, NULL)";
    c.execute(insert, rusqlite::params!["topup-1", "topup"])
        .expect("first top-up");
    c.execute(insert, rusqlite::params!["topup-2", "topup"])
        .expect("second top-up");

    let debit = "INSERT INTO credit_ledger \
         (id, ts, subject_kind, subject_id, kind, delta_micros, balance_after_micros, request_id) \
         VALUES (?1, 1, 'key', 'k', 'debit', -10, 990, 'req-1')";
    c.execute(debit, rusqlite::params!["debit-1"])
        .expect("debit");
    assert!(
        c.execute(debit, rusqlite::params!["debit-2"]).is_err(),
        "the same request cannot be charged twice"
    );
}

#[test]
fn upgrades_from_v53_landing_tier_and_team_allowlist() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 53);
    assert_eq!(user_version(&c), 53);

    migrate(&mut c).expect("upgrade");
    assert_eq!(user_version(&c), SCHEMA_VERSION);

    assert!(has_column(&c, "combos", "tier"), "combos.tier");
    assert!(
        has_column(&c, "teams", "allowed_models"),
        "teams.allowed_models"
    );

    c.execute(
        "INSERT INTO teams (id, name, created_at) VALUES ('t', 'Eng', 1)",
        [],
    )
    .expect("team");
    let allowlist: Option<String> = c
        .query_row("SELECT allowed_models FROM teams WHERE id = 't'", [], |r| {
            r.get(0)
        })
        .expect("allowlist");
    assert_eq!(allowlist, None, "an unlabelled team is unrestricted");
}

#[test]
fn team_columns_are_optional_and_budgets_default_to_unlimited() {
    let mut c = Connection::open_in_memory().expect("open");
    migrate(&mut c).expect("migrate");

    c.execute(
        "INSERT INTO api_keys (id, key_hash, is_active, created_at) VALUES ('k', 'h', 1, 1)",
        [],
    )
    .expect("api_keys without a team");
    c.execute(
        "INSERT INTO usage (ts, provider, model, status) VALUES (1, 'openai', 'gpt-4.1', 200)",
        [],
    )
    .expect("usage without a team");
    c.execute(
        "INSERT INTO teams (id, name, created_at) VALUES ('t', 'Eng', 1)",
        [],
    )
    .expect("team");
    c.execute(
        "INSERT INTO team_members (team_id, user_id, created_at) VALUES ('t', 'u', 1)",
        [],
    )
    .expect("member");

    let (tokens, micros, window): (i64, i64, String) = c
        .query_row(
            "SELECT budget_tokens, budget_micros, budget_window FROM teams WHERE id = 't'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("budgets");
    assert_eq!((tokens, micros, window.as_str()), (0, 0, "total"));

    let role: String = c
        .query_row(
            "SELECT role FROM team_members WHERE team_id = 't' AND user_id = 'u'",
            [],
            |r| r.get(0),
        )
        .expect("role");
    assert_eq!(role, "member");

    assert!(c
        .execute(
            "INSERT INTO team_members (team_id, user_id, created_at) VALUES ('t', 'u', 2)",
            [],
        )
        .is_err());
}

#[test]
fn upgrades_from_v24_landing_v25_v26_v27() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 24);
    assert_eq!(user_version(&c), 24);
    for table in ["credit_accounts", "credit_ledger"] {
        assert!(has_table(&c, table), "{table} exists before the upgrade");
    }

    migrate(&mut c).expect("upgrade");
    assert_eq!(user_version(&c), SCHEMA_VERSION);

    assert!(has_column(&c, "usage", "trace_id"));
    assert!(has_index(&c, "usage", "idx_usage_trace"));
    for column in [
        "id",
        "type",
        "payload",
        "created_at",
        "next_attempt_at",
        "attempts",
        "status",
        "last_error",
        "delivered_at",
    ] {
        assert!(
            has_column(&c, "events_outbox", column),
            "events_outbox.{column}"
        );
    }
    assert!(has_index(&c, "events_outbox", "idx_events_outbox_due"));
    assert!(has_index(&c, "events_outbox", "idx_events_outbox_created"));
    for column in [
        "id",
        "url",
        "event_types",
        "secret_env",
        "enabled",
        "created_at",
        "updated_at",
    ] {
        assert!(
            has_column(&c, "webhook_endpoints", column),
            "webhook_endpoints.{column}"
        );
    }

    for column in ["team_id", "owner_user_id"] {
        assert!(
            has_column(&c, "connections", column),
            "connections.{column}"
        );
    }
    assert!(has_index(&c, "connections", "idx_connections_team"));

    for column in ["id", "name", "description", "created_at", "updated_at"] {
        assert!(
            has_column(&c, "eval_suites", column),
            "eval_suites.{column}"
        );
    }
    for column in ["id", "suite_id", "name", "input", "expected", "created_at"] {
        assert!(has_column(&c, "eval_cases", column), "eval_cases.{column}");
    }
    for column in [
        "id",
        "suite_id",
        "model",
        "status",
        "created_at",
        "completed_at",
        "summary",
    ] {
        assert!(has_column(&c, "eval_runs", column), "eval_runs.{column}");
    }
    for column in [
        "id",
        "run_id",
        "case_id",
        "output",
        "score",
        "latency_ms",
        "error",
        "created_at",
    ] {
        assert!(
            has_column(&c, "eval_results", column),
            "eval_results.{column}"
        );
    }
    for (table, index) in [
        ("eval_cases", "idx_eval_cases_suite"),
        ("eval_runs", "idx_eval_runs_suite"),
        ("eval_results", "idx_eval_results_run"),
        ("eval_results", "idx_eval_results_case"),
    ] {
        assert!(has_index(&c, table, index), "{table}.{index}");
    }

    for table in ["credit_accounts", "credit_ledger"] {
        assert!(has_table(&c, table), "{table} survives the upgrade");
    }
}

#[test]
fn upgrades_from_v27_landing_v28_session_metadata() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 27);
    assert_eq!(user_version(&c), 27);
    c.execute(
        "INSERT INTO user_sessions \
         (token_hash, user_id, created_at, expires_at, remember) \
         VALUES ('legacy', 'user-1', 1, 9999999999, 0)",
        [],
    )
    .expect("legacy session before the upgrade");

    migrate(&mut c).expect("upgrade");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
    for column in ["ip", "user_agent"] {
        assert!(
            has_column(&c, "user_sessions", column),
            "user_sessions.{column}"
        );
    }
    let (ip, user_agent): (Option<String>, Option<String>) = c
        .query_row(
            "SELECT ip, user_agent FROM user_sessions WHERE token_hash = 'legacy'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("legacy row survives");
    assert_eq!((ip, user_agent), (None, None));
}

#[test]
fn v24_rows_survive_and_new_tables_accept_defaults() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 24);
    c.execute(
        "INSERT INTO connections (id, provider, auth_type, data, created_at, updated_at) \
         VALUES ('c', 'openai', 'api_key', x'00', 1, 1)",
        [],
    )
    .expect("legacy connection");
    c.execute(
        "INSERT INTO api_keys (id, key_hash, is_active, created_at) VALUES ('k', 'h', 1, 1)",
        [],
    )
    .expect("legacy key");
    c.execute(
        "INSERT INTO usage (ts, provider, model, status, connection_id) \
         VALUES (1, 'openai', 'gpt-4.1', 200, 'c')",
        [],
    )
    .expect("legacy usage row");

    migrate(&mut c).expect("upgrade");

    let (team, owner): (Option<String>, Option<String>) = c
        .query_row(
            "SELECT team_id, owner_user_id FROM connections WHERE id = 'c'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("connection row");
    assert_eq!(
        (team.as_deref(), owner.as_deref()),
        (None, None),
        "a legacy connection stays shared and unowned"
    );
    let trace: Option<String> = c
        .query_row(
            "SELECT trace_id FROM usage WHERE connection_id = 'c'",
            [],
            |r| r.get(0),
        )
        .expect("usage row");
    assert_eq!(trace, None, "a legacy request has no trace id");
    let key_team: Option<String> = c
        .query_row("SELECT team_id FROM api_keys WHERE id = 'k'", [], |r| {
            r.get(0)
        })
        .expect("key row");
    assert_eq!(key_team, None);
    assert!(
        c.execute(
            "INSERT INTO connections (id, provider, auth_type, data, created_at, updated_at) \
             VALUES ('c', 'openai', 'api_key', x'00', 1, 1)",
            [],
        )
        .is_err(),
        "v26 adds no second identity: a connection id is still unique"
    );

    let insert_event =
        "INSERT INTO events_outbox (id, type, payload, created_at, next_attempt_at) \
         VALUES ('e', 'connection.degraded', '{}', 1, 1)";
    c.execute(insert_event, []).expect("outbox row");
    let (attempts, status, delivered, error): (i64, String, Option<i64>, Option<String>) = c
        .query_row(
            "SELECT attempts, status, delivered_at, last_error FROM events_outbox WHERE id = 'e'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .expect("outbox defaults");
    assert_eq!((attempts, status.as_str()), (0, "pending"));
    assert_eq!((delivered, error), (None, None));
    assert!(
        c.execute(insert_event, []).is_err(),
        "one row per event id: a retried enqueue cannot duplicate a delivery"
    );

    c.execute(
        "INSERT INTO webhook_endpoints (id, url, event_types, created_at) \
         VALUES ('w', 'https://example.test/hook', '[\"connection.degraded\"]', 1)",
        [],
    )
    .expect("endpoint");
    let (enabled, secret, updated): (i64, Option<String>, Option<i64>) = c
        .query_row(
            "SELECT enabled, secret_env, updated_at FROM webhook_endpoints WHERE id = 'w'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("endpoint defaults");
    assert_eq!(enabled, 1, "a new endpoint is live");
    assert_eq!(
        (secret, updated),
        (None, None),
        "no secret is stored, never edited"
    );

    c.execute(
        "INSERT INTO eval_suites (id, name, created_at, updated_at) VALUES ('s', 'smoke', 1, 1)",
        [],
    )
    .expect("suite");
    assert!(
        c.execute(
            "INSERT INTO eval_suites (id, name, created_at, updated_at) \
             VALUES ('s2', 'smoke', 1, 1)",
            [],
        )
        .is_err(),
        "suite names are unique"
    );
    c.execute(
        "INSERT INTO eval_cases (id, suite_id, input, created_at) VALUES ('c1', 's', 'hi', 1)",
        [],
    )
    .expect("case");
    c.execute(
        "INSERT INTO eval_runs (id, suite_id, model, status, created_at) \
         VALUES ('r', 's', 'gpt-4.1', 'running', 1)",
        [],
    )
    .expect("run");
    c.execute(
        "INSERT INTO eval_results (id, run_id, case_id, created_at) VALUES ('res', 'r', 'c1', 1)",
        [],
    )
    .expect("result");
    let (output, score, latency, error): (
        Option<String>,
        Option<f64>,
        Option<i64>,
        Option<String>,
    ) = c
        .query_row(
            "SELECT output, score, latency_ms, error FROM eval_results WHERE id = 'res'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .expect("result defaults");
    assert_eq!(
        (output, score, latency, error),
        (None, None, None, None),
        "a queued result has no answer yet"
    );
}

#[test]
fn upgrades_from_v42_landing_v43_connection_refusal() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 42);
    c.execute(
        "INSERT INTO connections (id, provider, auth_type, data, created_at, updated_at) \
         VALUES ('c', 'google-antigravity', 'oauth', X'00', 1, 1)",
        [],
    )
    .expect("v42 connection");
    assert!(!has_column(&c, "connections", "refusal"));
    migrate(&mut c).expect("upgrade");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
    let (refusal, active): (Option<String>, i64) = c
        .query_row(
            "SELECT refusal, is_active FROM connections WHERE id = 'c'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("row");
    assert_eq!(
        (refusal, active),
        (None, 1),
        "an upgraded account keeps routing and carries no refusal"
    );
}

#[test]
fn upgrades_from_v35_landing_v36_key_kind() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 35);
    c.execute(
        "INSERT INTO api_keys (id, key_hash, is_active, created_at) VALUES ('k', 'h', 1, 1)",
        [],
    )
    .expect("v35 key");
    assert!(!has_column(&c, "api_keys", "kind"));
    migrate(&mut c).expect("upgrade");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
    assert!(has_index(&c, "api_keys", "idx_api_keys_system_kind"));
    let (kind, sealed): (String, Option<Vec<u8>>) = c
        .query_row(
            "SELECT kind, sealed_secret FROM api_keys WHERE id = 'k'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("row");
    assert_eq!((kind.as_str(), sealed), ("user", None));
    let insert = "INSERT INTO api_keys (id, key_hash, is_active, created_at, kind) \
                  VALUES (?1, ?2, 1, 1, ?3)";
    c.execute(insert, ["u2", "h2", "user"])
        .expect("second user key");
    c.execute(insert, ["p1", "h3", "playground"])
        .expect("first playground key");
    assert!(
        c.execute(insert, ["p2", "h4", "playground"]).is_err(),
        "a second playground key violates the partial unique index"
    );
}

#[test]
fn upgrades_from_v33_landing_v34_quota_pings() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 33);
    assert_eq!(user_version(&c), 33);
    assert!(!has_table(&c, "quota_pings"));
    assert!(!has_table(&c, "quota_ping_samples"));
    migrate(&mut c).expect("upgrade");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
    assert!(has_table(&c, "quota_pings"));
    assert!(has_table(&c, "quota_ping_samples"));
    assert!(has_index(
        &c,
        "quota_ping_samples",
        "idx_quota_ping_samples_connection"
    ));
    c.execute(
        "INSERT INTO quota_pings (connection_id, updated_at) VALUES ('c', 1)",
        [],
    )
    .expect("ping defaults");
    let (mode, anchor, timezone): (String, String, String) = c
        .query_row(
            "SELECT mode, anchor, timezone FROM quota_pings WHERE connection_id = 'c'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("defaults");
    assert_eq!((mode.as_str(), anchor.as_str()), ("off", "09:30"));
    assert_eq!(timezone, "UTC");
}

#[test]
fn upgrades_from_v37_dropping_model_preferences() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 37);
    assert_eq!(user_version(&c), 37);
    assert!(has_table(&c, "model_preferences"));
    c.execute(
        "INSERT INTO model_preferences (model, provider, updated_at) \
         VALUES ('claude-haiku-5-5', 'opencode', 7)",
        [],
    )
    .expect("preference insert");
    migrate(&mut c).expect("upgrade");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
    assert!(!has_table(&c, "model_preferences"));
}

#[test]
fn upgrades_from_v31_landing_v32_eval_context_and_judge() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 31);
    assert_eq!(user_version(&c), 31);
    assert!(!has_column(&c, "eval_suites", "system_prompt"));
    assert!(!has_column(&c, "eval_runs", "judge_model"));
    c.execute(
        "INSERT INTO eval_suites (id, name, description, created_at, updated_at) \
         VALUES ('suite-1', 'legacy', 'before', 1, 1)",
        [],
    )
    .expect("legacy suite");
    c.execute(
        "INSERT INTO eval_runs (id, suite_id, model, status, created_at) \
         VALUES ('run-1', 'suite-1', 'openai/gpt-4.1', 'completed', 1)",
        [],
    )
    .expect("legacy run");

    migrate(&mut c).expect("upgrade");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
    assert!(has_column(&c, "eval_suites", "system_prompt"));
    assert!(has_column(&c, "eval_runs", "judge_model"));
    let (description, system_prompt): (Option<String>, Option<String>) = c
        .query_row(
            "SELECT description, system_prompt FROM eval_suites WHERE id = 'suite-1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("suite survives");
    assert_eq!(description.as_deref(), Some("before"));
    assert_eq!(system_prompt, None);
    let judge: Option<String> = c
        .query_row(
            "SELECT judge_model FROM eval_runs WHERE id = 'run-1'",
            [],
            |r| r.get(0),
        )
        .expect("run survives");
    assert_eq!(judge, None);
}

#[test]
fn upgrades_from_v30_landing_v31_combo_strategy() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 30);
    assert_eq!(user_version(&c), 30);
    c.execute(
        "INSERT INTO combos (id, name, models, created_at) \
         VALUES ('combo-1', 'legacy', '[\"openai/gpt-4.1\",\"claude/claude-sonnet-4-5\"]', 7)",
        [],
    )
    .expect("legacy combo");

    migrate(&mut c).expect("upgrade");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
    for column in ["strategy", "router_model", "cursor"] {
        assert!(has_column(&c, "combos", column), "combos.{column}");
    }
    let (models, strategy, router, cursor, created): (String, String, Option<String>, i64, i64) = c
        .query_row(
            "SELECT models, strategy, router_model, cursor, created_at FROM combos \
             WHERE name = 'legacy'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .expect("legacy combo survives");
    assert_eq!(models, "[\"openai/gpt-4.1\",\"claude/claude-sonnet-4-5\"]");
    assert_eq!(strategy, "fallback");
    assert_eq!(router, None);
    assert_eq!(cursor, 0);
    assert_eq!(created, 7, "identity and timestamp survive");
}

#[test]
fn upgrades_from_v29_landing_v30_model_presets() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 29);
    assert_eq!(user_version(&c), 29);
    for table in [
        "model_presets",
        "model_preset_versions",
        "user_model_preferences",
    ] {
        assert!(!has_table(&c, table), "{table} does not exist before v30");
    }

    migrate(&mut c).expect("upgrade");
    assert_eq!(user_version(&c), SCHEMA_VERSION);

    for column in [
        "id",
        "name",
        "description",
        "scope",
        "owner_user_id",
        "team_id",
        "is_default",
        "revision",
        "layout_json",
        "created_by",
        "created_at",
        "updated_at",
    ] {
        assert!(
            has_column(&c, "model_presets", column),
            "model_presets.{column}"
        );
    }
    for index in [
        "idx_model_presets_scope",
        "idx_model_presets_owner",
        "idx_model_presets_team",
    ] {
        assert!(has_index(&c, "model_presets", index), "{index}");
    }
    for column in [
        "preset_id",
        "revision",
        "layout_json",
        "created_by",
        "created_at",
    ] {
        assert!(
            has_column(&c, "model_preset_versions", column),
            "model_preset_versions.{column}"
        );
    }
    assert!(has_index(
        &c,
        "model_preset_versions",
        "idx_model_preset_versions_preset"
    ));
    for column in ["user_id", "active_preset_id", "updated_at"] {
        assert!(
            has_column(&c, "user_model_preferences", column),
            "user_model_preferences.{column}"
        );
    }

    let seed_layout = "{\"schema_version\":1,\"auto_include_new\":true,\"items\":[]}";
    let (name, scope, is_default, revision, layout, created_by): (
        String,
        String,
        i64,
        i64,
        String,
        Option<String>,
    ) = c
        .query_row(
            "SELECT name, scope, is_default, revision, layout_json, created_by \
             FROM model_presets WHERE id = '00000000-0000-0000-0000-000000000001'",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .expect("seeded default preset");
    assert_eq!(name, "default", "V49 stores the seeded name canonical");
    assert_eq!(scope, "global");
    assert_eq!((is_default, revision), (1, 1));
    assert_eq!(layout, seed_layout);
    assert_eq!(created_by, None);
    let defaults: i64 = c
        .query_row(
            "SELECT count(*) FROM model_presets WHERE is_default = 1",
            [],
            |r| r.get(0),
        )
        .expect("one default");
    assert_eq!(defaults, 1);

    let (snapshot_revision, snapshot_layout): (i64, String) = c
        .query_row(
            "SELECT revision, layout_json FROM model_preset_versions \
             WHERE preset_id = '00000000-0000-0000-0000-000000000001'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("seed snapshot");
    assert_eq!(snapshot_revision, 1);
    assert_eq!(snapshot_layout, seed_layout);

    c.execute(
        "INSERT INTO model_presets (id, name, layout_json, created_at, updated_at) \
         VALUES ('p2', 'Writing', '{}', 1, 1)",
        [],
    )
    .expect("insert with defaults");
    let (scope, is_default, revision): (String, i64, i64) = c
        .query_row(
            "SELECT scope, is_default, revision FROM model_presets WHERE id = 'p2'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("defaults");
    assert_eq!((scope.as_str(), is_default, revision), ("global", 0, 1));

    c.execute(
        "INSERT INTO user_model_preferences (user_id, active_preset_id, updated_at) \
         VALUES ('u', 'p2', 1)",
        [],
    )
    .expect("preference");
    assert!(c
        .execute(
            "INSERT INTO user_model_preferences (user_id, active_preset_id, updated_at) \
             VALUES ('u', 'p2', 2)",
            [],
        )
        .is_err());
    assert!(c
        .execute(
            "INSERT INTO user_model_preferences (user_id, updated_at) VALUES ('v', 1)",
            [],
        )
        .is_err());
}

#[test]
fn upgrades_from_v44_landing_v45_usage_fallback_reason() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 44);
    assert_eq!(user_version(&c), 44);
    assert!(!has_column(&c, "usage", "fallback_reason"));

    c.execute(
        "INSERT INTO usage (ts, request_id, provider, model, status) \
         VALUES (1000, 'req-pre-v45', 'openai', 'gpt-4.1', 200)",
        [],
    )
    .expect("pre-v45 usage row");

    migrate(&mut c).expect("upgrade to v45");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
    assert!(has_column(&c, "usage", "fallback_reason"));

    let legacy: Option<String> = c
        .query_row(
            "SELECT fallback_reason FROM usage WHERE request_id = 'req-pre-v45'",
            [],
            |r| r.get(0),
        )
        .expect("legacy row survives");
    assert_eq!(legacy, None);

    c.execute(
        "INSERT INTO usage (ts, request_id, provider, model, status, fallback_reason) \
         VALUES (1001, 'req-v45', 'opencode', 'big-pickle', 200, 'quota')",
        [],
    )
    .expect("v45 usage row");
    let reason: Option<String> = c
        .query_row(
            "SELECT fallback_reason FROM usage WHERE request_id = 'req-v45'",
            [],
            |r| r.get(0),
        )
        .expect("v45 row");
    assert_eq!(reason.as_deref(), Some("quota"));

    migrate(&mut c).expect("idempotent re-migrate");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
}

#[test]
fn upgrades_from_v45_landing_v46_default_group_and_group_slugs() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 45);
    assert_eq!(user_version(&c), 45);
    assert!(!has_column(&c, "api_keys", "default_group"));

    c.execute(
        "INSERT INTO api_keys (id, key_hash, name, is_active, created_at) \
         VALUES ('k-pre-v46', 'hash1', 'legacy', 1, 1000)",
        [],
    )
    .expect("pre-v46 api key");

    let pre_layout = r#"{
        "schema_version": 1,
        "auto_include_new": true,
        "groups": [
            {"id": "g-main", "name": "Main Group", "visible": true},
            {"id": "g-dup", "name": "main-group", "visible": true},
            {"id": "provider:openai", "name": "OpenAI", "provider": "openai", "visible": true}
        ],
        "items": []
    }"#;
    c.execute(
        "UPDATE model_presets SET layout_json = ?1 \
         WHERE id = '00000000-0000-0000-0000-000000000001'",
        rusqlite::params![pre_layout],
    )
    .expect("pre-v46 preset layout");

    migrate(&mut c).expect("upgrade to v46");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
    assert!(has_column(&c, "api_keys", "default_group"));

    let legacy_group: Option<String> = c
        .query_row(
            "SELECT default_group FROM api_keys WHERE id = 'k-pre-v46'",
            [],
            |r| r.get(0),
        )
        .expect("legacy key survives");
    assert_eq!(legacy_group, None);

    let updated_raw: String = c
        .query_row(
            "SELECT layout_json FROM model_presets \
             WHERE id = '00000000-0000-0000-0000-000000000001'",
            [],
            |r| r.get(0),
        )
        .expect("backfilled layout");
    let layout: crate::layout::LayoutDocument =
        serde_json::from_str(&updated_raw).expect("parse layout");
    assert_eq!(layout.groups[0].slug.as_deref(), Some("main-group"));
    assert_eq!(layout.groups[1].slug.as_deref(), Some("main-group-2"));
    assert_eq!(layout.groups[2].slug, None);

    migrate(&mut c).expect("idempotent re-migrate");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
}

#[test]
fn upgrades_from_v49_landing_v50_data_migrations() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 49);
    assert_eq!(user_version(&c), 49);
    assert!(!has_table(&c, "data_migrations"));

    migrate(&mut c).expect("upgrade to v50");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
    assert!(has_table(&c, "data_migrations"));
    let empty: i64 = c
        .query_row("SELECT COUNT(*) FROM data_migrations", [], |r| r.get(0))
        .expect("empty ledger");
    assert_eq!(empty, 0, "a schema upgrade records no data migration");

    c.execute(
        "INSERT INTO data_migrations (name, applied_at) VALUES ('legacy', 7)",
        [],
    )
    .expect("record a marker");

    migrate(&mut c).expect("idempotent re-migrate");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
    let (name, applied_at): (String, i64) = c
        .query_row("SELECT name, applied_at FROM data_migrations", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("marker survives");
    assert_eq!((name.as_str(), applied_at), ("legacy", 7));
}

#[test]
fn upgrades_from_v50_landing_v51_probe_runs() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 50);
    assert_eq!(user_version(&c), 50);
    assert!(!has_table(&c, "probe_runs"));

    migrate(&mut c).expect("upgrade to v51");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
    assert!(has_table(&c, "probe_runs"));
    assert!(has_index(&c, "probe_runs", "idx_probe_runs_model"));

    c.execute(
        "INSERT INTO probe_runs (id, model, kinds, status, created_at) \
         VALUES ('r1', 'openai/gpt', '[\"context\"]', 'running', 5)",
        [],
    )
    .expect("insert a run");
    let results: String = c
        .query_row("SELECT results FROM probe_runs WHERE id = 'r1'", [], |r| {
            r.get(0)
        })
        .expect("default results");
    assert_eq!(results, "[]");

    migrate(&mut c).expect("idempotent re-migrate");
    let count: i64 = c
        .query_row("SELECT COUNT(*) FROM probe_runs", [], |r| r.get(0))
        .expect("row survives");
    assert_eq!(count, 1);
}

#[test]
fn upgrades_from_v54_landing_v55_semantic_cache_scan_index() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 54);
    assert_eq!(user_version(&c), 54);
    assert!(has_index(&c, "semantic_cache", "idx_semantic_cache_scan"));

    c.execute_batch(V55).expect("apply v55");
    c.execute_batch("PRAGMA user_version = 55")
        .expect("bump version");
    assert_eq!(user_version(&c), 55);
    assert!(has_index(&c, "semantic_cache", "idx_semantic_cache_scan"));

    let plan: Vec<String> = {
        let mut stmt = c
            .prepare(
                "EXPLAIN QUERY PLAN \
                 SELECT id, embedding FROM semantic_cache \
                 WHERE embedding_model = ?1 AND provider = ?2 AND model = ?3 \
                   AND team_id = ?4 AND expires_at > ?5 \
                 ORDER BY id DESC LIMIT ?6",
            )
            .expect("prepare");
        stmt.query_map(
            rusqlite::params![
                "text-embedding-3-small",
                "openai",
                "gpt-4.1",
                "",
                100i64,
                512i64
            ],
            |r| r.get::<_, String>(3),
        )
        .expect("query")
        .map(|r| r.expect("row"))
        .collect()
    };
    assert!(
        plan.iter().any(|p| p.contains("idx_semantic_cache_scan")),
        "expected idx_semantic_cache_scan in plan: {plan:?}"
    );
    assert!(
        !plan.iter().any(|p| p.contains("TEMP B-TREE FOR ORDER BY")),
        "unexpected temp b-tree sort in plan: {plan:?}"
    );
}

#[test]
fn upgrades_from_v55_landing_v56_scoped_canonical_semantic_cache() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 55);
    assert_eq!(user_version(&c), 55);
    c.execute(
        "INSERT INTO semantic_cache \
         (prompt_hash, embedding_model, provider, model, team_id, embedding, body, created_at, expires_at, hits) \
         VALUES ('h1', 'emb', 'openai', 'gpt-4.1', '', X'0000803F', '{\"choices\":[]}', 10, 200, 0)",
        [],
    )
    .expect("insert legacy row");

    migrate(&mut c).expect("upgrade to v56");
    assert_eq!(user_version(&c), SCHEMA_VERSION);

    let remaining: i64 = c
        .query_row("SELECT COUNT(*) FROM semantic_cache", [], |r| r.get(0))
        .expect("count");
    assert_eq!(remaining, 0, "legacy incompatible rows must be cleared");
    assert!(has_column(&c, "semantic_cache", "scope_key"));
    assert!(has_column(&c, "semantic_cache", "constraint_hash"));
    assert!(has_column(&c, "semantic_cache", "body_format"));
    assert!(has_index(&c, "semantic_cache", "idx_semantic_cache_prompt"));
    assert!(has_index(&c, "semantic_cache", "idx_semantic_cache_scan"));
    assert!(has_index(
        &c,
        "semantic_cache",
        "idx_semantic_cache_expires"
    ));
    assert!(has_index(&c, "semantic_cache", "idx_semantic_cache_fifo"));

    let explain = |sql: &str| -> Vec<String> {
        let mut stmt = c
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .expect("prepare");
        stmt.query_map([], |r| r.get::<_, String>(3))
            .expect("query")
            .map(|r| r.expect("row"))
            .collect()
    };

    let scan_plan = explain(
        "SELECT id, embedding FROM semantic_cache \
         WHERE embedding_model = 'e' AND provider = 'p' AND model = 'm' \
           AND scope_key = 'k' AND constraint_hash = 'c' AND expires_at > 100 \
         ORDER BY id DESC LIMIT 512",
    );
    assert!(
        scan_plan
            .iter()
            .any(|p| p.contains("idx_semantic_cache_scan")),
        "expected idx_semantic_cache_scan in scan plan: {scan_plan:?}"
    );
    assert!(
        !scan_plan
            .iter()
            .any(|p| p.contains("TEMP B-TREE FOR ORDER BY")),
        "unexpected temp b-tree sort in scan plan: {scan_plan:?}"
    );

    let live_plan = explain(
        "SELECT 1 FROM semantic_cache \
         WHERE embedding_model = 'e' AND provider = 'p' AND model = 'm' \
           AND scope_key = 'k' AND constraint_hash = 'c' AND expires_at > 100 \
         LIMIT 1",
    );
    assert!(
        live_plan
            .iter()
            .any(|p| p.contains("idx_semantic_cache_scan")),
        "expected idx_semantic_cache_scan in live check plan: {live_plan:?}"
    );

    let expire_plan = explain("DELETE FROM semantic_cache WHERE expires_at <= 100");
    assert!(
        expire_plan
            .iter()
            .any(|p| p.contains("idx_semantic_cache_expires")),
        "expected idx_semantic_cache_expires in expire plan: {expire_plan:?}"
    );

    let fifo_plan = explain(
        "DELETE FROM semantic_cache WHERE id IN ( \
         SELECT id FROM semantic_cache ORDER BY created_at ASC, id ASC LIMIT 5)",
    );
    assert!(
        fifo_plan
            .iter()
            .any(|p| p.contains("idx_semantic_cache_fifo")),
        "expected idx_semantic_cache_fifo in fifo plan: {fifo_plan:?}"
    );
    assert!(
        !fifo_plan
            .iter()
            .any(|p| p.contains("TEMP B-TREE FOR ORDER BY")),
        "unexpected temp b-tree sort in fifo plan: {fifo_plan:?}"
    );

    migrate(&mut c).expect("idempotent re-migrate");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
}

#[test]
fn v57_adds_audit_kind_id_index_and_serves_kind_queries() {
    let mut c = Connection::open_in_memory().expect("open");
    for (i, sql) in MIGRATIONS.iter().take(56).enumerate() {
        c.execute_batch(sql)
            .unwrap_or_else(|e| panic!("apply v{}: {e}", i + 1));
        c.pragma_update(None, "user_version", (i + 1) as i64)
            .expect("set version");
    }
    assert_eq!(user_version(&c), 56);
    assert!(!has_index(&c, "audit_events", "idx_audit_kind_id"));

    c.execute(
        "INSERT INTO audit_events (ts, kind, actor, ip, detail) VALUES (100, 'key_created', 'admin', '127.0.0.1', 'k1')",
        [],
    )
    .expect("insert existing audit row");

    migrate(&mut c).expect("upgrade to v57");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
    assert!(has_index(&c, "audit_events", "idx_audit_kind_id"));

    let count: i64 = c
        .query_row("SELECT COUNT(*) FROM audit_events", [], |r| r.get(0))
        .expect("count");
    assert_eq!(count, 1, "existing audit rows must be preserved");

    let explain = |sql: &str| -> Vec<String> {
        let mut stmt = c
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .expect("prepare");
        stmt.query_map([], |r| r.get::<_, String>(3))
            .expect("query")
            .map(|r| r.expect("row"))
            .collect()
    };

    let exact_kind_plan = explain(
        "SELECT id, ts, kind, actor, ip, detail FROM audit_events \
         WHERE kind = 'key_created' ORDER BY id DESC LIMIT 100",
    );
    assert!(
        exact_kind_plan
            .iter()
            .any(|p| p.contains("idx_audit_kind_id")),
        "expected idx_audit_kind_id in exact kind plan: {exact_kind_plan:?}"
    );
    assert!(
        !exact_kind_plan
            .iter()
            .any(|p| p.contains("TEMP B-TREE FOR ORDER BY")),
        "unexpected temp b-tree sort in exact kind plan: {exact_kind_plan:?}"
    );

    let exact_kind_cursor_plan = explain(
        "SELECT id, ts, kind, actor, ip, detail FROM audit_events \
         WHERE kind = 'key_created' AND id < 500 ORDER BY id DESC LIMIT 100",
    );
    assert!(
        exact_kind_cursor_plan
            .iter()
            .any(|p| p.contains("idx_audit_kind_id")),
        "expected idx_audit_kind_id in cursor kind plan: {exact_kind_cursor_plan:?}"
    );
    assert!(
        !exact_kind_cursor_plan
            .iter()
            .any(|p| p.contains("TEMP B-TREE FOR ORDER BY")),
        "unexpected temp b-tree sort in cursor kind plan: {exact_kind_cursor_plan:?}"
    );

    let category_cursor_plan = explain(
        "SELECT id, ts, kind, actor, ip, detail FROM audit_events \
         WHERE substr(kind, 1, 4) = 'key_' AND id < 500 ORDER BY id DESC LIMIT 100",
    );
    assert!(
        !category_cursor_plan
            .iter()
            .any(|p| p.contains("TEMP B-TREE FOR ORDER BY")),
        "unexpected temp b-tree sort in category cursor plan: {category_cursor_plan:?}"
    );

    migrate(&mut c).expect("idempotent re-migrate");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
}

#[test]
fn upgrades_from_v62_landing_capture_blocks() {
    let mut c = Connection::open_in_memory().expect("open");
    at_version(&mut c, 62);
    assert_eq!(
        record(&c),
        None,
        "the old build wrote no compatibility record"
    );
    c.execute(
        "INSERT INTO request_captures (request_id, ts, request_body, created_at, updated_at) \
         VALUES ('rid', 1, 'plain body', 1, 1)",
        [],
    )
    .expect("plain row");
    migrate(&mut c).expect("v63");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
    assert_eq!(record(&c), Some(OLDEST_COMPATIBLE_SCHEMA));
    assert!(has_table(&c, "capture_blocks"));
    assert!(!has_table(&c, "capture_block_orphans"));
    assert!(!has_column(&c, "capture_blocks", "seen"));
    for column in [
        "request_body_blocks",
        "response_body_blocks",
        "request_anatomy_blocks",
    ] {
        assert!(has_column(&c, "request_captures", column), "{}", column);
    }
    let (body, blocks): (String, Option<String>) = c
        .query_row(
            "SELECT request_body, request_body_blocks FROM request_captures WHERE request_id = 'rid'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("plain row survives");
    assert_eq!(body, "plain body");
    assert_eq!(blocks, None);
    migrate(&mut c).expect("idempotent re-migrate");
    assert_eq!(user_version(&c), SCHEMA_VERSION);
}
