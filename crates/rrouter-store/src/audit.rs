use rrouter_core::{Error, Result};

use crate::backend::{DbRow, DbValue};
use crate::db_params;
use crate::store::Store;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditCategory {
    Auth,
    Keys,
    Providers,
    Routing,
}

impl AuditCategory {
    pub const KEYS_PREFIXES: &'static [&'static str] = &["key_"];
    pub const PROVIDERS_PREFIXES: &'static [&'static str] = &["connection_", "provider_"];
    pub const ROUTING_PREFIXES: &'static [&'static str] =
        &["preset_", "group_", "alias_", "combo_", "model_"];

    pub fn parse(raw: &str) -> Result<Option<Self>> {
        match raw {
            "" | "all" => Ok(None),
            "auth" => Ok(Some(Self::Auth)),
            "keys" => Ok(Some(Self::Keys)),
            "providers" => Ok(Some(Self::Providers)),
            "routing" => Ok(Some(Self::Routing)),
            _ => Err(Error::BadRequest(format!(
                "invalid audit category '{raw}': expected all, auth, keys, providers, or routing"
            ))),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::Keys => "keys",
            Self::Providers => "providers",
            Self::Routing => "routing",
        }
    }

    pub fn of_kind(kind: &str) -> Self {
        if Self::KEYS_PREFIXES.iter().any(|p| kind.starts_with(p)) {
            Self::Keys
        } else if Self::PROVIDERS_PREFIXES.iter().any(|p| kind.starts_with(p)) {
            Self::Providers
        } else if Self::ROUTING_PREFIXES.iter().any(|p| kind.starts_with(p)) {
            Self::Routing
        } else {
            Self::Auth
        }
    }

    fn prefix_clauses(prefixes: &[&str]) -> String {
        prefixes
            .iter()
            .map(|prefix| format!("substr(kind, 1, {}) = '{prefix}'", prefix.len()))
            .collect::<Vec<_>>()
            .join(" OR ")
    }

    fn sql_predicate(self) -> String {
        match self {
            Self::Keys => format!("({})", Self::prefix_clauses(Self::KEYS_PREFIXES)),
            Self::Providers => format!("({})", Self::prefix_clauses(Self::PROVIDERS_PREFIXES)),
            Self::Routing => format!("({})", Self::prefix_clauses(Self::ROUTING_PREFIXES)),
            Self::Auth => {
                let all_non_auth = [
                    Self::prefix_clauses(Self::KEYS_PREFIXES),
                    Self::prefix_clauses(Self::PROVIDERS_PREFIXES),
                    Self::prefix_clauses(Self::ROUTING_PREFIXES),
                ]
                .join(" OR ");
                format!("NOT ({all_non_auth})")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEvent {
    pub id: i64,
    pub ts: i64,
    pub kind: String,
    pub actor: Option<String>,
    pub ip: Option<String>,
    pub detail: Option<String>,
}

fn row_to_event(r: &DbRow<'_>) -> Result<AuditEvent> {
    Ok(AuditEvent {
        id: r.get(0)?,
        ts: r.get(1)?,
        kind: r.get(2)?,
        actor: r.get(3)?,
        ip: r.get(4)?,
        detail: r.get(5)?,
    })
}

impl Store {
    pub async fn record_audit(
        &self,
        kind: &str,
        actor: Option<&str>,
        ip: Option<&str>,
        detail: Option<&str>,
    ) -> Result<()> {
        let kind_owned = kind.to_string();
        let actor_owned = actor.map(str::to_owned);
        let ip_owned = ip.map(str::to_owned);
        let detail_owned = detail.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<()> {
            let kind = kind_owned.trim();
            if kind.is_empty() {
                return Err(Error::BadRequest("audit kind is required".into()));
            }
            let now = s.audit_now();
            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO audit_events (ts, kind, actor, ip, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
                db_params![
                    now,
                    kind,
                    actor_owned.as_deref(),
                    ip_owned.as_deref(),
                    detail_owned.as_deref()
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn audit_events(
        &self,
        kind: Option<&str>,
        category: Option<AuditCategory>,
        limit: usize,
        before: Option<i64>,
    ) -> Result<Vec<AuditEvent>> {
        let kind_owned = kind.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<Vec<AuditEvent>> {
            let limit = i64::try_from(limit.clamp(1, 500)).unwrap_or(200);
            let mut conn = s.read_conn()?;
            let mut conditions: Vec<String> = Vec::new();
            let mut params: Vec<DbValue> = Vec::new();
            let mut next_idx = 1usize;

            if let Some(kind_val) = kind_owned {
                conditions.push(format!("kind = ?{next_idx}"));
                params.push(DbValue::from(kind_val));
                next_idx += 1;
            }
            if let Some(cat) = category {
                conditions.push(cat.sql_predicate());
            }
            if let Some(before_id) = before {
                conditions.push(format!("id < ?{next_idx}"));
                params.push(DbValue::from(before_id));
                next_idx += 1;
            }

            let limit_idx = next_idx;
            params.push(DbValue::from(limit));

            let sql = if conditions.is_empty() {
                format!(
                    "SELECT id, ts, kind, actor, ip, detail FROM audit_events \
                     ORDER BY id DESC LIMIT ?{limit_idx}"
                )
            } else {
                format!(
                    "SELECT id, ts, kind, actor, ip, detail FROM audit_events \
                     WHERE {} ORDER BY id DESC LIMIT ?{limit_idx}",
                    conditions.join(" AND ")
                )
            };

            conn.query_all(&sql, &params, row_to_event)
        })
        .await
    }

    pub async fn prune_audit(&self, cutoff: i64) -> Result<usize> {
        crate::store::db(self, move |s| -> Result<usize> {
            let mut conn = s.db_conn()?;
            conn.execute("DELETE FROM audit_events WHERE ts < ?1", db_params![cutoff])
        })
        .await
    }

    pub async fn audit_event(&self, id: i64) -> Result<Option<AuditEvent>> {
        crate::store::db(self, move |s| -> Result<Option<AuditEvent>> {
            let mut conn = s.read_conn()?;
            conn.query_optional(
                "SELECT id, ts, kind, actor, ip, detail FROM audit_events WHERE id = ?1",
                db_params![id],
                row_to_event,
            )
        })
        .await
    }

    fn audit_now(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_KINDS: &[&str] = &[
        "sign_in",
        "sign_in_failed",
        "sign_out",
        "setup",
        "invitation_created",
        "invitation_accepted",
        "key_created",
        "key_updated",
        "key_deleted",
        "team_created",
        "team_updated",
        "team_deleted",
        "team_member_added",
        "team_member_removed",
        "connection_created",
        "connection_updated",
        "connection_deleted",
        "provider_code_changed",
        "provider_created",
        "provider_deleted",
        "preset_created",
        "preset_updated",
        "preset_deleted",
        "preset_activated",
        "preset_layout_saved",
        "group_access_saved",
        "preset_default_set",
        "alias_created",
        "combo_updated",
        "model_disabled",
        "settings_updated",
        "password_reset",
        "password_changed",
        "password_change_failed",
        "profile_updated",
        "session_revoked",
        "sessions_revoked",
        "user_updated",
        "user_removed",
        "key",
        "keys",
        "KEY_created",
        "egress.trusted",
    ];

    #[test]
    fn parse_handles_valid_unfiltered_and_invalid_values() {
        assert_eq!(AuditCategory::parse("").unwrap(), None);
        assert_eq!(AuditCategory::parse("all").unwrap(), None);
        assert_eq!(
            AuditCategory::parse("auth").unwrap(),
            Some(AuditCategory::Auth)
        );
        assert_eq!(
            AuditCategory::parse("keys").unwrap(),
            Some(AuditCategory::Keys)
        );
        assert_eq!(
            AuditCategory::parse("providers").unwrap(),
            Some(AuditCategory::Providers)
        );
        assert_eq!(
            AuditCategory::parse("routing").unwrap(),
            Some(AuditCategory::Routing)
        );
        assert!(AuditCategory::parse("unknown").is_err());
        assert!(AuditCategory::parse("KEYS").is_err());
    }

    #[tokio::test]
    async fn sql_category_predicates_match_of_kind_and_paginate() {
        let store = Store::open_in_memory().expect("in-memory store");
        for kind in ALL_KINDS {
            store
                .record_audit(kind, Some("admin"), Some("127.0.0.1"), Some(kind))
                .await
                .expect("record audit");
        }

        let all = store
            .audit_events(None, None, 500, None)
            .await
            .expect("list all");
        assert_eq!(all.len(), ALL_KINDS.len());

        for cat in [
            AuditCategory::Auth,
            AuditCategory::Keys,
            AuditCategory::Providers,
            AuditCategory::Routing,
        ] {
            let expected: Vec<i64> = all
                .iter()
                .filter(|e| AuditCategory::of_kind(&e.kind) == cat)
                .map(|e| e.id)
                .collect();
            let got: Vec<i64> = store
                .audit_events(None, Some(cat), 500, None)
                .await
                .expect("list category")
                .into_iter()
                .map(|e| e.id)
                .collect();
            assert_eq!(got, expected, "mismatch for category {}", cat.as_str());
        }

        let consistent = store
            .audit_events(Some("key_created"), Some(AuditCategory::Keys), 100, None)
            .await
            .expect("consistent pair");
        assert_eq!(consistent.len(), 1);
        assert_eq!(consistent[0].kind, "key_created");

        let inconsistent = store
            .audit_events(Some("key_created"), Some(AuditCategory::Routing), 100, None)
            .await
            .expect("inconsistent pair");
        assert!(inconsistent.is_empty());

        let page1 = store
            .audit_events(None, Some(AuditCategory::Routing), 4, None)
            .await
            .expect("page 1");
        assert_eq!(page1.len(), 4);
        let cursor = page1.last().expect("last").id;
        let page2 = store
            .audit_events(None, Some(AuditCategory::Routing), 4, Some(cursor))
            .await
            .expect("page 2");
        assert!(!page2.is_empty());
        assert!(page2.iter().all(|e| e.id < cursor));
        assert!(page2
            .iter()
            .all(|e| AuditCategory::of_kind(&e.kind) == AuditCategory::Routing));
    }

    #[tokio::test]
    async fn sparse_category_beyond_2000_rows_returns_on_first_page() {
        let store = Store::open_in_memory().expect("in-memory store");
        for i in 0..150 {
            store
                .record_audit("key_created", Some("admin"), None, Some(&format!("k-{i}")))
                .await
                .expect("record key");
        }
        for i in 0..4850 {
            let kind = match i % 3 {
                0 => "sign_in",
                1 => "connection_updated",
                _ => "preset_activated",
            };
            store
                .record_audit(kind, Some("admin"), None, None)
                .await
                .expect("record filler");
        }

        let first_page = store
            .audit_events(None, Some(AuditCategory::Keys), 100, None)
            .await
            .expect("first page");
        assert_eq!(first_page.len(), 100);
        assert!(first_page.iter().all(|e| e.kind == "key_created"));

        let cursor = first_page.last().expect("cursor").id;
        let second_page = store
            .audit_events(None, Some(AuditCategory::Keys), 100, Some(cursor))
            .await
            .expect("second page");
        assert_eq!(second_page.len(), 50);
        assert!(second_page.iter().all(|e| e.id < cursor));
    }
}
