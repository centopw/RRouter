use std::sync::{Arc, LazyLock};

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rrouter_core::Error;
use rrouter_store::{ModelRow, ProbeRun, ProbeRunStatus};
use serde_json::{json, Map, Value};
use tokio::sync::{mpsc, Semaphore};
use uuid::Uuid;

use crate::models_registry;
use crate::probe::{
    detected, run_probe, Detected, ProbeKind, ProbeRequest, ProbeResult, HARD_MAX_TOKENS,
};
use crate::routes::{admin_error, body_json, ok_json};
use crate::state::AppState;

pub(super) const MAX_RUNNING: usize = 2;

pub(super) const MAX_MODELS: usize = 50;

pub(super) const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

pub(super) const SOURCE_PROBE: &str = "probe";

const APPLY_FIELDS: [&str; 5] = ["context", "max_output", "vision", "tools", "reasoning"];

const PROBE_KINDS: [ProbeKind; 7] = [
    ProbeKind::Context,
    ProbeKind::Recall,
    ProbeKind::MaxOutput,
    ProbeKind::Vision,
    ProbeKind::Tools,
    ProbeKind::Reasoning,
    ProbeKind::Structured,
];

static RUNNING_SLOTS: LazyLock<Arc<Semaphore>> =
    LazyLock::new(|| Arc::new(Semaphore::new(MAX_RUNNING)));

fn run_json(run: &ProbeRun) -> Value {
    serde_json::to_value(run).unwrap_or(Value::Null)
}

pub(super) async fn start(State(state): State<Arc<AppState>>, body: Body) -> Response {
    let value = match body_json(body).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let Some(models) = value.get("models").and_then(Value::as_array) else {
        return admin_error(&Error::BadRequest("models is required".into()));
    };
    let mut names: Vec<String> = Vec::with_capacity(models.len());
    for model in models {
        let Some(name) = model
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            return admin_error(&Error::BadRequest(
                "every models entry must be a non-empty string".into(),
            ));
        };
        if !names.iter().any(|seen| seen == name) {
            names.push(name.to_string());
        }
    }
    if names.is_empty() || names.len() > MAX_MODELS {
        return admin_error(&Error::BadRequest(format!(
            "models must hold between 1 and {MAX_MODELS} entries"
        )));
    }

    let Some(kinds) = value.get("kinds").and_then(Value::as_array) else {
        return admin_error(&Error::BadRequest(format!(
            "kinds is required: one or more of {}",
            PROBE_KINDS.map(ProbeKind::as_str).join(", ")
        )));
    };
    let mut parsed_kinds: Vec<ProbeKind> = Vec::with_capacity(kinds.len());
    for kind in kinds {
        let Some(parsed) = kind.as_str().and_then(ProbeKind::parse) else {
            return admin_error(&Error::BadRequest(format!(
                "unknown probe kind: {kind}; expected one of {}",
                PROBE_KINDS.map(ProbeKind::as_str).join(", ")
            )));
        };
        if !parsed_kinds.contains(&parsed) {
            parsed_kinds.push(parsed);
        }
    }
    if parsed_kinds.is_empty() {
        return admin_error(&Error::BadRequest(
            "kinds must name at least one probe".into(),
        ));
    }

    let ceiling = match value.get("ceiling") {
        None | Some(Value::Null) => None,
        Some(Value::Number(number)) => match number.as_u64() {
            Some(tokens) if tokens <= u64::from(HARD_MAX_TOKENS) => Some(tokens as u32),
            _ => {
                return admin_error(&Error::BadRequest(format!(
                    "ceiling must be at most {HARD_MAX_TOKENS}"
                )))
            }
        },
        Some(_) => return admin_error(&Error::BadRequest("ceiling must be a number".into())),
    };

    let kinds: Vec<String> = parsed_kinds
        .iter()
        .map(|kind| kind.as_str().to_string())
        .collect();
    let mut runs = Vec::with_capacity(names.len());
    for model in &names {
        match state.store.create_probe_run(model, &kinds).await {
            Ok(run) => runs.push(run),
            Err(e) => return admin_error(&e),
        }
    }

    for run in &runs {
        spawn_run(
            Arc::clone(&state),
            run.id,
            run.model.clone(),
            parsed_kinds.clone(),
            ceiling,
        );
    }
    (
        StatusCode::ACCEPTED,
        axum::Json(json!({ "runs": runs.iter().map(run_json).collect::<Vec<_>>() })),
    )
        .into_response()
}

pub(super) async fn get_run(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let Ok(id) = Uuid::parse_str(&id) else {
        return admin_error(&Error::BadRequest("run id must be a uuid".into()));
    };
    match state.store.probe_run(id).await {
        Ok(Some(run)) => ok_json(run_json(&run)),
        Ok(None) => admin_error(&Error::NotFound(format!("probe run {id}"))),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn latest(
    State(state): State<Arc<AppState>>,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let models: Vec<String> = query
        .iter()
        .filter(|(key, _)| key == "models")
        .flat_map(|(_, value)| value.split(','))
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
        .collect();
    if models.is_empty() {
        return admin_error(&Error::BadRequest("models is required".into()));
    }
    match state.store.latest_probe_runs(&models).await {
        Ok(runs) => ok_json(json!({ "runs": runs.iter().map(run_json).collect::<Vec<_>>() })),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn apply(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Body,
) -> Response {
    let Ok(id) = Uuid::parse_str(&id) else {
        return admin_error(&Error::BadRequest("run id must be a uuid".into()));
    };
    let value = match body_json(body).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let Some(fields) = value.get("fields").and_then(Value::as_array) else {
        return admin_error(&Error::BadRequest(format!(
            "fields is required: one or more of {}",
            APPLY_FIELDS.join(", ")
        )));
    };
    let mut chosen: Vec<&str> = Vec::with_capacity(fields.len());
    for field in fields {
        let Some(name) = field.as_str().filter(|name| APPLY_FIELDS.contains(name)) else {
            return admin_error(&Error::BadRequest(format!(
                "unknown apply field: {field}; expected one of {}",
                APPLY_FIELDS.join(", ")
            )));
        };
        if !chosen.contains(&name) {
            chosen.push(name);
        }
    }
    if chosen.is_empty() {
        return admin_error(&Error::BadRequest(
            "fields must name at least one fact".into(),
        ));
    }

    let run = match state.store.probe_run(id).await {
        Ok(Some(run)) => run,
        Ok(None) => return admin_error(&Error::NotFound(format!("probe run {id}"))),
        Err(e) => return admin_error(&e),
    };
    if run.status.is_active() {
        return admin_error(&Error::BadRequest("the run is still executing".into()));
    }
    let Some(detected_value) = run.detected.clone() else {
        return admin_error(&Error::BadRequest(
            "the run detected no values to apply".into(),
        ));
    };
    let detected: Detected = match serde_json::from_value(detected_value) {
        Ok(detected) => detected,
        Err(e) => {
            return admin_error(&Error::Store(format!("stored detected facts: {e}")));
        }
    };

    let (provider, model) = match model_target(&state, &run.model).await {
        Ok(target) => target,
        Err(e) => return admin_error(&e),
    };

    let rows = match state.store.list_models().await {
        Ok(rows) => rows,
        Err(e) => return admin_error(&e),
    };
    let existing = rows
        .iter()
        .find(|row| row.provider == provider && row.model == model)
        .cloned();
    let mut caps = existing
        .as_ref()
        .map(|row| row.caps.clone())
        .filter(Value::is_object)
        .unwrap_or_else(|| Value::Object(Map::new()));

    let mut row = ModelRow {
        provider: provider.clone(),
        model: model.clone(),
        display: existing.as_ref().and_then(|row| row.display.clone()),
        context: existing.as_ref().and_then(|row| row.context),
        max_output: existing.as_ref().and_then(|row| row.max_output),
        caps: Value::Object(Map::new()),
        cost: existing.as_ref().and_then(|row| row.cost.clone()),
        source: SOURCE_PROBE.to_string(),
        updated_at: 0,
    };
    let mut applied = false;
    if let Some(caps_object) = caps.as_object_mut() {
        for field in chosen {
            match field {
                "context" => {
                    if let Some(tokens) = detected.context {
                        row.context = Some(tokens);
                        applied = true;
                    }
                }
                "max_output" => {
                    if let Some(tokens) = detected.max_output {
                        row.max_output = Some(tokens);
                        applied = true;
                    }
                }
                "vision" => {
                    if let Some(flag) = detected.vision {
                        caps_object.insert("vision".into(), Value::Bool(flag));
                        applied = true;
                    }
                }
                "tools" => {
                    if let Some(flag) = detected.tools {
                        caps_object.insert("tools".into(), Value::Bool(flag));
                        applied = true;
                    }
                }
                "reasoning" => {
                    if let Some(flag) = detected.reasoning {
                        caps_object.insert("reasoning".into(), Value::Bool(flag));
                        applied = true;
                    }
                }
                _ => {}
            }
        }
    }
    if !applied {
        return admin_error(&Error::BadRequest(
            "the run detected no values for the chosen fields".into(),
        ));
    }
    row.caps = caps;

    if let Err(e) = state.store.upsert_model(&row).await {
        return admin_error(&e);
    }
    match models_registry::item(&state, &provider, &model).await {
        Ok(Some(item)) => ok_json(item),
        Ok(None) => admin_error(&Error::Store(format!(
            "applied probe facts but {provider}/{model} vanished"
        ))),
        Err(e) => admin_error(&e),
    }
}

pub(crate) fn sweep_orphan_runs(state: &Arc<AppState>) {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    let cutoff = crate::now_unix();
    let store = Arc::clone(&state.store);
    tokio::spawn(async move {
        match store
            .fail_orphan_probe_runs(cutoff, "the gateway restarted before this run finished")
            .await
        {
            Ok(0) => {}
            Ok(n) => tracing::warn!(runs = n, "failed probe runs orphaned by a restart"),
            Err(e) => tracing::warn!(error = %e, "could not sweep orphaned probe runs"),
        }
    });
}

fn spawn_run(
    state: Arc<AppState>,
    run_id: Uuid,
    model: String,
    kinds: Vec<ProbeKind>,
    ceiling: Option<u32>,
) {
    tokio::spawn(async move {
        let Ok(_slot) = RUNNING_SLOTS.clone().acquire_owned().await else {
            return;
        };

        match state.store.probe_run(run_id).await {
            Ok(Some(run)) if run.status.is_active() => {}
            _ => return,
        }

        let known = state.store.list_models().await.unwrap_or_default();

        let qualified = model.split_once('/').and_then(|(prefix, bare)| {
            let provider = state.provider_by_ref(prefix)?;
            known
                .iter()
                .find(|row| row.provider == provider && row.model == bare)
        });
        let known_row = qualified.or_else(|| {
            let mut hits = known.iter().filter(|row| row.model == model);
            match (hits.next(), hits.next()) {
                (Some(row), None) => Some(row),
                _ => None,
            }
        });
        let request = ProbeRequest {
            model: model.clone(),
            kinds,
            ceiling,
            known_context: known_row.and_then(|row| row.context),
            known_max_output: known_row.and_then(|row| row.max_output),
        };

        let (tx, mut rx) = mpsc::unbounded_channel::<ProbeResult>();
        let store = Arc::clone(&state.store);
        let persist = tokio::spawn(async move {
            let mut collected: Vec<ProbeResult> = Vec::new();
            while let Some(result) = rx.recv().await {
                collected.push(result);
                let snapshot = serde_json::to_value(&collected).unwrap_or_else(|_| json!([]));
                let _ = store.update_probe_run_results(run_id, &snapshot).await;
            }
            collected
        });

        let chat = {
            let state = Arc::clone(&state);
            move |body: Value| {
                let state = Arc::clone(&state);
                async move { crate::proxy::gateway_chat(&state, body, None, PROBE_TIMEOUT, &[]).await }
            }
        };
        run_probe(&request, chat, |result| {
            let _ = tx.send(result.clone());
        })
        .await;
        drop(tx);
        let collected = persist.await.unwrap_or_default();

        let results_value = serde_json::to_value(&collected).unwrap_or_else(|_| json!([]));
        let facts = detected(&collected);

        let status = if collected.is_empty()
            || collected
                .iter()
                .all(|result| result.status == crate::probe::ProbeStatus::Error)
        {
            ProbeRunStatus::Failed
        } else {
            ProbeRunStatus::Done
        };
        let facts_value = serde_json::to_value(facts).unwrap_or(Value::Null);
        let error = (status == ProbeRunStatus::Failed).then(|| "every probe errored".to_string());
        if let Err(e) = state
            .store
            .finish_probe_run(
                run_id,
                status,
                &results_value,
                Some(&facts_value),
                error.as_deref(),
            )
            .await
        {
            tracing::warn!(error = %e, "could not finish probe run");
        }
    });
}

async fn model_target(state: &Arc<AppState>, model: &str) -> Result<(String, String), Error> {
    if let Some((prefix, bare)) = model.split_once('/') {
        if !bare.is_empty() {
            if let Some(provider) = state.provider_by_ref(prefix) {
                return Ok((provider, bare.to_string()));
            }
        }
    }
    let rows = state.store.list_models().await?;
    let mut hits: Vec<&ModelRow> = rows.iter().filter(|row| row.model == model).collect();
    if hits.len() > 1 {
        let active: std::collections::HashSet<String> = state
            .store
            .list_connections(None)
            .await?
            .into_iter()
            .filter(|connection| connection.is_active)
            .map(|connection| connection.provider)
            .collect();
        hits.retain(|row| active.contains(&row.provider));
    }
    match hits.as_slice() {
        [row] => Ok((row.provider.clone(), row.model.clone())),
        [] => Err(Error::NotFound(format!(
            "no stored model matches `{model}`; name it as provider/id"
        ))),
        _ => Err(Error::BadRequest(format!(
            "`{model}` is served by several providers; name it as provider/id"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_fields_are_the_contract() {
        assert_eq!(APPLY_FIELDS.len(), 5);
        assert!(!APPLY_FIELDS.contains(&"structured"));
    }

    #[test]
    fn the_probe_kind_list_is_the_contract() {
        assert_eq!(
            PROBE_KINDS.map(ProbeKind::as_str).join(", "),
            "context, recall, max_output, vision, tools, reasoning, structured"
        );
    }
}
