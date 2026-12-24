use crate::backend::{ConnGuard, DbValue};
use crate::db_params;
use crate::store::providers::legacy_named;
use crate::store::{ensure_kv_table, now, zero_config_routing, Store};
use rrouter_core::{Error, Result};
use uuid::Uuid;

pub const MODEL_LIST_KEY_PREFIX: &str = "models.list.";

pub fn provider_model_list_key(provider: &str) -> String {
    format!("{MODEL_LIST_KEY_PREFIX}{provider}")
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderModelList {
    pub complete: bool,
    pub upstream: usize,
    pub models: Vec<String>,
    pub custom: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelRow {
    pub provider: String,
    pub model: String,
    pub display: Option<String>,
    pub context: Option<u32>,
    pub max_output: Option<u32>,
    pub caps: serde_json::Value,
    pub cost: Option<serde_json::Value>,
    pub source: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelCost {
    pub provider: String,
    pub cost: serde_json::Value,
    pub source: String,
}

impl Store {
    pub async fn model_costs(&self, model: &str, providers: &[&str]) -> Result<Vec<ModelCost>> {
        let model_owned = model.to_string();
        let providers_owned: Vec<String> = providers.iter().map(|p| (*p).to_string()).collect();
        self.read(move |_s, conn| -> Result<Vec<ModelCost>> {
            if providers_owned.is_empty() {
                return Ok(Vec::new());
            }
            let placeholders = (2..providers_owned.len() + 2)
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "SELECT provider, cost, source FROM models \
                 WHERE model = ?1 AND cost IS NOT NULL AND provider IN ({placeholders})"
            );
            let mut params = Vec::with_capacity(providers_owned.len() + 1);
            params.push(DbValue::from(model_owned));
            for provider in providers_owned {
                params.push(DbValue::from(provider));
            }
            conn.query_all(&sql, &params, |r| {
                Ok(ModelCost {
                    provider: r.get(0)?,
                    cost: parse_cost_blob(r.get::<String>(1)?),
                    source: r.get(2)?,
                })
            })
        })
        .await
    }

    pub async fn set_disabled(&self, model: &str, disabled: bool) -> Result<()> {
        let model_owned = model.to_string();
        self.write(move |s| -> Result<()> {
            let model = model_owned.as_str();

            let mut conn = s.db_conn()?;
            if disabled {
                conn.execute(
                    "INSERT INTO disabled_models (model) VALUES (?1) ON CONFLICT(model) DO NOTHING",
                    db_params![model],
                )?;
            } else {
                conn.execute(
                    "DELETE FROM disabled_models WHERE model = ?1",
                    db_params![model],
                )?;
            }
            s.bump_config();
            Ok(())
        })
        .await
    }

    pub async fn disabled_models(&self) -> Result<Vec<String>> {
        self.read(move |_s, conn| -> Result<Vec<String>> {
            conn.query_all(
                "SELECT model FROM disabled_models ORDER BY model ASC",
                db_params![],
                |r| r.get::<String>(0),
            )
        })
        .await
    }

    pub async fn upsert_model(&self, row: &ModelRow) -> Result<()> {
        let row_owned = row.clone();
        self.write(move |s| -> Result<()> {
            let row = &row_owned;

            let caps = serde_json::to_string(&row.caps)?;
            let mut conn = s.db_conn()?;
            conn.execute(
                UPSERT_MODEL_SQL,
                db_params![
                    row.provider.as_str(),
                    row.model.as_str(),
                    row.display.as_deref(),
                    row.context,
                    row.max_output,
                    caps,
                    row.cost.as_ref().map(|c| c.to_string()),
                    row.source.as_str(),
                    now()
                ],
            )?;
            s.bump_config();
            Ok(())
        })
        .await
    }

    pub async fn delete_model(&self, provider: &str, model: &str) -> Result<bool> {
        let provider_owned = provider.to_string();
        let model_owned = model.to_string();
        self.write(move |s| -> Result<bool> {
            let provider = provider_owned.as_str();
            let model = model_owned.as_str();

            let mut conn = s.db_conn()?;
            let n = conn.execute(
                "DELETE FROM models WHERE provider = ?1 AND model = ?2 AND source = 'custom'",
                db_params![provider, model],
            )?;
            s.bump_config();
            Ok(n > 0)
        })
        .await
    }

    pub async fn list_models(&self) -> Result<Vec<ModelRow>> {
        self.read(move |_s, conn| -> Result<Vec<ModelRow>> {
            conn.query_all(
                "SELECT provider, model, display, context, max_output, caps, cost, source, updated_at \
                 FROM models ORDER BY provider ASC, model ASC",
                db_params![],
                |r| {
                    Ok(ModelRow {
                        provider: r.get(0)?,
                        model: r.get(1)?,
                        display: r.get(2)?,
                        context: r.get(3)?,
                        max_output: r.get(4)?,
                        caps: parse_caps(r.get::<String>(5)?),
                        cost: r
                            .get::<Option<String>>(6)?
                            .and_then(|raw| serde_json::from_str(&raw).ok()),
                        source: r.get(7)?,
                        updated_at: r.get(8)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn model_caps(
        &self,
        provider: &str,
        model: &str,
    ) -> Result<Option<serde_json::Value>> {
        let provider_owned = provider.to_string();
        let model_owned = model.to_string();
        self.read(move |_s, conn| -> Result<Option<serde_json::Value>> {
            let provider = provider_owned.as_str();
            let model = model_owned.as_str();

            let raw = conn.query_optional(
                "SELECT caps FROM models WHERE provider = ?1 AND model = ?2",
                db_params![provider, model],
                |r| r.get::<String>(0),
            )?;
            Ok(raw.map(parse_caps))
        })
        .await
    }

    pub async fn clear_models_by_source(&self, source: &str) -> Result<usize> {
        let source_owned = source.to_string();
        self.write(move |s| -> Result<usize> {
            let source = source_owned.as_str();

            let mut conn = s.db_conn()?;
            let n = conn.execute("DELETE FROM models WHERE source = ?1", db_params![source])?;
            s.bump_config();
            Ok(n)
        })
        .await
    }

    pub async fn provider_model_list(&self, provider: &str) -> Result<Option<ProviderModelList>> {
        let provider_owned = provider.to_string();
        self.write(move |s| -> Result<Option<ProviderModelList>> {
            ensure_kv_table(s)?;
            let mut conn = s.read_conn()?;
            let provider = provider_owned.as_str();
            let key = provider_model_list_key(provider);
            let raw: Option<String> = conn.query_optional(
                "SELECT value FROM kv_settings WHERE key = ?1",
                db_params![key.as_str()],
                |r| r.get(0),
            )?;
            let Some(raw) = raw else {
                return Ok(None);
            };
            let complete = serde_json::from_str::<serde_json::Value>(&raw)
                .ok()
                .and_then(|marker| marker.get("complete").and_then(serde_json::Value::as_bool))
                .unwrap_or(false);
            let rows: Vec<(String, String)> = conn.query_all(
                "SELECT model, source FROM models WHERE provider = ?1 \
                 AND source IN ('upstream', 'custom', 'synced') ORDER BY model ASC",
                db_params![provider],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let mut models: Vec<String> = Vec::with_capacity(rows.len());
            let mut custom: Vec<String> = Vec::new();
            let mut seen = std::collections::HashSet::with_capacity(rows.len());
            let mut upstream = 0usize;
            for (model, source) in rows {
                if source == "upstream" {
                    upstream += 1;
                }
                if source == "custom" {
                    custom.push(model.clone());
                }
                if seen.insert(model.clone()) {
                    models.push(model);
                }
            }
            Ok(Some(ProviderModelList {
                complete,
                upstream,
                models,
                custom,
            }))
        })
        .await
    }

    pub async fn prune_upstream_models(&self, provider: &str, keep: &[String]) -> Result<usize> {
        if keep.is_empty() {
            return Ok(0);
        }
        let provider_owned = provider.to_string();
        let keep_owned = keep.to_vec();
        self.write(move |s| -> Result<usize> {
            let provider = provider_owned.as_str();
            let keep: std::collections::HashSet<&str> =
                keep_owned.iter().map(String::as_str).collect();
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let existing: Vec<String> = tx.query_all(
                "SELECT model FROM models WHERE provider = ?1 AND source = 'upstream'",
                db_params![provider],
                |r| r.get::<String>(0),
            )?;
            let mut removed = 0usize;
            for model in existing {
                if keep.contains(model.as_str()) {
                    continue;
                }
                removed += tx.execute(
                    "DELETE FROM models WHERE provider = ?1 AND model = ?2 AND source = 'upstream'",
                    db_params![provider, model.as_str()],
                )?;
            }
            tx.commit()?;
            if removed > 0 {
                s.bump_config();
            }
            Ok(removed)
        })
        .await
    }
}

const UPSERT_MODEL_SQL: &str = r#"
INSERT INTO models (provider, model, display, context, max_output, caps, cost, source, updated_at)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
ON CONFLICT(provider, model) DO UPDATE SET
  display    = excluded.display,
  context    = excluded.context,
  max_output = excluded.max_output,
  caps       = excluded.caps,
  cost       = coalesce(excluded.cost, models.cost),
  source     = CASE WHEN models.source = 'custom' THEN 'custom' ELSE excluded.source END,
  updated_at = excluded.updated_at
WHERE CASE excluded.source WHEN 'probe' THEN 3 WHEN 'custom' THEN 3 WHEN 'upstream' THEN 2 WHEN 'synced' THEN 1 ELSE 0 END
   >= CASE models.source   WHEN 'probe' THEN 3 WHEN 'custom' THEN 3 WHEN 'upstream' THEN 2 WHEN 'synced' THEN 1 ELSE 0 END
"#;

fn parse_cost_blob(raw: String) -> serde_json::Value {
    serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null)
}

fn parse_caps(raw: String) -> serde_json::Value {
    match serde_json::from_str::<serde_json::Value>(&raw) {
        Ok(v @ serde_json::Value::Object(_)) => v,
        _ => serde_json::Value::Object(serde_json::Map::new()),
    }
}

#[cfg(test)]
mod tests {
    use crate::store::{provider_model_list_key, ModelRow, ProviderModelList, Store};
    use std::future::Future;

    fn block<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    fn row(source: &str, context: u32) -> ModelRow {
        ModelRow {
            provider: "openai".to_string(),
            model: "gpt-probe".to_string(),
            display: Some(source.to_string()),
            context: Some(context),
            max_output: None,
            caps: serde_json::json!({}),
            cost: None,
            source: source.to_string(),
            updated_at: 0,
        }
    }

    fn get(store: &Store) -> ModelRow {
        block(store.list_models())
            .expect("list")
            .into_iter()
            .find(|r| r.model == "gpt-probe")
            .expect("the row")
    }

    fn seeded(source: &str, model: &str) -> ModelRow {
        ModelRow {
            provider: "openai".to_string(),
            model: model.to_string(),
            display: None,
            context: None,
            max_output: None,
            caps: serde_json::json!({}),
            cost: None,
            source: source.to_string(),
            updated_at: 0,
        }
    }

    #[test]
    fn provider_model_list_is_none_until_a_fetch_writes_the_marker() {
        let store = Store::open_in_memory().expect("store");
        block(store.upsert_model(&seeded("upstream", "gpt-5"))).expect("row");
        assert_eq!(
            block(store.provider_model_list("openai")).expect("read"),
            None
        );
    }

    #[test]
    fn provider_model_list_counts_upstream_rows_and_collects_sync_sources() {
        let store = Store::open_in_memory().expect("store");
        block(store.set_kv_setting(
            &provider_model_list_key("openai"),
            r#"{"complete":true,"at":1700000000}"#,
        ))
        .expect("marker");
        for row in [
            seeded("upstream", "gpt-5"),
            seeded("upstream", "gpt-5-mini"),
            seeded("custom", "pinned"),
            seeded("synced", "gpt-5-synced"),
            seeded("probe", "probed"),
        ] {
            block(store.upsert_model(&row)).expect("row");
        }
        let list = block(store.provider_model_list("openai"))
            .expect("read")
            .expect("marker");
        assert_eq!(
            list,
            ProviderModelList {
                complete: true,
                upstream: 2,
                models: vec![
                    "gpt-5".into(),
                    "gpt-5-mini".into(),
                    "gpt-5-synced".into(),
                    "pinned".into()
                ],
                custom: vec!["pinned".into()],
            }
        );
        assert_eq!(
            block(store.provider_model_list("anthropic")).expect("read"),
            None
        );
    }

    #[test]
    fn provider_model_list_treats_a_broken_marker_as_incomplete() {
        let store = Store::open_in_memory().expect("store");
        block(store.set_kv_setting(&provider_model_list_key("openai"), "not-json"))
            .expect("marker");
        block(store.upsert_model(&seeded("upstream", "gpt-5"))).expect("row");
        let list = block(store.provider_model_list("openai"))
            .expect("read")
            .expect("marker");
        assert!(!list.complete);
        assert_eq!(list.upstream, 1);
        assert_eq!(list.models, vec!["gpt-5".to_string()]);
    }

    #[test]
    fn probe_overwrites_synced_and_upstream_rows() {
        let store = Store::open_in_memory().expect("store");
        block(store.upsert_model(&row("synced", 8_000))).expect("synced");
        block(store.upsert_model(&row("probe", 128_000))).expect("probe");
        let after = get(&store);
        assert_eq!(after.source, "probe");
        assert_eq!(after.context, Some(128_000));

        let store = Store::open_in_memory().expect("store");
        block(store.upsert_model(&row("upstream", 8_000))).expect("upstream");
        block(store.upsert_model(&row("probe", 200_000))).expect("probe");
        let after = get(&store);
        assert_eq!(after.source, "probe");
        assert_eq!(after.context, Some(200_000));
    }

    #[test]
    fn synced_and_upstream_cannot_overwrite_a_probe_row() {
        let store = Store::open_in_memory().expect("store");
        block(store.upsert_model(&row("probe", 128_000))).expect("probe");
        block(store.upsert_model(&row("synced", 8_000))).expect("synced cannot win");
        block(store.upsert_model(&row("upstream", 32_000))).expect("upstream cannot win");
        let after = get(&store);
        assert_eq!(after.source, "probe");
        assert_eq!(after.context, Some(128_000));
    }

    #[test]
    fn probe_applied_to_a_custom_row_keeps_it_custom() {
        let store = Store::open_in_memory().expect("store");
        block(store.upsert_model(&row("custom", 64_000))).expect("custom");
        block(store.upsert_model(&row("probe", 200_000))).expect("probe");
        let after = get(&store);
        assert_eq!(after.source, "custom");
        assert_eq!(after.context, Some(200_000));
        assert!(block(store.delete_model("openai", "gpt-probe")).expect("delete"));

        let store = Store::open_in_memory().expect("store");
        block(store.upsert_model(&row("probe", 128_000))).expect("probe");
        block(store.upsert_model(&row("custom", 16_000))).expect("custom wins the tie");
        let after = get(&store);
        assert_eq!(after.source, "custom");
        assert_eq!(after.context, Some(16_000));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelAlias {
    pub alias: String,
    pub target: String,
}

impl Store {
    pub async fn upsert_alias(&self, alias: &str, target: &str) -> Result<()> {
        let Some(alias) = self.canonical_alias_name(alias).await? else {
            return Err(Error::BadRequest(format!(
                "alias name {alias:?} is empty once normalised"
            )));
        };
        let alias_owned = alias.to_string();
        let target_owned = target.to_string();
        self.write(move |s| -> Result<()> {
            let alias = alias_owned.as_str();
            let target = target_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO model_aliases (alias, target) VALUES (?1, ?2) \
                 ON CONFLICT(alias) DO UPDATE SET target = excluded.target",
                db_params![alias, target],
            )?;
            s.bump_config();
            Ok(())
        })
        .await
    }

    fn rename_alias(&self, from: &str, to: &str) -> Result<()> {
        let mut conn = self.db_conn()?;
        let taken: i64 = conn.query_row(
            "SELECT CASE WHEN EXISTS (SELECT 1 FROM model_aliases WHERE alias = ?1 AND alias != ?2) THEN 1 ELSE 0 END",
            db_params![to, from],
            |r| r.get(0),
        )?;
        if taken != 0 {
            return Err(Error::BadRequest(format!(
                "alias {to:?} already exists; delete it before re-posting {from:?}"
            )));
        }
        let existing_legacy: Option<String> = conn.query_optional(
            "SELECT legacy_names FROM model_aliases WHERE alias = ?1",
            db_params![from],
            |r| r.get(0),
        )?;
        let mut legacy: Vec<String> = existing_legacy
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();
        legacy.push(from.to_string());
        let legacy_json = serde_json::to_string(&legacy)?;
        conn.execute(
            "UPDATE model_aliases SET legacy_names = ?2, alias = ?3 WHERE alias = ?1",
            db_params![from, legacy_json, to],
        )?;
        self.bump_config();
        Ok(())
    }

    async fn canonical_alias_name(&self, alias: &str) -> Result<Option<String>> {
        let canonical = crate::canonical_ref(alias);
        if canonical.is_empty() {
            return Ok(None);
        }
        let Some(stored) = self.alias_stored_name(alias).await? else {
            return Ok(Some(canonical));
        };
        if stored != canonical {
            self.rename_alias(&stored, &canonical)?;
        }
        Ok(Some(canonical))
    }

    pub async fn alias_target(&self, alias: &str) -> Result<Option<String>> {
        let alias_owned = alias.to_string();
        self.read(move |_s, conn| -> Result<Option<String>> {
            let alias = alias_owned.as_str();

            let Some(stored) = alias_stored_name_on(conn, alias)? else {
                let legacy = legacy_named(conn, "model_aliases", "alias", alias)?;
                return match legacy.first() {
                    Some(name) => alias_target_on(conn, name),
                    None => Ok(None),
                };
            };
            alias_target_on(conn, &stored)
        })
        .await
    }

    async fn alias_stored_name(&self, alias: &str) -> Result<Option<String>> {
        let alias_owned = alias.to_string();
        self.write(move |s| -> Result<Option<String>> {
            let mut conn = s.db_conn()?;
            alias_stored_name_on(&mut conn, alias_owned.as_str())
        })
        .await
    }

    pub async fn list_aliases(&self) -> Result<Vec<ModelAlias>> {
        self.read(move |_s, conn| -> Result<Vec<ModelAlias>> {
            let rows = conn.query_all(
                "SELECT alias, target FROM model_aliases ORDER BY alias ASC",
                db_params![],
                |r| {
                    Ok(ModelAlias {
                        alias: r.get(0)?,
                        target: r.get(1)?,
                    })
                },
            )?;
            let mut out = Vec::new();
            for alias in rows {
                let canonical = crate::canonical_ref(&alias.alias);
                if canonical.is_empty() || out.iter().any(|a: &ModelAlias| a.alias == canonical) {
                    continue;
                }
                out.push(ModelAlias {
                    alias: canonical,
                    target: alias.target,
                });
            }
            Ok(out)
        })
        .await
    }

    pub async fn delete_alias(&self, alias: &str) -> Result<bool> {
        let alias_owned = alias.to_string();
        self.write_async(move |s| async move {
            let alias = alias_owned.as_str();

            let Some(stored) = s.alias_stored_name(alias).await? else {
                let mut conn = s.db_conn()?;
                let legacy = legacy_named(&mut conn, "model_aliases", "alias", alias)?;
                let mut deleted = 0;
                for old in legacy {
                    deleted += conn.execute(
                        "DELETE FROM model_aliases WHERE alias = ?1",
                        db_params![old],
                    )?;
                }
                if deleted > 0 {
                    s.bump_config();
                }
                return Ok(deleted > 0);
            };
            let mut conn = s.db_conn()?;
            let n = conn.execute(
                "DELETE FROM model_aliases WHERE alias = ?1",
                db_params![stored],
            )?;
            s.bump_config();
            Ok(n > 0)
        })
        .await
    }
}

fn alias_target_on(conn: &mut ConnGuard<'_>, name: &str) -> Result<Option<String>> {
    conn.query_optional(
        "SELECT target FROM model_aliases WHERE alias = ?1",
        db_params![name],
        |r| r.get(0),
    )
}

fn alias_stored_name_on(conn: &mut ConnGuard<'_>, alias: &str) -> Result<Option<String>> {
    let want = crate::canonical_ref(alias);
    if want.is_empty() {
        return Ok(None);
    }
    let rows = conn.query_all(
        "SELECT alias FROM model_aliases ORDER BY alias ASC",
        db_params![],
        |r| r.get::<String>(0),
    )?;
    let mut fallback = None;
    let mut exact = None;
    for stored in rows {
        if crate::canonical_ref(&stored) != want {
            continue;
        }
        if stored == alias || stored == want {
            exact = Some(stored);
            break;
        }
        fallback.get_or_insert(stored);
    }
    Ok(exact.or(fallback))
}

#[derive(Debug, Clone, PartialEq)]
pub struct FreeModel {
    pub provider: String,
    pub model: String,
    pub free: bool,
    pub price: Option<f64>,
    pub source: String,
    pub connection_id: Option<Uuid>,
    pub discovered_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FreeModeConfig {
    pub document: serde_json::Value,
    pub routing: serde_json::Value,
    pub updated_at: i64,
}

impl Store {
    pub async fn upsert_free_model(&self, row: &FreeModel) -> Result<()> {
        let row_owned = row.clone();
        self.write(move |s| -> Result<()> {
            let row = &row_owned;

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO free_models (provider, model, free, price, source, connection_id, \
                 discovered_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 ON CONFLICT(provider, model) DO UPDATE SET free = excluded.free, \
                 price = excluded.price, source = excluded.source, \
                 connection_id = excluded.connection_id, discovered_at = excluded.discovered_at",
                db_params![
                    row.provider.as_str(),
                    row.model.as_str(),
                    i64::from(row.free),
                    row.price,
                    row.source.as_str(),
                    row.connection_id.map(|id| id.to_string()),
                    row.discovered_at,
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn list_free_models(&self) -> Result<Vec<FreeModel>> {
        self.read(move |_s, conn| -> Result<Vec<FreeModel>> {
            conn.query_all(
                "SELECT provider, model, free, price, source, connection_id, discovered_at \
                 FROM free_models ORDER BY provider ASC, model ASC",
                db_params![],
                |r| {
                    Ok(FreeModel {
                        provider: r.get(0)?,
                        model: r.get(1)?,
                        free: r.get::<i64>(2)? != 0,
                        price: r.get(3)?,
                        source: r.get(4)?,
                        connection_id: r
                            .get::<Option<String>>(5)?
                            .and_then(|raw| Uuid::parse_str(&raw).ok()),
                        discovered_at: r.get(6)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn delete_free_models(&self, provider: Option<&str>) -> Result<usize> {
        let provider_owned = provider.map(str::to_owned);
        self.write(move |s| -> Result<usize> {
            let provider = provider_owned.as_deref();

            let mut conn = s.db_conn()?;
            match provider {
                Some(provider) => conn.execute(
                    "DELETE FROM free_models WHERE provider = ?1",
                    db_params![provider],
                ),
                None => conn.execute("DELETE FROM free_models", db_params![]),
            }
        })
        .await
    }

    pub async fn sync_public_catalog(
        &self,
        provider: &str,
        live_models: &[FreeModel],
    ) -> Result<()> {
        let provider_owned = provider.to_string();
        let live_models_owned = live_models.to_vec();
        self.write(move |s| -> Result<()> {
            let provider = provider_owned.as_str();
            let live_models = live_models_owned.as_slice();

            if live_models.is_empty() {
                return Ok(());
            }
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            let live_ids: Vec<&str> = live_models.iter().map(|r| r.model.as_str()).collect();
            let placeholders = (2..live_ids.len() + 2)
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(",");
            let mut params = Vec::with_capacity(live_ids.len() + 1);
            params.push(DbValue::from(provider));
            for id in live_ids {
                params.push(DbValue::from(id));
            }
            tx.execute(
                &format!(
                    "DELETE FROM free_models WHERE provider = ?1 \
                     AND source IN ('public-catalog', 'public-catalog-unusable') \
                     AND model NOT IN ({placeholders})"
                ),
                &params,
            )?;
            for row in live_models {
                tx.execute(
                    "INSERT INTO free_models (provider, model, free, price, source, connection_id, \
                     discovered_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                     ON CONFLICT(provider, model) DO UPDATE SET free = excluded.free, \
                     price = excluded.price, source = excluded.source, \
                     connection_id = excluded.connection_id, discovered_at = excluded.discovered_at",
                    db_params![
                        row.provider.as_str(),
                        row.model.as_str(),
                        i64::from(row.free),
                        row.price,
                        row.source.as_str(),
                        row.connection_id.map(|id| id.to_string()),
                        row.discovered_at,
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn save_free_mode_config(
        &self,
        document: &serde_json::Value,
        routing: &serde_json::Value,
    ) -> Result<FreeModeConfig> {
        let document_owned = document.clone();
        let routing_owned = routing.clone();
        self.write(move |s| -> Result<FreeModeConfig> {
            let document = &document_owned;
            let routing = &routing_owned;

            let document = serde_json::to_string(document)?;
            let routing = serde_json::to_string(routing)?;
            let now = now();
            {
                let mut conn = s.db_conn()?;
                conn.execute(
                    "INSERT INTO free_mode (id, document, routing, updated_at) VALUES (1, ?1, ?2, ?3) \
                     ON CONFLICT(id) DO UPDATE SET document = excluded.document, \
                     routing = excluded.routing, updated_at = excluded.updated_at",
                    db_params![document.as_str(), routing.as_str(), now],
                )?;
            }
            Ok(FreeModeConfig {
                document: serde_json::from_str(&document)?,
                routing: serde_json::from_str(&routing)?,
                updated_at: now,
            })
        })
        .await
    }

    pub async fn free_mode_config(&self) -> Result<Option<FreeModeConfig>> {
        self.read(move |_s, conn| -> Result<Option<FreeModeConfig>> {
            let row = conn.query_optional(
                "SELECT document, routing, updated_at FROM free_mode WHERE id = 1",
                db_params![],
                |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?, r.get::<i64>(2)?)),
            )?;
            let Some((document, routing, updated_at)) = row else {
                return Ok(None);
            };
            Ok(Some(FreeModeConfig {
                document: serde_json::from_str(&document)?,
                routing: serde_json::from_str(&routing)?,
                updated_at,
            }))
        })
        .await
    }

    pub async fn clear_free_mode(&self) -> Result<()> {
        let mut routing = self
            .free_mode_config()
            .await?
            .map(|config| config.routing)
            .unwrap_or_else(zero_config_routing);
        self.write(move |s| -> Result<()> {
            let obj = match &mut routing {
                serde_json::Value::Object(obj) => obj,
                other => {
                    *other = serde_json::Value::Object(Default::default());
                    other.as_object_mut().expect("object initialized above")
                }
            };
            for key in [
                "catalogs",
                "probes",
                "last_checked_at",
                "_meta",
                "unusable_models",
            ] {
                obj.remove(key);
            }
            obj.insert("teardown".to_string(), serde_json::Value::Bool(true));

            let mut conn = s.db_conn()?;
            conn.execute("DELETE FROM free_models", db_params![])?;
            conn.execute(
                "INSERT INTO free_mode (id, document, routing, updated_at) VALUES (1, 'null', ?1, ?2) \
                 ON CONFLICT(id) DO UPDATE SET document = 'null', routing = excluded.routing, \
                 updated_at = excluded.updated_at",
                db_params![routing.to_string(), now()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn clear_free_mode_teardown(&self) -> Result<()> {
        let Some(config) = self.free_mode_config().await? else {
            return Ok(());
        };
        let mut routing = config.routing;
        if let serde_json::Value::Object(obj) = &mut routing {
            obj.remove("teardown");
        }
        self.save_free_mode_config(&config.document, &routing)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod free_model_tests {
    use crate::store::{FreeModel, Store};

    fn block<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    fn row(provider: &str, model: &str, source: &str) -> FreeModel {
        FreeModel {
            provider: provider.to_string(),
            model: model.to_string(),
            free: source == "public-catalog",
            price: Some(0.0),
            source: source.to_string(),
            connection_id: None,
            discovered_at: 1,
        }
    }

    #[test]
    fn sync_public_catalog_replaces_only_stale_public_rows() {
        let store = Store::open_in_memory().expect("store");
        block(store.upsert_free_model(&row("opencode", "keep", "public-catalog"))).expect("seed");
        block(store.upsert_free_model(&row("opencode", "stale", "public-catalog"))).expect("seed");
        block(store.upsert_free_model(&row(
            "opencode",
            "stale-unusable",
            "public-catalog-unusable",
        )))
        .expect("seed");
        block(store.upsert_free_model(&row("opencode", "doc", "document"))).expect("seed");
        block(store.upsert_free_model(&row("openrouter", "other", "public-catalog")))
            .expect("seed");

        block(store.sync_public_catalog("opencode", &[row("opencode", "keep", "public-catalog")]))
            .expect("sync");

        let remaining = block(store.list_free_models()).expect("list");
        let models: Vec<&str> = remaining.iter().map(|r| r.model.as_str()).collect();
        assert!(models.contains(&"keep"));
        assert!(
            models.contains(&"doc"),
            "document row must survive: {models:?}"
        );
        assert!(
            models.contains(&"other"),
            "another provider's row must survive: {models:?}"
        );
        assert!(
            !models.contains(&"stale"),
            "stale public row deleted: {models:?}"
        );
        assert!(
            !models.contains(&"stale-unusable"),
            "stale unusable row deleted: {models:?}"
        );
    }

    #[test]
    fn prune_combo_members_writes_only_changed_chains() {
        let store = Store::open_in_memory().expect("store");
        let mixed = block(store.upsert_combo(
            "mixed",
            &["acme/alpha".to_string(), "claude/sonnet".to_string()],
        ))
        .expect("mixed");
        let only = block(store.upsert_combo("only", &["acme/alpha".to_string()])).expect("only");
        let other =
            block(store.upsert_combo("other", &["openai/gpt-4.1".to_string()])).expect("other");

        let mut removals = std::collections::HashMap::new();
        let drop = vec!["acme/alpha".to_string()];
        removals.insert(mixed.id, drop.clone());
        removals.insert(only.id, drop.clone());
        removals.insert(other.id, vec!["ghost/none".to_string()]);

        let (changed, left_empty) = block(store.prune_combo_members(&removals)).expect("prune");
        assert_eq!(changed, vec![mixed.id]);
        assert_eq!(left_empty, vec![only.id]);

        let after = block(store.list_combos()).expect("list");
        let by_name = |name: &str| {
            after
                .iter()
                .find(|combo| combo.name == name)
                .expect(name)
                .models
                .clone()
        };
        assert_eq!(by_name("mixed"), vec!["claude/sonnet".to_string()]);
        assert_eq!(by_name("only"), vec!["acme/alpha".to_string()]);
        assert_eq!(by_name("other"), vec!["openai/gpt-4.1".to_string()]);
    }

    #[test]
    fn sync_public_catalog_empty_live_set_is_a_no_op() {
        let store = Store::open_in_memory().expect("store");
        block(store.upsert_free_model(&row("opencode", "keep", "public-catalog"))).expect("seed");
        block(store.sync_public_catalog("opencode", &[])).expect("sync");
        let remaining = block(store.list_free_models()).expect("list");
        assert_eq!(
            remaining.len(),
            1,
            "empty sync must not delete: {remaining:?}"
        );
    }
}
