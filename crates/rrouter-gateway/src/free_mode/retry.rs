use rrouter_auth::Credentials;
use rrouter_router::free_mode::LimitKind;
use serde_json::Value;
use std::time::Duration;

pub(super) fn scrub(text: &str, creds: &Credentials) -> String {
    let mut out = text.to_string();
    for secret in [
        creds.api_key.as_deref(),
        creds.access_token.as_deref(),
        creds.refresh_token.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if !secret.is_empty() {
            out = out.replace(secret, "***");
        }
    }
    out.chars().take(200).collect()
}

pub fn is_free_usage_limit_error(status: u16, body: &str) -> bool {
    if status != 429 {
        return false;
    }
    if body.contains("FreeUsageLimitError") {
        return true;
    }
    if body.to_ascii_lowercase().contains("free usage limit") {
        return true;
    }
    if body
        .to_ascii_lowercase()
        .contains("rate limit exceeded: free-models-per-")
    {
        return true;
    }
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    let Some(metadata) = value.pointer("/error/metadata") else {
        return false;
    };
    if metadata
        .get("provider_name")
        .and_then(Value::as_str)
        .is_some_and(|name| !name.trim().is_empty())
        || metadata.get("raw").is_some_and(|raw| !raw.is_null())
    {
        return false;
    }
    matches!(
        metadata.get("error_type").and_then(Value::as_str),
        Some("rate_limit_exceeded" | "free_models_per_day" | "free_models_per_minute")
    )
}

pub fn is_daily_exhaustion(status: u16, body: &str) -> bool {
    if status != 429 && status != 413 {
        return false;
    }
    let lower = body.to_ascii_lowercase();
    if [
        "per day",
        "per-day",
        "daily",
        "requests/day",
        "tokens/day",
        "quota exceeded for the day",
        "free-models-per-day",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return true;
    }
    has_ascii_word(&lower, "rpd") || has_ascii_word(&lower, "tpd")
}

fn is_ascii_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn has_ascii_word(haystack: &str, word: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(word) {
        let pos = start + rel;
        let end = pos + word.len();
        let left_ok = pos == 0 || !is_ascii_word_byte(bytes[pos - 1]);
        let right_ok = end == bytes.len() || !is_ascii_word_byte(bytes[end]);
        if left_ok && right_ok {
            return true;
        }
        start = pos + 1;
    }
    false
}

pub fn free_cooldown_duration(
    status: u16,
    retry_after: Option<u64>,
    body: &str,
    now_unix: i64,
) -> Duration {
    if is_daily_exhaustion(status, body) {
        return daily_park_duration(retry_after, body, now_unix);
    }
    let secs = free_tier_cooldown_secs(retry_after, body, now_unix)
        .or_else(|| retry_hint_from_body(body))
        .unwrap_or(300)
        .clamp(30, 3600);
    Duration::from_secs(secs)
}

pub fn daily_park_duration(retry_after: Option<u64>, body: &str, now_unix: i64) -> Duration {
    let secs = free_tier_cooldown_secs(retry_after, body, now_unix)
        .or_else(|| retry_hint_from_body(body))
        .unwrap_or_else(|| {
            rrouter_router::free_mode::seconds_until_utc_midnight(now_unix.max(0) as u64)
        })
        .clamp(30, MAX_RETRY_HINT_SECS);
    Duration::from_secs(secs)
}

pub fn parse_retry_after_secs(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let raw = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(secs);
    }
    raw.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v.ceil() as u64)
}

const MAX_RETRY_HINT_SECS: u64 = 86_400;

pub fn retry_hint(headers: &reqwest::header::HeaderMap, body: &str) -> Option<u64> {
    if let Some(secs) = retry_after_header_secs(headers) {
        return Some(secs.min(MAX_RETRY_HINT_SECS));
    }
    retry_hint_from_body(body)
}

pub fn retry_hint_from_body(body: &str) -> Option<u64> {
    if let Some(secs) = body_retry_after(body) {
        return Some(secs.min(MAX_RETRY_HINT_SECS));
    }
    prose_retry_after(body).map(|secs| secs.min(MAX_RETRY_HINT_SECS))
}

pub fn retry_after_header_secs(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    retry_after_header_secs_at(headers, jiff::Timestamp::now())
        .map(|secs| secs.min(MAX_RETRY_HINT_SECS))
}

fn retry_after_header_secs_at(
    headers: &reqwest::header::HeaderMap,
    now: jiff::Timestamp,
) -> Option<u64> {
    let raw = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(secs);
    }
    if let Ok(frac) = raw.parse::<f64>() {
        if frac.is_finite() && frac >= 0.0 {
            return Some(frac.ceil() as u64);
        }
    }
    let when = jiff::fmt::rfc2822::parse(raw).ok()?.timestamp();
    let wait = when.as_second() - now.as_second();
    (wait > 0).then_some(wait as u64)
}

fn body_retry_after(body: &str) -> Option<u64> {
    let value: Value = serde_json::from_str(body).ok()?;
    const KEYS: &[&str] = &[
        "retryDelay",
        "retry_after",
        "retryAfterSeconds",
        "retry_after_seconds",
        "resets_in_seconds",
    ];
    let mut stack = vec![(&value, 0usize)];
    let mut visited = 0usize;
    while let Some((node, depth)) = stack.pop() {
        if depth > 8 || visited >= 256 {
            continue;
        }
        visited += 1;
        match node {
            Value::Object(map) => {
                for key in KEYS {
                    if let Some(hit) = map.get(*key).and_then(parse_seconds_value) {
                        return Some(hit);
                    }
                }
                for child in map.values() {
                    stack.push((child, depth + 1));
                }
            }
            Value::Array(items) => {
                for item in items {
                    stack.push((item, depth + 1));
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_seconds_value(value: &Value) -> Option<u64> {
    if let Some(n) = value.as_u64() {
        return Some(n);
    }
    if let Some(n) = value.as_f64() {
        if n.is_finite() && n >= 0.0 {
            return Some(n.ceil() as u64);
        }
        return None;
    }
    let raw = value.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(secs);
    }
    if let Ok(frac) = raw.parse::<f64>() {
        if frac.is_finite() && frac >= 0.0 {
            return Some(frac.ceil() as u64);
        }
    }
    parse_duration_secs_exact(raw)
}

fn prose_retry_after(body: &str) -> Option<u64> {
    let lower = body.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut best: Option<u64> = None;
    for needle in ["try again in", "retry again in", "retry in", "retry after"] {
        let mut start = 0;
        while let Some(rel) = lower[start..].find(needle) {
            let pos = start + rel;
            let end = pos + needle.len();
            start = pos + 1;
            if pos > 0 && is_ascii_word_byte(bytes[pos - 1]) {
                continue;
            }
            let after = &lower[end..];
            let Some(first) = after.chars().next() else {
                continue;
            };
            if !matches!(first, ' ' | '\t' | ':') {
                continue;
            }
            let after = after.trim_start_matches([' ', '\t', ':']);
            let Some((secs, _)) = parse_leading_duration_secs(after) else {
                continue;
            };
            best = Some(best.map_or(secs, |b| b.min(secs)));
        }
    }
    best
}

fn parse_duration_secs_exact(s: &str) -> Option<u64> {
    let lower = s.trim().to_ascii_lowercase();
    let (secs, rest) = parse_leading_duration_secs(&lower)?;
    rest.trim().is_empty().then_some(secs)
}

fn parse_leading_duration_secs(s: &str) -> Option<(u64, &str)> {
    let mut rest = s.trim_start_matches([' ', '\t']);
    let mut total_secs = 0.0_f64;
    let mut parts = 0usize;

    loop {
        let candidate = if parts == 0 {
            rest
        } else {
            rest.trim_start_matches([' ', '\t'])
        };
        let Some((part_secs, next)) = parse_single_duration_component(candidate) else {
            break;
        };
        total_secs += part_secs;
        parts += 1;
        rest = next;
    }

    if parts == 0 || !total_secs.is_finite() || total_secs <= 0.0 {
        return None;
    }
    Some(((total_secs.ceil() as u64).max(1), rest))
}

fn parse_single_duration_component(s: &str) -> Option<(f64, &str)> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 {
        return None;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        let frac_start = i + 1;
        let mut j = frac_start;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j == frac_start {
            return None;
        }
        i = j;
    }
    let num: f64 = s[..i].parse().ok()?;
    if !num.is_finite() || num < 0.0 {
        return None;
    }
    let after_num = s[i..].trim_start_matches([' ', '\t']);
    const UNITS: &[(&str, f64)] = &[
        ("milliseconds", 0.001),
        ("millisecond", 0.001),
        ("msecs", 0.001),
        ("msec", 0.001),
        ("ms", 0.001),
        ("seconds", 1.0),
        ("second", 1.0),
        ("secs", 1.0),
        ("sec", 1.0),
        ("s", 1.0),
        ("minutes", 60.0),
        ("minute", 60.0),
        ("mins", 60.0),
        ("min", 60.0),
        ("m", 60.0),
        ("hours", 3600.0),
        ("hour", 3600.0),
        ("hrs", 3600.0),
        ("hr", 3600.0),
        ("h", 3600.0),
        ("days", 86_400.0),
        ("day", 86_400.0),
        ("d", 86_400.0),
    ];
    for &(unit, mult) in UNITS {
        if let Some(tail) = after_num.strip_prefix(unit) {
            if tail.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
                continue;
            }
            return Some((num * mult, tail));
        }
    }
    None
}

pub fn learn_limit_from_error(body: &str) -> Option<(LimitKind, u64)> {
    let lower = body.to_ascii_lowercase();
    let units: &[(&str, LimitKind, bool)] = &[
        ("requests per minute", LimitKind::RequestsPerMinute, false),
        ("requests/minute", LimitKind::RequestsPerMinute, false),
        ("request per minute", LimitKind::RequestsPerMinute, false),
        ("requests per day", LimitKind::RequestsPerDay, false),
        ("requests/day", LimitKind::RequestsPerDay, false),
        ("request per day", LimitKind::RequestsPerDay, false),
        ("tokens per minute", LimitKind::TokensPerMinute, false),
        ("tokens/minute", LimitKind::TokensPerMinute, false),
        ("tokens per day", LimitKind::TokensPerDay, false),
        ("tokens/day", LimitKind::TokensPerDay, false),
        ("tpm", LimitKind::TokensPerMinute, true),
        ("rpm", LimitKind::RequestsPerMinute, true),
        ("tpd", LimitKind::TokensPerDay, true),
        ("rpd", LimitKind::RequestsPerDay, true),
    ];
    for &(unit, kind, word_bounded) in units {
        let Some(idx) = find_unit(&lower, unit, word_bounded) else {
            continue;
        };
        let before = &lower[..idx];
        if let Some(n) = trailing_number(before).filter(|&n| n > 0) {
            return Some((kind, n));
        }
        let after = &lower[idx + unit.len()..];
        let after_clean = after.trim_start_matches([' ', '\t', ':', '=', ')']);
        if let Some(n) = leading_number(after_clean).filter(|&n| n > 0) {
            return Some((kind, n));
        }
        let window_after: String = after.chars().take(48).collect();
        if let Some(lim_pos) = window_after.find("limit") {
            let after_limit =
                window_after[lim_pos + "limit".len()..].trim_start_matches([' ', '\t', ':', '=']);
            if let Some(n) = leading_number(after_limit).filter(|&n| n > 0) {
                return Some((kind, n));
            }
        }
    }
    None
}

fn find_unit(haystack: &str, unit: &str, word_bounded: bool) -> Option<usize> {
    if !word_bounded {
        return haystack.find(unit);
    }
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(unit) {
        let pos = start + rel;
        let end = pos + unit.len();
        let left_ok = pos == 0 || !is_ascii_word_byte(bytes[pos - 1]);
        let right_ok = end == bytes.len() || !is_ascii_word_byte(bytes[end]);
        if left_ok && right_ok {
            return Some(pos);
        }
        start = pos + 1;
    }
    None
}

fn trailing_number(s: &str) -> Option<u64> {
    let digits: String = s
        .trim_end()
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit() || *c == ',')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .filter(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

fn leading_number(s: &str) -> Option<u64> {
    let t = s.trim_start();
    let digits: String = t
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ',')
        .filter(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

pub fn free_tier_cooldown_secs(retry_after: Option<u64>, body: &str, now_unix: i64) -> Option<u64> {
    if let Some(secs) = retry_after {
        return Some(secs);
    }
    let value: Value = serde_json::from_str(body).ok()?;
    let reset_val = value.pointer("/error/metadata/headers/X-RateLimit-Reset")?;
    let reset_ms = reset_val.as_i64().or_else(|| {
        reset_val
            .as_str()
            .and_then(|s| s.trim().parse::<i64>().ok())
    })?;
    let reset = reset_ms / 1000;
    if reset <= now_unix {
        return None;
    }
    Some((reset - now_unix) as u64)
}

pub fn extract_provider_error_message(body: &str, creds: Option<&Credentials>) -> String {
    let extracted = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            openrouter_inner_message(&v)
                .or_else(|| v.pointer("/error/message").cloned())
                .or_else(|| v.get("message").cloned())
        })
        .and_then(|s| s.as_str().map(str::to_string))
        .unwrap_or_else(|| body.trim().to_string());
    let cleaned = match creds {
        Some(c) => scrub(&extracted, c),
        None => extracted,
    };
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "upstream returned an empty error body".to_string()
    } else {
        trimmed.chars().take(240).collect()
    }
}

fn openrouter_inner_message(value: &Value) -> Option<Value> {
    let metadata = value.pointer("/error/metadata")?;
    let raw = metadata.get("raw")?;
    match raw {
        Value::String(text) => {
            if let Ok(inner) = serde_json::from_str::<Value>(text) {
                if let Some(message) = inner
                    .pointer("/error/message")
                    .or_else(|| inner.get("message"))
                    .cloned()
                {
                    if message.as_str().is_some_and(|s| !s.trim().is_empty()) {
                        return Some(message);
                    }
                }
            }
            if text.trim().is_empty() {
                None
            } else {
                Some(Value::String(text.trim().to_string()))
            }
        }
        Value::Object(_) => raw
            .pointer("/error/message")
            .or_else(|| raw.get("message"))
            .cloned(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rrouter_router::free_mode::LimitKind;
    use std::time::Duration;

    #[test]
    fn free_usage_limit_error_is_only_the_ip_wide_429() {
        let body = r#"{"type":"error","error":{"type":"FreeUsageLimitError","message":"Free usage limit reached."}}"#;
        assert!(is_free_usage_limit_error(429, body));
        assert!(is_free_usage_limit_error(429, "free usage limit reached"));
        assert!(!is_free_usage_limit_error(429, "too many requests"));
        assert!(!is_free_usage_limit_error(401, body));
        assert!(!is_free_usage_limit_error(200, body));
    }

    #[test]
    fn openrouter_free_tier_cap_cools_the_provider_but_provider_429_does_not() {
        let platform_day = r#"{"error":{"message":"Rate limit exceeded: free-models-per-day. Add 10 credits to unlock 1000 free model requests per day","code":429,"metadata":{"headers":{"X-RateLimit-Limit":"50","X-RateLimit-Remaining":"0","X-RateLimit-Reset":"1741305600000"},"provider_name":null}}}"#;
        assert!(is_free_usage_limit_error(429, platform_day));

        let platform_min = r#"{"error":{"message":"Rate limit exceeded: free-models-per-min","code":429,"metadata":{"provider_name":null}}}"#;
        assert!(is_free_usage_limit_error(429, platform_min));

        let provider = r#"{"error":{"code":429,"message":"Provider returned error","metadata":{"provider_name":"Google AI Studio","raw":"google/gemma-3-27b-it:free is temporarily rate-limited upstream"}}}"#;
        assert!(
            !is_free_usage_limit_error(429, provider),
            "an upstream provider 429 is per-model, not a platform cap"
        );

        assert!(!is_free_usage_limit_error(
            429,
            r#"{"error":{"code":429,"message":"too many requests"}}"#
        ));
    }

    #[test]
    fn extract_message_unwraps_openrouter_metadata_raw() {
        let json_raw = r#"{"error":{"code":429,"message":"Provider returned error","metadata":{"raw":"{\"error\":{\"message\":\"Resource exhausted: gemini rate limit\"}}","provider_name":"Google"}}}"#;
        let msg = extract_provider_error_message(json_raw, None);
        assert_eq!(msg, "Resource exhausted: gemini rate limit");

        let plain_raw = r#"{"error":{"code":429,"message":"Provider returned error","metadata":{"raw":"google/gemma-3-27b-it:free is temporarily rate-limited upstream. Please retry shortly, or add your own key to accumulate your rate limits: https://openrouter.ai/settings/integrations","provider_name":"Google AI Studio"}}}"#;
        let msg = extract_provider_error_message(plain_raw, None);
        assert!(
            msg.starts_with("google/gemma-3-27b-it:free is temporarily rate-limited"),
            "plain-text raw must surface verbatim, got {msg:?}"
        );

        let plain = r#"{"error":{"code":429,"message":"Provider returned error"}}"#;
        assert_eq!(
            extract_provider_error_message(plain, None),
            "Provider returned error"
        );

        let anthropic = r#"{"type":"error","error":{"message":"rate_limit_error"}}"#;
        assert_eq!(
            extract_provider_error_message(anthropic, None),
            "rate_limit_error"
        );
    }

    #[test]
    fn retry_after_parses_seconds_and_ignores_dates() {
        let mut h = reqwest::header::HeaderMap::new();
        h.insert(reqwest::header::RETRY_AFTER, "61".parse().unwrap());
        assert_eq!(parse_retry_after_secs(&h), Some(61));

        h.insert(reqwest::header::RETRY_AFTER, "0.5".parse().unwrap());
        assert_eq!(parse_retry_after_secs(&h), Some(1), "ceil of 0.5");

        h.insert(
            reqwest::header::RETRY_AFTER,
            "Wed, 21 Oct 2026 07:28:00 GMT".parse().unwrap(),
        );
        assert_eq!(parse_retry_after_secs(&h), None);

        let empty = reqwest::header::HeaderMap::new();
        assert_eq!(parse_retry_after_secs(&empty), None);
    }

    #[test]
    fn free_tier_cooldown_secs_prefers_header_then_rate_limit_reset() {
        assert_eq!(
            free_tier_cooldown_secs(Some(90), "{}", 1_700_000_000),
            Some(90),
            "Retry-After wins"
        );

        let body = r#"{"error":{"code":429,"message":"Rate limit exceeded: free-models-per-day","metadata":{"headers":{"X-RateLimit-Reset":"1700001000000"},"provider_name":null}}}"#;
        let now = 1_700_000_000;
        assert_eq!(
            free_tier_cooldown_secs(None, body, now),
            Some(1000),
            "1000 s until the epoch-ms reset"
        );

        let numeric = r#"{"error":{"code":429,"message":"Rate limit exceeded: free-models-per-day","metadata":{"headers":{"X-RateLimit-Reset":1700020000000},"provider_name":null}}}"#;
        assert_eq!(
            free_tier_cooldown_secs(None, numeric, now),
            Some(20_000),
            "numeric epoch-ms reset"
        );
        assert_eq!(
            free_cooldown_duration(429, None, numeric, now),
            Duration::from_secs(20_000)
        );
        let transient = r#"{"error":{"code":429,"message":"Rate limit exceeded: free-models-per-min","metadata":{"headers":{"X-RateLimit-Reset":1700020000000},"provider_name":null}}}"#;
        assert_eq!(
            free_cooldown_duration(429, None, transient, now),
            Duration::from_secs(3600)
        );

        assert_eq!(free_tier_cooldown_secs(None, body, 1_700_002_000), None);
    }

    #[test]
    fn retry_hint_reads_header_then_body_then_prose() {
        let mut h = reqwest::header::HeaderMap::new();
        h.insert(reqwest::header::RETRY_AFTER, "61".parse().unwrap());
        assert_eq!(retry_hint(&h, "{}"), Some(61), "integer header wins");

        let mut date_h = reqwest::header::HeaderMap::new();
        date_h.insert(
            reqwest::header::RETRY_AFTER,
            "Wed, 21 Oct 2026 07:28:00 GMT".parse().unwrap(),
        );
        let one_min_before = jiff::fmt::rfc2822::parse("Wed, 21 Oct 2026 07:27:00 GMT")
            .unwrap()
            .timestamp();
        assert_eq!(
            retry_after_header_secs_at(&date_h, one_min_before),
            Some(60),
            "HTTP-date Retry-After"
        );

        let empty = reqwest::header::HeaderMap::new();
        let json_body = r#"{"error":{"message":"slow down","retry_after": 30}}"#;
        assert_eq!(retry_hint(&empty, json_body), Some(30), "body field");
        let codex = r#"{"detail":{"type":"usage_limit_reached","message":"The usage limit has been reached","plan_type":"team","resets_at":1765000000,"resets_in_seconds":1366}}"#;
        assert_eq!(
            retry_hint(&empty, codex),
            Some(1366),
            "Codex resets_in_seconds"
        );

        let gemini = r#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"exhausted","a":1,"b":2,"c":3,"d":4,"e":5,"f":6,"g":7,"h":8,"details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"45s"}]}}"#;
        assert_eq!(retry_hint(&empty, gemini), Some(45), "Gemini RetryInfo 45s");
        let gemini_frac = r#"{"error":{"details":[{"retryDelay":"1.5s"}]}}"#;
        assert_eq!(
            retry_hint(&empty, gemini_frac),
            Some(2),
            "Gemini RetryInfo 1.5s"
        );
        let gemini_ms = r#"{"error":{"details":[{"retryDelay":"500ms"}]}}"#;
        assert_eq!(
            retry_hint(&empty, gemini_ms),
            Some(1),
            "Gemini RetryInfo 500ms"
        );

        assert_eq!(
            retry_hint(&empty, "Please try again in 640ms."),
            Some(1),
            "640ms rounds up to 1s, NOT 640 minutes"
        );
        assert_eq!(
            retry_hint(&empty, "Please try again in 20ms."),
            Some(1),
            "20ms rounds up to 1s, NOT 20 minutes"
        );
        assert_eq!(
            retry_hint(&empty, "Please try again in 2.04s."),
            Some(3),
            "fractional seconds ceil"
        );
        assert_eq!(
            retry_hint(&empty, "Please try again in 7m30.144s."),
            Some(451),
            "compound 7m30.144s = 450.144s -> 451s"
        );
        assert_eq!(
            retry_hint(&empty, "Please try again in 1 hour."),
            Some(3600),
            "spaced long unit"
        );
        assert_eq!(
            retry_hint(&empty, "rate limited, try again in 30s"),
            Some(30),
            "prose seconds"
        );
        assert_eq!(
            retry_hint(&empty, "please retry in 2m"),
            Some(120),
            "prose minutes"
        );
        assert_eq!(
            retry_hint(&empty, "retry after 45 seconds"),
            Some(45),
            "retry after seconds"
        );

        assert_eq!(
            retry_hint(&empty, "the request may contain 5m tokens"),
            None,
            "contain 5m tokens must not match"
        );
        assert_eq!(
            retry_hint(&empty, "error occurred within 5m of startup"),
            None,
            "within 5m must not match"
        );
        assert_eq!(
            retry_hint(&empty, "retry into 5m buffer"),
            None,
            "retry into must not match"
        );

        let mut big = reqwest::header::HeaderMap::new();
        big.insert(reqwest::header::RETRY_AFTER, "999999".parse().unwrap());
        assert_eq!(retry_hint(&big, "{}"), Some(86_400), "clamped");
    }

    #[test]
    fn learn_limit_reads_provider_limit_prose() {
        let groq_rpm =
            "Rate limit reached for model in organization. Limit 30000 requests per minute.";
        assert_eq!(
            learn_limit_from_error(groq_rpm),
            Some((LimitKind::RequestsPerMinute, 30000))
        );

        let groq_real_tpm = "Rate limit reached for model `llama-3.3-70b-versatile` in organization `org_1` on tokens per minute (TPM): Limit 12000, Used 11500, Requested 1000. Please try again in 2.5s.";
        assert_eq!(
            learn_limit_from_error(groq_real_tpm),
            Some((LimitKind::TokensPerMinute, 12000))
        );

        let daily = "quota exceeded for the day: 50 requests per day";
        assert_eq!(
            learn_limit_from_error(daily),
            Some((LimitKind::RequestsPerDay, 50))
        );

        let tpm = "Limit 12,000 tokens per minute reached";
        assert_eq!(
            learn_limit_from_error(tpm),
            Some((LimitKind::TokensPerMinute, 12000))
        );

        assert_eq!(learn_limit_from_error("something went wrong"), None);
        assert_eq!(learn_limit_from_error("httpmodel limit 500"), None);
    }

    #[test]
    fn is_daily_exhaustion_distinguishes_daily_from_transient() {
        assert!(is_daily_exhaustion(
            429,
            "Rate limit exceeded: free-models-per-day"
        ));
        assert!(is_daily_exhaustion(
            429,
            "Quota exceeded for quota metric 'Generate Content API requests per day'"
        ));
        assert!(is_daily_exhaustion(413, "Exceeded model TPD limit"));
        assert!(!is_daily_exhaustion(
            429,
            "Rate limit exceeded: free-models-per-min"
        ));
        assert!(!is_daily_exhaustion(200, "requests per day"));
    }
}
