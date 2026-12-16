use std::collections::BTreeMap;

use postgres::Client;

use rrouter_core::{Error, Result};

use crate::backend::pg_err;
use crate::migrations::SCHEMA_VERSION;

const MIGRATION_LOCK_KEY: i64 = 7_276_757_465_720;

const PG_MIGRATIONS: &[&str] = &[
    V1, V2, V3, V4, V5, V6, V7, V8, V9, V10, V11, V12, V13, V14, V15, V16, V17, V18, V19, V20, V21,
    V22, V23, V24, V25, V26, V27, V28, V29, V30, V31, V32, V33, V34, V35, V36, V37, V38, V39, V40,
    V41, V42, V43, V44, V45, V46, V47, V48, V49, V50, V51, V52, V53, V54, V55, V56, V57, V58, V59,
    V60, V61, V62,
];

const V62: &str = r#"
CREATE TABLE IF NOT EXISTS doctor_schedule (
  id BIGINT PRIMARY KEY CHECK (id = 1),
  attempted_at BIGINT,
  usage_cursor BIGINT
);
"#;

const V61: &str = r#"
CREATE TABLE IF NOT EXISTS doctor_runs (
  id            TEXT PRIMARY KEY,
  started_at    BIGINT NOT NULL,
  finished_at   BIGINT,
  status        TEXT NOT NULL,
  mode          TEXT NOT NULL,
  model         TEXT,
  error         TEXT,
  input_tokens  BIGINT NOT NULL DEFAULT 0,
  output_tokens BIGINT NOT NULL DEFAULT 0,
  summary       TEXT
);
CREATE INDEX IF NOT EXISTS idx_doctor_runs_started
  ON doctor_runs(started_at DESC, id DESC);
CREATE TABLE IF NOT EXISTS doctor_findings (
  run_id           TEXT NOT NULL,
  fingerprint      TEXT NOT NULL,
  source           TEXT NOT NULL,
  severity         TEXT NOT NULL,
  priority         BIGINT NOT NULL,
  title            TEXT NOT NULL,
  explanation      TEXT NOT NULL,
  action           TEXT NOT NULL,
  est_tokens_saved BIGINT,
  est_usd_cached   DOUBLE PRECISION,
  est_usd_uncached DOUBLE PRECISION,
  PRIMARY KEY (run_id, fingerprint)
);
CREATE INDEX IF NOT EXISTS idx_doctor_findings_run
  ON doctor_findings(run_id, priority, fingerprint);
CREATE TABLE IF NOT EXISTS doctor_dismissals (
  fingerprint         TEXT PRIMARY KEY,
  dismissed_at        BIGINT NOT NULL,
  dismissed_by        TEXT,
  tokens_at_dismissal BIGINT NOT NULL DEFAULT 0
);
"#;

const V60: &str = r#"
CREATE TABLE IF NOT EXISTS context_snapshots (
  request_id               TEXT PRIMARY KEY,
  ts                       BIGINT NOT NULL,
  key_id                   TEXT,
  team_id                  TEXT,
  session_key              TEXT NOT NULL,
  client                   TEXT NOT NULL,
  dialect                  TEXT NOT NULL,
  model                    TEXT NOT NULL,
  total_tokens             BIGINT NOT NULL DEFAULT 0,
  system_tokens            BIGINT NOT NULL DEFAULT 0,
  tools_tokens             BIGINT NOT NULL DEFAULT 0,
  messages_count           BIGINT NOT NULL DEFAULT 0,
  results_tokens           BIGINT NOT NULL DEFAULT 0,
  oversized_results_count  BIGINT NOT NULL DEFAULT 0,
  oversized_results_tokens BIGINT NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_context_snapshots_ts_team
  ON context_snapshots(ts, team_id);
CREATE TABLE IF NOT EXISTS context_tool_groups (
  request_id      TEXT NOT NULL,
  group_name      TEXT NOT NULL,
  group_kind      TEXT NOT NULL,
  declared_tools  BIGINT NOT NULL DEFAULT 0,
  declared_tokens BIGINT NOT NULL DEFAULT 0,
  called_count    BIGINT NOT NULL DEFAULT 0,
  PRIMARY KEY (request_id, group_name)
);
CREATE INDEX IF NOT EXISTS idx_context_tool_groups_name
  ON context_tool_groups(group_name, request_id);
"#;

const V59: &str = r#"
ALTER TABLE compression_events ADD COLUMN IF NOT EXISTS context_before BIGINT NOT NULL DEFAULT 0;
ALTER TABLE compression_events ADD COLUMN IF NOT EXISTS context_after BIGINT NOT NULL DEFAULT 0;
"#;

const V58: &str = r#"
ALTER TABLE request_captures ADD COLUMN IF NOT EXISTS request_anatomy TEXT;
"#;

const V57: &str = r#"
CREATE INDEX IF NOT EXISTS idx_audit_kind_id ON audit_events(kind, id DESC);
"#;

const V56: &str = r#"
DROP TABLE IF EXISTS semantic_cache;
CREATE TABLE semantic_cache (
  id              BIGSERIAL PRIMARY KEY,
  prompt_hash     TEXT NOT NULL,
  embedding_model TEXT NOT NULL,
  provider        TEXT NOT NULL,
  model           TEXT NOT NULL,
  team_id         TEXT NOT NULL DEFAULT '',
  scope_key       TEXT NOT NULL DEFAULT '',
  constraint_hash TEXT NOT NULL DEFAULT '',
  body_format     TEXT NOT NULL DEFAULT 'canonical_v1',
  embedding       BYTEA NOT NULL,
  body            TEXT NOT NULL,
  created_at      BIGINT NOT NULL,
  expires_at      BIGINT NOT NULL,
  hits            BIGINT NOT NULL DEFAULT 0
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

const V1: &str = r#"
CREATE TABLE IF NOT EXISTS connections (
  id              TEXT PRIMARY KEY,
  provider        TEXT NOT NULL,
  auth_type       TEXT NOT NULL,
  name            TEXT,
  email           TEXT,
  priority        BIGINT NOT NULL DEFAULT 0,
  is_active       BIGINT NOT NULL DEFAULT 1,
  data            BYTEA NOT NULL,
  backoff_level   BIGINT NOT NULL DEFAULT 0,
  last_error      TEXT,
  last_error_code BIGINT,
  last_error_at   BIGINT,
  created_at      BIGINT NOT NULL,
  updated_at      BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_conn_provider ON connections(provider, is_active, priority);

CREATE TABLE IF NOT EXISTS api_keys (
  id         TEXT PRIMARY KEY,
  key_hash   TEXT NOT NULL UNIQUE,
  name       TEXT,
  is_active  BIGINT NOT NULL DEFAULT 1,
  created_at BIGINT NOT NULL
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
  created_at BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS usage (
  id            BIGSERIAL PRIMARY KEY,
  ts            BIGINT NOT NULL,
  provider      TEXT NOT NULL,
  model         TEXT NOT NULL,
  connection_id TEXT,
  input_tokens  BIGINT NOT NULL DEFAULT 0,
  output_tokens BIGINT NOT NULL DEFAULT 0,
  latency_ms    BIGINT NOT NULL DEFAULT 0,
  status        BIGINT NOT NULL,
  streamed      BIGINT NOT NULL DEFAULT 0,
  error         TEXT
);
CREATE INDEX IF NOT EXISTS idx_usage_ts ON usage(ts DESC);

CREATE TABLE IF NOT EXISTS kv_settings (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
"#;

const V2: &str = r#"
CREATE TABLE IF NOT EXISTS models (
  provider   TEXT NOT NULL,
  model      TEXT NOT NULL,
  display    TEXT,
  context    BIGINT,
  max_output BIGINT,
  caps       TEXT NOT NULL DEFAULT '{}',
  source     TEXT NOT NULL,
  updated_at BIGINT NOT NULL,
  PRIMARY KEY (provider, model)
);
"#;

const V3: &str = r#"
ALTER TABLE models ADD COLUMN IF NOT EXISTS cost TEXT;
"#;

const V4: &str = r#"
ALTER TABLE usage ADD COLUMN IF NOT EXISTS cache_read_tokens BIGINT NOT NULL DEFAULT 0;
ALTER TABLE usage ADD COLUMN IF NOT EXISTS cache_write_tokens BIGINT NOT NULL DEFAULT 0;
"#;

const V5: &str = r#"
ALTER TABLE usage ADD COLUMN IF NOT EXISTS endpoint TEXT;
"#;

const V6: &str = r#"
ALTER TABLE usage ADD COLUMN IF NOT EXISTS ttft_ms BIGINT NOT NULL DEFAULT 0;
"#;

const V7: &str = r#"
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS rpm BIGINT NOT NULL DEFAULT 0;
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS tpm BIGINT NOT NULL DEFAULT 0;
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS budget_tokens BIGINT NOT NULL DEFAULT 0;
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS allowed_models TEXT;
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS expires_at BIGINT;
ALTER TABLE usage ADD COLUMN IF NOT EXISTS key_id TEXT;
CREATE INDEX IF NOT EXISTS idx_usage_key_ts ON usage(key_id, ts);
"#;

const V8: &str = r#"
ALTER TABLE usage ADD COLUMN IF NOT EXISTS request_id TEXT NOT NULL DEFAULT '';
CREATE INDEX IF NOT EXISTS idx_usage_request ON usage(request_id);
CREATE TABLE IF NOT EXISTS attempts (
  id            BIGSERIAL PRIMARY KEY,
  request_id    TEXT NOT NULL,
  ts            BIGINT NOT NULL,
  attempt       BIGINT NOT NULL,
  provider      TEXT NOT NULL,
  model         TEXT NOT NULL,
  connection_id TEXT,
  status        BIGINT NOT NULL DEFAULT 0,
  error         TEXT,
  latency_ms    BIGINT NOT NULL DEFAULT 0,
  key_id        TEXT
);
CREATE INDEX IF NOT EXISTS idx_attempts_request ON attempts(request_id, attempt);
"#;

const V9: &str = r#"
ALTER TABLE connections ADD COLUMN IF NOT EXISTS weight BIGINT NOT NULL DEFAULT 100;
CREATE TABLE IF NOT EXISTS connection_stats (
  connection_id   TEXT PRIMARY KEY,
  ewma_latency_ms DOUBLE PRECISION NOT NULL,
  updated_at      BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS key_models (
  key_id   TEXT NOT NULL,
  from_ref TEXT NOT NULL,
  to_ref   TEXT NOT NULL,
  PRIMARY KEY (key_id, from_ref)
);
"#;

const V10: &str = r#"
ALTER TABLE usage ADD COLUMN IF NOT EXISTS cost_micros BIGINT NOT NULL DEFAULT 0;
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS budget_micros BIGINT NOT NULL DEFAULT 0;
"#;

const V11: &str = r#"
CREATE TABLE IF NOT EXISTS response_cache (
  key TEXT PRIMARY KEY,
  body TEXT NOT NULL,
  created_at BIGINT NOT NULL,
  expires_at BIGINT NOT NULL,
  hits BIGINT NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_cache_expiry ON response_cache(expires_at);
"#;

const V12: &str = r#"
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS budget_window TEXT NOT NULL DEFAULT 'total';
"#;

const V13: &str = r#"
CREATE INDEX IF NOT EXISTS idx_attempts_ts ON attempts(ts);
"#;

const V14: &str = r#"
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS guardrails TEXT;
"#;

const V15: &str = r#"
CREATE TABLE IF NOT EXISTS prompt_templates (
  id TEXT PRIMARY KEY,
  name TEXT UNIQUE NOT NULL,
  body TEXT NOT NULL,
  version BIGINT NOT NULL DEFAULT 1,
  created_at BIGINT NOT NULL,
  updated_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS prompt_template_versions (
  id BIGSERIAL PRIMARY KEY,
  template_id TEXT NOT NULL,
  version BIGINT NOT NULL,
  body TEXT NOT NULL,
  created_at BIGINT NOT NULL,
  UNIQUE(template_id, version)
);
"#;

const V16: &str = r#"
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS scope TEXT NOT NULL DEFAULT 'inference';
"#;

const V17: &str = r#"
CREATE TABLE IF NOT EXISTS account_quotas (
  connection_id TEXT PRIMARY KEY,
  "window" TEXT NOT NULL DEFAULT 'daily',
  max_requests BIGINT NOT NULL DEFAULT 0,
  max_tokens BIGINT NOT NULL DEFAULT 0,
  max_cost_micros BIGINT NOT NULL DEFAULT 0,
  updated_at BIGINT NOT NULL
);
"#;

const V18: &str = r#"
CREATE TABLE IF NOT EXISTS users (
  id               TEXT PRIMARY KEY,
  name             TEXT NOT NULL,
  email            TEXT NOT NULL UNIQUE,
  password_hash    TEXT NOT NULL,
  role             TEXT NOT NULL DEFAULT 'member',
  is_owner         BIGINT NOT NULL DEFAULT 0,
  disabled         BIGINT NOT NULL DEFAULT 0,
  created_at       BIGINT NOT NULL,
  last_sign_in_at  BIGINT
);
CREATE TABLE IF NOT EXISTS user_sessions (
  token_hash TEXT PRIMARY KEY,
  user_id    TEXT NOT NULL,
  created_at BIGINT NOT NULL,
  expires_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_user_sessions_user ON user_sessions(user_id);
CREATE TABLE IF NOT EXISTS user_recovery_codes (
  id        BIGSERIAL PRIMARY KEY,
  user_id   TEXT NOT NULL,
  code_hash TEXT NOT NULL UNIQUE,
  used_at   BIGINT
);
CREATE INDEX IF NOT EXISTS idx_user_recovery_user ON user_recovery_codes(user_id);
CREATE TABLE IF NOT EXISTS invites (
  id         TEXT PRIMARY KEY,
  email      TEXT NOT NULL,
  role       TEXT NOT NULL,
  token_hash TEXT NOT NULL UNIQUE,
  created_by TEXT NOT NULL,
  created_at BIGINT NOT NULL,
  expires_at BIGINT NOT NULL,
  used_at    BIGINT
);
"#;

const V19: &str = r#"
CREATE TABLE IF NOT EXISTS audit_events (
  id     BIGSERIAL PRIMARY KEY,
  ts     BIGINT NOT NULL,
  kind   TEXT NOT NULL,
  actor  TEXT,
  ip     TEXT,
  detail TEXT
);
CREATE INDEX IF NOT EXISTS idx_audit_ts ON audit_events(ts DESC);
"#;

const V20: &str = r#"
ALTER TABLE usage ADD COLUMN IF NOT EXISTS upstream_ms BIGINT NOT NULL DEFAULT 0;
"#;

const V21: &str = r#"
ALTER TABLE user_sessions ADD COLUMN IF NOT EXISTS remember BIGINT NOT NULL DEFAULT 1;
"#;

const V22: &str = r#"
CREATE INDEX IF NOT EXISTS idx_usage_connection_ts ON usage(connection_id, ts);
"#;

const V23: &str = r#"
CREATE TABLE IF NOT EXISTS teams (
  id            TEXT PRIMARY KEY,
  name          TEXT NOT NULL UNIQUE,
  created_at    BIGINT NOT NULL,
  budget_tokens BIGINT NOT NULL DEFAULT 0,
  budget_micros BIGINT NOT NULL DEFAULT 0,
  budget_window TEXT NOT NULL DEFAULT 'total'
);
CREATE TABLE IF NOT EXISTS team_members (
  team_id    TEXT NOT NULL,
  user_id    TEXT NOT NULL,
  role       TEXT NOT NULL DEFAULT 'member',
  created_at BIGINT NOT NULL,
  PRIMARY KEY (team_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_team_members_user ON team_members(user_id);
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS team_id TEXT;
ALTER TABLE usage ADD COLUMN IF NOT EXISTS team_id TEXT;
CREATE INDEX IF NOT EXISTS idx_usage_team_ts ON usage(team_id, ts);
"#;

const V24: &str = r#"
CREATE TABLE IF NOT EXISTS credit_accounts (
  subject_kind        TEXT NOT NULL,
  subject_id          TEXT NOT NULL,
  balance_micros      BIGINT NOT NULL DEFAULT 0,
  reserved_micros     BIGINT NOT NULL DEFAULT 0,
  overdraft_micros    BIGINT NOT NULL DEFAULT 0,
  low_balance_micros  BIGINT NOT NULL DEFAULT 0,
  updated_at          BIGINT NOT NULL,
  PRIMARY KEY (subject_kind, subject_id)
);
CREATE TABLE IF NOT EXISTS credit_ledger (
  id                    TEXT PRIMARY KEY,
  ts                    BIGINT NOT NULL,
  subject_kind          TEXT NOT NULL,
  subject_id            TEXT NOT NULL,
  kind                  TEXT NOT NULL,
  delta_micros          BIGINT NOT NULL,
  balance_after_micros  BIGINT NOT NULL,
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

const V25: &str = r#"
ALTER TABLE usage ADD COLUMN IF NOT EXISTS trace_id TEXT;
CREATE INDEX IF NOT EXISTS idx_usage_trace ON usage(trace_id);
CREATE TABLE IF NOT EXISTS events_outbox (
  id              TEXT PRIMARY KEY,
  type            TEXT NOT NULL,
  payload         TEXT NOT NULL,
  created_at      BIGINT NOT NULL,
  next_attempt_at BIGINT NOT NULL,
  attempts        BIGINT NOT NULL DEFAULT 0,
  status          TEXT NOT NULL DEFAULT 'pending',
  last_error      TEXT,
  delivered_at    BIGINT
);
CREATE INDEX IF NOT EXISTS idx_events_outbox_due ON events_outbox(status, next_attempt_at);
CREATE INDEX IF NOT EXISTS idx_events_outbox_created ON events_outbox(created_at);
CREATE TABLE IF NOT EXISTS webhook_endpoints (
  id          TEXT PRIMARY KEY,
  url         TEXT NOT NULL,
  event_types TEXT NOT NULL,
  secret_env  TEXT,
  enabled     BIGINT NOT NULL DEFAULT 1,
  created_at  BIGINT NOT NULL,
  updated_at  BIGINT
);
"#;

const V26: &str = r#"
ALTER TABLE connections ADD COLUMN IF NOT EXISTS team_id TEXT;
ALTER TABLE connections ADD COLUMN IF NOT EXISTS owner_user_id TEXT;
CREATE INDEX IF NOT EXISTS idx_connections_team ON connections(team_id);
"#;

const V27: &str = r#"
CREATE TABLE IF NOT EXISTS eval_suites (
  id          TEXT PRIMARY KEY,
  name        TEXT NOT NULL UNIQUE,
  description TEXT,
  created_at  BIGINT NOT NULL,
  updated_at  BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS eval_cases (
  id         TEXT PRIMARY KEY,
  suite_id   TEXT NOT NULL,
  name       TEXT,
  input      TEXT NOT NULL,
  expected   TEXT,
  created_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS eval_runs (
  id           TEXT PRIMARY KEY,
  suite_id     TEXT NOT NULL,
  model        TEXT NOT NULL,
  status       TEXT NOT NULL,
  created_at   BIGINT NOT NULL,
  completed_at BIGINT,
  summary      TEXT
);
CREATE TABLE IF NOT EXISTS eval_results (
  id         TEXT PRIMARY KEY,
  run_id     TEXT NOT NULL,
  case_id    TEXT NOT NULL,
  output     TEXT,
  score      DOUBLE PRECISION,
  latency_ms BIGINT,
  error      TEXT,
  created_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_eval_cases_suite ON eval_cases(suite_id);
CREATE INDEX IF NOT EXISTS idx_eval_runs_suite ON eval_runs(suite_id);
CREATE INDEX IF NOT EXISTS idx_eval_results_run ON eval_results(run_id);
CREATE INDEX IF NOT EXISTS idx_eval_results_case ON eval_results(case_id);
"#;

const V28: &str = r#"
ALTER TABLE user_sessions ADD COLUMN IF NOT EXISTS ip TEXT;
ALTER TABLE user_sessions ADD COLUMN IF NOT EXISTS user_agent TEXT;
"#;

const V29: &str = r#"
CREATE TABLE IF NOT EXISTS semantic_cache (
  id              BIGSERIAL PRIMARY KEY,
  prompt_hash     TEXT NOT NULL,
  embedding_model TEXT NOT NULL,
  provider        TEXT NOT NULL,
  model           TEXT NOT NULL,
  team_id         TEXT NOT NULL DEFAULT '',
  embedding       BYTEA NOT NULL,
  body            TEXT NOT NULL,
  created_at      BIGINT NOT NULL,
  expires_at      BIGINT NOT NULL,
  hits            BIGINT NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_semantic_cache_prompt
  ON semantic_cache(embedding_model, provider, model, team_id, prompt_hash);
CREATE INDEX IF NOT EXISTS idx_semantic_cache_scan
  ON semantic_cache(embedding_model, provider, model, expires_at);
"#;

const V30: &str = r#"
CREATE TABLE IF NOT EXISTS model_presets (
  id            TEXT PRIMARY KEY,
  name          TEXT NOT NULL,
  description   TEXT,
  scope         TEXT NOT NULL DEFAULT 'global',
  owner_user_id TEXT,
  team_id       TEXT,
  is_default    BIGINT NOT NULL DEFAULT 0,
  revision      BIGINT NOT NULL DEFAULT 1,
  layout_json   TEXT NOT NULL,
  created_by    TEXT,
  created_at    BIGINT NOT NULL,
  updated_at    BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_model_presets_scope ON model_presets(scope);
CREATE INDEX IF NOT EXISTS idx_model_presets_owner ON model_presets(owner_user_id);
CREATE INDEX IF NOT EXISTS idx_model_presets_team ON model_presets(team_id);
CREATE TABLE IF NOT EXISTS model_preset_versions (
  preset_id   TEXT NOT NULL,
  revision    BIGINT NOT NULL,
  layout_json TEXT NOT NULL,
  created_by  TEXT,
  created_at  BIGINT NOT NULL,
  PRIMARY KEY (preset_id, revision)
);
CREATE INDEX IF NOT EXISTS idx_model_preset_versions_preset
  ON model_preset_versions(preset_id, revision DESC);
CREATE TABLE IF NOT EXISTS user_model_preferences (
  user_id          TEXT PRIMARY KEY,
  active_preset_id TEXT NOT NULL,
  updated_at       BIGINT NOT NULL
);
INSERT INTO model_presets (
  id, name, description, scope, owner_user_id, team_id, is_default, revision,
  layout_json, created_by, created_at, updated_at
) VALUES (
  '00000000-0000-0000-0000-000000000001', 'Default', NULL, 'global', NULL, NULL, 1, 1,
  '{"schema_version":1,"auto_include_new":true,"items":[]}', NULL,
  CAST(EXTRACT(EPOCH FROM NOW()) AS BIGINT), CAST(EXTRACT(EPOCH FROM NOW()) AS BIGINT)
) ON CONFLICT(id) DO NOTHING;
INSERT INTO model_preset_versions (preset_id, revision, layout_json, created_by, created_at)
SELECT id, revision, layout_json, created_by, created_at FROM model_presets
WHERE id = '00000000-0000-0000-0000-000000000001'
ON CONFLICT(preset_id, revision) DO NOTHING;
"#;

const V31: &str = r#"
CREATE TABLE IF NOT EXISTS combos (
  id         TEXT PRIMARY KEY,
  name       TEXT UNIQUE NOT NULL,
  models     TEXT NOT NULL,
  created_at BIGINT NOT NULL
);
ALTER TABLE combos ADD COLUMN IF NOT EXISTS strategy TEXT NOT NULL DEFAULT 'fallback';
ALTER TABLE combos ADD COLUMN IF NOT EXISTS router_model TEXT;
ALTER TABLE combos ADD COLUMN IF NOT EXISTS cursor BIGINT NOT NULL DEFAULT 0;
"#;

const V32: &str = r#"
ALTER TABLE eval_suites ADD COLUMN IF NOT EXISTS system_prompt TEXT;
ALTER TABLE eval_runs ADD COLUMN IF NOT EXISTS judge_model TEXT;
"#;

const V33: &str = r#"
CREATE TABLE IF NOT EXISTS model_preferences (
  model      TEXT PRIMARY KEY,
  provider   TEXT NOT NULL,
  updated_at BIGINT NOT NULL
);
"#;

const V34: &str = r#"
CREATE TABLE IF NOT EXISTS quota_pings (
  connection_id       TEXT PRIMARY KEY,
  mode                TEXT NOT NULL DEFAULT 'off',
  anchor              TEXT NOT NULL DEFAULT '09:30',
  timezone            TEXT NOT NULL DEFAULT 'UTC',
  window_hours        DOUBLE PRECISION NOT NULL DEFAULT 5,
  slots_per_day       BIGINT NOT NULL DEFAULT 3,
  ping_model          TEXT,
  last_ping_at        BIGINT,
  last_ping_reset_at  BIGINT,
  last_ping_slot      TEXT,
  last_error          TEXT,
  updated_at          BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS quota_ping_samples (
  id            BIGSERIAL PRIMARY KEY,
  connection_id TEXT NOT NULL,
  window_id     TEXT NOT NULL,
  used_percent  DOUBLE PRECISION NOT NULL,
  resets_at     BIGINT,
  sampled_at    BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_quota_ping_samples_connection
  ON quota_ping_samples(connection_id, sampled_at);
"#;

const V35: &str = r#"
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS owner_user_id TEXT;
"#;

const V36: &str = r#"
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS kind TEXT NOT NULL DEFAULT 'user';
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS sealed_secret BYTEA;
CREATE UNIQUE INDEX IF NOT EXISTS idx_api_keys_system_kind ON api_keys(kind) WHERE kind <> 'user';
"#;

const V37: &str = r#"
ALTER TABLE usage ADD COLUMN IF NOT EXISTS requested_model TEXT;
ALTER TABLE usage ADD COLUMN IF NOT EXISTS finish_reason TEXT;
ALTER TABLE usage ADD COLUMN IF NOT EXISTS reasoning_effort TEXT;
ALTER TABLE usage ADD COLUMN IF NOT EXISTS reasoning_tokens BIGINT NOT NULL DEFAULT 0;
ALTER TABLE usage ADD COLUMN IF NOT EXISTS session_id TEXT;
"#;

const V38: &str = r#"
DROP TABLE IF EXISTS model_preferences;
"#;

const V39: &str = r#"
CREATE TABLE IF NOT EXISTS provider_profiles (
    provider TEXT PRIMARY KEY,
    code TEXT NOT NULL UNIQUE,
    display TEXT,
    dialect TEXT,
    base_url TEXT,
    created_at BIGINT NOT NULL
);
"#;

const V40: &str = r#"
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS last_used_at BIGINT NOT NULL DEFAULT 0;
"#;

const V41: &str = r#"
CREATE TABLE IF NOT EXISTS request_captures (
  request_id         TEXT PRIMARY KEY,
  ts                 BIGINT NOT NULL,
  request_headers    TEXT,
  request_body       TEXT NOT NULL DEFAULT '',
  response_body      TEXT,
  request_bytes      BIGINT NOT NULL DEFAULT 0,
  response_bytes     BIGINT NOT NULL DEFAULT 0,
  request_truncated  BIGINT NOT NULL DEFAULT 0,
  response_truncated BIGINT NOT NULL DEFAULT 0,
  created_at         BIGINT NOT NULL,
  updated_at         BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_captures_ts ON request_captures(ts);
"#;

const V42: &str = r#"
CREATE TABLE IF NOT EXISTS compression_events (
  id         BIGSERIAL PRIMARY KEY,
  ts         BIGINT NOT NULL,
  request_id TEXT,
  key_id     TEXT,
  team_id    TEXT,
  rtk_before BIGINT NOT NULL DEFAULT 0,
  rtk_after  BIGINT NOT NULL DEFAULT 0,
  caveman    BIGINT NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_compression_ts ON compression_events(ts);
"#;

const V43: &str = r#"
ALTER TABLE connections ADD COLUMN IF NOT EXISTS refusal TEXT;
"#;

const V44: &str = r#"
CREATE TABLE IF NOT EXISTS free_models (
  provider      TEXT NOT NULL,
  model         TEXT NOT NULL,
  free          BIGINT NOT NULL DEFAULT 1,
  price         DOUBLE PRECISION,
  source        TEXT NOT NULL,
  connection_id TEXT,
  discovered_at BIGINT NOT NULL,
  PRIMARY KEY (provider, model)
);
CREATE INDEX IF NOT EXISTS idx_free_models_provider ON free_models(provider);
CREATE TABLE IF NOT EXISTS free_mode (
  id         BIGINT PRIMARY KEY CHECK (id = 1),
  document   TEXT NOT NULL,
  routing    TEXT NOT NULL DEFAULT '{}',
  updated_at BIGINT NOT NULL
);
"#;

const V45: &str = r#"
ALTER TABLE usage ADD COLUMN IF NOT EXISTS fallback_reason TEXT;
"#;

const V46: &str = r#"
ALTER TABLE api_keys ADD COLUMN IF NOT EXISTS default_group TEXT;
"#;

const V47: &str = r#"
ALTER TABLE usage ADD COLUMN IF NOT EXISTS unrouted_reason TEXT;
"#;

const V48: &str = r#"
ALTER TABLE usage ADD COLUMN IF NOT EXISTS resolved_ref TEXT;
ALTER TABLE usage ADD COLUMN IF NOT EXISTS route_trail TEXT;
"#;

const V49: &str = r#"
ALTER TABLE combos ADD COLUMN IF NOT EXISTS legacy_names TEXT NOT NULL DEFAULT '[]';
ALTER TABLE model_aliases ADD COLUMN IF NOT EXISTS legacy_names TEXT NOT NULL DEFAULT '[]';
ALTER TABLE model_presets ADD COLUMN IF NOT EXISTS legacy_names TEXT NOT NULL DEFAULT '[]';
ALTER TABLE usage ADD COLUMN IF NOT EXISTS legacy_names TEXT NOT NULL DEFAULT '[]';
"#;

const V50: &str = r#"
CREATE TABLE IF NOT EXISTS data_migrations (
    name       TEXT PRIMARY KEY,
    applied_at BIGINT NOT NULL
);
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
  created_at  BIGINT NOT NULL,
  finished_at BIGINT
);
CREATE INDEX IF NOT EXISTS idx_probe_runs_model ON probe_runs(model, created_at DESC);
"#;

const V52: &str = r#"
ALTER TABLE provider_profiles ADD COLUMN IF NOT EXISTS currency TEXT NOT NULL DEFAULT 'USD';
ALTER TABLE provider_profiles ADD COLUMN IF NOT EXISTS usd_rate DOUBLE PRECISION NOT NULL DEFAULT 1.0;
"#;

const V53: &str = r#"
ALTER TABLE usage ADD COLUMN IF NOT EXISTS end_user TEXT;
ALTER TABLE usage ADD COLUMN IF NOT EXISTS tag TEXT;
CREATE INDEX IF NOT EXISTS idx_usage_session_ts ON usage(session_id, ts);
CREATE INDEX IF NOT EXISTS idx_usage_end_user_ts ON usage(end_user, ts);
CREATE INDEX IF NOT EXISTS idx_usage_tag_ts ON usage(tag, ts);
"#;

const V54: &str = r#"
ALTER TABLE combos ADD COLUMN IF NOT EXISTS tier TEXT;
ALTER TABLE teams ADD COLUMN IF NOT EXISTS allowed_models TEXT;
"#;

pub(crate) fn migrate(client: &mut Client) -> Result<()> {
    assert_eq!(PG_MIGRATIONS.len() as i64, SCHEMA_VERSION);
    client
        .execute("SELECT pg_advisory_lock($1)", &[&MIGRATION_LOCK_KEY])
        .map_err(pg_err)?;
    let res = migrate_locked(client);
    let _ = client.execute("SELECT pg_advisory_unlock($1)", &[&MIGRATION_LOCK_KEY]);
    res
}

fn migrate_locked(client: &mut Client) -> Result<()> {
    client
        .batch_execute(
            "CREATE TABLE IF NOT EXISTS schema_version (
               id         BIGINT PRIMARY KEY CHECK (id = 1),
               version    BIGINT NOT NULL,
               updated_at BIGINT NOT NULL
             );
             INSERT INTO schema_version (id, version, updated_at)
             VALUES (1, 0, CAST(EXTRACT(EPOCH FROM NOW()) AS BIGINT))
             ON CONFLICT(id) DO NOTHING;",
        )
        .map_err(pg_err)?;

    let version: i64 = client
        .query_one("SELECT version FROM schema_version WHERE id = 1", &[])
        .map_err(pg_err)?
        .get(0);

    if version > SCHEMA_VERSION {
        return Err(Error::Store(format!(
            "database schema version {version} is newer than this build supports \
             ({SCHEMA_VERSION}); upgrade rrouter"
        )));
    }

    for (idx, sql) in PG_MIGRATIONS.iter().enumerate() {
        let target = idx as i64 + 1;
        if version >= target {
            continue;
        }
        let mut tx = client.transaction().map_err(pg_err)?;
        tx.batch_execute(sql).map_err(pg_err)?;
        match target {
            46 => backfill_preset_group_slugs_pg(&mut tx)?,
            49 => backfill_canonical_names_pg(&mut tx)?,
            _ => {}
        }
        tx.execute(
            "UPDATE schema_version SET version = $1, updated_at = CAST(EXTRACT(EPOCH FROM NOW()) AS BIGINT) WHERE id = 1",
            &[&target],
        )
        .map_err(pg_err)?;
        tx.commit().map_err(pg_err)?;
    }

    Ok(())
}

fn backfill_preset_group_slugs_pg(tx: &mut postgres::Transaction<'_>) -> Result<()> {
    let rows = tx
        .query("SELECT id, layout_json FROM model_presets", &[])
        .map_err(pg_err)?;
    for row in rows {
        let id: String = row.get(0);
        let raw_layout: String = row.get(1);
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
            "UPDATE model_presets SET layout_json = $2 WHERE id = $1",
            &[&id, &updated],
        )
        .map_err(pg_err)?;
    }
    Ok(())
}

fn backfill_canonical_names_pg(tx: &mut postgres::Transaction<'_>) -> Result<()> {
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

    let combos: Vec<(String, String)> = tx
        .query("SELECT id, name FROM combos ORDER BY id ASC", &[])
        .map_err(pg_err)?
        .into_iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    for (id, canonical, legacy) in plan("combo names", combos)? {
        tx.execute(
            "UPDATE combos SET name = $2, legacy_names = $3 WHERE id = $1",
            &[&id, &canonical, &legacy],
        )
        .map_err(pg_err)?;
    }

    let aliases: Vec<(String, String)> = tx
        .query("SELECT alias FROM model_aliases ORDER BY alias ASC", &[])
        .map_err(pg_err)?
        .into_iter()
        .map(|r| {
            let a: String = r.get(0);
            (a.clone(), a)
        })
        .collect();
    for (old_alias, canonical, legacy) in plan("alias names", aliases)? {
        tx.execute(
            "UPDATE model_aliases SET alias = $2, legacy_names = $3 WHERE alias = $1",
            &[&old_alias, &canonical, &legacy],
        )
        .map_err(pg_err)?;
    }

    let presets: Vec<(String, String)> = tx
        .query("SELECT id, name FROM model_presets ORDER BY id ASC", &[])
        .map_err(pg_err)?
        .into_iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    for (id, canonical, legacy) in plan("preset names", presets)? {
        tx.execute(
            "UPDATE model_presets SET name = $2, legacy_names = $3 WHERE id = $1",
            &[&id, &canonical, &legacy],
        )
        .map_err(pg_err)?;
    }

    let layouts: Vec<(String, String)> = tx
        .query("SELECT id, layout_json FROM model_presets", &[])
        .map_err(pg_err)?
        .into_iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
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
            "UPDATE model_presets SET layout_json = $2 WHERE id = $1",
            &[&id, &updated],
        )
        .map_err(pg_err)?;
    }

    let custom: Vec<(String, String)> = tx
        .query(
            "SELECT provider, model FROM models WHERE source LIKE 'custom%' \
             OR source LIKE 'local%' OR source = 'manual'",
            &[],
        )
        .map_err(pg_err)?
        .into_iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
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
        if stored[0] != canonical {
            tx.execute(
                "UPDATE models SET model = $3 WHERE provider = $1 AND model = $2",
                &[&provider, &stored[0], &canonical],
            )
            .map_err(pg_err)?;
        }
    }

    let usage_rows: Vec<(i64, Option<String>, String)> = tx
        .query(
            "SELECT id, requested_model, model FROM usage ORDER BY id ASC",
            &[],
        )
        .map_err(pg_err)?
        .into_iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect();
    for (id, requested, served) in usage_rows {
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
            "UPDATE usage SET requested_model = $2, model = $3, legacy_names = $4 WHERE id = $1",
            &[&id, &requested, &folded_served, &legacy],
        )
        .map_err(pg_err)?;
    }

    Ok(())
}
