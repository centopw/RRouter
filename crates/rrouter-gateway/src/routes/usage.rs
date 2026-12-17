use std::collections::{HashMap, HashSet};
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

use super::{admin_error, ok_json};
use crate::state::AppState;

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 1000;
const EXPORT_PAGE: usize = 1000;
const CSV_HEADER: &str = "ts,iso_utc,provider,model,request_id,key_id,endpoint,\
input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,latency_ms,ttft_ms,\
upstream_ms,status,streamed,cost_micros,cost_usd,requested_model,finish_reason,\
reasoning_effort,reasoning_tokens,session_id,method,protocol,end_user,tag\n";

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

fn parse_filters(state: &AppState, query: &[(String, String)]) -> Result<Filters, Error> {
    let text = |key: &str| param(query, key).filter(|v| !v.is_empty());
    let since = param(query, "hours")
        .and_then(|v| v.parse::<i64>().ok())
        .map(|hours| crate::now_unix() - hours.clamp(1, 24 * 365) * 3600);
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

pub async fn list(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let limit = param(&query, "limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(DEFAULT_LIMIT)
        .clamp(1, MAX_LIMIT);
    let before_ts = param(&query, "before").and_then(|v| v.parse::<i64>().ok());
    let before_id = param(&query, "before_id").and_then(|v| v.parse::<i64>().ok());
    let filters = match parse_filters(&state, &query) {
        Ok(filters) => filters,
        Err(e) => return admin_error(&e),
    };
    let teams = match super::teams::scoped_teams(&state, &headers, filters.team_id).await {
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

pub async fn export_csv(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let filters = match parse_filters(&state, &query) {
        Ok(filters) => filters,
        Err(e) => return admin_error(&e),
    };
    let teams = match super::teams::scoped_teams(&state, &headers, filters.team_id).await {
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

pub async fn detail(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(request_id): Path<String>,
) -> Response {
    let Ok(id) = Uuid::parse_str(&request_id) else {
        return admin_error(&Error::NotFound(format!("unknown request {request_id}")));
    };
    let teams = match super::teams::scoped_teams(&state, &headers, None).await {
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

pub async fn remove(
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
            let actor = super::auth::actor(&state, &headers).await;
            let ip = crate::auth::client_ip(&headers, peer.0);
            super::auth::audit(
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

pub async fn capture(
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

pub async fn series(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let param = |key: &str| query.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let hours = param("hours")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(24)
        .clamp(1, 24 * 365);
    let bucket_secs = match param("bucket").as_deref() {
        Some("hour") => 3600,
        Some("day") => 86_400,
        Some("minute") => 60,
        Some("5m") => 300,
        _ if hours <= 48 => 3600,
        _ => 86_400,
    };
    let since = crate::now_unix() - hours * 3600;
    let requested = match param("team_id").filter(|raw| !raw.is_empty()) {
        None => None,
        Some(raw) => match Uuid::parse_str(&raw) {
            Ok(id) => Some(id),
            Err(_) => return admin_error(&Error::BadRequest("team_id must be a uuid".into())),
        },
    };
    let teams = match super::teams::scoped_teams(&state, &headers, requested).await {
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

pub async fn summary(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let since = query
        .iter()
        .find(|(k, _)| k == "hours")
        .and_then(|(_, v)| v.parse::<i64>().ok())
        .map(|hours| crate::now_unix() - hours.clamp(1, 24 * 365) * 3600);
    let requested = match param(&query, "team_id").filter(|raw| !raw.is_empty()) {
        None => None,
        Some(raw) => match Uuid::parse_str(raw) {
            Ok(id) => Some(id),
            Err(_) => return admin_error(&Error::BadRequest("team_id must be a uuid".into())),
        },
    };
    let teams = match super::teams::scoped_teams(&state, &headers, requested).await {
        Ok(scope) => scope,
        Err(response) => return *response,
    };
    let unrouted = unrouted_json(&state, since, teams.as_deref()).await;
    if let Some(dimension) = param(&query, "group_by").and_then(UsageDimension::parse) {
        let filters = match parse_filters(&state, &query) {
            Ok(filters) => filters,
            Err(e) => return admin_error(&e),
        };
        let limit = param(&query, "limit")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(MAX_ATTRIBUTION_ROWS)
            .clamp(1, MAX_ATTRIBUTION_ROWS);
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
const CONTEXT_TOP_GROUPS: usize = 50;
const UNUSED_MIN_REQUESTS: u64 = 50;
const UNUSED_MIN_SESSIONS: u64 = 5;
const HEAVY_AVG_TOKENS: u64 = 5_000;
const HIGH_TOOL_SHARE: f64 = 0.5;
const HIGH_TOOL_SHARE_MIN_REQUESTS: u64 = 50;

fn rounded_avg(sum: u64, count: u64) -> u64 {
    if count == 0 {
        return 0;
    }
    (sum as f64 / count as f64).round() as u64
}

fn money(value: f64) -> f64 {
    if !value.is_finite() || value <= 0.0 {
        return 0.0;
    }
    (value * 1_000_000.0).round() / 1_000_000.0
}

fn median_limit_offset(requests: u64) -> (i64, i64) {
    if requests == 0 {
        (0, 0)
    } else if requests % 2 == 1 {
        (1, (requests / 2) as i64)
    } else {
        (2, (requests / 2 - 1) as i64)
    }
}

fn context_waste_empty(hours: i64, enabled: bool) -> Value {
    json!({
        "hours": hours,
        "enabled": enabled,
        "requests": 0,
        "sessions": 0,
        "avg_total_tokens": 0,
        "avg_system_tokens": 0,
        "avg_tools_tokens": 0,
        "tool_share_median": 0.0,
        "unused_group_tokens": 0,
        "est_wasted_usd_cached": 0.0,
        "est_wasted_usd_uncached": 0.0,
        "oversized_results": {"requests": 0, "tokens": 0},
        "tool_groups": [],
        "by_client": [],
        "findings": [],
    })
}

struct ContextGroupAccum {
    name: String,
    kind: String,
    requests: u64,
    sessions: u64,
    declared_tools: u64,
    total_tokens: u64,
    calls: u64,
    called_sessions: u64,
    est_cached: f64,
    est_uncached: f64,
}

fn group_bucket_usd(
    bucket: &rrouter_store::ContextToolGroupPricing,
    rates: &HashMap<(String, String), Option<crate::models_registry::Cost>>,
) -> (f64, f64) {
    let priced = bucket
        .provider
        .as_ref()
        .zip(bucket.usage_model.as_ref())
        .and_then(|(provider, model)| {
            rates
                .get(&(provider.clone(), model.clone()))
                .and_then(|cost| cost.as_ref())
        });
    if let Some(cost) = priced {
        let (input, cache_read) = cost.token_rates();
        let tokens = bucket.declared_tokens as f64;
        let uncached = tokens * input / 1_000_000.0;
        let cached = tokens * cache_read.unwrap_or(input) / 1_000_000.0;
        return (cached, uncached);
    }
    (bucket.fallback_usd, bucket.fallback_usd)
}

pub(crate) async fn context_waste_body(
    state: &Arc<AppState>,
    hours: i64,
    since: i64,
    teams: Option<&[Uuid]>,
    key_id: Option<Uuid>,
    client: Option<&str>,
) -> rrouter_core::Result<Value> {
    let summary = state
        .store
        .context_snapshot_summary(since, teams, key_id, client)
        .await?;
    let mut client_summaries = state
        .store
        .context_client_summaries(since, teams, key_id, client)
        .await?;
    let group_summaries = state
        .store
        .context_tool_group_summaries(since, teams, key_id, client)
        .await?;
    let pricing_buckets = state
        .store
        .context_tool_group_pricing(since, teams, key_id, client)
        .await?;
    let client_unused_rows = state
        .store
        .context_client_unused_group_tokens(since, teams, key_id, client)
        .await?;

    let mut rates: HashMap<(String, String), Option<crate::models_registry::Cost>> = HashMap::new();
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut seen_pairs: HashSet<(String, String)> = HashSet::new();
    for bucket in &pricing_buckets {
        if let (Some(provider), Some(model)) = (&bucket.provider, &bucket.usage_model) {
            let pair = (provider.clone(), model.clone());
            if seen_pairs.insert(pair.clone()) {
                pairs.push(pair);
            }
        }
    }
    for (provider, model) in pairs {
        let cost = crate::models_registry::model_cost_cached(
            &state.planner,
            &state.store,
            &provider,
            &model,
        )
        .await;
        rates.insert((provider, model), cost);
    }

    let (median_limit, median_offset) = median_limit_offset(summary.requests);
    let share_median = state
        .store
        .context_tool_share_median(since, teams, key_id, client, median_limit, median_offset)
        .await?;

    let mut groups: HashMap<String, ContextGroupAccum> = group_summaries
        .into_iter()
        .map(|group| {
            (
                group.group_name.clone(),
                ContextGroupAccum {
                    name: group.group_name,
                    kind: group.group_kind,
                    requests: group.requests,
                    sessions: group.sessions,
                    declared_tools: group.declared_tools,
                    total_tokens: group.total_tokens,
                    calls: group.calls,
                    called_sessions: group.called_sessions,
                    est_cached: 0.0,
                    est_uncached: 0.0,
                },
            )
        })
        .collect();
    for bucket in &pricing_buckets {
        let (cached, uncached) = group_bucket_usd(bucket, &rates);
        if let Some(entry) = groups.get_mut(&bucket.group_name) {
            entry.est_cached += cached;
            entry.est_uncached += uncached;
        }
    }

    let mut group_list: Vec<&ContextGroupAccum> = groups.values().collect();
    group_list.sort_by(|a, b| {
        b.total_tokens
            .cmp(&a.total_tokens)
            .then_with(|| a.name.cmp(&b.name))
    });

    let mut unused_group_tokens = 0u64;
    let mut wasted_cached = 0.0;
    let mut wasted_uncached = 0.0;
    let mut findings: Vec<Value> = Vec::new();
    let mut tool_groups_json: Vec<Value> = Vec::new();
    for (index, group) in group_list.iter().enumerate() {
        let unused = group.called_sessions == 0;
        let avg_tokens = rounded_avg(group.total_tokens, group.requests);
        if unused {
            unused_group_tokens += group.total_tokens;
            wasted_cached += group.est_cached;
            wasted_uncached += group.est_uncached;
        }
        if index < CONTEXT_TOP_GROUPS {
            tool_groups_json.push(json!({
                "name": group.name,
                "kind": group.kind,
                "requests": group.requests,
                "sessions": group.sessions,
                "declared_tools": group.declared_tools,
                "avg_tokens": avg_tokens,
                "total_tokens": group.total_tokens,
                "calls": group.calls,
                "called_sessions": group.called_sessions,
                "unused": unused,
                "est_usd_cached": money(group.est_cached),
                "est_usd_uncached": money(group.est_uncached),
            }));
        }
        if unused
            && (group.requests >= UNUSED_MIN_REQUESTS || group.sessions >= UNUSED_MIN_SESSIONS)
        {
            findings.push(json!({
                "kind": "unused_group",
                "severity": if avg_tokens >= HEAVY_AVG_TOKENS { "warn" } else { "info" },
                "group": group.name,
                "client": null,
                "requests": group.requests,
                "sessions": group.sessions,
                "tokens": group.total_tokens,
                "avg_tokens": avg_tokens,
                "est_usd_cached": money(group.est_cached),
                "est_usd_uncached": money(group.est_uncached),
            }));
        }
        if !unused && avg_tokens >= HEAVY_AVG_TOKENS {
            findings.push(json!({
                "kind": "heavy_group",
                "severity": "info",
                "group": group.name,
                "client": null,
                "requests": group.requests,
                "sessions": group.sessions,
                "tokens": group.total_tokens,
                "avg_tokens": avg_tokens,
                "est_usd_cached": money(group.est_cached),
                "est_usd_uncached": money(group.est_uncached),
            }));
        }
    }

    if summary.requests >= HIGH_TOOL_SHARE_MIN_REQUESTS && share_median >= HIGH_TOOL_SHARE {
        findings.push(json!({
            "kind": "high_tool_share",
            "severity": "info",
            "share": share_median,
            "requests": summary.requests,
        }));
    }
    let context_mode = crate::settings::context_mode();
    if summary.oversized_tokens > 0 {
        findings.push(json!({
            "kind": "oversized_results",
            "severity": if context_mode { "info" } else { "warn" },
            "requests": summary.oversized_requests,
            "tokens": summary.oversized_tokens,
            "context_mode": context_mode,
        }));
    }
    findings.sort_by(|a, b| {
        let rank = |value: &Value| {
            if value.get("severity").and_then(Value::as_str) == Some("warn") {
                0
            } else {
                1
            }
        };
        let tokens = |value: &Value| value.get("tokens").and_then(Value::as_u64).unwrap_or(0);
        rank(a)
            .cmp(&rank(b))
            .then_with(|| tokens(b).cmp(&tokens(a)))
            .then_with(|| {
                a.get("kind")
                    .and_then(Value::as_str)
                    .cmp(&b.get("kind").and_then(Value::as_str))
            })
            .then_with(|| {
                a.get("group")
                    .and_then(Value::as_str)
                    .cmp(&b.get("group").and_then(Value::as_str))
            })
    });

    let dismissals: HashMap<String, rrouter_store::DoctorDismissal> = state
        .store
        .doctor_dismissals()
        .await?
        .into_iter()
        .map(|row| (row.fingerprint.clone(), row))
        .collect();
    for finding in &mut findings {
        let fingerprint = crate::doctor::finding_fingerprint(finding);
        let tokens = finding.get("tokens").and_then(Value::as_u64).unwrap_or(0);
        let dismissed = dismissals
            .get(&fingerprint)
            .is_some_and(|entry| crate::doctor::dismissal_hides(entry, tokens));
        if let Some(object) = finding.as_object_mut() {
            object.insert("fingerprint".to_string(), Value::String(fingerprint));
            object.insert("dismissed".to_string(), Value::Bool(dismissed));
        }
    }

    client_summaries.sort_by(|a, b| {
        b.requests
            .cmp(&a.requests)
            .then_with(|| a.client.cmp(&b.client))
    });
    let client_unused: HashMap<String, u64> = client_unused_rows
        .into_iter()
        .map(|row| (row.client, row.tokens))
        .collect();
    let mut by_client: Vec<Value> = Vec::with_capacity(client_summaries.len());
    for client_row in &client_summaries {
        let (limit, offset) = median_limit_offset(client_row.requests);
        let client_median = state
            .store
            .context_tool_share_median(
                since,
                teams,
                key_id,
                Some(&client_row.client),
                limit,
                offset,
            )
            .await?;
        let unused = client_unused.get(&client_row.client).copied().unwrap_or(0);
        by_client.push(json!({
            "client": client_row.client,
            "requests": client_row.requests,
            "sessions": client_row.sessions,
            "avg_total_tokens": rounded_avg(client_row.total_tokens, client_row.requests),
            "tool_share_median": client_median,
            "unused_group_tokens": unused,
        }));
    }

    Ok(json!({
        "hours": hours,
        "enabled": true,
        "requests": summary.requests,
        "sessions": summary.sessions,
        "avg_total_tokens": rounded_avg(summary.total_tokens, summary.requests),
        "avg_system_tokens": rounded_avg(summary.system_tokens, summary.requests),
        "avg_tools_tokens": rounded_avg(summary.tools_tokens, summary.requests),
        "tool_share_median": share_median,
        "unused_group_tokens": unused_group_tokens,
        "est_wasted_usd_cached": money(wasted_cached),
        "est_wasted_usd_uncached": money(wasted_uncached),
        "oversized_results": {
            "requests": summary.oversized_requests,
            "tokens": summary.oversized_tokens,
        },
        "tool_groups": tool_groups_json,
        "by_client": by_client,
        "findings": findings,
    }))
}

pub async fn context_waste(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let hours = match param(&query, "hours").filter(|raw| !raw.is_empty()) {
        None => CONTEXT_DEFAULT_HOURS,
        Some(raw) => match raw.parse::<i64>() {
            Ok(value) => value.clamp(1, CONTEXT_MAX_HOURS),
            Err(_) => {
                return admin_error(&Error::BadRequest("hours must be a number".into()));
            }
        },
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
    let teams = match super::teams::scoped_teams(&state, &headers, requested).await {
        Ok(scope) => scope,
        Err(response) => return *response,
    };
    if !crate::settings::context_analytics() {
        return ok_json(context_waste_empty(hours, false));
    }
    let since = crate::now_unix() - hours * 3600;
    match context_waste_body(
        &state,
        hours,
        since,
        teams.as_deref(),
        key_id,
        client.as_deref(),
    )
    .await
    {
        Ok(value) => ok_json(value),
        Err(e) => admin_error(&e),
    }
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
