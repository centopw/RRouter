use rusqlite::{Connection, OptionalExtension};

use rrouter_core::{Error, Result};

use crate::backend::errors::db_err;

use super::backfill::{backfill_canonical_names, backfill_preset_group_slugs, ensure_column};
use super::{compatibility_record, SCHEMA_VERSION};

const COMPATIBILITY_TABLE: &str = "\
CREATE TABLE IF NOT EXISTS schema_compat (
  id                INTEGER PRIMARY KEY CHECK (id = 1),
  oldest_compatible INTEGER NOT NULL
)";

pub(super) const MIGRATIONS: &[&str] = &[
    V1, V2, V3, V4, V5, V6, V7, V8, V9, V10, V11, V12, V13, V14, V15, V16, V17, V18, V19, V20, V21,
    V22, V23, V24, V25, V26, V27, V28, V29, V30, V31, V32, V33, V34, V35, V36, V37, V38, V39, V40,
    V41, V42, V43, V44, V45, V46, V47, V48, V49, V50, V51, V52, V53, V54, V55, V56, V57, V58, V59,
    V60, V61, V62, V63,
];

const V63: &str = r#"
CREATE TABLE IF NOT EXISTS capture_blocks (
  hash  BLOB PRIMARY KEY,
  bytes BLOB NOT NULL
);
"#;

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

pub(super) const V55: &str = r#"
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

pub(super) const V49: &str = r#"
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

pub(super) fn stored_compatibility(conn: &Connection) -> Result<Option<i64>> {
    let table: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'schema_compat'",
            [],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    if table == 0 {
        return Ok(None);
    }
    conn.query_row(
        "SELECT oldest_compatible FROM schema_compat WHERE id = 1",
        [],
        |r| r.get(0),
    )
    .optional()
    .map_err(db_err)
}

fn record_compatibility(conn: &Connection, oldest: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO schema_compat (id, oldest_compatible) VALUES (1, ?1) \
         ON CONFLICT(id) DO UPDATE SET \
         oldest_compatible = max(oldest_compatible, excluded.oldest_compatible)",
        [oldest],
    )
    .map_err(db_err)?;
    Ok(())
}

pub(crate) fn migrate(conn: &mut Connection) -> Result<()> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(db_err)?;
    let stored = stored_compatibility(conn)?;

    if version > SCHEMA_VERSION {
        return match stored {
            Some(oldest) if oldest <= SCHEMA_VERSION => {
                tracing::warn!(
                    database_version = version,
                    supported_version = SCHEMA_VERSION,
                    oldest_compatible = oldest,
                    "database schema is newer than this build; opening it because it records \
                     compatibility back to {oldest}"
                );
                Ok(())
            }
            Some(oldest) => Err(Error::Store(format!(
                "database schema version {version} is newer than this build supports \
                 ({SCHEMA_VERSION}), and it records compatibility only back to {oldest}; \
                 upgrade rrouter"
            ))),
            None => Err(Error::Store(format!(
                "database schema version {version} is newer than this build supports \
                 ({SCHEMA_VERSION}), and it carries no compatibility record; upgrade rrouter"
            ))),
        };
    }

    let oldest = compatibility_record(stored);
    conn.execute_batch(COMPATIBILITY_TABLE).map_err(db_err)?;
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
        } else if target == 63 {
            tx.execute_batch(V63).map_err(db_err)?;
            ensure_column(
                &tx,
                "request_captures",
                "request_body_blocks",
                "ALTER TABLE request_captures ADD COLUMN request_body_blocks BLOB;",
            )?;
            ensure_column(
                &tx,
                "request_captures",
                "response_body_blocks",
                "ALTER TABLE request_captures ADD COLUMN response_body_blocks BLOB;",
            )?;
            ensure_column(
                &tx,
                "request_captures",
                "request_anatomy_blocks",
                "ALTER TABLE request_captures ADD COLUMN request_anatomy_blocks BLOB;",
            )?;
        } else {
            tx.execute_batch(sql).map_err(db_err)?;
        }
        match target {
            46 => backfill_preset_group_slugs(&tx)?,
            49 => backfill_canonical_names(&tx)?,
            _ => {}
        }
        record_compatibility(&tx, oldest)?;
        tx.execute_batch(&format!("PRAGMA user_version = {target}"))
            .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
    }
    if stored != Some(oldest) {
        let tx = conn.transaction().map_err(db_err)?;
        record_compatibility(&tx, oldest)?;
        tx.commit().map_err(db_err)?;
    }
    Ok(())
}
