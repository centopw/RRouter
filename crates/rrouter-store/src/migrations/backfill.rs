use std::collections::BTreeMap;

use rrouter_core::{Error, Result};

use crate::backend::errors::{db_err, pg_err};

pub(super) fn ensure_column(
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

pub(super) fn table_exists(tx: &rusqlite::Transaction<'_>, table: &str) -> Result<bool> {
    tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        rusqlite::params![table],
        |r| r.get(0),
    )
    .map_err(db_err)
}

pub(super) fn backfill_canonical_names(tx: &rusqlite::Transaction<'_>) -> Result<()> {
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
        let Ok(mut layout) = serde_json::from_str::<crate::layout::LayoutDocument>(&old_layout)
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

pub(super) fn backfill_preset_group_slugs(tx: &rusqlite::Transaction<'_>) -> Result<()> {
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
        let Ok(mut layout) = serde_json::from_str::<crate::layout::LayoutDocument>(&raw_layout)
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
        crate::layout::normalize_group_slugs(&mut layout, None)?;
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

pub(super) fn backfill_preset_group_slugs_pg(tx: &mut postgres::Transaction<'_>) -> Result<()> {
    let rows = tx
        .query("SELECT id, layout_json FROM model_presets", &[])
        .map_err(pg_err)?;
    for row in rows {
        let id: String = row.get(0);
        let raw_layout: String = row.get(1);
        let Ok(mut layout) = serde_json::from_str::<crate::layout::LayoutDocument>(&raw_layout)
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
        crate::layout::normalize_group_slugs(&mut layout, None)?;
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

pub(super) fn backfill_canonical_names_pg(tx: &mut postgres::Transaction<'_>) -> Result<()> {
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
        let Ok(mut layout) = serde_json::from_str::<crate::layout::LayoutDocument>(&old_layout)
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
