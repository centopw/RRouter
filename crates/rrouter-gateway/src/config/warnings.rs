use std::path::Path;

#[cfg(not(feature = "otel"))]
use crate::DOCS_BASE_URL;

use super::settings::Config;

pub fn warnings(config: &Config) -> Vec<String> {
    let mut warnings = Vec::new();
    if let Some(problem) = rrouter_auth::signin::dashboard_url_problem() {
        warnings.push(problem);
    }
    if let Some(problem) = crate::models_registry::interval_problem() {
        warnings.push(problem);
    }
    if let Some(problem) = rrouter_store::read_pool_size_problem() {
        warnings.push(problem);
    }
    if let Some(problem) = crate::updates::deployment_problem() {
        warnings.push(problem);
    }
    if let Some(problem) = crate::egress::pool_problem() {
        warnings.push(problem);
    }
    warnings.extend(otel_warnings());
    warnings.extend(cors_warnings(&config.cors_origins));
    warnings.extend(static_dir_warnings(config.static_dir.as_deref()));
    warnings
}

#[cfg(not(feature = "otel"))]
fn otel_warnings() -> Vec<String> {
    let set: Vec<&str> = [
        "RROUTER_OTEL_ENDPOINT",
        "RROUTER_OTEL_SAMPLE_RATIO",
        "RROUTER_OTEL_SERVICE_NAME",
    ]
    .into_iter()
    .filter(|name| std::env::var(name).is_ok_and(|value| !value.trim().is_empty()))
    .collect();
    if set.is_empty() {
        return Vec::new();
    }
    let verb = if set.len() == 1 { "has" } else { "have" };
    vec![format!(
        "{} {verb} no effect: this build has no OpenTelemetry export, because it was built \
         without the `otel` cargo feature; build with `--features otel` to export traces, see \
         {DOCS_BASE_URL}/TELEMETRY.md",
        set.join(", ")
    )]
}

#[cfg(feature = "otel")]
fn otel_warnings() -> Vec<String> {
    Vec::new()
}

fn cors_warnings(origins: &[String]) -> Vec<String> {
    origins
        .iter()
        .enumerate()
        .filter_map(|(index, origin)| cors_problem(index + 1, origin))
        .collect()
}

pub(super) fn cors_problem(position: usize, entry: &str) -> Option<String> {
    if browser_origin(entry) {
        return None;
    }
    Some(format!(
        "RROUTER_CORS_ORIGINS entry {position} is not a browser origin; a browser sends only \
         the lowercase scheme://host[:port] with no path, query, fragment, credentials or \
         default port, or the literal null, and the comparison is exact, so this entry never \
         matches and the browser blocks the cross-origin request; example: https://example.com"
    ))
}

fn browser_origin(entry: &str) -> bool {
    if entry == "null" {
        return true;
    }
    let Ok(url) = reqwest::Url::parse(entry) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return false;
    }
    let mut normalized = url.origin().ascii_serialization();
    normalized.push_str(url.path().trim_end_matches('/'));
    normalized == entry
}

pub(super) fn static_dir_warnings(dir: Option<&Path>) -> Vec<String> {
    let Some(dir) = dir else {
        return Vec::new();
    };
    if !dir.is_dir() {
        return vec![format!(
            "RROUTER_STATIC_DIR={} does not exist or is not a directory; requests under /ext/ \
             return 404; example: /srv/rrouter/static",
            dir.display()
        )];
    }
    if !dir.join("index.html").is_file() {
        return vec![format!(
            "RROUTER_STATIC_DIR={} holds no index.html; a request for /ext/index.html returns \
             404; example: /srv/rrouter/static",
            dir.display()
        )];
    }
    Vec::new()
}
