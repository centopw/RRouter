use std::collections::BTreeMap;
use std::path::Path;

use postgres::types::ToSql;
use rusqlite::{Connection as Sql, OpenFlags};

use rrouter_core::{Error, Result};

use crate::backend::errors::{db_err, pg_err};
use crate::backend::{connect_pg, DbValue};
use crate::store::credentials::Cipher;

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

pub fn migrate_sqlite_to_postgres(
    sqlite_path: &Path,
    pg_url: &str,
    master_key: Option<&str>,
) -> Result<MigrationReport> {
    let sqlite_owned = sqlite_path.to_path_buf();
    let pg_owned = pg_url.to_string();
    let key_owned = master_key.map(str::to_owned);
    crate::backend::run_outside_tokio(move || {
        migrate_sqlite_to_postgres_inner(&sqlite_owned, &pg_owned, key_owned.as_deref())
    })
}

fn migrate_sqlite_to_postgres_inner(
    sqlite_path: &Path,
    pg_url: &str,
    master_key: Option<&str>,
) -> Result<MigrationReport> {
    let key = master_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            Error::Store(
                "RROUTER_MASTER_KEY is required when migrating to Postgres so encrypted \
                 credentials remain readable across all replicas"
                    .into(),
            )
        })?;
    let _cipher = Cipher::from_hex(key)?;

    let mut sqlite = Sql::open_with_flags(sqlite_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|e| Error::Store(format!("open sqlite {}: {e}", sqlite_path.display())))?;
    crate::migrations::sqlite::migrate(&mut sqlite)?;

    let mut pg = connect_pg(pg_url)?;
    crate::migrations::postgres::migrate(&mut pg)?;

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

        let mut stmt = sqlite
            .prepare(&format!("SELECT {select_cols} FROM {table}"))
            .map_err(db_err)?;
        let mut rows = stmt.query([]).map_err(db_err)?;

        let mut tx = pg.transaction().map_err(pg_err)?;
        let mut inserted = 0usize;
        while let Some(row) = rows.next().map_err(db_err)? {
            let mut values = Vec::with_capacity(columns.len());
            for idx in 0..columns.len() {
                let val = match row.get_ref(idx).map_err(db_err)? {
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
                .map_err(pg_err)?;
            inserted += count as usize;
        }

        if has_serial_id {
            let seq_sql = format!(
                "SELECT setval(pg_get_serial_sequence('{table}', 'id'), \
                 COALESCE((SELECT MAX(id) FROM {table}), 1), \
                 (SELECT COUNT(*) > 0 FROM {table}))"
            );
            tx.execute(seq_sql.as_str(), &[]).map_err(pg_err)?;
        }

        tx.commit().map_err(pg_err)?;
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
                        let mut tx = pg.transaction().map_err(pg_err)?;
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
                                    .map_err(pg_err)?;
                                count += n as usize;
                            }
                        }
                        tx.commit().map_err(pg_err)?;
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
