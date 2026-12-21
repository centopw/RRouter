use axum::extract::Request;
use axum::http::header::{Entry, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;

const BASE: [(&str, &str); 4] = [
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
    ("referrer-policy", "no-referrer"),
    (
        "permissions-policy",
        "camera=(), microphone=(), geolocation=()",
    ),
];

const CSP_HEADER: &str = "content-security-policy";

pub const END_USER_HEADER: &str = "x-rrouter-user";
pub const TAG_HEADER: &str = "x-rrouter-tag";

const MAX_ATTRIBUTION_CHARS: usize = 256;

pub fn attribution(headers: Option<&HeaderMap>) -> (Option<String>, Option<String>) {
    let Some(headers) = headers else {
        return (None, None);
    };
    (
        attribution_value(headers, END_USER_HEADER),
        attribution_value(headers, TAG_HEADER),
    )
}

fn attribution_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let value = headers.get(name)?.to_str().ok()?.trim();
    if value.is_empty() {
        return None;
    }
    if value.chars().count() > MAX_ATTRIBUTION_CHARS {
        return None;
    }
    if value.chars().any(char::is_control) {
        return None;
    }
    Some(value.to_string())
}

const MAX_SESSION_CHARS: usize = 256;

pub(crate) fn session_value(headers: Option<&HeaderMap>, name: &str) -> Option<String> {
    let value = headers?.get(name)?.to_str().ok()?.trim();
    if value.is_empty() || value.len() > MAX_SESSION_CHARS {
        return None;
    }
    Some(value.to_string())
}

pub(crate) fn session_id_of(headers: Option<&HeaderMap>) -> Option<String> {
    const NAMES: [&str; 4] = [
        "x-opencode-session",
        "x-session-id",
        "x-claude-code-session-id",
        "session-id",
    ];
    NAMES.iter().find_map(|name| session_value(headers, name))
}

pub const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
img-src 'self' data: https:; font-src 'self' data:; connect-src 'self'; \
frame-src 'self' https:; frame-ancestors 'none'; base-uri 'self'; form-action 'self'";

pub async fn harden(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let html = is_html(res.headers());
    let headers = res.headers_mut();
    for (name, value) in BASE {
        if let Entry::Vacant(slot) = headers.entry(name) {
            slot.insert(HeaderValue::from_static(value));
        }
    }
    if html {
        if let Entry::Vacant(slot) = headers.entry(CSP_HEADER) {
            slot.insert(HeaderValue::from_static(CSP));
        }
    }
    res
}

fn is_html(headers: &HeaderMap) -> bool {
    let Some(value) = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let bytes = value.as_bytes();
    let media_type = bytes.split(|b| *b == b';').next().unwrap_or(bytes);
    media_type.trim_ascii().eq_ignore_ascii_case(b"text/html")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(*name, HeaderValue::from_str(value).expect("header"));
        }
        map
    }

    #[test]
    fn attribution_reads_and_trims_both_headers() {
        let map = headers(&[("x-rrouter-user", " alice "), ("x-rrouter-tag", "billing")]);
        assert_eq!(
            attribution(Some(&map)),
            (Some("alice".to_string()), Some("billing".to_string()))
        );
    }

    #[test]
    fn attribution_drops_empty_over_long_and_control_values() {
        let long = "t".repeat(MAX_ATTRIBUTION_CHARS + 1);
        let map = headers(&[("x-rrouter-user", "   "), ("x-rrouter-tag", &long)]);
        assert_eq!(attribution(Some(&map)), (None, None));
        assert_eq!(
            attribution_value(&headers(&[("x-rrouter-user", "a\tb")]), END_USER_HEADER),
            None
        );
    }

    #[test]
    fn attribution_absent_headers_are_none() {
        assert_eq!(attribution(None), (None, None));
        assert_eq!(attribution(Some(&HeaderMap::new())), (None, None));
    }
}
