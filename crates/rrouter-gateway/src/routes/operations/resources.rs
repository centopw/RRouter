use std::sync::Arc;

use axum::extract::State;
use axum::response::Response;
use serde_json::{json, Value};

use rrouter_store::StorageStats;

use crate::resources::{HistoryPoint, RedisOut, Sample, INTERVAL_SECS};
use crate::routes::ok_json;
use crate::state::AppState;

pub(super) async fn resources(State(state): State<Arc<AppState>>) -> Response {
    let resources = &state.resources;
    let sample = resources.current().await;
    let history = resources.history();
    let database = resources.database(&state.store).await;
    let config = state.config.load();
    let data_dir_bytes = resources.data_dir_bytes(&config.data_dir).await;
    let ha = state.config.ha();
    let redis = resources.redis(ha.redis_url.as_deref()).await;
    let disk = crate::resources::disk_space(&config.data_dir);

    let database_backend = if state.store.is_postgres() {
        "postgres"
    } else {
        "sqlite"
    };

    ok_json(json!({
        "sampled_at": sample.as_ref().map(|sample| sample.sampled_at).unwrap_or_else(|| crate::now_unix().max(0) as u64),
        "interval_secs": INTERVAL_SECS,
        "scope": sample.map(|sample| sample.scope.as_str()).unwrap_or("process"),
        "cpu": cpu(sample.as_ref()),
        "memory": memory(sample.as_ref()),
        "network": network(sample.as_ref()),
        "disk_io": disk_io(sample.as_ref()),
        "process": {
            "uptime_secs": state.uptime_secs(),
            "threads": sample.as_ref().and_then(|sample| sample.threads),
            "open_files": sample.as_ref().and_then(|sample| sample.open_files),
            "open_files_limit": sample.as_ref().and_then(|sample| sample.open_files_limit),
            "requests_in_flight": in_flight(&state),
        },
        "storage": {
            "data_dir": {
                "path": config.data_dir.to_string_lossy(),
                "used_bytes": data_dir_bytes,
                "disk_free_bytes": disk.free_bytes,
                "disk_total_bytes": disk.total_bytes,
            },
            "database": database_view(database.as_ref(), database_backend),
        },
        "redis": redis_view(redis.as_ref()),
        "history": history.iter().map(history_view).collect::<Vec<_>>(),
    }))
}

fn cpu(sample: Option<&Sample>) -> Value {
    json!({
        "percent_of_limit": sample.and_then(|sample| sample.cpu.percent_of_limit),
        "cores_used": sample.and_then(|sample| sample.cpu.cores_used),
        "limit_cores": sample.and_then(|sample| sample.cpu.limit_cores),
        "host_cores": sample.and_then(|sample| sample.cpu.host_cores).or_else(crate::resources::host_cores),
        "throttled_percent": sample.and_then(|sample| sample.cpu.throttled_percent),
    })
}

fn memory(sample: Option<&Sample>) -> Value {
    json!({
        "used_bytes": sample.and_then(|sample| sample.memory.used_bytes),
        "limit_bytes": sample.and_then(|sample| sample.memory.limit_bytes),
        "process_rss_bytes": sample.and_then(|sample| sample.memory.process_rss_bytes),
        "process_peak_bytes": sample.and_then(|sample| sample.memory.process_peak_bytes),
    })
}

fn network(sample: Option<&Sample>) -> Value {
    json!({
        "received_bytes_total": sample.and_then(|sample| sample.network.received_bytes_total),
        "sent_bytes_total": sample.and_then(|sample| sample.network.sent_bytes_total),
        "received_per_sec": sample.and_then(|sample| sample.network.received_per_sec),
        "sent_per_sec": sample.and_then(|sample| sample.network.sent_per_sec),
    })
}

fn disk_io(sample: Option<&Sample>) -> Value {
    json!({
        "read_per_sec": sample.and_then(|sample| sample.disk_io.read_per_sec),
        "written_per_sec": sample.and_then(|sample| sample.disk_io.written_per_sec),
    })
}

fn history_view(point: &HistoryPoint) -> Value {
    json!({
        "at": point.at,
        "cpu_cores": point.cpu_cores,
        "memory_bytes": point.memory_bytes,
        "received_per_sec": point.received_per_sec,
        "sent_per_sec": point.sent_per_sec,
    })
}

fn database_view(database: Option<&StorageStats>, backend: &'static str) -> Value {
    match database {
        Some(database) => json!({
            "backend": database.backend,
            "total_bytes": database.total_bytes,
            "connections": database.connections,
            "max_connections": database.max_connections,
            "tables": database
                .tables
                .iter()
                .map(|table| json!({
                    "name": table.name,
                    "bytes": table.bytes,
                    "rows": table.rows,
                }))
                .collect::<Vec<_>>(),
        }),
        None => json!({
            "backend": backend,
            "total_bytes": Value::Null,
            "connections": Value::Null,
            "max_connections": Value::Null,
            "tables": Vec::<Value>::new(),
        }),
    }
}

fn redis_view(redis: Option<&RedisOut>) -> Value {
    match redis {
        Some(redis) => json!({
            "used_memory_bytes": redis.used_memory_bytes,
            "connected_clients": redis.connected_clients,
        }),
        None => Value::Null,
    }
}

fn in_flight(state: &AppState) -> Option<u64> {
    let cap = state.config.load().max_concurrency;
    if cap == 0 {
        return None;
    }
    let concurrency = state
        .concurrency
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let semaphore = concurrency.as_ref()?;
    Some(cap.saturating_sub(semaphore.available_permits()) as u64)
}
