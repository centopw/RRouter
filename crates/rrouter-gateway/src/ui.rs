use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Path as UrlPath, State};
use axum::http::{header, HeaderMap, HeaderValue, Method};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use rrouter_core::Dialect;
use serde_json::json;

use crate::state::AppState;

const INDEX_HTML: &str = include_str!("../assets/index.html");
const APP_JS: &str = include_str!("../assets/app.js");
const STYLE_CSS: &str = include_str!("../assets/style.css");

pub const V1_ENDPOINTS: &[&str] = &[
    "/v1/models",
    "/v1/models/search",
    "/v1/models/**",
    "/v1/chat/completions",
    "/v1/messages",
    "/v1/messages/count_tokens",
    "/v1/responses",
    "/v1/responses/compact",
    "/v1/embeddings",
    "/v1/images/generations",
    "/v1/audio/speech",
    "/v1/audio/transcriptions",
    "/v1/audio/voices",
    "/v1/rerank",
    "/v1/search",
    "/v1/files",
    "/v1/files/*",
    "/v1/files/*/content",
    "/v1/context/*",
    "/v1/batches",
    "/v1/batches/*",
    "/v1/batches/*/cancel",
];

pub fn builtin_panels() -> serde_json::Value {
    json!([
        { "id": "connections", "title": "Providers", "icon": "\u{1f517}", "order": 10, "kind": "builtin" },
        { "id": "keys", "title": "API Keys", "icon": "\u{1f511}", "order": 20, "kind": "builtin" },
        { "id": "models", "title": "Models", "icon": "\u{1f9e0}", "order": 25, "kind": "builtin" },
        { "id": "aliases", "title": "Aliases", "icon": "\u{21aa}", "order": 30, "kind": "builtin" },
        { "id": "combos", "title": "Combos", "icon": "\u{1f500}", "order": 40, "kind": "builtin" },
        { "id": "usage", "title": "Usage", "icon": "\u{1f4ca}", "order": 50, "kind": "builtin" },
        { "id": "status", "title": "Health", "icon": "\u{2764}", "order": 60, "kind": "builtin" },
    ])
}

pub async fn panels(State(state): State<Arc<AppState>>) -> Response {
    let mut list = match builtin_panels() {
        serde_json::Value::Array(items) => items,
        _ => Vec::new(),
    };
    if let Ok(stored) = crate::settings::load(&state).await {
        if let Some(extensions) = stored.get("panels").and_then(|p| p.as_array()) {
            for entry in extensions {
                let Some(id) = entry.get("id").and_then(|v| v.as_str()) else {
                    continue;
                };
                if list
                    .iter()
                    .any(|p| p.get("id").and_then(|v| v.as_str()) == Some(id))
                {
                    continue;
                }
                let mut panel = entry.clone();
                if let Some(obj) = panel.as_object_mut() {
                    obj.insert("kind".into(), json!("extension"));
                    obj.entry("order").or_insert(json!(100));
                    obj.entry("icon").or_insert(json!("\u{1f9e9}"));
                    obj.entry("title").or_insert(json!(id));
                }
                list.push(panel);
            }
        }
    }
    list.sort_by_key(|p| p.get("order").and_then(|v| v.as_i64()).unwrap_or(100));
    axum::Json(json!({ "data": list, "brand": crate::settings::load(&state).await.map(|s| crate::settings::brand_of(&s)).unwrap_or_else(|_| crate::settings::brand_of(&json!({}))) }))
        .into_response()
}

pub async fn index() -> Response {
    if rrouter_ui::is_built() {
        return axum::response::Redirect::temporary("/app/").into_response();
    }
    asset_response("text/html; charset=utf-8", INDEX_HTML, "no-store")
}

pub async fn app_index() -> Response {
    match rrouter_ui::index() {
        Some(asset) => embedded(asset),
        None => builtin_missing(),
    }
}

pub async fn app_asset(UrlPath(path): UrlPath<String>) -> Response {
    if let Some(asset) = rrouter_ui::get(&path) {
        return embedded(asset);
    }
    if path
        .rsplit('/')
        .next()
        .is_some_and(|last| last.contains('.'))
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    app_index().await
}

fn embedded(asset: &'static rrouter_ui::Asset) -> Response {
    let cache = if asset.hashed {
        "public, max-age=31536000, immutable"
    } else {
        "no-store"
    };
    (
        [
            (header::CONTENT_TYPE, asset.content_type),
            (header::CACHE_CONTROL, cache),
        ],
        asset.bytes,
    )
        .into_response()
}

fn builtin_missing() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "no dashboard was built into this binary: run `npm run build` in ui/ and rebuild",
    )
        .into_response()
}

pub async fn asset(
    State(state): State<Arc<AppState>>,
    method: Method,
    headers: HeaderMap,
    UrlPath(path): UrlPath<String>,
    uri: Uri,
) -> Response {
    let first = path.split('/').next();
    if matches!(first, Some("api")) {
        return endpoint_not_found(&path);
    }
    let doubled = uri
        .path()
        .strip_prefix("/v1/v1")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    if doubled {
        return under_v1(&state, &headers, &uri, true);
    }
    if matches!(first, Some("v1")) {
        return endpoint_not_found(&path);
    }
    if !matches!(method, Method::GET | Method::HEAD) {
        if v1_endpoint(&path) {
            return under_v1(&state, &headers, &uri, false);
        }
        if dashboard_surface(&path) {
            return not_allowed(&method, uri.path());
        }
        return endpoint_not_found(&path);
    }
    if !html_navigation(&headers) && v1_endpoint(&path) && api_client(&headers) {
        return under_v1(&state, &headers, &uri, false);
    }
    match path.as_str() {
        "app.js" | "assets/app.js" => {
            return asset_response("text/javascript; charset=utf-8", APP_JS, "no-cache")
        }
        "style.css" | "assets/style.css" => {
            return asset_response("text/css; charset=utf-8", STYLE_CSS, "no-cache")
        }
        _ => {}
    }
    if let Some(rest) = path.strip_prefix("ext/") {
        return ext_file(&state, rest).await;
    }
    if path.starts_with("assets/")
        || path
            .rsplit('/')
            .next()
            .is_some_and(|name| name.contains('.'))
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    if rrouter_ui::is_built() {
        let target = format!(
            "/app{}",
            uri.path_and_query().map_or("/", |value| value.as_str())
        );
        return axum::response::Redirect::temporary(&target).into_response();
    }
    index().await
}

fn endpoint_not_found(path: &str) -> Response {
    endpoint_missing(format!(
        "there is no endpoint at /{path}; {docs}/API.md lists the paths",
        docs = crate::DOCS_BASE_URL
    ))
}

fn endpoint_missing(message: String) -> Response {
    (
        StatusCode::NOT_FOUND,
        axum::Json(json!({ "error": crate::error::error_object_with(
            404,
            &message,
            Some("endpoint_not_found")
        ) })),
    )
        .into_response()
}

fn v1_endpoint(path: &str) -> bool {
    let candidate = format!("/v1/{path}");
    Dialect::from_path(&candidate).is_some()
        || V1_ENDPOINTS
            .iter()
            .any(|pattern| route_shape_matches(pattern, &candidate))
}

fn route_shape_matches(pattern: &str, path: &str) -> bool {
    let mut wanted = pattern.split('/');
    let mut actual = path.split('/');
    loop {
        match (wanted.next(), actual.next()) {
            (None, None) => return true,
            (Some("**"), Some(rest)) => return !rest.is_empty(),
            (Some("*"), Some(segment)) => {
                if segment.is_empty() {
                    return false;
                }
            }
            (Some(literal), Some(segment)) => {
                if literal != segment {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

fn dashboard_surface(path: &str) -> bool {
    matches!(
        path,
        "app.js" | "assets/app.js" | "style.css" | "assets/style.css"
    ) || path.starts_with("ext/")
        || path.starts_with("assets/")
        || path == "app"
        || path.starts_with("app/")
        || path
            .rsplit('/')
            .next()
            .is_some_and(|name| name.contains('.'))
}

fn html_navigation(headers: &HeaderMap) -> bool {
    let first = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .split(',')
        .next()
        .unwrap_or_default();
    let media = first.split(';').next().unwrap_or(first).trim();
    media.eq_ignore_ascii_case("text/html") || media.eq_ignore_ascii_case("application/xhtml+xml")
}

fn api_client(headers: &HeaderMap) -> bool {
    if headers.contains_key(header::AUTHORIZATION) || headers.contains_key("x-api-key") {
        return true;
    }
    let accept = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    accept.contains("application/json") && !accept.contains("text/html")
}

fn client_base(state: &AppState, headers: &HeaderMap, uri: &Uri) -> String {
    if let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|host| !host.is_empty())
    {
        return host.to_string();
    }
    if let Some(authority) = uri.authority() {
        return authority.as_str().to_string();
    }
    format!("127.0.0.1:{}", state.config.load().port)
}

fn under_v1(state: &AppState, headers: &HeaderMap, uri: &Uri, doubled: bool) -> Response {
    let base = client_base(state, headers, uri);
    let fix = if doubled {
        "remove one /v1 from the client's base URL"
    } else {
        "set the client's base URL to"
    };
    endpoint_missing(format!(
        "there is no endpoint at {}; the API is under /v1, so {fix} {base}/v1 — {docs}/API.md lists the paths",
        uri.path(),
        docs = crate::DOCS_BASE_URL
    ))
}

fn not_allowed(method: &Method, path: &str) -> Response {
    let mut response = crate::error::method_not_allowed_body(method, path);
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
    response
}

fn asset_response(content_type: &str, body: &'static str, cache: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, cache),
        ],
        body,
    )
        .into_response()
}

async fn ext_file(state: &AppState, rest: &str) -> Response {
    let Some(root) = state.config.load().static_dir.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let relative = match sanitize(rest) {
        Some(p) => p,
        None => return StatusCode::NOT_FOUND.into_response(),
    };
    let Ok(canonical_root) = tokio::fs::canonicalize(&root).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let candidate = canonical_root.join(&relative);
    let Ok(canonical) = tokio::fs::canonicalize(&candidate).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !canonical.starts_with(&canonical_root) || !canonical.is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    match tokio::fs::read(&canonical).await {
        Ok(bytes) => {
            let content_type = content_type_for(&canonical);
            ([(header::CONTENT_TYPE, content_type)], bytes).into_response()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

fn sanitize(rest: &str) -> Option<PathBuf> {
    if rest.is_empty() || rest.contains('\0') || rest.contains('\\') {
        return None;
    }
    let path = Path::new(rest);
    if path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn content_type_for(path: &std::path::Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "woff2" => "font/woff2",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_traversal_forms() {
        assert!(sanitize("../Cargo.toml").is_none());
        assert!(sanitize("a/../../b").is_none());
        assert!(sanitize("/etc/passwd").is_none());
        assert!(sanitize("a\\..\\b").is_none());
        assert!(sanitize("").is_none());
        assert_eq!(
            sanitize("panels/acme.js"),
            Some(PathBuf::from("panels/acme.js"))
        );
    }

    #[test]
    fn builtin_panel_ids_are_stable() {
        let ids: Vec<String> = builtin_panels()
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|p| p["id"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(
            ids,
            [
                "connections",
                "keys",
                "models",
                "aliases",
                "combos",
                "usage",
                "status"
            ]
        );
    }
}
