//! Schema migrations, guarded by `PRAGMA user_version` so opening an existing DB is a no-op.
//!
//! Every migration runs inside one transaction together with its `user_version` bump, so a
//! crash mid-migration leaves the database at the previous version.

use std::collections::BTreeMap;

use rusqlite::Connection;

use rrouter_core::{Error, Result};

/// Schema version this build expects. Bump when appending to [`MIGRATIONS`].
///
/// Public because an upgrade is a deployment-visible fact: the gateway reports it, and
/// the migration tests assert against it so a schema bump cannot leave a stale number in
/// the suite.
pub const SCHEMA_VERSION: i64 = 50;

/// Ordered migrations; index 0 takes the DB from version 0 to version 1.
const MIGRATIONS: &[&str] = &[
    V1, V2, V3, V4, V5, V6, V7, V8, V9, V10, V11, V12, V13, V14, V15, V16, V17, V18, V19, V20, V21,
    V22, V23, V24, V25, V26, V27, V28, V29, V30, V31, V32, V33, V34, V35, V36, V37, V38, V39, V40,
    V41, V42, V43, V44, V45, V46, V47, V48, V49, V50,
];

/// V50: the ledger of one-time *data* migrations.
///
/// Some upgrades move rows rather than add columns, and their work is decided at runtime
/// (a legacy account's encrypted `base_url_override` is not readable from SQL). Each such
/// migration records its name here after a clean pass, so a restart never re-reads the
/// table and a later connection that *looks* legacy is left alone. The row is additive:
/// a build that predates the table simply has no marker and reports "not applied".
const V50: &str = r#"
CREATE TABLE IF NOT EXISTS data_migrations (
    name       TEXT PRIMARY KEY,
    applied_at INTEGER NOT NULL
);
"#;

/// V49: rewrite the names operators typed into their canonical spelling.
///
/// Additive in mechanism (one shadow column, two aliases), a rename in effect: combo,
/// alias and preset names, plus preset group names and the custom-model ids the catalog
/// rows hold, move to [`crate::canonical_ref`] spelling so one name has one row. The
/// old spelling stays reachable two ways, both read on every request:
///
/// - `<table>_legacy_names` holds what the row was called before, at *any* case close
///   enough to the canonical name (the write paths' [`crate::same_ref`] tolerance).
///   `Store::legacy_*` lookups check it, so a client compiling `My/Model` in another case
///   still resolves to the row.
/// - `usage.requested_model` and `usage.model` (which repeats whatever the client put in
///   the body) are lower-cased and have their whitespace collapsed. Routing never
///   matched those case-sensitively, so the case carries no routing meaning.
const V49: &str = r#"
ALTER TABLE combos ADD COLUMN legacy_names TEXT NOT NULL DEFAULT '[]';
ALTER TABLE model_aliases ADD COLUMN legacy_names TEXT NOT NULL DEFAULT '[]';
ALTER TABLE model_presets ADD COLUMN legacy_names TEXT NOT NULL DEFAULT '[]';
ALTER TABLE usage ADD COLUMN legacy_names TEXT NOT NULL DEFAULT '[]';
"#;

/// V48: which combo/alias a request resolved through.
///
/// `usage.resolved_ref` is the ref routing actually dispatched on after alias and combo
/// resolution (`main/deepseek-v4.1-flash-1017` for a combo named so), and `route_trail`
/// the human steps that got there (`combo main (fallback): a, b` / `alias fast -> x`),
/// newline-separated, as plain text so an inspector never has to join tables. Additive
/// and nullable: served requests up to v47 read as `NULL`.
const V48: &str = r#"
ALTER TABLE usage ADD COLUMN resolved_ref TEXT;
ALTER TABLE usage ADD COLUMN route_trail TEXT;
"#;

/// V47: pre-dispatch failure attribution.
///
/// `unrouted_reason` records a stable machine-readable reason on a usage row whose
/// request failed before any provider was dispatched (`provider` stays empty). The code
/// (`unknown_model`, `no_healthy_candidate`, `group_empty`, `auth`, `governance`, …) is
/// what the dashboard buckets on; the human sentence is already in `error`. Additive and
/// nullable: served requests and pre-v47 rows read as `None`.
const V47: &str = r#"
ALTER TABLE usage ADD COLUMN unrouted_reason TEXT;
"#;

/// V46: per-key `default_group` + stable routing `slug` backfill on preset groups.
///
/// `api_keys.default_group` stores a free-form group's stable slug (nullable; `NULL` keeps
/// the pre-v46 behaviour). In the same transaction, [`migrate`] backfills `slug` on every
/// existing free-form group inside `model_presets.layout_json` so renaming a group display
/// name never alters existing clients' callable refs.
const V46: &str = r#"
ALTER TABLE api_keys ADD COLUMN default_group TEXT;
"#;

/// V45: free-mode fallback attribution.
///
/// `fallback_reason` records why a request that started on a paid route was served by the
/// free pool instead (`quota`, `rate_limit`, `payment_required`), or `NULL` when no
/// fallback to free mode occurred. Additive and nullable: pre-v45 rows keep reading as
/// `None`.
const V45: &str = r#"
ALTER TABLE usage ADD COLUMN fallback_reason TEXT;
"#;

/// V44: free mode — the imported document plus the models discovery proved free.
///
/// `free_models` is a *discovery* cache, not configuration: one row per
/// `(provider, model)` that a provider's own model list or price registry shows at zero
/// cost. `price` is the published `input + output` USD per million when a registry knew
/// one (`NULL` for a provider that does not publish prices, which is why `free` is stored
/// rather than derived at read time). `source` says which signal proved it, so an operator
/// can tell "the provider lists it as free" from "the price registry says zero".
///
/// `free_mode` is the single imported document, kept verbatim so a re-import is a diff of
/// two documents rather than a guess, plus the routing knobs the planner reads. One row:
/// free mode is instance-wide admin configuration, like combos.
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

/// V43: why a provider retired an account.
///
/// `refusal` is the class token (`account_suspended` today) of an upstream refusal of the
/// *account*, or NULL when the provider has not refused it. It exists because `is_active`
/// alone cannot say why an account is out of rotation: an operator switching an account off
/// and a provider terminating it look identical, and only one of them should be undone by
/// flipping `is_active` back. A refusal is never overwritten by routing bookkeeping — only
/// [`Store::terminate_connection`] sets it, and re-enabling the account clears it.
///
/// `is_active` keeps its existing meaning (the operator's switch) and is set to 0 together
/// with `refusal` by that same write, which is what removes the account from every model's
/// candidate list: routing already filters on `is_active`, so no planner change is needed.
const V43: &str = r#"
ALTER TABLE connections ADD COLUMN refusal TEXT;
"#;

/// V42: what one inbound request's compression removed.
///
/// One row per request whose body actually changed: `rtk_before`/`rtk_after` are the
/// bytes the token saver saw and produced (both 0 when it did not run or changed
/// nothing) and `caveman` says whether the style instruction was injected. `team_id`
/// is resolved at insert time from the key, exactly like `usage`, so one team filter
/// serves both readers. The row is a counter, never a payload.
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

/// V41: opt-in capture of request and response bodies.
///
/// Off by default and written only while the `capture_bodies` setting is on. One row per
/// request id, keyed on the id the proxy already echoes, so the inspector joins it to the
/// usage row and the attempt trail without a second lookup key. Bodies are stored as text
/// up to the proxy's cap; `*_bytes` records the size actually observed and `*_truncated`
/// says whether the stored text is a prefix. `ts` mirrors the usage row so one retention
/// sweep can prune both, and `request_headers` holds the client headers with credentials
/// redacted.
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

/// V40: when a key was last presented successfully.
///
/// `0` means "never used" so the column is NOT NULL and a report never has to
/// distinguish two kinds of absent. The value is written by the authentication path
/// with a 60 s floor (`Store::touch_api_key_last_used`), which keeps a busy key from
/// taking a write lock on every request.
const V40: &str = r#"
ALTER TABLE api_keys ADD COLUMN last_used_at INTEGER NOT NULL DEFAULT 0;
"#;

/// V39: provider shorthands and operator-defined providers.
///
/// Every provider gets a short `code` that model refs may use in place of its id
/// (`main/ocg/deepseek-v4.1-flash`). The code stays editable and unique, which is what
/// lets two custom endpoints coexist. Rows for the compiled providers are seeded by the
/// binary at startup (`provider_catalog`), so the default table lives in one place and a
/// newly compiled provider gets its code without a second migration.
///
/// A custom provider fills `display`, `dialect`, and `base_url`; built-in rows leave
/// those NULL because the binary's transport table owns them. Custom ids are derived
/// from the name and live in the same id namespace as built-ins: the routing tables,
/// usage rows and model rows key on them exactly like a compiled provider.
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

/// V38: drop the per-model preferred provider. Choosing a provider is now explicit in the
/// ref (`group/provider/model`); combining providers is a combo's job, so an invisible
/// routing hint keyed by bare id has no surface left. Existing preferences are discarded.
const V38: &str = r#"
DROP TABLE IF EXISTS model_preferences;
"#;

/// V37: the per-request context the activity log needs to read like a request trace.
///
/// * `requested_model` is what the client asked for, before any key mapping, alias or
///   combo resolution changed it into `model`. Nullable because old rows did not keep it
///   and some writers (passthroughs) have no client model to record.
/// * `finish_reason` is the provider's terminal reason (`stop`, `length`, `tool_calls`,
///   `content_filter`), NULL for a failed request or one that never reached a terminal
///   event. Exactly one of these is set for a completed request.
/// * `reasoning_effort` is the effort the client requested (`minimal` … `high`), NULL
///   when the request asked for none.
/// * `reasoning_tokens` is the part of `output_tokens` the provider attributes to
///   thinking; already inside output, so no cost or budget arithmetic changes.
/// * `session_id` is the client's conversation id, only when the client actually sent
///   one. Nested conversation grouping is not inferred.
///
/// All additive and nullable (except the token counter): a pre-v37 row keeps reading
/// exactly as before, with the new fields absent.
const V37: &str = r#"
ALTER TABLE usage ADD COLUMN requested_model TEXT;
ALTER TABLE usage ADD COLUMN finish_reason TEXT;
ALTER TABLE usage ADD COLUMN reasoning_effort TEXT;
ALTER TABLE usage ADD COLUMN reasoning_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE usage ADD COLUMN session_id TEXT;
"#;

/// V36: system-managed keys. `kind` separates operator-created keys (`user`) from keys
/// the gateway manages itself (`playground`); `sealed_secret` holds a system key's
/// plaintext sealed with the master-key cipher (bound to the row id), so the same key
/// survives a restart and can be shown again. User keys keep `sealed_secret` NULL: their
/// plaintext is still shown once and only the hash is stored. The partial unique index
/// is what makes "one key per system kind" a schema fact instead of a race.
const V36: &str = r#"
ALTER TABLE api_keys ADD COLUMN kind TEXT NOT NULL DEFAULT 'user';
ALTER TABLE api_keys ADD COLUMN sealed_secret BLOB;
CREATE UNIQUE INDEX IF NOT EXISTS idx_api_keys_system_kind ON api_keys(kind) WHERE kind <> 'user';
"#;

/// V35: API-key ownership. A key can belong to a user as well as a team; group access
/// grants can target that user. Existing keys stay ownerless (instance-wide).
const V35: &str = r#"
ALTER TABLE api_keys ADD COLUMN owner_user_id TEXT;
"#;

/// V34: subscription quota auto-ping. `quota_pings` is one operator configuration per
/// connection (absent means the API's off defaults); `quota_ping_samples` is the rolling
/// usage history smart planning reads. Samples are pruned by age, not by count, because
/// the scheduler only needs "recent traffic" and the history doubles as an audit of what
/// the usage endpoint reported.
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

/// V33: per-model preferred provider. A bare model id can be served by several
/// providers; the operator picks one and routing places that provider's candidates
/// first. The provider is stored as text and is deliberately not a foreign key: a
/// preference survives its provider being disconnected, so reconnecting restores the
/// choice instead of silently dropping it.
const V33: &str = r#"
CREATE TABLE IF NOT EXISTS model_preferences (
  model      TEXT PRIMARY KEY,
  provider   TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);
"#;

/// V32: eval context and optional judge. A suite can carry the system prompt every case
/// is sent with — a support suite without policy context grades plausible answers as
/// failures. A run can name a judge model that scores natural-language criteria; NULL
/// keeps the pre-v32 literal containment check. Both columns are nullable and no existing
/// row is rewritten.
const V32: &str = r#"
ALTER TABLE eval_suites ADD COLUMN system_prompt TEXT;
ALTER TABLE eval_runs ADD COLUMN judge_model TEXT;
"#;

/// V31: combo strategies. `combos` gains the strategy that orders its model list at
/// request time, the decision model a smart combo asks, and the durable round-robin
/// cursor. Existing rows keep their models and name, read as `fallback` with cursor 0,
/// so an upgrade cannot change what a combo does. `router_model` is NULL unless the
/// strategy is `smart`; `fallback` and `round_robin` clear it rather than storing a
/// value they ignore.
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

/// V30: model presets. A preset is a named layout of the model catalog — one row holds
/// the live document and its optimistic-concurrency `revision`; a version row holds each
/// accepted layout, so an undo is an index hit instead of an event replay.
///
/// `scope`/`owner_user_id`/`team_id` reserve per-user and per-team sharing; this release
/// writes `global` only, and the indexes are the lookups that filtering will use. They
/// are plain nullable columns rather than CHECKs, following v26's choice: widening the
/// vocabulary later is not a migration.
///
/// `user_model_preferences` is one row per user, not a session: a selection follows the
/// account across devices. It has no foreign key (same reason V15 gives), so
/// [`Store::delete_model_preset`] removes the rows that pointed at a deleted preset in
/// the same transaction and the read side still falls back to the default if one dangles.
///
/// The seed is the compatibility promise: `Default` has an empty item list and
/// `auto_include_new`, which the client merges against the live catalog, so every model a
/// database had before v30 is active immediately after the upgrade. Its revision-1
/// snapshot is inserted too, so history starts from the same document the live row holds.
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

/// V29: semantic response cache. One row is one stored response plus the prompt
/// embedding that justified it; a lookup scans the rows of one `(embedding_model,
/// provider, model, team)` scope and compares vectors in the gateway, so the table needs
/// no vector extension.
///
/// `prompt_hash` is the SHA-256 of the canonical prompt: two requests with the same text
/// collide exactly there and are stored once. `embedding` is raw little-endian `f32`s,
/// which is the wire format both sides use; it is opaque to SQLite and never transported
/// as text. `team_id` is nullable and means the instance, exactly like
/// `connections.team_id`; a team lookup never sees a shared row and vice versa.
///
/// `expires_at` bounds every row's lifetime and `id` orders eviction (oldest first) when
/// the configured entry cap is exceeded. No prompt or response text is ever logged; the
/// response itself is stored because that is the point of the cache.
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

/// V28: session device metadata. A session row can now say which address and
/// browser signed in, so the account page can show "Chrome on macOS" next to a
/// device instead of a bare timestamp. Both columns are nullable and no existing
/// row is rewritten: legacy sessions (and API-created ones) simply have no
/// metadata, which the projection renders as null, never as invented values.
///
/// `user_agent` is the raw header bounded to 512 characters by the writer; there
/// is no parser here and no `device_label` column — the label is derived at read
/// time from the raw string, so improving it never needs a migration. `ip` is
/// the resolved client address (`X-Forwarded-For`'s first hop when present),
/// bounded to 64 characters. Neither column stores a cookie, token or header
/// dump.
const V28: &str = r#"
ALTER TABLE user_sessions ADD COLUMN ip TEXT;
ALTER TABLE user_sessions ADD COLUMN user_agent TEXT;
"#;

/// V27: evaluation harness. A suite names a group of cases; a case is one input and the
/// output it should produce; a run is one model answering a whole suite at one moment; a
/// result is that model's answer to one case. `score`, `latency_ms` and `error` are per
/// result because a run mixes successes and failures, and `summary` is the run-level
/// aggregate the API decides (pass rate, mean score, cost) — it is not derived here.
///
/// `input`/`expected`/`output` are opaque text: prompt, JSON and plain text all fit, and
/// the harness that produced them owns the format. No foreign keys, for the reason V15
/// gives: a delete removes the dependent rows in one transaction and `ON DELETE CASCADE`
/// would buy nothing over that. The indexes are the lookups every screen needs —
/// a suite's cases, a suite's runs, a run's results, a case's results across runs.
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

/// V26: tenant-scoped provider ownership. Both columns are nullable and no existing
/// connection changes: a row written before this migration has `team_id IS NULL` and
/// `owner_user_id IS NULL`, which means "shared, instance-wide", exactly its current
/// meaning. Nothing is rewritten and the `connections` uniqueness does not change — there
/// is still one row per connection id, and a connection is still identified by that id
/// rather than by owner.
///
/// Routing eligibility is enforced by `rrouter-router`'s candidate planner, which filters a
/// key's candidates by `connections.team_id = key.team_id`: a team-scoped key is routed only
/// to that team's accounts, and the shared rows (`team_id IS NULL`) stay available **only**
/// to global/admin credentials. The index above is the lookup that filter uses, so the
/// migration and the planner are one decision recorded in two places.
///
/// `owner_user_id` is attribution for the dashboard only — an owner is not an access
/// grant, so it carries no index of its own.
const V26: &str = r#"
ALTER TABLE connections ADD COLUMN team_id TEXT;
ALTER TABLE connections ADD COLUMN owner_user_id TEXT;
CREATE INDEX IF NOT EXISTS idx_connections_team ON connections(team_id);
"#;

/// V25: telemetry and webhook state. Three pieces, all additive:
///
/// * `usage.trace_id` joins one request's log row to the trace it was sent under, so a
///   debugging screen can group a request and its fallbacks without guessing from
///   timestamps. Nullable: rows written before tracing existed, and requests that carried
///   no trace, have no id, and nothing invents one after the fact. The index is the lookup
///   that screen does (`WHERE trace_id = ?`); it is cheap because the column is mostly
///   NULL and SQLite indexes only real values.
/// * `events_outbox` is a delivery queue, not an audit trail: one row per event that must
///   reach a receiver, keyed by the event id so an enqueue retry cannot duplicate a
///   delivery. `payload` is the already-redacted body — no credentials or `Authorization`
///   values belong in it — and it is stored **unsigned**: the signature is computed per
///   delivery attempt (the timestamp is part of the header), so a row that waits or retries
///   is signed when it is actually sent. `status` is the queue state (the API owns the
///   vocabulary; `pending` is the only default), `attempts` counts delivery tries,
///   `next_attempt_at` is when the dispatcher may try next and is what the `(status,
///   next_attempt_at)` index scans, `created_at` drives the retention sweep, and
///   `delivered_at`/`last_error` record the terminal outcome. Nothing retries forever: a
///   terminal state is the dispatcher's decision, recorded here.
/// * `webhook_endpoints` is the receiver registry. `event_types` is the subscription
///   document the API parses (it is stored as text, not a child table, because it is
///   read as a unit and never joined); `secret_env` names where the signing secret comes
///   from, so the secret itself is never in the database; `enabled` is the operator's
///   switch, defaulting to on so a row is live the moment it is created; `updated_at` is
///   NULL until the first edit. Uniqueness and URL/format validation are the API's rules
///   and deliberately not CHECKs here, so a validation change is not a migration.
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

/// V24: retired compatibility migration. It created the prepaid-credit tables
/// (`credit_accounts`, `credit_ledger`) and is kept only because a database created by an
/// earlier build is already at `user_version` 24: removing the migration would leave those
/// files with tables this build cannot explain, and rewriting it would make two schemas
/// share one version. Nothing in the product reads or writes these tables any more — the
/// credit feature was removed — and they MUST NOT be extended: no column, index, or table
/// may be added here, and any new persistence goes in a fresh migration above v24.
///
/// Original shape, for the record: `credit_accounts` held one balance per subject (a
/// gateway key or a team), and `credit_ledger` was the append-only history that explained
/// it — every entry records the delta and the balance it produced, so a statement was a
/// read and a reconciliation a sum.
///
/// `subject_kind` was deliberately *not* a SQL `CHECK`: 'key' and 'team' were the subjects
/// that release validated at the API layer, and a CHECK would turn every future subject
/// kind into a migration. `balance_micros` could go negative only up to `overdraft_micros`,
/// a rule the (now removed) settlement path enforced when it debited.
///
/// `reserved_micros` was money already promised to in-flight requests: a reservation was
/// taken when a request was admitted against credits and released when it settled, so the
/// spendable amount was `balance_micros - reserved_micros`. It was a plain counter on the
/// account — the ledger recorded only what actually moved.
///
/// `UNIQUE(kind, request_id)` was the idempotency key: one debit or refund per request, so
/// a retried settlement could not double-charge. SQLite treats NULLs as distinct, so the
/// many adjustments that no request caused (top-ups, manual credits) coexisted.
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

/// V23: teams. Tenancy is additive and nullable: a key or a usage row without a team is
/// exactly what it was before this migration, so nothing changes until an operator
/// creates a team and assigns one. `team_members.role` mirrors the dashboard vocabulary
/// (`owner`/`admin`/`member`/`viewer`) but is scoped to one team. Team budgets reuse the
/// key budgets' shape — `0` means unlimited and `budget_window` uses [`BudgetWindow`]'s
/// spellings — so one set of window arithmetic serves both.
///
/// The `usage` index is the one every team report needs: `(team_id, ts)` answers "this
/// team's spend in a window" without scanning the request log, and it is the same shape
/// as the v7 key index.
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

/// V22: the index behind per-account quota reads. `exhausted_accounts` aggregates
/// `usage` by `connection_id` on the request path; without this index that is a full
/// table scan of the whole retention window. One index, no column or data change.
const V22: &str = r#"
CREATE INDEX IF NOT EXISTS idx_usage_connection_ts ON usage(connection_id, ts);
"#;

/// V21: remember-me. A session created without the checkbox is deleted on the next
/// process start, so a redeploy cannot keep a browser-session login alive.
const V21: &str = r#"
ALTER TABLE user_sessions ADD COLUMN remember INTEGER NOT NULL DEFAULT 1;
"#;

/// V20: request phase timing. Time to upstream response headers is transport information
/// the gateway can measure but the model cannot report; storing it next to `ttft_ms`
/// separates connect/queueing from model thinking and generation in the request drawer.
const V20: &str = r#"
ALTER TABLE usage ADD COLUMN upstream_ms INTEGER NOT NULL DEFAULT 0;
"#;

/// V19: security audit trail. One row per interesting identity/administration action —
/// sign-in, failure, setup, invitation, role/disable change, password reset, session
/// revoke. `detail` is free text written by the handler; no tokens, hashes or passwords
/// are ever stored. Retention follows the usage sweep.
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

/// V18: dashboard users. Identity is a dashboard concept only — `/v1` clients still
/// authenticate with gateway keys, and the admin token and admin keys remain the
/// automation credential. `email` is stored lowercased so the unique index is the
/// case-insensitive rule; sessions persist as SHA-256 hashes of the cookie token, so a
/// database copy cannot be replayed as a live session. Recovery codes and invitation
/// tokens are hashed the same way.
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

/// V17: per-account quotas. Each upstream connection can carry one row of limits — requests,
/// tokens, cost — measured over a `BudgetWindow` (`daily`/`weekly`/`monthly`, UTC calendar
/// boundaries like the key budgets, or `total` for all time). `0` means unlimited; usage is
/// aggregated from the `usage` table at read time, so there is nothing to reset or repair.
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

/// V16: key scope. `inference` (spend through `/v1/*`) or `admin` (administer the
/// gateway). The default keeps every existing key exactly what it was: an inference
/// key, which the admin gate refuses.
const V16: &str = r#"
ALTER TABLE api_keys ADD COLUMN scope TEXT NOT NULL DEFAULT 'inference';
"#;

/// V15: reusable prompt templates. `prompt_templates` holds the live name and latest
/// body; `prompt_template_versions` is the append-only history, keyed by
/// `(template_id, version)` so re-reading one revision is an index hit. The history has
/// no foreign key: a delete removes both tables in one transaction (see
/// [`Store::delete_template`]), and `ON DELETE CASCADE` would require a per-connection
/// pragma this store already sets, for no gain over the explicit delete.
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

/// V14: per-key guardrails. One JSON blob rather than a column per field: the policy is
/// a small document an operator edits as a unit, and every field is optional, so NULL
/// (no policy) and `{}` (also no policy) mean the same thing — the store normalises the
/// empty document to NULL so there is only one spelling.
const V14: &str = r#"
ALTER TABLE api_keys ADD COLUMN guardrails TEXT;
"#;

/// V13: retention. The sweep deletes `attempts` by `ts`, which the v8 index
/// (`request_id, attempt`) cannot serve, so without this every sweep scans the table.
/// One index, no column or data change.
const V13: &str = r#"
CREATE INDEX IF NOT EXISTS idx_attempts_ts ON attempts(ts);
"#;

/// V11: the opt-in exact-match response cache. `key` is the SHA-256 of the canonical
/// request (see `Store::cache_key`), `body` is the client-facing JSON that was sent,
/// and `expires_at` bounds how long a byte-identical request may reuse it. `hits` is
/// bookkeeping only; eviction is by `created_at`, oldest first, when the table grows
/// past `RROUTER_CACHE_MAX_ENTRIES`. Nothing here holds prompt text beyond the
/// response the client already received.
const V11: &str = r#"
CREATE TABLE IF NOT EXISTS response_cache (
  key TEXT PRIMARY KEY, body TEXT NOT NULL, created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL, hits INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_cache_expiry ON response_cache(expires_at);
"#;

/// V12: budget reset windows. `api_keys.budget_window` says which span of time the
/// token and USD budgets are measured over: `total` (lifetime, the pre-v12 behaviour),
/// `daily`, `weekly` or `monthly`. The default keeps every existing key lifetime-capped.
const V12: &str = r#"
ALTER TABLE api_keys ADD COLUMN budget_window TEXT NOT NULL DEFAULT 'total';
"#;

/// V10: money. `usage.cost_micros` is what one request cost in millionths of a USD,
/// priced from the registry's per-million-token rates (0 = the price was unknown, never
/// a guess); `api_keys.budget_micros` is a lifetime USD budget in the same unit
/// (0 = unlimited), so an operator can budget in dollars next to tokens. Existing rows
/// default to "unknown price" and "unlimited", which is exactly their pre-v10 behaviour.
const V10: &str = r#"
ALTER TABLE usage ADD COLUMN cost_micros INTEGER NOT NULL DEFAULT 0;
ALTER TABLE api_keys ADD COLUMN budget_micros INTEGER NOT NULL DEFAULT 0;
"#;

/// V9: routing inputs. `connections.weight` is the traffic share used by the weighted
/// strategy (clamped to 1..=1000 on read); `connection_stats` keeps one EWMA latency per
/// connection, which survives a restart and needs no in-process state; `key_models`
/// pins a client model name to a provider ref for one virtual key, so a client keeps a
/// stable name while the operator repoints it.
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

/// V8: per-attempt audit trail. A fallback is only operable if every candidate that
/// was tried is visible, so attempts get their own table keyed by the request id the
/// client saw in `x-request-id`; the usage row carries the same id. `status` is 0 when
/// nobody answered (transport failure, breaker), and the empty string is the "unknown"
/// request id for rows written before this migration.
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

/// V7: virtual-key governance. A key carries the limits an operator sells — requests
/// and tokens per minute, a lifetime token budget, a model allowlist, and an expiry —
/// and every usage row is attributed to the key that spent it. Zero/NULL means
/// "unlimited" throughout, so existing rows keep today's behaviour after the migration.
const V7: &str = r#"
ALTER TABLE api_keys ADD COLUMN rpm INTEGER NOT NULL DEFAULT 0;
ALTER TABLE api_keys ADD COLUMN tpm INTEGER NOT NULL DEFAULT 0;
ALTER TABLE api_keys ADD COLUMN budget_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE api_keys ADD COLUMN allowed_models TEXT;
ALTER TABLE api_keys ADD COLUMN expires_at INTEGER;
ALTER TABLE usage ADD COLUMN key_id TEXT;
CREATE INDEX IF NOT EXISTS idx_usage_key_ts ON usage(key_id, ts);
"#;

/// The client endpoint that produced a usage row (`/v1/messages`, …), so the log can
/// answer "which protocol was this?" without inferring it from the model name.
const V5: &str = r#"
ALTER TABLE usage ADD COLUMN endpoint TEXT;
"#;

/// Time from request start to the first model output, so a slow request can be split
/// into "upstream thought for 2 s" and "streamed for 500 ms". Zero means unmeasured
/// (non-streaming requests and failures).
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

/// V2: the model registry. One row per `(provider, model)`; `source` says where it
/// came from and therefore how much authority it carries (see `Store::upsert_model`).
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

/// V3: pricing. models.dev publishes per-million-token cost, which is metadata about a
/// model rather than a fact the provider lists, so it lives beside the caps blob.
const V3: &str = r#"
ALTER TABLE models ADD COLUMN cost TEXT;
"#;

/// V4: prompt-cache accounting. Cache reads and writes are priced differently from
/// ordinary input, so they are stored separately to make a hit ratio measurable.
const V4: &str = r#"
ALTER TABLE usage ADD COLUMN cache_read_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE usage ADD COLUMN cache_write_tokens INTEGER NOT NULL DEFAULT 0;
"#;

/// Bring `conn` up to [`SCHEMA_VERSION`]. Idempotent.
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
        tx.execute_batch(sql).map_err(db_err)?;
        match target {
            46 => backfill_preset_group_slugs(&tx)?,
            49 => backfill_canonical_names(&tx)?,
            _ => {}
        }
        // `PRAGMA user_version` does not accept a bound parameter.
        tx.execute_batch(&format!("PRAGMA user_version = {target}"))
            .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
    }
    Ok(())
}

/// V49 data backfill: move every stored name to its canonical spelling and keep the old
/// spellings that could reach it in `legacy_names` (see [`V49`]).
///
/// Collisions are reported, never resolved by dropping a row: two names that collapse
/// onto one are a configuration the operator must settle, so the error names both.
/// Whether `table` exists in the database `tx` is working on.
fn table_exists(tx: &rusqlite::Transaction<'_>, table: &str) -> Result<bool> {
    tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        rusqlite::params![table],
        |r| r.get(0),
    )
    .map_err(db_err)
}

fn backfill_canonical_names(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    /// A client spelling `old` still reaches the row now called `new` when the write
    /// paths' rule holds ([`crate::same_ref`], which covers case) or when the two differ
    /// only by case, which is what a route-ref lookup compares per segment.
    fn reaches(old: &str, new: &str) -> bool {
        crate::names::same_ref(old, new) || old.to_lowercase() == new.to_lowercase()
    }

    fn json_names(names: &[String]) -> String {
        serde_json::to_string(names).unwrap_or_else(|_| "[]".to_string())
    }

    /// Collapse case and whitespace runs, the way a client's model name is compared.
    fn fold(raw: &str) -> String {
        raw.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    }

    /// `(key, stored name)` pairs grouped by canonical name: one stored name per canonical
    /// name is a rename, two are a collision whatever their keys (`combos.name` alone is
    /// unique, `models` is keyed by `(provider, model)`).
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

    /// Park `(key, canonical name, legacy list)` in a temp table.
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

    // ----- names ----------------------------------------------------------------
    // Every target name is parked in a temp table first and the real columns are written
    // once at the end: an in-place `a` -> `b` while another row still holds `b` would trip
    // the unique index even though `plan` already accepted the pair as one row. A table a
    // hand-built older database never got is skipped, so the upgrade reaches a version
    // that has all of them.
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

    // Preset group names first: the layout is a document, and the preset's own name is
    // written with the other staged rows below.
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
        // A layout this build cannot read is left exactly as it is: rewriting a document
        // it does not understand would be a guess, and reads accept either spelling.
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

    // ----- custom model ids ------------------------------------------------------
    // `models` keys on `(provider, model)`; only the operator-typed rows move, the
    // catalog ids come from the provider already canonical. Two providers may hold one
    // id, so rows are grouped by the pair, staged, then written across all rows at once.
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

    // ----- usage rows -------------------------------------------------------------
    // Served and requested columns repeat whatever the client typed; folding case and
    // whitespace keeps them joinable with the names above. The old spelling is kept where
    // it differs, so an inspector can still show exactly what was asked for.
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

/// V46 data backfill: assign a stable `slug` to every free-form group in every stored
/// preset layout that does not already have one. Provider buckets keep `slug: None`.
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

/// Map a `rusqlite` failure onto the crate error. Unique/PK conflicts are client-visible
/// `BadRequest`, everything else is a storage failure.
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
        // Second run must not fail or duplicate anything.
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

    /// Apply exactly the first `version` migrations, so an upgrade can be tested from a
    /// real older schema instead of only from a fresh install.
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

        // v22: the per-account quota aggregate becomes an index scan.
        assert!(has_index(&c, "usage", "idx_usage_connection_ts"));

        // v23: tenancy tables, nullable ownership columns, team budgets.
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

    /// A key that predates teams keeps `team_id = NULL` and still works; a credit account
    /// can be opened for it because `subject_kind` is validated in the API layer, not by a
    /// CHECK that would block a future subject.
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

        // One account per subject.
        assert!(c
            .execute(
                "INSERT INTO credit_accounts (subject_kind, subject_id, updated_at) \
                 VALUES ('key', 'k', 2)",
                [],
            )
            .is_err());

        // Adjustments with no request are independent (NULL request_id is not a conflict)…
        let insert = "INSERT INTO credit_ledger \
             (id, ts, subject_kind, subject_id, kind, delta_micros, balance_after_micros, request_id) \
             VALUES (?1, 1, 'key', 'k', ?2, 1000, 1000, NULL)";
        c.execute(insert, rusqlite::params!["topup-1", "topup"])
            .expect("first top-up");
        c.execute(insert, rusqlite::params!["topup-2", "topup"])
            .expect("second top-up");

        // …while a debit is idempotent per (kind, request_id).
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

    /// The additive promise: a key and a usage row written by a caller that knows nothing
    /// about teams must still insert, and a team's budget must default to unlimited.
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

        // One membership per (team, user).
        assert!(c
            .execute(
                "INSERT INTO team_members (team_id, user_id, created_at) VALUES ('t', 'u', 2)",
                [],
            )
            .is_err());
    }

    /// v24 → v27 in one upgrade: every new table, column and index exists, and the retired
    /// credit tables are left exactly where v24 put them.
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

        // v25: trace join column, delivery queue, receiver registry.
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

        // v26: tenant ownership on connections, nullable, indexed by team.
        for column in ["team_id", "owner_user_id"] {
            assert!(
                has_column(&c, "connections", column),
                "connections.{column}"
            );
        }
        assert!(has_index(&c, "connections", "idx_connections_team"));

        // v27: the eval harness.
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

        // v24 stays retired: present, and still not extended by this upgrade.
        for table in ["credit_accounts", "credit_ledger"] {
            assert!(has_table(&c, table), "{table} survives the upgrade");
        }
    }

    /// v27 → v28: the two nullable device columns land and a session written by the
    /// previous schema keeps reading as "no metadata" instead of an invented value.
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

    /// The additive promise, on a file that already has rows: a v24 connection, key and
    /// usage row survive, the v26 owner columns read as "shared", and every new table
    /// accepts an insert with only its required columns.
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

        // Rows written before v25/v26 still load, with the new columns unset.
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

        // v25: an outbox row starts pending, untried and undelivered; its id is the
        // idempotency key.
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

        // v27: a suite/case/run/result chain, each with its nullable fields unset.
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

    /// v42 → v43: the refusal column lands NULL, so every existing account reads exactly as
    /// before — routing as it did, with no provider verdict recorded against it.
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

    /// v35 → v36: existing keys read as `user` with no sealed secret, and only one key
    /// per system kind can exist.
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

    /// v33 → v34: quota ping tables and the sample index land empty.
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

    /// v37 → v38: the preferred-provider table is gone, including any stored choice.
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

    /// v31 → v32: eval context and judge columns land nullable, leaving existing suites
    /// and runs unchanged.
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

    /// v30 → v31: combo strategy columns land with fallback defaults and an existing
    /// combo keeps its name, models and identity.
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

    /// v29 → v30: preset tables land, the default preset is seeded with the
    /// all-models layout, and a hand insert picks up the column defaults.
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

        // The seed is the compatibility promise: one default, empty explicit items,
        // auto-include on.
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

        // The seed's revision-1 snapshot starts history from the same document.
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

        // Required columns are only id/name/layout/timestamps; the rest default.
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

        // One selection per user, and its preset id is required.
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

    /// v44 -> v45: `usage.fallback_reason` is added as a nullable TEXT column, existing
    /// usage rows keep reading with NULL, and re-running `migrate` is a no-op.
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

        // Re-running migrate on an already-upgraded DB must be idempotent.
        migrate(&mut c).expect("idempotent re-migrate");
        assert_eq!(user_version(&c), SCHEMA_VERSION);
    }

    /// v45 -> v46: `api_keys.default_group` is added as a nullable TEXT column, existing
    /// keys read NULL, existing free-form preset groups are backfilled with deterministic
    /// unique slugs while provider buckets keep `slug: None`, and re-running `migrate` is
    /// idempotent.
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

    /// v49 -> v50: the one-time data-migration ledger lands empty, a recorded marker
    /// survives a re-run, and re-running `migrate` is a no-op.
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
}
