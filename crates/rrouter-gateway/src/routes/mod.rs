pub mod access;
pub mod accounts;
pub mod catalog;
pub mod explain;
pub mod operations;
pub mod playground;
pub mod routing;
pub mod usage;
pub mod wire;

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
    const LIMIT: usize = 1024 * 1024;
    let bytes = axum::body::to_bytes(body, LIMIT)
        .await
        .map_err(|e| Box::new(admin_error(&crate::error::unreadable_body(&e, LIMIT))))?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    crate::error::parse_request_body(&bytes).map_err(|e| Box::new(admin_error(&e)))
}

pub(crate) fn str_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(crate) fn unknown_field<'a>(value: &'a Value, accepted: &[&[&str]]) -> Option<&'a str> {
    let object = value.as_object()?;
    object
        .keys()
        .map(String::as_str)
        .find(|field| !accepted.iter().any(|names| names.contains(field)))
}

pub(crate) fn refuse_unknown_params(
    query: &[(String, String)],
    accepted: &[&str],
    route: &str,
) -> Result<(), Error> {
    let Some((name, _)) = query
        .iter()
        .find(|(name, _)| !accepted.contains(&name.as_str()))
    else {
        return Ok(());
    };
    Err(Error::BadRequest(format!(
        "{name} is not a filter of {route}; nothing was returned. Use any of {}",
        accepted.join(", ")
    )))
}

pub(crate) fn refuse_create_fields(
    value: &Value,
    accepted: &[&[&str]],
    honoured: &[&str],
    noun: &str,
) -> Result<(), Error> {
    let Some(field) = unknown_field(value, accepted) else {
        return Ok(());
    };
    Err(Error::BadRequest(format!(
        "{field} cannot be set while creating a {noun}, so no {noun} was created; remove it or check the spelling. Creating a {noun} accepts {}",
        honoured.join(", ")
    )))
}

pub(crate) fn refuse_patch_fields(
    value: &Value,
    accepted: &[&[&str]],
    honoured: &[&str],
    noun: &str,
) -> Result<(), Error> {
    let Some(field) = unknown_field(value, accepted) else {
        return Ok(());
    };
    Err(Error::BadRequest(format!(
        "{field} is not a {noun} setting; nothing was changed. Use any of {}",
        honoured.join(", ")
    )))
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
