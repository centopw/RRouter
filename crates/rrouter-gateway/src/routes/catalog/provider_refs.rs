use std::collections::{HashMap, HashSet};

use crate::state::AppState;

const PRUNE_ACTOR: &str = "system:preset-prune";

fn member_pair(
    state: &AppState,
    groups: &[rrouter_store::LayoutGroup],
    member: &str,
) -> Option<(String, String)> {
    let (head, rest) = member.split_once('/')?;
    if rest.is_empty() {
        return None;
    }
    if let Some(provider) = state.provider_by_ref(head) {
        return Some((provider, rest.to_string()));
    }
    let (segment, id) = rest.split_once('/')?;
    if id.is_empty() {
        return None;
    }
    let grouped = groups.iter().any(|group| {
        group.provider.is_none() && (group.slug.as_deref() == Some(head) || group.name == head)
    });
    if !grouped {
        return None;
    }
    state
        .provider_by_ref(segment)
        .map(|provider| (provider, id.to_string()))
}

fn serves_without_connection(provider: &str) -> bool {
    rrouter_router::free_mode::supports_anonymous_free(provider)
}

async fn universe(state: &AppState) -> Option<HashSet<(String, String)>> {
    let mut pairs = HashSet::new();
    for info in state.catalog.all() {
        pairs.insert((info.provider, info.id));
    }
    match state.store.list_models().await {
        Ok(rows) => {
            for row in rows {
                if row.source == crate::models_registry::SOURCE_CUSTOM {
                    pairs.insert((row.provider, row.model));
                }
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "reading model rows for a provider sweep failed; keeping boards as stored");
            return None;
        }
    }
    match state.store.list_aliases().await {
        Ok(aliases) => {
            for alias in aliases {
                pairs.insert(("rrouter".to_string(), alias.alias));
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "reading aliases for a provider sweep failed; keeping boards as stored");
            return None;
        }
    }
    match state.store.list_combos().await {
        Ok(combos) => {
            for combo in combos {
                pairs.insert(("rrouter".to_string(), combo.name));
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "reading combos for a provider sweep failed; keeping boards as stored");
            return None;
        }
    }
    Some(pairs)
}

pub(crate) async fn prune_preset_rows(state: &AppState, only: Option<&str>) {
    let presets = match state.store.list_model_presets().await {
        Ok(presets) => presets,
        Err(e) => {
            tracing::warn!(error = %e, "reading presets for a sweep failed; serving as stored");
            return;
        }
    };
    let connections = match state.store.list_connections(None).await {
        Ok(connections) => connections,
        Err(e) => {
            tracing::warn!(error = %e, "reading connections for a sweep failed; serving as stored");
            return;
        }
    };
    let connected: HashSet<&str> = connections
        .iter()
        .map(|conn| conn.provider.as_str())
        .collect();
    let mut candidates: HashSet<String> = HashSet::new();
    for preset in &presets {
        for item in &preset.layout.items {
            let provider = item.provider.trim();
            if only.is_some_and(|want| want != provider) {
                continue;
            }
            if connected.contains(provider) || serves_without_connection(provider) {
                continue;
            }
            candidates.insert(provider.to_string());
        }
    }
    if candidates.is_empty() {
        return;
    }
    let Some(universe) = universe(state).await else {
        return;
    };
    let mut entries: HashSet<(String, String)> = HashSet::new();
    for preset in &presets {
        for item in &preset.layout.items {
            let provider = item.provider.trim();
            if !candidates.contains(provider) {
                continue;
            }
            let pair = (provider.to_string(), item.id.trim().to_string());
            if !universe.contains(&pair) {
                entries.insert(pair);
            }
        }
    }
    let live_providers: HashSet<&str> = universe
        .iter()
        .map(|(provider, _)| provider.as_str())
        .collect();
    let gone: HashSet<String> = candidates
        .iter()
        .filter(|provider| !live_providers.contains(provider.as_str()))
        .cloned()
        .collect();
    if entries.is_empty() && gone.is_empty() {
        return;
    }
    match state
        .store
        .prune_preset_entries(&entries, &gone, PRUNE_ACTOR)
        .await
    {
        Ok(changed) if !changed.is_empty() => tracing::info!(
            entries = entries.len(),
            providers = gone.len(),
            presets = changed.len(),
            "pruned preset rows no provider can serve"
        ),
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "pruning unserved preset rows failed"),
    }
}

pub(crate) async fn prune_combo_members(state: &AppState, only: Option<&str>) {
    let combos = match state.store.list_combos().await {
        Ok(combos) => combos,
        Err(e) => {
            tracing::warn!(error = %e, "reading combos for a sweep failed; serving as stored");
            return;
        }
    };
    if combos.is_empty() {
        return;
    }
    let connections = match state.store.list_connections(None).await {
        Ok(connections) => connections,
        Err(e) => {
            tracing::warn!(error = %e, "reading connections for a combo sweep failed; serving as stored");
            return;
        }
    };
    let groups: Vec<rrouter_store::LayoutGroup> = state
        .store
        .default_model_preset()
        .await
        .ok()
        .flatten()
        .map(|preset| preset.layout.groups)
        .unwrap_or_default();
    let connected: HashSet<&str> = connections
        .iter()
        .map(|conn| conn.provider.as_str())
        .collect();
    let mut candidates: HashSet<(String, String)> = HashSet::new();
    for combo in &combos {
        for member in &combo.models {
            let Some((provider, model)) = member_pair(state, &groups, member) else {
                continue;
            };
            if only.is_some_and(|want| want != provider)
                || connected.contains(provider.as_str())
                || serves_without_connection(&provider)
            {
                continue;
            }
            candidates.insert((provider, model));
        }
    }
    if candidates.is_empty() {
        return;
    }
    let Some(universe) = universe(state).await else {
        return;
    };
    let mut removals: HashMap<uuid::Uuid, Vec<String>> = HashMap::new();
    for combo in &combos {
        for member in &combo.models {
            let Some((provider, model)) = member_pair(state, &groups, member) else {
                continue;
            };
            let pair = (provider, model);
            if candidates.contains(&pair) && !universe.contains(&pair) {
                removals.entry(combo.id).or_default().push(member.clone());
            }
        }
    }
    if removals.is_empty() {
        return;
    }
    match state.store.prune_combo_members(&removals).await {
        Ok((changed, left_empty)) if !changed.is_empty() || !left_empty.is_empty() => {
            tracing::info!(
                combos = changed.len(),
                left_empty = left_empty.len(),
                refs = removals.values().map(Vec::len).sum::<usize>(),
                "pruned combo members no provider can serve"
            );
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "pruning unserved combo members failed"),
    }
}

pub(crate) async fn prune_provider_refs(state: &AppState, only: Option<&str>) {
    prune_preset_rows(state, only).await;
    prune_combo_members(state, only).await;
}
