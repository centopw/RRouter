use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use postgres::types::ToSql;
use rusqlite::{Connection as Sql, OpenFlags};
use uuid::Uuid;

use rrouter_core::Error;

use crate::backend::DbValue;
use crate::store::credentials::{Cipher, KEY_FILE_NAME};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationReport {
    pub tables: BTreeMap<String, usize>,
    pub total_rows: usize,
}

const TABLES: &[(&str, &[&str], bool)] = &[
    (
        "connections",
        &[
            "id",
            "provider",
            "auth_type",
            "name",
            "email",
            "priority",
            "weight",
            "is_active",
            "data",
            "backoff_level",
            "last_error",
            "last_error_code",
            "last_error_at",
            "refusal",
            "team_id",
            "owner_user_id",
            "created_at",
            "updated_at",
        ],
        false,
    ),
    (
        "teams",
        &[
            "id",
            "name",
            "created_at",
            "budget_tokens",
            "budget_micros",
            "budget_window",
            "allowed_models",
        ],
        false,
    ),
    (
        "users",
        &[
            "id",
            "name",
            "email",
            "password_hash",
            "role",
            "is_owner",
            "disabled",
            "created_at",
            "last_sign_in_at",
        ],
        false,
    ),
    (
        "team_members",
        &["team_id", "user_id", "role", "created_at"],
        false,
    ),
    (
        "user_sessions",
        &[
            "token_hash",
            "user_id",
            "created_at",
            "expires_at",
            "remember",
            "ip",
            "user_agent",
        ],
        false,
    ),
    (
        "user_recovery_codes",
        &["id", "user_id", "code_hash", "used_at"],
        true,
    ),
    (
        "invites",
        &[
            "id",
            "email",
            "role",
            "token_hash",
            "created_by",
            "created_at",
            "expires_at",
            "used_at",
        ],
        false,
    ),
    (
        "api_keys",
        &[
            "id",
            "key_hash",
            "name",
            "is_active",
            "scope",
            "created_at",
            "rpm",
            "tpm",
            "budget_tokens",
            "budget_micros",
            "allowed_models",
            "expires_at",
            "budget_window",
            "guardrails",
            "team_id",
            "owner_user_id",
            "kind",
            "sealed_secret",
            "last_used_at",
            "default_group",
        ],
        false,
    ),
    ("key_models", &["key_id", "from_ref", "to_ref"], false),
    ("model_aliases", &["alias", "target", "legacy_names"], false),
    ("disabled_models", &["model"], false),
    (
        "combos",
        &[
            "id",
            "name",
            "models",
            "strategy",
            "router_model",
            "cursor",
            "created_at",
            "legacy_names",
            "tier",
        ],
        false,
    ),
    (
        "models",
        &[
            "provider",
            "model",
            "display",
            "context",
            "max_output",
            "caps",
            "cost",
            "source",
            "updated_at",
        ],
        false,
    ),
    (
        "provider_profiles",
        &[
            "provider",
            "code",
            "display",
            "dialect",
            "base_url",
            "currency",
            "usd_rate",
            "created_at",
        ],
        false,
    ),
    (
        "model_presets",
        &[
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
            "legacy_names",
        ],
        false,
    ),
    (
        "model_preset_versions",
        &[
            "preset_id",
            "revision",
            "layout_json",
            "created_by",
            "created_at",
        ],
        false,
    ),
    (
        "user_model_preferences",
        &["user_id", "active_preset_id", "updated_at"],
        false,
    ),
    (
        "prompt_templates",
        &["id", "name", "body", "version", "created_at", "updated_at"],
        false,
    ),
    (
        "prompt_template_versions",
        &["id", "template_id", "version", "body", "created_at"],
        true,
    ),
    (
        "account_quotas",
        &[
            "connection_id",
            "window",
            "max_requests",
            "max_tokens",
            "max_cost_micros",
            "updated_at",
        ],
        false,
    ),
    (
        "connection_stats",
        &["connection_id", "ewma_latency_ms", "updated_at"],
        false,
    ),
    (
        "quota_pings",
        &[
            "connection_id",
            "mode",
            "anchor",
            "timezone",
            "window_hours",
            "slots_per_day",
            "ping_model",
            "last_ping_at",
            "last_ping_reset_at",
            "last_ping_slot",
            "last_error",
            "updated_at",
        ],
        false,
    ),
    (
        "quota_ping_samples",
        &[
            "id",
            "connection_id",
            "window_id",
            "used_percent",
            "resets_at",
            "sampled_at",
        ],
        true,
    ),
    (
        "free_models",
        &[
            "provider",
            "model",
            "free",
            "price",
            "source",
            "connection_id",
            "discovered_at",
        ],
        false,
    ),
    (
        "free_mode",
        &["id", "document", "routing", "updated_at"],
        false,
    ),
    (
        "credit_accounts",
        &[
            "subject_kind",
            "subject_id",
            "balance_micros",
            "reserved_micros",
            "overdraft_micros",
            "low_balance_micros",
            "updated_at",
        ],
        false,
    ),
    (
        "credit_ledger",
        &[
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
        ],
        false,
    ),
    (
        "webhook_endpoints",
        &[
            "id",
            "url",
            "event_types",
            "secret_env",
            "enabled",
            "created_at",
            "updated_at",
        ],
        false,
    ),
    (
        "events_outbox",
        &[
            "id",
            "type",
            "payload",
            "created_at",
            "next_attempt_at",
            "attempts",
            "status",
            "last_error",
            "delivered_at",
        ],
        false,
    ),
    (
        "eval_suites",
        &[
            "id",
            "name",
            "description",
            "system_prompt",
            "created_at",
            "updated_at",
        ],
        false,
    ),
    (
        "eval_cases",
        &["id", "suite_id", "name", "input", "expected", "created_at"],
        false,
    ),
    (
        "eval_runs",
        &[
            "id",
            "suite_id",
            "model",
            "status",
            "judge_model",
            "created_at",
            "completed_at",
            "summary",
        ],
        false,
    ),
    (
        "eval_results",
        &[
            "id",
            "run_id",
            "case_id",
            "output",
            "score",
            "latency_ms",
            "error",
            "created_at",
        ],
        false,
    ),
    (
        "probe_runs",
        &[
            "id",
            "model",
            "kinds",
            "status",
            "results",
            "detected",
            "error",
            "created_at",
            "finished_at",
        ],
        false,
    ),
    (
        "audit_events",
        &["id", "ts", "kind", "actor", "ip", "detail"],
        true,
    ),
    (
        "response_cache",
        &["key", "body", "created_at", "expires_at", "hits"],
        false,
    ),
    (
        "semantic_cache",
        &[
            "id",
            "prompt_hash",
            "embedding_model",
            "provider",
            "model",
            "team_id",
            "scope_key",
            "constraint_hash",
            "body_format",
            "embedding",
            "body",
            "created_at",
            "expires_at",
            "hits",
        ],
        true,
    ),
    ("capture_blocks", &["hash", "bytes"], false),
    (
        "request_captures",
        &[
            "request_id",
            "ts",
            "request_headers",
            "request_body",
            "request_body_blocks",
            "response_body",
            "response_body_blocks",
            "request_bytes",
            "response_bytes",
            "request_truncated",
            "response_truncated",
            "request_anatomy",
            "request_anatomy_blocks",
            "created_at",
            "updated_at",
        ],
        false,
    ),
    (
        "compression_events",
        &[
            "id",
            "ts",
            "request_id",
            "key_id",
            "team_id",
            "rtk_before",
            "rtk_after",
            "caveman",
            "context_before",
            "context_after",
        ],
        true,
    ),
    (
        "context_snapshots",
        &[
            "request_id",
            "ts",
            "key_id",
            "team_id",
            "session_key",
            "client",
            "dialect",
            "model",
            "total_tokens",
            "system_tokens",
            "tools_tokens",
            "messages_count",
            "results_tokens",
            "oversized_results_count",
            "oversized_results_tokens",
        ],
        false,
    ),
    (
        "context_tool_groups",
        &[
            "request_id",
            "group_name",
            "group_kind",
            "declared_tools",
            "declared_tokens",
            "called_count",
        ],
        false,
    ),
    (
        "doctor_schedule",
        &["id", "attempted_at", "usage_cursor"],
        false,
    ),
    (
        "doctor_runs",
        &[
            "id",
            "started_at",
            "finished_at",
            "status",
            "mode",
            "model",
            "error",
            "input_tokens",
            "output_tokens",
            "summary",
        ],
        false,
    ),
    (
        "doctor_findings",
        &[
            "run_id",
            "fingerprint",
            "source",
            "severity",
            "priority",
            "title",
            "explanation",
            "action",
            "est_tokens_saved",
            "est_usd_cached",
            "est_usd_uncached",
        ],
        false,
    ),
    (
        "doctor_dismissals",
        &[
            "fingerprint",
            "dismissed_at",
            "dismissed_by",
            "tokens_at_dismissal",
        ],
        false,
    ),
    (
        "usage",
        &[
            "id",
            "ts",
            "request_id",
            "provider",
            "model",
            "connection_id",
            "key_id",
            "team_id",
            "endpoint",
            "input_tokens",
            "output_tokens",
            "cache_read_tokens",
            "cache_write_tokens",
            "cost_micros",
            "ttft_ms",
            "upstream_ms",
            "latency_ms",
            "status",
            "streamed",
            "error",
            "trace_id",
            "requested_model",
            "finish_reason",
            "reasoning_effort",
            "reasoning_tokens",
            "session_id",
            "fallback_reason",
            "unrouted_reason",
            "resolved_ref",
            "route_trail",
            "legacy_names",
            "end_user",
            "tag",
        ],
        true,
    ),
    (
        "attempts",
        &[
            "id",
            "request_id",
            "ts",
            "attempt",
            "provider",
            "model",
            "connection_id",
            "status",
            "error",
            "latency_ms",
            "key_id",
        ],
        true,
    ),
    ("data_migrations", &["name", "applied_at"], false),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationError(String);

impl std::fmt::Display for MigrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MigrationError {}

type MoveResult<T> = std::result::Result<T, MigrationError>;

const SEALED_BYTES_BEFORE_BODY: usize = 12 + 16;

const SEALED_COLUMNS: &[(&str, &str)] = &[("connections", "data"), ("api_keys", "sealed_secret")];

pub fn migrate_sqlite_to_postgres(
    sqlite_path: &Path,
    pg_url: &str,
    master_key: Option<&str>,
) -> MoveResult<MigrationReport> {
    let sqlite_owned = sqlite_path.to_path_buf();
    let pg_owned = pg_url.to_string();
    let key_owned = master_key.map(str::to_owned);
    crate::backend::run_outside_tokio(move || {
        Ok(migrate_sqlite_to_postgres_inner(
            &sqlite_owned,
            &pg_owned,
            key_owned.as_deref(),
        ))
    })
    .map_err(|e| MigrationError(store_text(e)))?
}

fn store_text(e: Error) -> String {
    match e {
        Error::Store(text) => text,
        other => other.to_string(),
    }
}

const SOURCE_HINT: &str =
    "--sqlite must point at the rrouter.db file of the instance you are moving";

const ACCESS_HINT: &str =
    "--sqlite must point at the rrouter.db file of the instance you are moving, readable and \
     writable by this user";

fn key_file(sqlite_path: &Path) -> PathBuf {
    sqlite_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(KEY_FILE_NAME)
}

fn shell_quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn od_hint(key_file: &Path) -> String {
    format!(
        "--master-key \"$(od -An -v -tx1 < {} | tr -d ' \\n')\"",
        shell_quoted(&key_file.display().to_string())
    )
}

fn missing_key(sqlite_path: &Path) -> MigrationError {
    let path = key_file(sqlite_path);
    let where_it_is = if path.exists() {
        format!(
            "That instance kept its key in {}; pass it in hex:\n  {}",
            path.display(),
            od_hint(&path)
        )
    } else {
        format!(
            "Use the RROUTER_MASTER_KEY that instance ran with; if it never set one, its key is \
             the 32 raw bytes in {}, in hex:\n  {}",
            path.display(),
            od_hint(&path)
        )
    };
    MigrationError(format!(
        "RROUTER_MASTER_KEY (or --master-key) is required and must be the original key the \
         SQLite instance ran with, not a new one: the credentials being copied are encrypted \
         with it. {where_it_is}"
    ))
}

fn unreadable_key(reason: String) -> MigrationError {
    MigrationError(format!(
        "RROUTER_MASTER_KEY (or --master-key) is not usable: {reason}. It must be the 64 hex \
         characters of the key the SQLite instance ran with"
    ))
}

const WRONG_KEY: &str = "does not open with this key";

fn credential_label(table: &str, name: Option<&str>, id: &str) -> String {
    let kind = if table == "api_keys" {
        "api key"
    } else {
        "connection"
    };
    match name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => format!("{kind} {name:?} ({id})"),
        None => format!("{kind} {id}"),
    }
}

const NAMED_LIMIT: usize = 10;

fn credential_failure(
    sqlite_path: &Path,
    total: usize,
    failures: Vec<(String, &'static str)>,
) -> MigrationError {
    let mut lines = vec![format!(
        "{} of {total} credentials do not open with this key ({}):",
        failures.len(),
        sqlite_path.display()
    )];
    for (label, reason) in failures.iter().take(NAMED_LIMIT) {
        lines.push(format!("  - {label}: {reason}"));
    }
    if failures.len() > NAMED_LIMIT {
        lines.push(format!("  ... and {} more", failures.len() - NAMED_LIMIT));
    }
    let key_is_wrong =
        failures.len() == total && failures.iter().all(|(_, reason)| *reason == WRONG_KEY);
    if key_is_wrong {
        let path = key_file(sqlite_path);
        lines.push(format!(
            "the key is wrong: use the key the SQLite instance ran with, its RROUTER_MASTER_KEY \
             or {} in hex:",
            path.display()
        ));
        lines.push(format!("  {}", od_hint(&path)));
    } else {
        lines.push(
            "these are damaged or were saved with another key; reconnecting or deleting those \
             accounts in the old instance lets the move continue"
                .to_string(),
        );
    }
    MigrationError(lines.join("\n"))
}

fn open_failure(sqlite_path: &Path, e: &rusqlite::Error) -> MigrationError {
    let not_a_database = matches!(
        e,
        rusqlite::Error::SqliteFailure(failure, _)
            if failure.code == rusqlite::ErrorCode::NotADatabase
    );
    if not_a_database {
        return MigrationError(format!(
            "cannot use {} as a SQLite database: {e}; {SOURCE_HINT}",
            sqlite_path.display()
        ));
    }
    MigrationError(format!(
        "cannot open the SQLite database {}: {e}; {ACCESS_HINT}",
        sqlite_path.display()
    ))
}

fn open_sqlite(sqlite_path: &Path) -> MoveResult<Sql> {
    match std::fs::metadata(sqlite_path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            return Err(MigrationError(format!(
                "{} is not a file; {SOURCE_HINT}",
                sqlite_path.display()
            )))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(MigrationError(format!(
                "the SQLite database {} does not exist; {SOURCE_HINT}",
                sqlite_path.display()
            )))
        }
        Err(e) => {
            return Err(MigrationError(format!(
                "cannot read {}: {e}; {ACCESS_HINT}",
                sqlite_path.display()
            )))
        }
    }
    let mut sqlite = Sql::open_with_flags(sqlite_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|e| open_failure(sqlite_path, &e))?;
    sqlite
        .query_row("SELECT COUNT(*) FROM sqlite_master", [], |row| {
            row.get::<_, i64>(0)
        })
        .map_err(|e| open_failure(sqlite_path, &e))?;
    crate::migrations::sqlite::migrate(&mut sqlite).map_err(|e| {
        MigrationError(format!(
            "cannot read {}: {}; {SOURCE_HINT}",
            sqlite_path.display(),
            store_text(e)
        ))
    })?;
    Ok(sqlite)
}

fn refuse_newer_build(version: i64, database: &str) -> MoveResult<()> {
    if version <= crate::migrations::SCHEMA_VERSION {
        return Ok(());
    }
    Err(MigrationError(format!(
        "{database} is at schema version {version}, newer than this build supports ({}); this \
         command copies only the columns this build knows, so run it with the rrouter that \
         upgraded the database",
        crate::migrations::SCHEMA_VERSION
    )))
}

fn check_postgres_url(pg_url: &str) -> MoveResult<postgres::Config> {
    pg_url.parse::<postgres::Config>().map_err(|e| {
        MigrationError(format!(
            "--postgres or RROUTER_DATABASE_URL is not a valid Postgres URL: {e}; expected \
             postgres://user:password@host:5432/database"
        ))
    })
}

fn connect_reason(e: &postgres::Error) -> &'static str {
    if let Some(db) = e.as_db_error() {
        return match db.code().code() {
            "28P01" | "28000" => "the server rejected the user or the password",
            "3D000" => "the database in the URL does not exist",
            _ => "the server answered with an error",
        };
    }
    let text = e.to_string();
    if text.contains("TLS") {
        return "the TLS handshake failed";
    }
    if text.contains("authentication") {
        return "the server rejected the user or the password";
    }
    let mut cause = std::error::Error::source(e);
    while let Some(inner) = cause {
        if let Some(io) = inner.downcast_ref::<std::io::Error>() {
            return match io.kind() {
                std::io::ErrorKind::ConnectionRefused => "the server refused the connection",
                std::io::ErrorKind::TimedOut => "the server did not answer in time",
                std::io::ErrorKind::NotFound => "the host in the URL does not resolve",
                _ => "the connection to the server failed",
            };
        }
        cause = inner.source();
    }
    "the connection to the server failed"
}

fn open_target(mut config: postgres::Config) -> MoveResult<postgres::Client> {
    config.connect_timeout(std::time::Duration::from_secs(10));
    config.connect(postgres::NoTls).map_err(|e| {
        MigrationError(format!(
            "cannot connect to Postgres: {}; --postgres or RROUTER_DATABASE_URL must be \
             postgres://user:password@host:5432/database and the server must be reachable from \
             this machine",
            connect_reason(&e)
        ))
    })
}

fn value_failure(
    value: &rusqlite::types::ValueRef<'_>,
    id: &str,
    cipher: &Cipher,
) -> Option<&'static str> {
    let rusqlite::types::ValueRef::Blob(blob) = value else {
        return Some("not stored as a binary sealed value");
    };
    if blob.len() < SEALED_BYTES_BEFORE_BODY {
        return Some("too short to hold a sealed value");
    }
    let Ok(uuid) = Uuid::parse_str(id) else {
        return Some("keyed by an id that is not a UUID, so it cannot be authenticated");
    };
    if cipher.open(uuid.as_bytes(), blob).is_err() {
        return Some(WRONG_KEY);
    }
    None
}

fn verify_master_key(sqlite: &Sql, cipher: &Cipher, sqlite_path: &Path) -> MoveResult<()> {
    let mut total = 0usize;
    let mut failures: Vec<(String, &'static str)> = Vec::new();
    for &(table, column) in SEALED_COLUMNS {
        let mut statement = sqlite
            .prepare(&format!(
                "SELECT id, name, {column} FROM {table} WHERE {column} IS NOT NULL"
            ))
            .map_err(|e| read_failure(sqlite_path, table, e))?;
        let mut rows = statement
            .query([])
            .map_err(|e| read_failure(sqlite_path, table, e))?;
        while let Some(row) = rows
            .next()
            .map_err(|e| read_failure(sqlite_path, table, e))?
        {
            total += 1;
            let id: String = row
                .get(0)
                .map_err(|e| read_failure(sqlite_path, table, e))?;
            let name: Option<String> = row
                .get(1)
                .map_err(|e| read_failure(sqlite_path, table, e))?;
            let value = row
                .get_ref(2)
                .map_err(|e| read_failure(sqlite_path, table, e))?;
            if let Some(reason) = value_failure(&value, &id, cipher) {
                failures.push((credential_label(table, name.as_deref(), &id), reason));
            }
        }
    }
    if failures.is_empty() {
        return Ok(());
    }
    Err(credential_failure(sqlite_path, total, failures))
}

fn read_failure(sqlite_path: &Path, table: &str, e: rusqlite::Error) -> MigrationError {
    MigrationError(format!(
        "cannot read {table} from the SQLite database {}: {e}",
        sqlite_path.display()
    ))
}

fn write_failure(table: &str, e: postgres::Error) -> MigrationError {
    MigrationError(format!("cannot write {table} into Postgres: {e}"))
}

fn migrate_sqlite_to_postgres_inner(
    sqlite_path: &Path,
    pg_url: &str,
    master_key: Option<&str>,
) -> MoveResult<MigrationReport> {
    let mut sqlite = open_sqlite(sqlite_path)?;
    let snapshot = sqlite
        .transaction()
        .map_err(|e| MigrationError(format!("cannot read {}: {e}", sqlite_path.display())))?;
    let version: i64 = snapshot
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|e| {
            MigrationError(format!(
                "cannot read the schema version of {}: {e}",
                sqlite_path.display()
            ))
        })?;
    refuse_newer_build(
        version,
        &format!("the SQLite database {}", sqlite_path.display()),
    )?;
    let pg_config = check_postgres_url(pg_url)?;
    let key = master_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| missing_key(sqlite_path))?;
    let cipher = Cipher::from_hex(key).map_err(|e| unreadable_key(store_text(e)))?;
    verify_master_key(&snapshot, &cipher, sqlite_path)?;

    let mut pg = open_target(pg_config)?;
    crate::migrations::postgres::lock(&mut pg).map_err(|e| {
        MigrationError(format!(
            "cannot lock the Postgres schema: {}",
            store_text(e)
        ))
    })?;
    let report = copy_into_postgres(sqlite_path, &snapshot, &mut pg);
    crate::migrations::postgres::unlock(&mut pg);
    report
}

const DROP_UNTOUCHED_STARTER_PRESET: &str = "
DELETE FROM model_preset_versions WHERE preset_id IN (
  SELECT id FROM model_presets
  WHERE id = '00000000-0000-0000-0000-000000000001' AND revision = 1 AND updated_at = created_at
);
DELETE FROM model_presets
WHERE id = '00000000-0000-0000-0000-000000000001' AND revision = 1 AND updated_at = created_at;
";

fn copy_into_postgres(
    sqlite_path: &Path,
    snapshot: &rusqlite::Transaction<'_>,
    pg: &mut postgres::Client,
) -> MoveResult<MigrationReport> {
    crate::migrations::postgres::migrate_locked(pg).map_err(|e| {
        MigrationError(format!(
            "cannot prepare the Postgres schema: {}",
            store_text(e)
        ))
    })?;
    let target_version: i64 = pg
        .query_one("SELECT version FROM schema_version WHERE id = 1", &[])
        .map_err(|e| MigrationError(format!("cannot read the Postgres schema version: {e}")))?
        .get(0);
    refuse_newer_build(
        target_version,
        "the Postgres database behind --postgres or RROUTER_DATABASE_URL",
    )?;

    let mut report = MigrationReport::default();

    for &(table, columns, has_serial_id) in TABLES {
        let select_cols = columns.join(", ");
        let pg_cols: Vec<String> = columns
            .iter()
            .map(|c| {
                if *c == "window" {
                    "\"window\"".to_string()
                } else {
                    (*c).to_string()
                }
            })
            .collect();
        let placeholders: Vec<String> = (1..=columns.len()).map(|i| format!("${i}")).collect();
        let insert_sql = format!(
            "INSERT INTO {table} ({}) VALUES ({}) ON CONFLICT DO NOTHING",
            pg_cols.join(", "),
            placeholders.join(", ")
        );

        let mut stmt = snapshot
            .prepare(&format!("SELECT {select_cols} FROM {table}"))
            .map_err(|e| read_failure(sqlite_path, table, e))?;
        let mut rows = stmt
            .query([])
            .map_err(|e| read_failure(sqlite_path, table, e))?;

        let mut tx = pg.transaction().map_err(|e| write_failure(table, e))?;
        if table == "model_presets" {
            tx.batch_execute(DROP_UNTOUCHED_STARTER_PRESET)
                .map_err(|e| write_failure(table, e))?;
        }
        let mut inserted = 0usize;
        while let Some(row) = rows
            .next()
            .map_err(|e| read_failure(sqlite_path, table, e))?
        {
            let mut values = Vec::with_capacity(columns.len());
            for idx in 0..columns.len() {
                let val = match row
                    .get_ref(idx)
                    .map_err(|e| read_failure(sqlite_path, table, e))?
                {
                    rusqlite::types::ValueRef::Null => DbValue::Null,
                    rusqlite::types::ValueRef::Integer(n) => DbValue::Int(n),
                    rusqlite::types::ValueRef::Real(f) => DbValue::Real(f),
                    rusqlite::types::ValueRef::Text(t) => {
                        DbValue::Text(String::from_utf8_lossy(t).into_owned())
                    }
                    rusqlite::types::ValueRef::Blob(b) => DbValue::Blob(b.to_vec()),
                };
                values.push(val);
            }
            let refs: Vec<&(dyn ToSql + Sync)> =
                values.iter().map(|v| v as &(dyn ToSql + Sync)).collect();
            let count = tx
                .execute(insert_sql.as_str(), refs.as_slice())
                .map_err(|e| write_failure(table, e))?;
            inserted += count as usize;
        }

        if has_serial_id {
            let seq_sql = format!(
                "SELECT setval(pg_get_serial_sequence('{table}', 'id'), \
                 COALESCE((SELECT MAX(id) FROM {table}), 1), \
                 (SELECT COUNT(*) > 0 FROM {table}))"
            );
            tx.execute(seq_sql.as_str(), &[])
                .map_err(|e| write_failure(table, e))?;
        }

        tx.commit().map_err(|e| write_failure(table, e))?;
        report.tables.insert(table.to_string(), inserted);
        report.total_rows += inserted;
    }

    if let Some(parent) = sqlite_path.parent() {
        let settings_path = parent.join("settings.db");
        if settings_path.exists() {
            if let Ok(settings_sql) =
                Sql::open_with_flags(&settings_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            {
                if let Ok(mut stmt) = settings_sql.prepare("SELECT key, value FROM settings") {
                    if let Ok(mut rows) = stmt.query([]) {
                        let mut tx = pg
                            .transaction()
                            .map_err(|e| write_failure("kv_settings", e))?;
                        let mut count = 0usize;
                        while let Ok(Some(row)) = rows.next() {
                            if let (Ok(k), Ok(v)) =
                                (row.get::<_, String>(0), row.get::<_, String>(1))
                            {
                                let n = tx
                                    .execute(
                                        "INSERT INTO kv_settings (key, value) VALUES ($1, $2) \
                                         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
                                        &[&k, &v],
                                    )
                                    .map_err(|e| write_failure("kv_settings", e))?;
                                count += n as usize;
                            }
                        }
                        tx.commit().map_err(|e| write_failure("kv_settings", e))?;
                        report.tables.insert("kv_settings".to_string(), count);
                        report.total_rows += count;
                    }
                }
            }
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::TABLES;

    #[test]
    fn export_tables_cover_migrations_columns_and_context_analytics() {
        let mut conn = rusqlite::Connection::open_in_memory().expect("sqlite");
        crate::migrations::sqlite::migrate(&mut conn).expect("migrate");
        for table in ["capture_blocks", "context_snapshots", "context_tool_groups"] {
            assert!(
                TABLES.iter().any(|(name, _, _)| *name == table),
                "{table} must be exported"
            );
        }
        for (table, columns, _) in TABLES {
            let mut stmt = conn
                .prepare(&format!("PRAGMA table_info({table})"))
                .expect("pragma");
            let actual: Vec<String> = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .expect("rows")
                .map(|row| row.expect("column"))
                .collect();
            assert!(!actual.is_empty(), "{table} exists");
            for column in *columns {
                assert!(
                    actual.iter().any(|name| name == column),
                    "{table}.{column} is listed for export"
                );
            }
        }
    }
}
