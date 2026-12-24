use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::HeaderMap;
use axum::http::HeaderValue;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use rrouter_core::Error;
use rrouter_store::{
    AttemptRecord, StatusFilter, UsageAttributionQuery, UsageDimension, UsageQuery, UsageRecord,
    MAX_ATTRIBUTION_ROWS,
};
use serde_json::{json, Value};
use tokio_stream::wrappers::ReceiverStream;
use uuid::Uuid;

use crate::context_analytics;
use crate::doctor;
use crate::models_registry;
use crate::routes::{admin_error, ok_json, refuse_unknown_params};
use crate::state::AppState;

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 1000;
const EXPORT_PAGE: usize = 1000;
const CSV_HEADER: &str = "ts,iso_utc,provider,model,request_id,key_id,endpoint,\
input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,latency_ms,ttft_ms,\
upstream_ms,status,streamed,cost_micros,cost_usd,requested_model,finish_reason,\
reasoning_effort,reasoning_tokens,session_id,method,protocol,end_user,tag\n";

const LIST_FILTERS: &[&str] = &[
    "hours",
    "limit",
    "before",
    "before_id",
    "provider",
    "model",
    "key_id",
    "team_id",
    "status",
    "session_id",
    "end_user",
    "tag",
];

const EXPORT_FILTERS: &[&str] = &[
    "hours",
    "provider",
    "model",
    "key_id",
    "team_id",
    "status",
    "session_id",
    "end_user",
    "tag",
];

const SERIES_FILTERS: &[&str] = &["hours", "bucket", "by", "team_id", "connection_id"];

const SUMMARY_FILTERS: &[&str] = &[
    "hours",
    "limit",
    "group_by",
    "team_id",
    "session_id",
    "end_user",
    "tag",
];

const CONTEXT_FILTERS: &[&str] = &["hours", "team_id", "key_id", "client"];

fn row_json(r: &UsageRecord) -> Value {
    json!({
        "id": r.id,
        "ts": r.ts,
        "request_id": r.request_id.map(|id| id.to_string()),
        "provider": r.provider,
        "endpoint": r.endpoint,
        "model": r.model,
        "connection_id": r.connection_id.map(|c| c.to_string()),
        "key_id": r.key_id.map(|k| k.to_string()),
        "cost_micros": r.cost_micros,
        "input_tokens": r.input_tokens,
        "output_tokens": r.output_tokens,
        "cache_read_tokens": r.cache_read_tokens,
        "cache_write_tokens": r.cache_write_tokens,
        "latency_ms": r.latency_ms,
        "ttft_ms": r.ttft_ms,
        "upstream_ms": r.upstream_ms,
        "status": r.status,
        "streamed": r.streamed,
        "error": r.error,
        "requested_model": r.requested_model,
        "finish_reason": r.finish_reason,
        "reasoning_effort": r.reasoning_effort,
        "reasoning_tokens": r.reasoning_tokens,
        "session_id": r.session_id,
        "end_user": r.end_user,
        "tag": r.tag,
        "fallback_reason": r.fallback_reason,
        "unrouted_reason": r.unrouted_reason,
        "resolved_ref": r.resolved_ref,
        "route_trail": r.route_trail,
        "route": r
            .route_trail
            .as_deref()
            .map(|trail| trail.lines().map(str::to_string).collect::<Vec<_>>())
            .unwrap_or_default(),
        "method": "POST",
        "protocol": r
            .endpoint
            .as_deref()
            .and_then(rrouter_core::Dialect::from_path)
            .map(|dialect| dialect.as_str()),
    })
}

fn attempt_json(a: &AttemptRecord) -> Value {
    json!({
        "attempt": a.attempt,
        "ts": a.ts,
        "provider": a.provider,
        "model": a.model,
        "connection_id": a.connection_id.map(|c| c.to_string()),
        "status": a.status,
        "error": a.error,
        "latency_ms": a.latency_ms,
        "key_id": a.key_id.map(|k| k.to_string()),
    })
}

#[derive(Debug, Default)]
struct Filters {
    since: Option<i64>,
    provider: Option<String>,
    model: Option<String>,
    bare_model: Option<String>,
    key_id: Option<Uuid>,
    team_id: Option<Uuid>,
    status: Option<StatusFilter>,
    session_id: Option<String>,
    end_user: Option<String>,
    tag: Option<String>,
}

impl Filters {
    fn query(&self, before_ts: Option<i64>, before_id: Option<i64>, limit: usize) -> UsageQuery {
        UsageQuery {
            since: self.since,
            before_ts,
            before_id,
            provider: self.provider.clone(),
            model: self.model.clone(),
            bare_model: self.bare_model.clone(),
            key_id: self.key_id,
            status: self.status,
            session_id: self.session_id.clone(),
            end_user: self.end_user.clone(),
            tag: self.tag.clone(),
            limit,
        }
    }
}

fn param<'a>(query: &'a [(String, String)], key: &str) -> Option<&'a str> {
    query
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

pub(crate) fn whole_number(query: &[(String, String)], key: &str) -> Result<Option<i64>, Error> {
    let Some(raw) = param(query, key).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    raw.trim()
        .parse::<i64>()
        .map(Some)
        .map_err(|_| Error::BadRequest(format!("{key} must be a whole number: got {raw:?}")))
}

fn number_in(
    query: &[(String, String)],
    key: &str,
    low: i64,
    high: i64,
) -> Result<Option<i64>, Error> {
    let Some(raw) = param(query, key).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    match raw.trim().parse::<i64>() {
        Ok(value) if (low..=high).contains(&value) => Ok(Some(value)),
        _ => Err(Error::BadRequest(format!(
            "{key} must be a whole number from {low} to {high}: got {raw:?}"
        ))),
    }
}

pub(crate) fn number_clamped(
    query: &[(String, String)],
    key: &str,
    low: i64,
    high: i64,
) -> Result<Option<i64>, Error> {
    let Some(raw) = param(query, key).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    match raw.trim().parse::<i64>() {
        Ok(value) => Ok(Some(value.clamp(low, high))),
        Err(_) => Err(Error::BadRequest(format!(
            "{key} must be a whole number from {low} to {high}: got {raw:?}"
        ))),
    }
}

fn parse_filters(state: &AppState, query: &[(String, String)]) -> Result<Filters, Error> {
    let text = |key: &str| param(query, key).filter(|v| !v.is_empty());
    let since =
        number_in(query, "hours", 1, 24 * 365)?.map(|hours| crate::now_unix() - hours * 3600);
    let provider = text("provider").map(str::to_string);
    let key_id = match text("key_id") {
        None => None,
        Some(raw) => Some(
            Uuid::parse_str(raw).map_err(|_| Error::BadRequest("key_id must be a uuid".into()))?,
        ),
    };
    let team_id = match text("team_id") {
        None => None,
        Some(raw) => Some(
            Uuid::parse_str(raw).map_err(|_| Error::BadRequest("team_id must be a uuid".into()))?,
        ),
    };
    let status = match text("status") {
        None => None,
        Some("2xx") => Some(StatusFilter::Success),
        Some("error") => Some(StatusFilter::Error),
        Some(_) => return Err(Error::BadRequest("status must be 2xx or error".into())),
    };
    let (model, bare_model) = match text("model") {
        None => (None, None),
        Some(m) => {
            let bare = match provider.as_deref() {
                Some(p) => m.strip_prefix(p).and_then(|rest| rest.strip_prefix('/')),
                None => m
                    .split_once('/')
                    .filter(|(head, _)| state.provider_by_ref(head).is_some())
                    .map(|(_, rest)| rest),
            }
            .map(str::to_string);
            (Some(m.to_string()), bare)
        }
    };
    Ok(Filters {
        since,
        provider,
        model,
        bare_model,
        key_id,
        team_id,
        status,
        session_id: text("session_id").map(str::to_string),
        end_user: text("end_user").map(str::to_string),
        tag: text("tag").map(str::to_string),
    })
}

pub(super) async fn list(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    if let Err(e) = refuse_unknown_params(&query, LIST_FILTERS, "GET /api/usage") {
        return admin_error(&e);
    }
    let limit = match number_in(&query, "limit", 1, MAX_LIMIT as i64) {
        Ok(Some(limit)) => limit as usize,
        Ok(None) => DEFAULT_LIMIT,
        Err(e) => return admin_error(&e),
    };
    let before_ts = match whole_number(&query, "before") {
        Ok(value) => value,
        Err(e) => return admin_error(&e),
    };
    let before_id = match whole_number(&query, "before_id") {
        Ok(value) => value,
        Err(e) => return admin_error(&e),
    };
    let filters = match parse_filters(&state, &query) {
        Ok(filters) => filters,
        Err(e) => return admin_error(&e),
    };
    let teams =
        match crate::routes::access::teams::scoped_teams(&state, &headers, filters.team_id).await {
            Ok(scope) => scope,
            Err(response) => return *response,
        };
    let query = filters.query(before_ts, before_id, limit);
    match state
        .store
        .recent_usage_in_teams(&query, teams.as_deref())
        .await
    {
        Ok(records) => {
            let next = (records.len() == limit).then(|| records.last()).flatten();
            let next_before = next.map(|r| r.ts);
            let next_before_id = next.and_then(|r| r.id);
            let data: Vec<Value> = records.iter().map(row_json).collect();
            ok_json(json!({
                "data": data,
                "limit": limit,
                "next_before": next_before,
                "next_before_id": next_before_id,
            }))
        }
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn export_csv(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    if let Err(e) = refuse_unknown_params(&query, EXPORT_FILTERS, "GET /api/usage/export.csv") {
        return admin_error(&e);
    }
    let filters = match parse_filters(&state, &query) {
        Ok(filters) => filters,
        Err(e) => return admin_error(&e),
    };
    let teams =
        match crate::routes::access::teams::scoped_teams(&state, &headers, filters.team_id).await {
            Ok(scope) => scope,
            Err(response) => return *response,
        };
    let attachment = HeaderValue::from_str(&format!(
        "attachment; filename=\"rrouter-usage-{}.csv\"",
        utc_date(crate::now_unix())
    ))
    .unwrap_or_else(|_| HeaderValue::from_static("attachment"));
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(2);
    let store = Arc::clone(&state.store);
    tokio::spawn(async move {
        if tx
            .send(Ok(Bytes::from_static(CSV_HEADER.as_bytes())))
            .await
            .is_err()
        {
            return;
        }
        let mut cursor: Option<(i64, i64)> = None;
        loop {
            let (before_ts, before_id) = match cursor {
                Some((ts, id)) => (Some(ts), Some(id)),
                None => (None, None),
            };
            let page = match store
                .recent_usage_in_teams(
                    &filters.query(before_ts, before_id, EXPORT_PAGE),
                    teams.as_deref(),
                )
                .await
            {
                Ok(page) => page,
                Err(e) => {
                    let _ = tx.send(Err(std::io::Error::other(e.to_string()))).await;
                    return;
                }
            };
            let full = page.len() == EXPORT_PAGE;
            let mut chunk = String::with_capacity(page.len() * 96);
            for row in &page {
                csv_row(&mut chunk, row);
            }
            if tx.send(Ok(Bytes::from(chunk))).await.is_err() {
                return;
            }
            match page
                .last()
                .filter(|_| full)
                .and_then(|r| r.id.map(|id| (r.ts, id)))
            {
                Some(next) => cursor = Some(next),
                None => return,
            }
        }
    });
    let mut response = Response::new(Body::from_stream(ReceiverStream::new(rx)));
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    headers.insert(CONTENT_DISPOSITION, attachment);
    response
}

fn push_cell(out: &mut String, value: &str) {
    if !value.contains([',', '"', '\n', '\r']) {
        out.push_str(value);
        return;
    }
    out.push('"');
    for ch in value.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    out.push('"');
}

fn csv_row(out: &mut String, r: &UsageRecord) {
    out.push_str(&r.ts.to_string());
    out.push(',');
    out.push_str(&iso_utc(r.ts));
    out.push(',');
    push_cell(out, &r.provider);
    out.push(',');
    push_cell(out, &r.model);
    out.push(',');
    push_cell(
        out,
        &r.request_id.map(|id| id.to_string()).unwrap_or_default(),
    );
    out.push(',');
    push_cell(out, &r.key_id.map(|id| id.to_string()).unwrap_or_default());
    out.push(',');
    push_cell(out, r.endpoint.as_deref().unwrap_or_default());
    for n in [
        r.input_tokens,
        r.output_tokens,
        r.cache_read_tokens,
        r.cache_write_tokens,
        r.latency_ms,
        r.ttft_ms,
        r.upstream_ms,
    ] {
        out.push(',');
        out.push_str(&n.to_string());
    }
    out.push(',');
    out.push_str(&r.status.to_string());
    out.push_str(if r.streamed { ",true," } else { ",false," });
    out.push_str(&r.cost_micros.to_string());
    out.push(',');
    out.push_str(&format!("{:.6}", r.cost_micros as f64 / 1_000_000.0));
    for cell in [
        r.requested_model.as_deref(),
        r.finish_reason.as_deref(),
        r.reasoning_effort.as_deref(),
    ] {
        out.push(',');
        push_cell(out, cell.unwrap_or_default());
    }
    out.push(',');
    out.push_str(&r.reasoning_tokens.to_string());
    out.push(',');
    push_cell(out, r.session_id.as_deref().unwrap_or_default());
    out.push_str(",POST,");
    push_cell(
        out,
        r.endpoint
            .as_deref()
            .and_then(rrouter_core::Dialect::from_path)
            .map(|dialect| dialect.as_str())
            .unwrap_or_default(),
    );
    out.push(',');
    push_cell(out, r.end_user.as_deref().unwrap_or_default());
    out.push(',');
    push_cell(out, r.tag.as_deref().unwrap_or_default());
    out.push('\n');
}

fn iso_utc(ts: i64) -> String {
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        secs / 3_600,
        secs % 3_600 / 60,
        secs % 60
    )
}

fn utc_date(ts: i64) -> String {
    let (year, month, day) = civil_from_days(ts.div_euclid(86_400));
    format!("{year:04}{month:02}{day:02}")
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

pub(super) async fn detail(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(request_id): Path<String>,
) -> Response {
    let Ok(id) = Uuid::parse_str(&request_id) else {
        return admin_error(&Error::NotFound(format!("unknown request {request_id}")));
    };
    let teams = match crate::routes::access::teams::scoped_teams(&state, &headers, None).await {
        Ok(scope) => scope,
        Err(response) => return *response,
    };
    if let Some(ids) = teams.as_deref() {
        let team = match state.store.usage_team(id).await {
            Ok(team) => team,
            Err(e) => return admin_error(&e),
        };
        if !team.is_some_and(|team| ids.contains(&team)) {
            return admin_error(&Error::NotFound(format!("unknown request {id}")));
        }
    }
    let request = match state.store.usage_by_request(id).await {
        Ok(row) => row,
        Err(e) => return admin_error(&e),
    };
    let attempts = match state.store.attempts_for(id).await {
        Ok(rows) => rows,
        Err(e) => return admin_error(&e),
    };
    if request.is_none() && attempts.is_empty() {
        return admin_error(&Error::NotFound(format!("unknown request {id}")));
    }
    let attempts: Vec<Value> = attempts.iter().map(attempt_json).collect();
    ok_json(json!({
        "data": {
            "request": request.as_ref().map(row_json),
            "attempts": attempts,
        }
    }))
}

pub(super) async fn remove(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: crate::auth::Peer,
    Path(id): Path<String>,
) -> Response {
    let row_id = if let Ok(row_id) = id.parse::<i64>() {
        row_id
    } else if let Ok(request_id) = Uuid::parse_str(&id) {
        match state.store.usage_by_request(request_id).await {
            Ok(Some(row)) => match row.id {
                Some(row_id) => row_id,
                None => return admin_error(&Error::NotFound(format!("unknown usage row {id}"))),
            },
            Ok(None) => return admin_error(&Error::NotFound(format!("unknown usage row {id}"))),
            Err(e) => return admin_error(&e),
        }
    } else {
        return admin_error(&Error::BadRequest(format!(
            "usage id {id} is neither a row id nor a request id"
        )));
    };
    match state.store.delete_usage(row_id).await {
        Ok(true) => {
            let actor = crate::routes::access::auth::actor(&state, &headers).await;
            let ip = crate::auth::client_ip(&headers, peer.0);
            crate::routes::access::auth::audit(
                &state,
                "log_deleted",
                Some(&actor),
                &ip,
                &format!("request log · row {row_id}"),
            )
            .await;
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(false) => admin_error(&Error::NotFound(format!("unknown usage row {id}"))),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn capture(
    State(state): State<Arc<AppState>>,
    Path(request_id): Path<String>,
) -> Response {
    let Ok(id) = Uuid::parse_str(&request_id) else {
        return admin_error(&Error::NotFound(format!("unknown request {request_id}")));
    };
    let enabled = crate::settings::capture_bodies();
    match state.store.capture_by_request(id).await {
        Ok(Some(capture)) => ok_json(json!({
            "request_id": id.to_string(),
            "captured": true,
            "enabled": enabled,
            "ts": capture.ts,
            "request_headers": capture
                .request_headers
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok()),
            "request_body": capture.request_body,
            "response_body": capture.response_body,
            "request_bytes": capture.request_bytes,
            "response_bytes": capture.response_bytes,
            "request_truncated": capture.request_truncated,
            "response_truncated": capture.response_truncated,
            "request_anatomy": capture
                .request_anatomy
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok()),
        })),
        Ok(None) => ok_json(json!({
            "request_id": id.to_string(),
            "captured": false,
            "enabled": enabled,
        })),
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn series(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    if let Err(e) = refuse_unknown_params(&query, SERIES_FILTERS, "GET /api/usage/series") {
        return admin_error(&e);
    }
    let param = |key: &str| query.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let hours = match number_in(&query, "hours", 1, 24 * 365) {
        Ok(Some(hours)) => hours,
        Ok(None) => 24,
        Err(e) => return admin_error(&e),
    };
    let bucket_secs = match param("bucket").as_deref().filter(|raw| !raw.is_empty()) {
        Some("hour") => 3600,
        Some("day") => 86_400,
        Some("minute") => 60,
        Some("5m") => 300,
        None if hours <= 48 => 3600,
        None => 86_400,
        Some(raw) => {
            return admin_error(&Error::BadRequest(format!(
                "bucket must be one of 5m, minute, hour or day: got {raw:?}"
            )))
        }
    };
    let since = crate::now_unix() - hours * 3600;
    let requested = match param("team_id").filter(|raw| !raw.is_empty()) {
        None => None,
        Some(raw) => match Uuid::parse_str(&raw) {
            Ok(id) => Some(id),
            Err(_) => return admin_error(&Error::BadRequest("team_id must be a uuid".into())),
        },
    };
    let teams = match crate::routes::access::teams::scoped_teams(&state, &headers, requested).await
    {
        Ok(scope) => scope,
        Err(response) => return *response,
    };
    let connection_id = match param("connection_id").filter(|raw| !raw.is_empty()) {
        None => None,
        Some(raw) => match Uuid::parse_str(&raw) {
            Ok(id) => Some(id),
            Err(_) => {
                return admin_error(&Error::BadRequest("connection_id must be a uuid".into()))
            }
        },
    };
    if param("by").as_deref() == Some("model") {
        return match state
            .store
            .usage_series_by_model_in_teams(since, bucket_secs, teams.as_deref(), connection_id)
            .await
        {
            Ok(rows) => {
                let data: Vec<serde_json::Value> = rows
                    .iter()
                    .map(|b| {
                        json!({
                            "start": b.start,
                            "provider": b.provider,
                            "model": b.model,
                            "requests": b.requests,
                            "errors": b.errors,
                            "input_tokens": b.input_tokens,
                            "output_tokens": b.output_tokens,
                            "cache_read_tokens": b.cache_read_tokens,
                            "cache_write_tokens": b.cache_write_tokens,
                            "cost_micros": b.cost_micros,
                            "avg_latency_ms": b.avg_latency_ms,
                        })
                    })
                    .collect();
                ok_json(
                    json!({ "data": data, "hours": hours, "bucket_secs": bucket_secs, "by": "model",
                            "connection_id": connection_id.map(|id| id.to_string()) }),
                )
            }
            Err(e) => admin_error(&e),
        };
    }
    match state
        .store
        .usage_series_in_teams(since, bucket_secs, teams.as_deref(), connection_id)
        .await
    {
        Ok(buckets) => {
            let data: Vec<serde_json::Value> = buckets
                .iter()
                .map(|b| {
                    json!({
                        "start": b.start,
                        "requests": b.requests,
                        "errors": b.errors,
                        "input_tokens": b.input_tokens,
                        "output_tokens": b.output_tokens,
                        "cache_read_tokens": b.cache_read_tokens,
                        "cache_write_tokens": b.cache_write_tokens,
                        "cost_micros": b.cost_micros,
                        "avg_latency_ms": b.avg_latency_ms,
                    })
                })
                .collect();
            ok_json(
                json!({ "data": data, "hours": hours, "bucket_secs": bucket_secs,
                            "connection_id": connection_id.map(|id| id.to_string()) }),
            )
        }
        Err(e) => admin_error(&e),
    }
}

pub(super) async fn summary(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    if let Err(e) = refuse_unknown_params(&query, SUMMARY_FILTERS, "GET /api/usage/summary") {
        return admin_error(&e);
    }
    let since = match number_in(&query, "hours", 1, 24 * 365) {
        Ok(Some(hours)) => Some(crate::now_unix() - hours * 3600),
        Ok(None) => None,
        Err(e) => return admin_error(&e),
    };
    if let Some(raw) = param(&query, "group_by").filter(|raw| !raw.is_empty()) {
        if raw != "connection" && UsageDimension::parse(raw).is_none() {
            return admin_error(&Error::BadRequest(format!(
                "group_by must be connection, session, end_user or tag: got {raw:?}"
            )));
        }
    }
    let requested = match param(&query, "team_id").filter(|raw| !raw.is_empty()) {
        None => None,
        Some(raw) => match Uuid::parse_str(raw) {
            Ok(id) => Some(id),
            Err(_) => return admin_error(&Error::BadRequest("team_id must be a uuid".into())),
        },
    };
    let teams = match crate::routes::access::teams::scoped_teams(&state, &headers, requested).await
    {
        Ok(scope) => scope,
        Err(response) => return *response,
    };
    let unrouted = unrouted_json(&state, since, teams.as_deref()).await;
    if let Some(dimension) = param(&query, "group_by").and_then(UsageDimension::parse) {
        let filters = match parse_filters(&state, &query) {
            Ok(filters) => filters,
            Err(e) => return admin_error(&e),
        };
        let limit = match number_in(&query, "limit", 1, MAX_ATTRIBUTION_ROWS as i64) {
            Ok(Some(limit)) => limit as usize,
            Ok(None) => MAX_ATTRIBUTION_ROWS,
            Err(e) => return admin_error(&e),
        };
        let attribution = UsageAttributionQuery {
            since: filters.since,
            until: None,
            session_id: filters.session_id.clone(),
            end_user: filters.end_user.clone(),
            tag: filters.tag.clone(),
            group_by: dimension,
            limit,
        };
        return match state
            .store
            .usage_attribution(&attribution, teams.as_deref())
            .await
        {
            Ok(rows) => {
                let data: Vec<Value> = rows
                    .iter()
                    .map(|s| {
                        json!({
                            "value": s.value,
                            "requests": s.requests,
                            "errors": s.errors,
                            "input_tokens": s.input_tokens,
                            "output_tokens": s.output_tokens,
                            "cache_read_tokens": s.cache_read_tokens,
                            "cache_write_tokens": s.cache_write_tokens,
                            "cost_micros": s.cost_micros,
                            "avg_latency_ms": s.avg_latency_ms,
                        })
                    })
                    .collect();
                ok_json(json!({
                    "data": data,
                    "group_by": dimension.as_str(),
                    "unrouted": unrouted,
                }))
            }
            Err(e) => admin_error(&e),
        };
    }
    if param(&query, "group_by") == Some("connection") {
        return match state
            .store
            .usage_summary_by_connection(since, teams.as_deref())
            .await
        {
            Ok(rows) => {
                let data: Vec<serde_json::Value> = rows
                    .iter()
                    .map(|s| {
                        json!({
                            "connection_id": s.connection_id.map(|c| c.to_string()),
                            "provider": s.provider,
                            "model": s.model,
                            "requests": s.requests,
                            "errors": s.errors,
                            "input_tokens": s.input_tokens,
                            "output_tokens": s.output_tokens,
                            "cache_read_tokens": s.cache_read_tokens,
                            "cache_write_tokens": s.cache_write_tokens,
                            "cost_micros": s.cost_micros,
                            "avg_latency_ms": s.avg_latency_ms,
                        })
                    })
                    .collect();
                ok_json(json!({ "data": data, "unrouted": unrouted }))
            }
            Err(e) => admin_error(&e),
        };
    }
    match state
        .store
        .usage_summary_in_teams(since, teams.as_deref())
        .await
    {
        Ok(rows) => {
            let data: Vec<serde_json::Value> = rows
                .iter()
                .map(|s| {
                    json!({
                        "provider": s.provider,
                        "model": s.model,
                        "requests": s.requests,
                        "errors": s.errors,
                        "input_tokens": s.input_tokens,
                        "output_tokens": s.output_tokens,
                        "cache_read_tokens": s.cache_read_tokens,
                        "cache_write_tokens": s.cache_write_tokens,
                        "cost_micros": s.cost_micros,
                        "avg_latency_ms": s.avg_latency_ms,
                    })
                })
                .collect();
            ok_json(json!({ "data": data, "unrouted": unrouted }))
        }
        Err(e) => admin_error(&e),
    }
}

async fn unrouted_json(state: &Arc<AppState>, since: Option<i64>, teams: Option<&[Uuid]>) -> Value {
    match state.store.unrouted_reasons_in_teams(since, teams).await {
        Ok(reasons) => {
            let reasons_json: Vec<serde_json::Value> = reasons
                .iter()
                .map(|r| {
                    json!({
                        "reason": r.reason,
                        "requests": r.requests,
                        "last_ts": r.last_ts,
                        "sample_model": r.sample_model,
                        "sample_error": r.sample_error,
                    })
                })
                .collect();
            let requests: u64 = reasons.iter().map(|r| r.requests).sum();
            json!({ "requests": requests, "reasons": reasons_json })
        }
        Err(e) => {
            tracing::warn!(error = %e, "unrouted breakdown failed");
            json!({ "requests": 0, "reasons": [] })
        }
    }
}

const CONTEXT_DEFAULT_HOURS: i64 = 168;
const CONTEXT_MAX_HOURS: i64 = 8_760;

pub(super) async fn context_waste(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    if let Err(e) = refuse_unknown_params(&query, CONTEXT_FILTERS, "GET /api/usage/context-waste") {
        return admin_error(&e);
    }
    let hours = match number_in(&query, "hours", 1, CONTEXT_MAX_HOURS) {
        Ok(Some(hours)) => hours,
        Ok(None) => CONTEXT_DEFAULT_HOURS,
        Err(e) => return admin_error(&e),
    };
    let requested = match param(&query, "team_id").filter(|raw| !raw.is_empty()) {
        None => None,
        Some(raw) => match Uuid::parse_str(raw) {
            Ok(id) => Some(id),
            Err(_) => return admin_error(&Error::BadRequest("team_id must be a uuid".into())),
        },
    };
    let key_id = match param(&query, "key_id").filter(|raw| !raw.is_empty()) {
        None => None,
        Some(raw) => match Uuid::parse_str(raw) {
            Ok(id) => Some(id),
            Err(_) => return admin_error(&Error::BadRequest("key_id must be a uuid".into())),
        },
    };
    let client = param(&query, "client")
        .filter(|raw| !raw.is_empty())
        .map(str::to_string);
    let teams = match crate::routes::access::teams::scoped_teams(&state, &headers, requested).await
    {
        Ok(scope) => scope,
        Err(response) => return *response,
    };
    if !crate::settings::context_analytics() {
        return ok_json(context_analytics::context_waste_disabled(hours));
    }
    let since = crate::now_unix() - hours * 3600;
    let mut report = match context_analytics::context_waste(
        &state,
        context_analytics::WasteQuery {
            hours,
            since,
            teams: teams.as_deref(),
            key_id,
            client: client.as_deref(),
            context_mode: crate::settings::context_mode(),
        },
        models_registry::cost_lookup(&state),
    )
    .await
    {
        Ok(value) => value,
        Err(e) => return admin_error(&e),
    };
    if let Err(e) = doctor::annotate_findings(&state, &mut report).await {
        return admin_error(&e);
    }
    ok_json(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_usage(fallback_reason: Option<&str>) -> UsageRecord {
        UsageRecord {
            id: Some(1),
            ts: 1_700_000_000,
            request_id: Some(Uuid::nil()),
            trace_id: None,
            provider: "opencode".to_string(),
            model: "big-pickle".to_string(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".to_string()),
            key_id: None,
            cost_micros: 0,
            input_tokens: 10,
            output_tokens: 5,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 42,
            ttft_ms: 10,
            upstream_ms: 5,
            status: 200,
            streamed: false,
            error: None,
            requested_model: Some("claude-sonnet-4-5".to_string()),
            finish_reason: Some("stop".to_string()),
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            fallback_reason: fallback_reason.map(str::to_string),
            unrouted_reason: None,
            resolved_ref: Some("main-big-pickle".to_string()),
            route_trail: Some(
                "combo main-combo (fallback): openai/gpt-4.1, opencode/big-pickle".to_string(),
            ),
            end_user: None,
            tag: None,
        }
    }

    #[test]
    fn row_json_exposes_the_resolution_chain() {
        let row = row_json(&sample_usage(None));
        assert_eq!(row["resolved_ref"], json!("main-big-pickle"));
        assert_eq!(
            row["route"],
            json!(["combo main-combo (fallback): openai/gpt-4.1, opencode/big-pickle"])
        );
        assert_eq!(
            row["route_trail"],
            json!("combo main-combo (fallback): openai/gpt-4.1, opencode/big-pickle")
        );
    }

    #[test]
    fn row_json_exposes_fallback_reason() {
        let with_reason = row_json(&sample_usage(Some("quota")));
        assert_eq!(with_reason["fallback_reason"], json!("quota"));

        let without_reason = row_json(&sample_usage(None));
        assert_eq!(without_reason["fallback_reason"], Value::Null);
    }
}
