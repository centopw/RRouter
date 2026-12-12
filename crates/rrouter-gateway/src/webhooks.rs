use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use serde_json::{json, Value};
use tokio::sync::Notify;

use rrouter_core::{Error, Result};
use rrouter_store::{BudgetUtilisation, OutboxEvent, Store};

use crate::events::{
    self, Event, EventType, NextAttempt, RetryPolicy, SecretRef, HEADER_DELIVERY, HEADER_EVENT,
    HEADER_SIGNATURE,
};

pub const DELIVERY_CONCURRENCY: usize = 4;
pub const POLL_INTERVAL: Duration = Duration::from_secs(1);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const PRUNE_EVERY_SECS: i64 = 3_600;
pub const BUDGET_THRESHOLDS: [u8; 2] = [80, 100];
pub const BUDGET_SWEEP_SECS: i64 = 60;

#[derive(Debug, Default)]
pub struct BudgetWatch {
    fired: std::collections::HashMap<(&'static str, uuid::Uuid, Option<i64>), u8>,
}

impl BudgetWatch {
    pub fn crossings(&mut self, rows: &[BudgetUtilisation]) -> Vec<(u8, usize)> {
        let mut next: std::collections::HashMap<(&'static str, uuid::Uuid, Option<i64>), u8> =
            std::collections::HashMap::with_capacity(rows.len());
        let mut out = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            let Some(ratio) = row.ratio() else {
                continue;
            };
            let percent = ((ratio * 100.0).floor().max(0.0) as u64).min(255) as u8;
            let key = (row.scope.as_str(), row.id, row.window_start);
            let prior = self.fired.get(&key).copied().unwrap_or(0);
            let highest = next.entry(key).or_insert(prior);
            for threshold in BUDGET_THRESHOLDS {
                if percent >= threshold && threshold > *highest {
                    out.push((threshold, index));
                }
            }
            *highest = (*highest).max(percent);
        }
        self.fired = next;
        out
    }

    pub fn fired(&self, row: &BudgetUtilisation) -> Option<u8> {
        self.fired
            .get(&(row.scope.as_str(), row.id, row.window_start))
            .copied()
    }
}

pub fn budget_threshold_payload(threshold: u8, row: &BudgetUtilisation) -> Value {
    json!({
        "scope": row.scope.as_str(),
        "id": row.id.to_string(),
        "team_id": row.team_id.map(|id| id.to_string()),
        "name": row.name,
        "window": row.window.as_str(),
        "window_start": row.window_start,
        "resets_at": row.resets_at,
        "threshold_percent": threshold,
        "ratio": row.ratio().map(|ratio| (ratio * 10_000.0).round() / 10_000.0),
        "tokens_used": row.tokens_used,
        "tokens_limit": row.tokens_limit,
        "cost_micros_used": row.cost_micros_used,
        "cost_micros_limit": row.cost_micros_limit,
    })
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeliveryReport {
    pub claimed: usize,
    pub delivered: usize,
    pub unmatched: usize,
    pub retried: usize,
    pub dead: usize,
}

pub fn spawn(
    store: Arc<Store>,
    http: reqwest::Client,
    stop: Arc<Notify>,
) -> tokio::task::JoinHandle<()> {
    spawn_with_coord(store, http, stop, None)
}

pub fn spawn_with_coord(
    store: Arc<Store>,
    http: reqwest::Client,
    stop: Arc<Notify>,
    redis: Option<Arc<crate::redis_coord::RedisCoord>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move { run(store, http, stop, redis).await })
}

async fn run(
    store: Arc<Store>,
    http: reqwest::Client,
    stop: Arc<Notify>,
    redis: Option<Arc<crate::redis_coord::RedisCoord>>,
) {
    let mut now = crate::now_unix();
    let is_leader_initial = match &redis {
        Some(coord) => {
            coord
                .try_acquire_or_renew_lease("webhooks", Duration::from_secs(10))
                .await
        }
        None => true,
    };
    if is_leader_initial {
        match store.recover_stale_events(now).await {
            Ok(0) => {}
            Ok(n) => tracing::info!(rows = n, "webhook worker reclaimed interrupted deliveries"),
            Err(e) => tracing::warn!(error = %e, "webhook worker could not reclaim deliveries"),
        }
    }
    let mut prune_at = now;
    let mut budget_at = now;
    let mut budgets = BudgetWatch::default();
    loop {
        tokio::select! {
            _ = stop.notified() => break,
            _ = tokio::time::sleep(POLL_INTERVAL) => {}
        }
        if let Some(coord) = &redis {
            if !coord
                .try_acquire_or_renew_lease("webhooks", Duration::from_secs(10))
                .await
            {
                continue;
            }
        }
        now = crate::now_unix();
        match deliver_due(&store, &http, now, DELIVERY_CONCURRENCY).await {
            Ok(report) if report.claimed > 0 => tracing::debug!(
                claimed = report.claimed,
                delivered = report.delivered,
                unmatched = report.unmatched,
                retried = report.retried,
                dead = report.dead,
                "webhook deliveries processed"
            ),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "webhook poll failed"),
        }
        if now >= budget_at {
            budget_at = now.saturating_add(BUDGET_SWEEP_SECS);
            if let Err(e) = sweep_budgets(&store, &mut budgets).await {
                tracing::warn!(error = %e, "budget sweep failed");
            }
        }
        if now >= prune_at {
            prune_at = now.saturating_add(PRUNE_EVERY_SECS);
            let cutoff = now.saturating_sub(rrouter_store::OUTBOX_RETENTION_SECS);
            match store.prune_events(cutoff).await {
                Ok(0) => {}
                Ok(n) => tracing::debug!(rows = n, "pruned delivered webhook rows"),
                Err(e) => tracing::warn!(error = %e, "webhook prune failed"),
            }
        }
    }
    tracing::info!("webhook worker stopped");
}

pub async fn sweep_budgets(store: &Store, watch: &mut BudgetWatch) -> Result<usize> {
    let rows = store.budget_utilisation().await?;
    let mut fired = 0;
    for (threshold, index) in watch.crossings(&rows) {
        let row = &rows[index];
        let payload = budget_threshold_payload(threshold, row);
        match enqueue_event(store, EventType::BudgetThreshold, payload).await {
            Ok(true) => {
                fired += 1;
                tracing::info!(scope = row.scope.as_str(), id = %row.id, threshold, "budget threshold crossed");
            }
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "budget threshold event failed"),
        }
    }
    Ok(fired)
}

pub async fn deliver_due(
    store: &Store,
    http: &reqwest::Client,
    now: i64,
    limit: usize,
) -> Result<DeliveryReport> {
    let events = store.claim_due_events(now, limit).await?;
    let mut report = DeliveryReport {
        claimed: events.len(),
        ..DeliveryReport::default()
    };
    if events.is_empty() {
        return Ok(report);
    }
    let outcomes = stream::iter(events)
        .map(|event| deliver_one(store, http, event, now))
        .buffer_unordered(limit.max(1))
        .collect::<Vec<_>>()
        .await;
    for outcome in outcomes {
        match outcome {
            AttemptOutcome::Delivered => report.delivered += 1,
            AttemptOutcome::Unmatched => report.unmatched += 1,
            AttemptOutcome::Retried => report.retried += 1,
            AttemptOutcome::Dead => report.dead += 1,
        }
    }
    Ok(report)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttemptOutcome {
    Delivered,
    Unmatched,
    Retried,
    Dead,
}

async fn deliver_one(
    store: &Store,
    http: &reqwest::Client,
    event: OutboxEvent,
    now: i64,
) -> AttemptOutcome {
    match post_event(store, http, &event, now).await {
        Ok(0) => {
            let note = "no enabled subscriber for this event type";
            if let Err(e) = store.unmatched_event(&event.id, note).await {
                tracing::warn!(event = %event.id, error = %e, "webhook unmatched but not recorded");
            }
            tracing::debug!(event = %event.id, kind = %event.event_type, "webhook unmatched");
            AttemptOutcome::Unmatched
        }
        Ok(sent) => {
            if let Err(e) = store.complete_event(&event.id, now).await {
                tracing::warn!(event = %event.id, error = %e, "webhook delivered but not recorded");
            }
            tracing::debug!(event = %event.id, kind = %event.event_type, endpoints = sent, "webhook delivered");
            AttemptOutcome::Delivered
        }
        Err(error) => {
            let policy = RetryPolicy::default();
            match policy.next_attempt(now, event.attempts) {
                NextAttempt::RetryIn(delay) => {
                    let delay_secs = delay.as_secs().max(1) as i64;
                    let next_at = now.saturating_add(delay_secs);
                    match store
                        .fail_event(&event.id, next_at, &error, policy.max_attempts)
                        .await
                    {
                        Ok(Some(true)) => AttemptOutcome::Dead,
                        Ok(_) => AttemptOutcome::Retried,
                        Err(e) => {
                            tracing::warn!(event = %event.id, error = %e, "could not record webhook failure");
                            AttemptOutcome::Retried
                        }
                    }
                }
                NextAttempt::Drop(reason) => {
                    tracing::debug!(event = %event.id, reason = reason.as_str(), "webhook dropped");
                    let note = format!("{error}; dropped: {}", reason.as_str());
                    if let Err(e) = store.fail_event(&event.id, now, &note, 1).await {
                        tracing::warn!(event = %event.id, error = %e, "could not record webhook drop");
                    }
                    AttemptOutcome::Dead
                }
            }
        }
    }
}

async fn post_event(
    store: &Store,
    http: &reqwest::Client,
    event: &OutboxEvent,
    now: i64,
) -> std::result::Result<usize, String> {
    let endpoints = store
        .webhooks_for(&event.event_type)
        .await
        .map_err(|e| e.to_string())?;
    let mut sent = 0usize;
    for endpoint in &endpoints {
        let Some(secret_env) = endpoint.secret_env.as_deref() else {
            return Err(format!(
                "endpoint {} has no secret_env; refusing to send unsigned",
                endpoint.id
            ));
        };
        let secret = SecretRef::env(secret_env)
            .resolve()
            .map_err(|e| e.to_string())?;
        let signature =
            events::signature(&secret, now, event.payload.as_bytes()).map_err(|e| e.to_string())?;
        let response = http
            .post(&endpoint.url)
            .timeout(REQUEST_TIMEOUT)
            .header("content-type", "application/json")
            .header(HEADER_EVENT, &event.event_type)
            .header(HEADER_DELIVERY, &event.id)
            .header(HEADER_SIGNATURE, signature)
            .body(event.payload.clone())
            .send()
            .await
            .map_err(|e| format!("transport: {}", e.without_url()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "endpoint {} answered {}",
                endpoint.id,
                status.as_u16()
            ));
        }
        sent += 1;
    }
    Ok(sent)
}

pub fn secret_configured(secret_env: &str) -> bool {
    SecretRef::env(secret_env).resolve().is_ok()
}

pub fn event_type_for_audit(kind: &str) -> EventType {
    match kind {
        "key_created" => EventType::KeyCreated,
        "key_updated" => EventType::KeyUpdated,
        "key_deleted" => EventType::KeyDeleted,
        "team_created" => EventType::TeamCreated,
        "team_updated" => EventType::TeamUpdated,
        "team_deleted" => EventType::TeamDeleted,
        "team_member_added" => EventType::TeamMemberAdded,
        "team_member_removed" => EventType::TeamMemberRemoved,
        "connection_created" => EventType::ConnectionCreated,
        "connection_updated" => EventType::ConnectionUpdated,
        "connection_deleted" => EventType::ConnectionDeleted,
        "connection_degraded" => EventType::ConnectionDegraded,
        "connection_recovered" => EventType::ConnectionRecovered,
        _ => EventType::AuditRecorded,
    }
}

pub async fn enqueue_audit(
    store: &Store,
    kind: &str,
    actor: Option<&str>,
    ip: &str,
    detail: &str,
) -> Result<bool> {
    let event_type = event_type_for_audit(kind);
    let data = json!({
        "kind": kind,
        "actor": actor,
        "ip": ip,
        "detail": detail,
    });
    enqueue_event(store, event_type, data).await
}

pub async fn enqueue_event(store: &Store, kind: EventType, data: Value) -> Result<bool> {
    let event = Event::new(kind, crate::now_unix(), data);
    let payload = String::from_utf8(event.to_json())
        .map_err(|_| Error::BadRequest("event payload is not utf-8".into()))?;
    store
        .enqueue_event(
            event.id(),
            event.kind().as_str(),
            &payload,
            event.created_at(),
        )
        .await
}
