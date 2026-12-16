use std::collections::BTreeMap;

use rusqlite::Connection;

use rrouter_core::{Error, Result};

pub const SCHEMA_VERSION: i64 = 62;

const MIGRATIONS: &[&str] = &[
    V1, V2, V3, V4, V5, V6, V7, V8, V9, V10, V11, V12, V13, V14, V15, V16, V17, V18, V19, V20, V21,
    V22, V23, V24, V25, V26, V27, V28, V29, V30, V31, V32, V33, V34, V35, V36, V37, V38, V39, V40,
    V41, V42, V43, V44, V45, V46, V47, V48, V49, V50, V51, V52, V53, V54, V55, V56, V57, V58, V59,
    V60, V61, V62,
];

const V62: &str = r#"
CREATE TABLE IF NOT EXISTS doctor_schedule (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  attempted_at INTEGER,
  usage_cursor INTEGER
);
"#;

const V61: &str = r#"
CREATE TABLE IF NOT EXISTS doctor_runs (
  id            TEXT PRIMARY KEY,
  started_at    INTEGER NOT NULL,
  finished_at   INTEGER,
  status        TEXT NOT NULL,
  mode          TEXT NOT NULL,
  model         TEXT,
  error         TEXT,
  input_tokens  INTEGER NOT NULL DEFAULT 0,
  output_tokens INTEGER NOT NULL DEFAULT 0,
  summary       TEXT
);
CREATE INDEX IF NOT EXISTS idx_doctor_runs_started
  ON doctor_runs(started_at DESC, id DESC);
CREATE TABLE IF NOT EXISTS doctor_findings (
  run_id           TEXT NOT NULL,
  fingerprint      TEXT NOT NULL,
  source           TEXT NOT NULL,
  severity         TEXT NOT NULL,
  priority         INTEGER NOT NULL,
  title            TEXT NOT NULL,
  explanation      TEXT NOT NULL,
  action           TEXT NOT NULL,
  est_tokens_saved INTEGER,
  est_usd_cached   REAL,
  est_usd_uncached REAL,
  PRIMARY KEY (run_id, fingerprint)
);
CREATE INDEX IF NOT EXISTS idx_doctor_findings_run
  ON doctor_findings(run_id, priority, fingerprint);
CREATE TABLE IF NOT EXISTS doctor_dismissals (
  fingerprint         TEXT PRIMARY KEY,
  dismissed_at        INTEGER NOT NULL,
  dismissed_by        TEXT,
  tokens_at_dismissal INTEGER NOT NULL DEFAULT 0
);
"#;

const V60: &str = r#"
CREATE TABLE IF NOT EXISTS context_snapshots (
  request_id               TEXT PRIMARY KEY,
  ts                       INTEGER NOT NULL,
  key_id                   TEXT,
  team_id                  TEXT,
  session_key              TEXT NOT NULL,
  client                   TEXT NOT NULL,
  dialect                  TEXT NOT NULL,
  model                    TEXT NOT NULL,
  total_tokens             INTEGER NOT NULL DEFAULT 0,
  system_tokens            INTEGER NOT NULL DEFAULT 0,
  tools_tokens             INTEGER NOT NULL DEFAULT 0,
  messages_count           INTEGER NOT NULL DEFAULT 0,
  results_tokens           INTEGER NOT NULL DEFAULT 0,
  oversized_results_count  INTEGER NOT NULL DEFAULT 0,
  oversized_results_tokens INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_context_snapshots_ts_team
  ON context_snapshots(ts, team_id);
CREATE TABLE IF NOT EXISTS context_tool_groups (
  request_id      TEXT NOT NULL,
  group_name      TEXT NOT NULL,
  group_kind      TEXT NOT NULL,
  declared_tools  INTEGER NOT NULL DEFAULT 0,
  declared_tokens INTEGER NOT NULL DEFAULT 0,
  called_count    INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (request_id, group_name)
);
CREATE INDEX IF NOT EXISTS idx_context_tool_groups_name
  ON context_tool_groups(group_name, request_id);
"#;

const V59: &str = r#"
ALTER TABLE compression_events ADD COLUMN context_before INTEGER NOT NULL DEFAULT 0;
ALTER TABLE compression_events ADD COLUMN context_after INTEGER NOT NULL DEFAULT 0;
"#;

const V58: &str = r#"
ALTER TABLE request_captures ADD COLUMN request_anatomy TEXT;
"#;

const V57: &str = r#"
CREATE INDEX IF NOT EXISTS idx_audit_kind_id ON audit_events(kind, id DESC);
"#;

const V56: &str = r#"
DROP TABLE IF EXISTS semantic_cache;
CREATE TABLE semantic_cache (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  prompt_hash     TEXT NOT NULL,
  embedding_model TEXT NOT NULL,
  provider        TEXT NOT NULL,
  model           TEXT NOT NULL,
  team_id         TEXT NOT NULL DEFAULT '',
  scope_key       TEXT NOT NULL DEFAULT '',
  constraint_hash TEXT NOT NULL DEFAULT '',
  body_format     TEXT NOT NULL DEFAULT 'canonical_v1',
  embedding       BLOB NOT NULL,
  body            TEXT NOT NULL,
  created_at      INTEGER NOT NULL,
  expires_at      INTEGER NOT NULL,
  hits            INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_semantic_cache_prompt
  ON semantic_cache(embedding_model, provider, model, scope_key, constraint_hash, prompt_hash);
CREATE INDEX IF NOT EXISTS idx_semantic_cache_scan
  ON semantic_cache(embedding_model, provider, model, scope_key, constraint_hash, id DESC, expires_at);
CREATE INDEX IF NOT EXISTS idx_semantic_cache_expires
  ON semantic_cache(expires_at);
CREATE INDEX IF NOT EXISTS idx_semantic_cache_fifo
  ON semantic_cache(created_at, id);
"#;

const V55: &str = r#"
DROP INDEX IF EXISTS idx_semantic_cache_scan;
CREATE INDEX IF NOT EXISTS idx_semantic_cache_scan
  ON semantic_cache(embedding_model, provider, model, team_id, id DESC, expires_at);
"#;

const V54: &str = r#"
ALTER TABLE combos ADD COLUMN tier TEXT;
ALTER TABLE teams ADD COLUMN allowed_models TEXT;
"#;

const V53: &str = r#"
ALTER TABLE usage ADD COLUMN end_user TEXT;
ALTER TABLE usage ADD COLUMN tag TEXT;
CREATE INDEX IF NOT EXISTS idx_usage_session_ts ON usage(session_id, ts);
CREATE INDEX IF NOT EXISTS idx_usage_end_user_ts ON usage(end_user, ts);
CREATE INDEX IF NOT EXISTS idx_usage_tag_ts ON usage(tag, ts);
"#;

const V52: &str = r#"
ALTER TABLE provider_profiles ADD COLUMN currency TEXT NOT NULL DEFAULT 'USD';
ALTER TABLE provider_profiles ADD COLUMN usd_rate REAL NOT NULL DEFAULT 1.0;
"#;

const V51: &str = r#"
CREATE TABLE IF NOT EXISTS probe_runs (
  id          TEXT PRIMARY KEY,
  model       TEXT NOT NULL,
  kinds       TEXT NOT NULL,
  status      TEXT NOT NULL,
  results     TEXT NOT NULL DEFAULT '[]',
  detected    TEXT,
  error       TEXT,
  created_at  INTEGER NOT NULL,
  finished_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_probe_runs_model ON probe_runs(model, created_at DESC);
"#;

const V50: &str = r#"
CREATE TABLE IF NOT EXISTS data_migrations (
    name       TEXT PRIMARY KEY,
    applied_at INTEGER NOT NULL
);
"#;

const V49: &str = r#"
ALTER TABLE combos ADD COLUMN legacy_names TEXT NOT NULL DEFAULT '[]';
ALTER TABLE model_aliases ADD COLUMN legacy_names TEXT NOT NULL DEFAULT '[]';
ALTER TABLE model_presets ADD COLUMN legacy_names TEXT NOT NULL DEFAULT '[]';
ALTER TABLE usage ADD COLUMN legacy_names TEXT NOT NULL DEFAULT '[]';
"#;

const V48: &str = r#"
ALTER TABLE usage ADD COLUMN resolved_ref TEXT;
ALTER TABLE usage ADD COLUMN route_trail TEXT;
"#;

const V47: &str = r#"
ALTER TABLE usage ADD COLUMN unrouted_reason TEXT;
"#;

const V46: &str = r#"
ALTER TABLE api_keys ADD COLUMN default_group TEXT;
"#;

const V45: &str = r#"
ALTER TABLE usage ADD COLUMN fallback_reason TEXT;
"#;

const V44: &str = r#"
CREATE TABLE IF NOT EXISTS free_models (
  provider      TEXT NOT NULL,
  model         TEXT NOT NULL,
  free          INTEGER NOT NULL DEFAULT 1,
  price         REAL,
  source        TEXT NOT NULL,
  connection_id TEXT,
  discovered_at INTEGER NOT NULL,
  PRIMARY KEY (provider, model)
);
CREATE INDEX IF NOT EXISTS idx_free_models_provider ON free_models(provider);
CREATE TABLE IF NOT EXISTS free_mode (
  id         INTEGER PRIMARY KEY CHECK (id = 1),
  document   TEXT NOT NULL,
  routing    TEXT NOT NULL DEFAULT '{}',
  updated_at INTEGER NOT NULL
);
"#;

const V43: &str = r#"
ALTER TABLE connections ADD COLUMN refusal TEXT;
"#;

const V42: &str = r#"
CREATE TABLE IF NOT EXISTS compression_events (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  ts         INTEGER NOT NULL,
  request_id TEXT,
  key_id     TEXT,
  team_id    TEXT,
  rtk_before INTEGER NOT NULL DEFAULT 0,
  rtk_after  INTEGER NOT NULL DEFAULT 0,
  caveman    INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_compression_ts ON compression_events(ts);
"#;

const V41: &str = r#"
CREATE TABLE IF NOT EXISTS request_captures (
  request_id         TEXT PRIMARY KEY,
  ts                 INTEGER NOT NULL,
  request_headers    TEXT,
  request_body       TEXT NOT NULL DEFAULT '',
  response_body      TEXT,
  request_bytes      INTEGER NOT NULL DEFAULT 0,
  response_bytes     INTEGER NOT NULL DEFAULT 0,
  request_truncated  INTEGER NOT NULL DEFAULT 0,
  response_truncated INTEGER NOT NULL DEFAULT 0,
  created_at         INTEGER NOT NULL,
  updated_at         INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_captures_ts ON request_captures(ts);
"#;

const V40: &str = r#"
ALTER TABLE api_keys ADD COLUMN last_used_at INTEGER NOT NULL DEFAULT 0;
"#;

const V39: &str = r#"
CREATE TABLE IF NOT EXISTS provider_profiles (
    provider TEXT PRIMARY KEY,
    code TEXT NOT NULL UNIQUE,
    display TEXT,
    dialect TEXT,
    base_url TEXT,
    created_at INTEGER NOT NULL
);
"#;

const V38: &str = r#"
DROP TABLE IF EXISTS model_preferences;
"#;

const V37: &str = r#"
ALTER TABLE usage ADD COLUMN requested_model TEXT;
ALTER TABLE usage ADD COLUMN finish_reason TEXT;
ALTER TABLE usage ADD COLUMN reasoning_effort TEXT;
ALTER TABLE usage ADD COLUMN reasoning_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE usage ADD COLUMN session_id TEXT;
"#;

const V36: &str = r#"
ALTER TABLE api_keys ADD COLUMN kind TEXT NOT NULL DEFAULT 'user';
ALTER TABLE api_keys ADD COLUMN sealed_secret BLOB;
CREATE UNIQUE INDEX IF NOT EXISTS idx_api_keys_system_kind ON api_keys(kind) WHERE kind <> 'user';
"#;

const V35: &str = r#"
ALTER TABLE api_keys ADD COLUMN owner_user_id TEXT;
"#;

const V34: &str = r#"
CREATE TABLE IF NOT EXISTS quota_pings (
  connection_id       TEXT PRIMARY KEY,
  mode                TEXT NOT NULL DEFAULT 'off',
  anchor              TEXT NOT NULL DEFAULT '09:30',
  timezone            TEXT NOT NULL DEFAULT 'UTC',
  window_hours        REAL NOT NULL DEFAULT 5,
  slots_per_day       INTEGER NOT NULL DEFAULT 3,
  ping_model          TEXT,
  last_ping_at        INTEGER,
  last_ping_reset_at  INTEGER,
  last_ping_slot      TEXT,
  last_error          TEXT,
  updated_at          INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS quota_ping_samples (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  connection_id TEXT NOT NULL,
  window_id     TEXT NOT NULL,
  used_percent  REAL NOT NULL,
  resets_at     INTEGER,
  sampled_at    INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_quota_ping_samples_connection
  ON quota_ping_samples(connection_id, sampled_at);
"#;

const V33: &str = r#"
CREATE TABLE IF NOT EXISTS model_preferences (
  model      TEXT PRIMARY KEY,
  provider   TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);
"#;

const V32: &str = r#"
ALTER TABLE eval_suites ADD COLUMN system_prompt TEXT;
ALTER TABLE eval_runs ADD COLUMN judge_model TEXT;
"#;

const V31: &str = r#"
CREATE TABLE IF NOT EXISTS combos (
  id         TEXT PRIMARY KEY,
  name       TEXT UNIQUE NOT NULL,
  models     TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
ALTER TABLE combos ADD COLUMN strategy TEXT NOT NULL DEFAULT 'fallback';
ALTER TABLE combos ADD COLUMN router_model TEXT;
ALTER TABLE combos ADD COLUMN cursor INTEGER NOT NULL DEFAULT 0;
"#;

const V30: &str = r#"
CREATE TABLE IF NOT EXISTS model_presets (
  id            TEXT PRIMARY KEY,
  name          TEXT NOT NULL,
  description   TEXT,
  scope         TEXT NOT NULL DEFAULT 'global',
  owner_user_id TEXT,
  team_id       TEXT,
  is_default    INTEGER NOT NULL DEFAULT 0,
  revision      INTEGER NOT NULL DEFAULT 1,
  layout_json   TEXT NOT NULL,
  created_by    TEXT,
  created_at    INTEGER NOT NULL,
  updated_at    INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_model_presets_scope ON model_presets(scope);
CREATE INDEX IF NOT EXISTS idx_model_presets_owner ON model_presets(owner_user_id);
CREATE INDEX IF NOT EXISTS idx_model_presets_team ON model_presets(team_id);
CREATE TABLE IF NOT EXISTS model_preset_versions (
  preset_id   TEXT NOT NULL,
  revision    INTEGER NOT NULL,
  layout_json TEXT NOT NULL,
  created_by  TEXT,
  created_at  INTEGER NOT NULL,
  PRIMARY KEY (preset_id, revision)
);
CREATE INDEX IF NOT EXISTS idx_model_preset_versions_preset
  ON model_preset_versions(preset_id, revision DESC);
CREATE TABLE IF NOT EXISTS user_model_preferences (
  user_id          TEXT PRIMARY KEY,
  active_preset_id TEXT NOT NULL,
  updated_at       INTEGER NOT NULL
);
INSERT INTO model_presets (
  id, name, description, scope, owner_user_id, team_id, is_default, revision,
  layout_json, created_by, created_at, updated_at
) VALUES (
  '00000000-0000-0000-0000-000000000001', 'Default', NULL, 'global', NULL, NULL, 1, 1,
  '{"schema_version":1,"auto_include_new":true,"items":[]}', NULL,
  CAST(strftime('%s','now') AS INTEGER), CAST(strftime('%s','now') AS INTEGER)
) ON CONFLICT(id) DO NOTHING;
INSERT INTO model_preset_versions (preset_id, revision, layout_json, created_by, created_at)
SELECT id, revision, layout_json, created_by, created_at FROM model_presets
WHERE id = '00000000-0000-0000-0000-000000000001'
ON CONFLICT(preset_id, revision) DO NOTHING;
"#;

const V29: &str = r#"
CREATE TABLE IF NOT EXISTS semantic_cache (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  prompt_hash     TEXT NOT NULL,
  embedding_model TEXT NOT NULL,
  provider        TEXT NOT NULL,
  model           TEXT NOT NULL,
  team_id         TEXT NOT NULL DEFAULT '',
  embedding       BLOB NOT NULL,
  body            TEXT NOT NULL,
  created_at      INTEGER NOT NULL,
  expires_at      INTEGER NOT NULL,
  hits            INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_semantic_cache_prompt
  ON semantic_cache(embedding_model, provider, model, team_id, prompt_hash);
CREATE INDEX IF NOT EXISTS idx_semantic_cache_scan
  ON semantic_cache(embedding_model, provider, model, expires_at);
"#;

const V28: &str = r#"
ALTER TABLE user_sessions ADD COLUMN ip TEXT;
ALTER TABLE user_sessions ADD COLUMN user_agent TEXT;
"#;

const V27: &str = r#"
CREATE TABLE IF NOT EXISTS eval_suites (
  id          TEXT PRIMARY KEY,
  name        TEXT NOT NULL UNIQUE,
  description TEXT,
  created_at  INTEGER NOT NULL,
  updated_at  INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS eval_cases (
  id         TEXT PRIMARY KEY,
  suite_id   TEXT NOT NULL,
  name       TEXT,
  input      TEXT NOT NULL,
  expected   TEXT,
  created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS eval_runs (
  id           TEXT PRIMARY KEY,
  suite_id     TEXT NOT NULL,
  model        TEXT NOT NULL,
  status       TEXT NOT NULL,
  created_at   INTEGER NOT NULL,
  completed_at INTEGER,
  summary      TEXT
);
CREATE TABLE IF NOT EXISTS eval_results (
  id         TEXT PRIMARY KEY,
  run_id     TEXT NOT NULL,
  case_id    TEXT NOT NULL,
  output     TEXT,
  score      REAL,
  latency_ms INTEGER,
  error      TEXT,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_eval_cases_suite ON eval_cases(suite_id);
CREATE INDEX IF NOT EXISTS idx_eval_runs_suite ON eval_runs(suite_id);
CREATE INDEX IF NOT EXISTS idx_eval_results_run ON eval_results(run_id);
CREATE INDEX IF NOT EXISTS idx_eval_results_case ON eval_results(case_id);
"#;

const V26: &str = r#"
ALTER TABLE connections ADD COLUMN team_id TEXT;
ALTER TABLE connections ADD COLUMN owner_user_id TEXT;
CREATE INDEX IF NOT EXISTS idx_connections_team ON connections(team_id);
"#;

const V25: &str = r#"
ALTER TABLE usage ADD COLUMN trace_id TEXT;
CREATE INDEX IF NOT EXISTS idx_usage_trace ON usage(trace_id);
CREATE TABLE IF NOT EXISTS events_outbox (
  id              TEXT PRIMARY KEY,
  type            TEXT NOT NULL,
  payload         TEXT NOT NULL,
  created_at      INTEGER NOT NULL,
  next_attempt_at INTEGER NOT NULL,
  attempts        INTEGER NOT NULL DEFAULT 0,
  status          TEXT NOT NULL DEFAULT 'pending',
  last_error      TEXT,
  delivered_at    INTEGER
);
CREATE INDEX IF NOT EXISTS idx_events_outbox_due ON events_outbox(status, next_attempt_at);
CREATE INDEX IF NOT EXISTS idx_events_outbox_created ON events_outbox(created_at);
CREATE TABLE IF NOT EXISTS webhook_endpoints (
  id          TEXT PRIMARY KEY,
  url         TEXT NOT NULL,
  event_types TEXT NOT NULL,
  secret_env  TEXT,
  enabled     INTEGER NOT NULL DEFAULT 1,
  created_at  INTEGER NOT NULL,
  updated_at  INTEGER
);
"#;

const V24: &str = r#"
CREATE TABLE IF NOT EXISTS credit_accounts (
  subject_kind        TEXT NOT NULL,
  subject_id          TEXT NOT NULL,
  balance_micros      INTEGER NOT NULL DEFAULT 0,
  reserved_micros     INTEGER NOT NULL DEFAULT 0,
  overdraft_micros    INTEGER NOT NULL DEFAULT 0,
  low_balance_micros  INTEGER NOT NULL DEFAULT 0,
  updated_at          INTEGER NOT NULL,
  PRIMARY KEY (subject_kind, subject_id)
);
CREATE TABLE IF NOT EXISTS credit_ledger (
  id                    TEXT PRIMARY KEY,
  ts                    INTEGER NOT NULL,
  subject_kind          TEXT NOT NULL,
  subject_id            TEXT NOT NULL,
  kind                  TEXT NOT NULL,
  delta_micros          INTEGER NOT NULL,
  balance_after_micros  INTEGER NOT NULL,
  request_id            TEXT,
  note                  TEXT,
  actor                 TEXT,
  UNIQUE(kind, request_id)
);
CREATE INDEX IF NOT EXISTS idx_credit_ledger_subject_ts
  ON credit_ledger(subject_kind, subject_id, ts DESC);
CREATE INDEX IF NOT EXISTS idx_credit_ledger_request
  ON credit_ledger(request_id);
"#;

const V23: &str = r#"
CREATE TABLE IF NOT EXISTS teams (
  id            TEXT PRIMARY KEY,
  name          TEXT NOT NULL UNIQUE,
  created_at    INTEGER NOT NULL,
  budget_tokens INTEGER NOT NULL DEFAULT 0,
  budget_micros INTEGER NOT NULL DEFAULT 0,
  budget_window TEXT NOT NULL DEFAULT 'total'
);
CREATE TABLE IF NOT EXISTS team_members (
  team_id    TEXT NOT NULL,
  user_id    TEXT NOT NULL,
  role       TEXT NOT NULL DEFAULT 'member',
  created_at INTEGER NOT NULL,
  PRIMARY KEY (team_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_team_members_user ON team_members(user_id);
ALTER TABLE api_keys ADD COLUMN team_id TEXT;
ALTER TABLE usage ADD COLUMN team_id TEXT;
CREATE INDEX IF NOT EXISTS idx_usage_team_ts ON usage(team_id, ts);
"#;

const V22: &str = r#"
CREATE INDEX IF NOT EXISTS idx_usage_connection_ts ON usage(connection_id, ts);
"#;

const V21: &str = r#"
ALTER TABLE user_sessions ADD COLUMN remember INTEGER NOT NULL DEFAULT 1;
"#;

const V20: &str = r#"
ALTER TABLE usage ADD COLUMN upstream_ms INTEGER NOT NULL DEFAULT 0;
"#;

const V19: &str = r#"
CREATE TABLE IF NOT EXISTS audit_events (
  id     INTEGER PRIMARY KEY AUTOINCREMENT,
  ts     INTEGER NOT NULL,
  kind   TEXT NOT NULL,
  actor  TEXT,
  ip     TEXT,
  detail TEXT
);
CREATE INDEX IF NOT EXISTS idx_audit_ts ON audit_events(ts DESC);
"#;

const V18: &str = r#"
CREATE TABLE IF NOT EXISTS users (
  id               TEXT PRIMARY KEY,
  name             TEXT NOT NULL,
  email            TEXT NOT NULL UNIQUE,
  password_hash    TEXT NOT NULL,
  role             TEXT NOT NULL DEFAULT 'member',
  is_owner         INTEGER NOT NULL DEFAULT 0,
  disabled         INTEGER NOT NULL DEFAULT 0,
  created_at       INTEGER NOT NULL,
  last_sign_in_at  INTEGER
);
CREATE TABLE IF NOT EXISTS user_sessions (
  token_hash TEXT PRIMARY KEY,
  user_id    TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_user_sessions_user ON user_sessions(user_id);
CREATE TABLE IF NOT EXISTS user_recovery_codes (
  id        INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id   TEXT NOT NULL,
  code_hash TEXT NOT NULL UNIQUE,
  used_at   INTEGER
);
CREATE INDEX IF NOT EXISTS idx_user_recovery_user ON user_recovery_codes(user_id);
CREATE TABLE IF NOT EXISTS invites (
  id         TEXT PRIMARY KEY,
  email      TEXT NOT NULL,
  role       TEXT NOT NULL,
  token_hash TEXT NOT NULL UNIQUE,
  created_by TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  used_at    INTEGER
);
"#;

const V17: &str = r#"
CREATE TABLE IF NOT EXISTS account_quotas (
  connection_id TEXT PRIMARY KEY,
  window TEXT NOT NULL DEFAULT 'daily',
  max_requests INTEGER NOT NULL DEFAULT 0,
  max_tokens INTEGER NOT NULL DEFAULT 0,
  max_cost_micros INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL
);
"#;

const V16: &str = r#"
ALTER TABLE api_keys ADD COLUMN scope TEXT NOT NULL DEFAULT 'inference';
"#;

const V15: &str = r#"
CREATE TABLE IF NOT EXISTS prompt_templates (
  id TEXT PRIMARY KEY,
  name TEXT UNIQUE NOT NULL,
  body TEXT NOT NULL,
  version INTEGER NOT NULL DEFAULT 1,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS prompt_template_versions (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  template_id TEXT NOT NULL,
  version INTEGER NOT NULL,
  body TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  UNIQUE(template_id, version)
);
"#;

const V14: &str = r#"
ALTER TABLE api_keys ADD COLUMN guardrails TEXT;
"#;

const V13: &str = r#"
CREATE INDEX IF NOT EXISTS idx_attempts_ts ON attempts(ts);
"#;

const V11: &str = r#"
CREATE TABLE IF NOT EXISTS response_cache (
  key TEXT PRIMARY KEY, body TEXT NOT NULL, created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL, hits INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_cache_expiry ON response_cache(expires_at);
"#;

const V12: &str = r#"
ALTER TABLE api_keys ADD COLUMN budget_window TEXT NOT NULL DEFAULT 'total';
"#;

const V10: &str = r#"
ALTER TABLE usage ADD COLUMN cost_micros INTEGER NOT NULL DEFAULT 0;
ALTER TABLE api_keys ADD COLUMN budget_micros INTEGER NOT NULL DEFAULT 0;
"#;

const V9: &str = r#"
ALTER TABLE connections ADD COLUMN weight INTEGER NOT NULL DEFAULT 100;
CREATE TABLE IF NOT EXISTS connection_stats (
  connection_id   TEXT PRIMARY KEY,
  ewma_latency_ms REAL NOT NULL,
  updated_at      INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS key_models (
  key_id   TEXT NOT NULL,
  from_ref TEXT NOT NULL,
  to_ref   TEXT NOT NULL,
  PRIMARY KEY (key_id, from_ref)
);
"#;

const V8: &str = r#"
ALTER TABLE usage ADD COLUMN request_id TEXT NOT NULL DEFAULT '';
CREATE INDEX IF NOT EXISTS idx_usage_request ON usage(request_id);
CREATE TABLE IF NOT EXISTS attempts (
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
CREATE INDEX IF NOT EXISTS idx_attempts_request ON attempts(request_id, attempt);
"#;

const V7: &str = r#"
ALTER TABLE api_keys ADD COLUMN rpm INTEGER NOT NULL DEFAULT 0;
ALTER TABLE api_keys ADD COLUMN tpm INTEGER NOT NULL DEFAULT 0;
ALTER TABLE api_keys ADD COLUMN budget_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE api_keys ADD COLUMN allowed_models TEXT;
ALTER TABLE api_keys ADD COLUMN expires_at INTEGER;
ALTER TABLE usage ADD COLUMN key_id TEXT;
CREATE INDEX IF NOT EXISTS idx_usage_key_ts ON usage(key_id, ts);
"#;

const V5: &str = r#"
ALTER TABLE usage ADD COLUMN endpoint TEXT;
"#;

const V6: &str = r#"
ALTER TABLE usage ADD COLUMN ttft_ms INTEGER NOT NULL DEFAULT 0;
"#;

const V1: &str = r#"
CREATE TABLE IF NOT EXISTS connections (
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
CREATE INDEX IF NOT EXISTS idx_conn_provider ON connections(provider, is_active, priority);

CREATE TABLE IF NOT EXISTS api_keys (
  id         TEXT PRIMARY KEY,
  key_hash   TEXT NOT NULL UNIQUE,
  name       TEXT,
  is_active  INTEGER NOT NULL DEFAULT 1,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS model_aliases (
  alias  TEXT PRIMARY KEY,
  target TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS disabled_models (
  model TEXT PRIMARY KEY
);

CREATE TABLE IF NOT EXISTS combos (
  id         TEXT PRIMARY KEY,
  name       TEXT UNIQUE NOT NULL,
  models     TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS usage (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  ts            INTEGER NOT NULL,
  provider      TEXT NOT NULL,
  model         TEXT NOT NULL,
  connection_id TEXT,
  input_tokens  INTEGER NOT NULL DEFAULT 0,
  output_tokens INTEGER NOT NULL DEFAULT 0,
  latency_ms    INTEGER NOT NULL DEFAULT 0,
  status        INTEGER NOT NULL,
  streamed      INTEGER NOT NULL DEFAULT 0,
  error         TEXT
);
CREATE INDEX IF NOT EXISTS idx_usage_ts ON usage(ts DESC);
"#;

const V2: &str = r#"
CREATE TABLE IF NOT EXISTS models (
  provider   TEXT NOT NULL,
  model      TEXT NOT NULL,
  display    TEXT,
  context    INTEGER,
  max_output INTEGER,
  caps       TEXT NOT NULL DEFAULT '{}',
  source     TEXT NOT NULL,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (provider, model)
);
"#;

const V3: &str = r#"
ALTER TABLE models ADD COLUMN cost TEXT;
"#;

const V4: &str = r#"
ALTER TABLE usage ADD COLUMN cache_read_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE usage ADD COLUMN cache_write_tokens INTEGER NOT NULL DEFAULT 0;
"#;

pub(crate) fn migrate(conn: &mut Connection) -> Result<()> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(db_err)?;

    if version > SCHEMA_VERSION {
        return Err(Error::Store(format!(
            "database schema version {version} is newer than this build supports \
             ({SCHEMA_VERSION}); upgrade rrouter"
        )));
    }
    for (idx, sql) in MIGRATIONS.iter().enumerate() {
        let target = idx as i64 + 1;
        if version >= target {
            continue;
        }
        let tx = conn.transaction().map_err(db_err)?;
        if target == 58 {
            ensure_column(&tx, "request_captures", "request_anatomy", V58)?;
        } else if target == 59 {
            ensure_column(
                &tx,
                "compression_events",
                "context_before",
                "ALTER TABLE compression_events ADD COLUMN context_before INTEGER NOT NULL DEFAULT 0;",
            )?;
            ensure_column(
                &tx,
                "compression_events",
                "context_after",
                "ALTER TABLE compression_events ADD COLUMN context_after INTEGER NOT NULL DEFAULT 0;",
            )?;
        } else {
            tx.execute_batch(sql).map_err(db_err)?;
        }
        match target {
            46 => backfill_preset_group_slugs(&tx)?,
            49 => backfill_canonical_names(&tx)?,
            _ => {}
        }
        tx.execute_batch(&format!("PRAGMA user_version = {target}"))
            .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
    }
    Ok(())
}

fn ensure_column(
    tx: &rusqlite::Transaction<'_>,
    table: &str,
    column: &str,
    add: &str,
) -> Result<()> {
    let present: bool = tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
            rusqlite::params![table, column],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    if !present {
        tx.execute_batch(add).map_err(db_err)?;
    }
    Ok(())
}

fn table_exists(tx: &rusqlite::Transaction<'_>, table: &str) -> Result<bool> {
    tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        rusqlite::params![table],
        |r| r.get(0),
    )
    .map_err(db_err)
}

fn backfill_canonical_names(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    fn reaches(old: &str, new: &str) -> bool {
        crate::names::same_ref(old, new) || old.to_lowercase() == new.to_lowercase()
    }

    fn json_names(names: &[String]) -> String {
        serde_json::to_string(names).unwrap_or_else(|_| "[]".to_string())
    }

    fn fold(raw: &str) -> String {
        raw.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    }

    fn plan(what: &str, pairs: Vec<(String, String)>) -> Result<Vec<(String, String, String)>> {
        let mut grouped: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for (key, stored) in pairs {
            grouped
                .entry(crate::canonical_ref(&stored))
                .or_default()
                .push((key, stored));
        }
        let mut out = Vec::with_capacity(grouped.len());
        for (canonical, rows) in grouped {
            if let Some((_, second)) = rows.get(1) {
                return Err(Error::Store(format!(
                    "cannot canonicalise {what}: {:?} and {:?} both become {canonical:?}; \
                     rename or delete one of them and restart",
                    rows[0].1, second
                )));
            }
            let (key, old) = rows.into_iter().next().unwrap_or_default();
            let legacy = if old != canonical && reaches(&old, &canonical) {
                json_names(std::slice::from_ref(&old))
            } else {
                "[]".to_string()
            };
            out.push((key, canonical, legacy));
        }
        Ok(out)
    }

    fn stage_names(
        tx: &rusqlite::Transaction<'_>,
        table: &str,
        planned: &[(String, String, String)],
    ) -> Result<()> {
        for (key, name, legacy) in planned {
            tx.execute(
                &format!("INSERT INTO {table} (key, name, legacy) VALUES (?1, ?2, ?3)"),
                rusqlite::params![key, name, legacy],
            )
            .map_err(db_err)?;
        }
        Ok(())
    }

    let mut combos = Vec::new();
    if table_exists(tx, "combos")? {
        let mut stmt = tx
            .prepare("SELECT id, name FROM combos ORDER BY id ASC")
            .map_err(db_err)?;
        combos = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
    }
    let combos = plan("combo names", combos)?;
    let mut aliases = Vec::new();
    if table_exists(tx, "model_aliases")? {
        let mut stmt = tx
            .prepare("SELECT alias FROM model_aliases ORDER BY alias ASC")
            .map_err(db_err)?;
        aliases = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(0)?)))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
    }
    let aliases = plan("alias names", aliases)?;
    let mut presets = Vec::new();
    if table_exists(tx, "model_presets")? {
        let mut stmt = tx
            .prepare("SELECT id, name FROM model_presets ORDER BY id ASC")
            .map_err(db_err)?;
        presets = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
    }
    let presets = plan("preset names", presets)?;
    tx.execute_batch(
        "CREATE TEMP TABLE combo_names (key TEXT, name TEXT, legacy TEXT); \
         CREATE TEMP TABLE alias_names (key TEXT, name TEXT, legacy TEXT); \
         CREATE TEMP TABLE preset_names (key TEXT, name TEXT, legacy TEXT); \
         CREATE TEMP TABLE custom_models (provider TEXT, model TEXT, name TEXT);",
    )
    .map_err(db_err)?;
    stage_names(tx, "temp.combo_names", &combos)?;
    stage_names(tx, "temp.alias_names", &aliases)?;
    stage_names(tx, "temp.preset_names", &presets)?;

    let layouts: Vec<(String, String)> = {
        let mut stmt = tx
            .prepare("SELECT id, layout_json FROM model_presets")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        rows
    };
    for (id, old_layout) in layouts {
        let Ok(mut layout) = serde_json::from_str::<crate::presets::LayoutDocument>(&old_layout)
        else {
            continue;
        };
        for group in &mut layout.groups {
            let name = crate::canonical_ref(&group.name);
            if !name.is_empty() {
                group.name = name;
            }
        }
        let updated = serde_json::to_string(&layout)
            .map_err(|e| Error::Store(format!("serialize canonicalised preset {id}: {e}")))?;
        tx.execute(
            "UPDATE model_presets SET layout_json = ?2 WHERE id = ?1",
            rusqlite::params![id, updated],
        )
        .map_err(db_err)?;
    }

    tx.execute(
        "UPDATE combos SET legacy_names = (SELECT legacy FROM temp.combo_names \
         WHERE key = combos.id), \
         name = (SELECT name FROM temp.combo_names WHERE key = combos.id) \
         WHERE id IN (SELECT key FROM temp.combo_names)",
        [],
    )
    .map_err(db_err)?;
    tx.execute(
        "UPDATE model_aliases SET legacy_names = (SELECT legacy FROM temp.alias_names \
         WHERE key = model_aliases.alias), alias = (SELECT name FROM temp.alias_names \
         WHERE key = model_aliases.alias) \
         WHERE alias IN (SELECT key FROM temp.alias_names)",
        [],
    )
    .map_err(db_err)?;
    tx.execute(
        "UPDATE model_presets SET legacy_names = (SELECT legacy FROM temp.preset_names \
         WHERE key = model_presets.id), \
         name = (SELECT name FROM temp.preset_names WHERE key = model_presets.id) \
         WHERE id IN (SELECT key FROM temp.preset_names)",
        [],
    )
    .map_err(db_err)?;

    let mut custom: Vec<(String, String)> = Vec::new();
    let models_has_source = table_exists(tx, "models")?
        && tx
            .prepare("SELECT source FROM models LIMIT 0")
            .map_err(db_err)
            .is_ok();
    if models_has_source {
        let mut stmt = tx
            .prepare(
                "SELECT provider, model FROM models WHERE source LIKE 'custom%' \
                 OR source LIKE 'local%' OR source = 'manual'",
            )
            .map_err(db_err)?;
        custom = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
    }
    let mut by_row: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for (provider, stored) in custom {
        by_row
            .entry((provider, crate::canonical_ref(&stored)))
            .or_default()
            .push(stored);
    }
    for ((provider, canonical), stored) in by_row {
        if let Some(second) = stored.get(1) {
            return Err(Error::Store(format!(
                "cannot canonicalise custom model ids: {:?} and {:?} both become {canonical:?} \
                 under {provider}; rename or delete one of them and restart",
                stored[0], second
            )));
        }
        tx.execute(
            "INSERT INTO temp.custom_models (provider, model, name) VALUES (?1, ?2, ?3)",
            rusqlite::params![provider, stored[0], canonical],
        )
        .map_err(db_err)?;
    }
    if models_has_source {
        tx.execute(
            "UPDATE models SET model = (SELECT name FROM temp.custom_models \
             WHERE provider = models.provider AND model = models.model) \
             WHERE EXISTS (SELECT 1 FROM temp.custom_models \
             WHERE provider = models.provider AND model = models.model)",
            [],
        )
        .map_err(db_err)?;
    }

    tx.execute_batch(
        "DROP TABLE temp.combo_names; DROP TABLE temp.alias_names; \
         DROP TABLE temp.preset_names; DROP TABLE temp.custom_models;",
    )
    .map_err(db_err)?;

    let rows: Vec<(i64, Option<String>, String)> = {
        let mut stmt = tx
            .prepare("SELECT id, requested_model, model FROM usage ORDER BY id ASC")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        rows
    };
    for (id, requested, served) in rows {
        let folded_requested = requested.as_deref().map(fold);
        let folded_served = fold(&served);
        let changed_requested = folded_requested != requested;
        let legacy = match (requested.as_deref(), folded_requested.as_deref()) {
            (Some(raw), Some(folded)) if raw != folded => json_names(&[raw.to_string()]),
            _ => "[]".to_string(),
        };
        if !changed_requested && folded_served == served {
            continue;
        }
        let requested = folded_requested.filter(|name| !name.is_empty());
        tx.execute(
            "UPDATE usage SET requested_model = ?2, model = ?3, legacy_names = ?4 WHERE id = ?1",
            rusqlite::params![id, requested, folded_served, legacy],
        )
        .map_err(db_err)?;
    }
    Ok(())
}

fn backfill_preset_group_slugs(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    let rows: Vec<(String, String)> = {
        let mut stmt = tx
            .prepare("SELECT id, layout_json FROM model_presets")
            .map_err(db_err)?;
        let iter = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?;
        iter.map(|r| r.map_err(db_err))
            .collect::<Result<Vec<_>>>()?
    };
    for (id, raw_layout) in rows {
        let Ok(mut layout) = serde_json::from_str::<crate::presets::LayoutDocument>(&raw_layout)
        else {
            continue;
        };
        if !layout
            .groups
            .iter()
            .any(|g| g.provider.is_none() && g.slug.is_none())
        {
            continue;
        }
        crate::presets::normalize_group_slugs(&mut layout, None)?;
        let updated = serde_json::to_string(&layout)
            .map_err(|e| Error::Store(format!("serialize backfilled preset {id}: {e}")))?;
        tx.execute(
            "UPDATE model_presets SET layout_json = ?2 WHERE id = ?1",
            rusqlite::params![id, updated],
        )
        .map_err(db_err)?;
    }
    Ok(())
}

pub(crate) fn db_err(e: rusqlite::Error) -> Error {
    match e {
        rusqlite::Error::SqliteFailure(err, _)
            if err.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            Error::BadRequest(format!("conflicting record: {e}"))
        }
        other => Error::Store(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let (models, strategy, router, cursor, created): (
            String,
            String,
            Option<String>,
            i64,
            i64,
        ) = c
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
        let layout: crate::presets::LayoutDocument =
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
}
