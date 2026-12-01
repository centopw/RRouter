//! Admin API for the egress pool.
//!
//! The pool is the free-mode capacity half of issue #19: named relay endpoints a free
//! call may leave through, so per-IP upstream quotas stack across deployments. These
//! handlers are the only mutations; dispatch reads the pool directly from [`AppState`].
//!
//! No response ever carries a secret or a platform token: `secret_ref` names where the
//! credential lives, and `deploy` omits `token_ref` by construction.

use std::sync::Arc;

use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rrouter_core::Error;
use serde_json::{json, Value};

use crate::auth::Peer;
use crate::egress::{EgressKind, MemberInput};
use crate::routes::{admin_error, body_json, ok_json};
use crate::AppState;

/// Decode an admin body into a member input, turning serde's message into a 400.
async fn input_of(req: Request) -> Result<MemberInput, Box<Response>> {
    let value = body_json(req.into_body()).await?;
    if value.is_null() {
        return Err(Box::new(admin_error(&Error::BadRequest(
            "a JSON object body is required".into(),
        ))));
    }
    serde_json::from_value(value)
        .map_err(|error| Box::new(admin_error(&Error::BadRequest(format!("body: {error}")))))
}

/// One audit row when the `trusted` grant changes. Detail carries the flag only: a relay
/// secret or account credential never reaches the audit trail.
async fn audit_trust(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    peer: Peer,
    id: &str,
    trusted: bool,
) {
    let actor = super::auth::actor(state, headers).await;
    super::auth::audit(
        state,
        "egress.trusted",
        Some(&actor),
        &crate::auth::client_ip(headers, peer.0),
        &format!("egress {id} trusted={trusted}"),
    )
    .await;
}

fn list_body(state: &AppState) -> Value {
    let pool = state.egress();
    json!({ "members": pool.list(), "summary": pool.summary() })
}

/// `GET /api/egress` (and the `pool` alias the acceptance criteria name).
pub async fn list(State(state): State<Arc<AppState>>) -> Response {
    ok_json(list_body(&state))
}

/// `GET /api/egress/{id}`.
pub async fn get(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match state.egress().get(&id) {
        Some(member) => ok_json(json!({ "member": member })),
        None => admin_error(&Error::NotFound(format!("egress {id}"))),
    }
}

/// `POST /api/egress` — create or upsert one member.
pub async fn create(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: Peer,
    req: Request,
) -> Response {
    let input = match input_of(req).await {
        Ok(input) => input,
        Err(response) => return *response,
    };
    let before = input
        .id
        .as_deref()
        .and_then(|id| state.egress().get(id))
        .map(|member| member.trusted)
        .unwrap_or(false);
    match state.egress().apply(input, crate::now_unix()) {
        Ok((member, created)) => {
            if member.trusted != before {
                audit_trust(&state, &headers, peer, &member.id, member.trusted).await;
            }
            ok_json(json!({ "member": member, "created": created }))
        }
        Err(message) => admin_error(&Error::BadRequest(message)),
    }
}

/// `PATCH /api/egress/{id}` — partial update; omitted fields are unchanged.
pub async fn patch(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    peer: Peer,
    req: Request,
) -> Response {
    let mut input = match input_of(req).await {
        Ok(input) => input,
        Err(response) => return *response,
    };
    let Some(before) = state.egress().get(&id) else {
        return admin_error(&Error::NotFound(format!("egress {id}")));
    };
    input.id = Some(id);
    match state.egress().apply(input, crate::now_unix()) {
        Ok((member, _)) => {
            if member.trusted != before.trusted {
                audit_trust(&state, &headers, peer, &member.id, member.trusted).await;
            }
            ok_json(json!({ "member": member }))
        }
        Err(message) => admin_error(&Error::BadRequest(message)),
    }
}

/// `DELETE /api/egress/{id}`.
pub async fn remove(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    if state.egress().remove(&id) {
        ok_json(json!({ "removed": true, "id": id }))
    } else {
        admin_error(&Error::NotFound(format!("egress {id}")))
    }
}

/// `POST /api/egress/health` — probe every member, or the one body `{"id": …}` names.
pub async fn health(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let body = match body_json(req.into_body()).await {
        Ok(body) => body,
        Err(response) => return *response,
    };
    let id = body.get("id").and_then(Value::as_str).map(str::to_string);
    if let Some(id) = &id {
        if state.egress().get(id).is_none() {
            return admin_error(&Error::NotFound(format!("egress {id}")));
        }
    }
    let ids = id.as_ref().map(|id| vec![id.clone()]);
    let now = crate::now_unix();
    state.egress().probe(&state.http, ids.as_deref(), now).await;
    ok_json(list_body(&state))
}

/// `POST /api/egress/onboard` — connect an existing relay or account to the pool.
///
/// The member is probed immediately: `/health` is how a relay reports the egress IP, and
/// an IP another member already uses is flagged `duplicate_bucket` rather than counted as
/// new capacity.
pub async fn onboard(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: Peer,
    req: Request,
) -> Response {
    let mut input = match input_of(req).await {
        Ok(input) => input,
        Err(response) => return *response,
    };
    let before = input
        .id
        .as_deref()
        .and_then(|id| state.egress().get(id))
        .map(|member| member.trusted)
        .unwrap_or(false);
    if input.kind.is_none() {
        input.kind = Some(EgressKind::Custom);
    }
    if input.base_url.is_none() {
        return admin_error(&Error::BadRequest(
            "onboarding needs the relay's base_url".into(),
        ));
    }
    let now = crate::now_unix();
    let (member, _) = match state.egress().apply(input, now) {
        Ok(applied) => applied,
        Err(message) => return admin_error(&Error::BadRequest(message)),
    };
    if member.trusted != before {
        audit_trust(&state, &headers, peer, &member.id, member.trusted).await;
    }
    let ids = vec![member.id.clone()];
    let probed = state
        .egress()
        .probe(&state.http, Some(&ids), now)
        .await
        .into_iter()
        .next()
        .unwrap_or(member);
    let duplicate = probed.duplicate_bucket;
    (
        StatusCode::CREATED,
        axum::Json(json!({ "member": probed, "duplicate_bucket": duplicate })),
    )
        .into_response()
}
