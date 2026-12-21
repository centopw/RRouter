pub mod audit;
pub mod auth;
pub mod batches;
pub mod capabilities;
pub mod combos;
pub mod compression;
pub mod connections;
pub mod doctor;
pub mod egress;
pub mod evals;
pub mod explain;
pub mod files;
pub mod free_mode;
pub mod health;
pub mod keys;
pub mod metrics;
pub mod model_presets;
pub mod models;
pub(crate) mod native;
pub mod oauth;
pub mod ollama;
pub mod probes;
pub mod provider_refs;
pub mod providers;
pub mod quota_pings;
pub mod quotas;
pub mod replay;
pub mod rerank;
pub mod search;
pub mod settings;
pub mod system;
pub mod system_logs;
pub mod teams;
pub mod templates;
pub mod updates;
pub mod usage;
pub mod users;
pub mod webhooks;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rrouter_core::Error;
use serde_json::{json, Value};

pub fn admin_error(err: &Error) -> Response {
    let status = StatusCode::from_u16(err.status()).unwrap_or(StatusCode::BAD_GATEWAY);
    (
        status,
        axum::Json(json!({
            "error": crate::error::error_object_with(err.status(), &err.to_string(), err.code()),
        })),
    )
        .into_response()
}

pub fn ok_json<T: serde::Serialize>(value: T) -> Response {
    (StatusCode::OK, axum::Json(value)).into_response()
}

pub async fn body_json(body: axum::body::Body) -> Result<Value, Box<Response>> {
    let bytes = axum::body::to_bytes(body, 1024 * 1024)
        .await
        .map_err(|e| Box::new(admin_error(&Error::BadRequest(format!("body: {e}")))))?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&bytes)
        .map_err(|e| Box::new(admin_error(&Error::BadRequest(format!("json: {e}")))))
}

pub(crate) fn str_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(crate) fn query_param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (percent_decode(k) == key).then(|| percent_decode(v))
    })
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => match u8::from_str_radix(&raw[i + 1..i + 3], 16) {
                Ok(byte) => {
                    out.push(byte);
                    i += 3;
                }
                Err(_) => {
                    out.push(b'%');
                    i += 1;
                }
            },
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::query_param;

    #[test]
    fn query_params_decode() {
        assert_eq!(
            query_param("a=1&model=claude%2Fsonnet-4-5", "model").as_deref(),
            Some("claude/sonnet-4-5")
        );
        assert_eq!(query_param("alias=", "alias").as_deref(), Some(""));
        assert_eq!(query_param("x=1", "alias"), None);
    }
}
