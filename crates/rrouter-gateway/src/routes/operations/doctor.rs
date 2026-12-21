use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rrouter_core::Error;
use rrouter_store::{DoctorDismissal, DoctorFinding, DoctorRun, DoctorStart};
use serde_json::{json, Value};

use crate::doctor;
use crate::routes::{admin_error, body_json, ok_json};
use crate::settings::{self, CapabilityDefault};
use crate::state::AppState;

fn run_json(run: &DoctorRun) -> Value {
    json!({
        "id": run.id.to_string(),
        "started_at": run.started_at,
        "finished_at": run.finished_at,
        "status": run.status,
        "mode": run.mode,
        "model": run.model,
        "error": run.error,
        "input_tokens": run.input_tokens,
        "output_tokens": run.output_tokens,
        "summary": run.summary,
    })
}

fn finding_json(finding: &DoctorFinding, dismissal: Option<&DoctorDismissal>) -> Value {
    let tokens = finding.est_tokens_saved.unwrap_or(0);
    let dismissed = dismissal.is_some_and(|entry| doctor::dismissal_hides(entry, tokens));
    json!({
        "fingerprint": finding.fingerprint,
        "source": finding.source,
        "severity": finding.severity,
        "priority": finding.priority,
        "title": finding.title,
        "explanation": finding.explanation,
        "action": finding.action,
        "est_tokens_saved": finding.est_tokens_saved,
        "est_usd_cached": finding.est_usd_cached,
        "est_usd_uncached": finding.est_usd_uncached,
        "dismissed": dismissed,
    })
}

pub(super) async fn get(State(state): State<Arc<AppState>>) -> Response {
    let enabled = settings::doctor_enabled();
    let interval_hours = settings::doctor_interval_hours();
    let model = settings::capability_default(CapabilityDefault::Analysis);
    let latest = match state.store.latest_doctor_run().await {
        Ok(latest) => latest,
        Err(e) => return admin_error(&e),
    };
    let next = match doctor::next_run_at(&state, enabled, interval_hours).await {
        Ok(next) => next,
        Err(e) => return admin_error(&e),
    };
    let running = latest.as_ref().is_some_and(|run| run.status == "running");
    let last_run = latest.as_ref().map(run_json);
    let findings = match &latest {
        Some(run) => {
            let rows = match state.store.doctor_findings(run.id).await {
                Ok(rows) => rows,
                Err(e) => return admin_error(&e),
            };
            let dismissals = match state.store.doctor_dismissals().await {
                Ok(rows) => rows,
                Err(e) => return admin_error(&e),
            };
            let map: HashMap<String, DoctorDismissal> = dismissals
                .into_iter()
                .map(|row| (row.fingerprint.clone(), row))
                .collect();
            rows.iter()
                .map(|row| finding_json(row, map.get(&row.fingerprint)))
                .collect::<Vec<_>>()
        }
        None => Vec::new(),
    };
    ok_json(json!({
        "enabled": enabled,
        "interval_hours": interval_hours,
        "model": model,
        "running": running,
        "next_run_at": next,
        "last_run": last_run,
        "findings": findings,
    }))
}

pub(super) async fn start_run(State(state): State<Arc<AppState>>) -> Response {
    let model = settings::capability_default(CapabilityDefault::Analysis);
    let run = match state.store.start_doctor_run(crate::now_unix(), model.as_deref(),None).await {
        Ok(DoctorStart::Started(run))=>run,
        Ok(DoctorStart::Running)=>return (StatusCode::CONFLICT,axum::Json(json!({"error":"a doctor run is already in progress"}))).into_response(),
        Ok(DoctorStart::Cooldown(retry_after))=>return (StatusCode::TOO_MANY_REQUESTS,axum::Json(json!({"error":"manual doctor runs are limited to one every 15 minutes","retry_after":retry_after}))).into_response(),
        Ok(DoctorStart::Skipped)=>return admin_error(&Error::Store("unexpected manual run skip".into())),
        Err(e)=>return admin_error(&e),
    };
    let run_id = run.id;
    doctor::spawn_execution(Arc::clone(&state), run);
    doctor::wake();
    (
        StatusCode::ACCEPTED,
        axum::Json(json!({"run_id": run_id.to_string()})),
    )
        .into_response()
}

pub(super) async fn preview(State(state): State<Arc<AppState>>) -> Response {
    let prepared = match doctor::prepare_run(&state).await {
        Ok(prepared) => prepared,
        Err(error) => return admin_error(&Error::Store(error)),
    };
    let serialized = serde_json::to_string(&prepared.input).unwrap_or_default();
    let estimated = (doctor::SYSTEM_PROMPT.len() + serialized.len()) / 4;
    ok_json(json!({
        "model": prepared.model,
        "system_prompt": doctor::SYSTEM_PROMPT,
        "input": prepared.input,
        "estimated_input_tokens": estimated,
    }))
}

pub(super) async fn dismiss_finding(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(fingerprint): Path<String>,
    body: Body,
) -> Response {
    let value = match body_json(body).await {
        Ok(value) => value,
        Err(response) => return *response,
    };
    let Some(dismissed) = value.get("dismissed").and_then(Value::as_bool) else {
        return admin_error(&Error::BadRequest("dismissed must be true or false".into()));
    };
    if dismissed {
        let tokens = match doctor::current_waste(&state).await {
            Ok(waste) => waste["findings"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["fingerprint"] == fingerprint))
                .and_then(|row| row["tokens"].as_u64())
                .unwrap_or_default(),
            Err(e) => return admin_error(&e),
        };
        let actor = crate::routes::access::auth::actor(&state, &headers).await;
        if let Err(e) = state
            .store
            .set_doctor_dismissal(&fingerprint, Some(&actor), crate::now_unix(), tokens)
            .await
        {
            return admin_error(&e);
        }
    } else if let Err(e) = state.store.clear_doctor_dismissal(&fingerprint).await {
        return admin_error(&e);
    }
    ok_json(json!({
        "fingerprint": fingerprint,
        "dismissed": dismissed,
    }))
}
