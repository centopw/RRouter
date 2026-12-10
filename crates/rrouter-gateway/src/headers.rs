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
