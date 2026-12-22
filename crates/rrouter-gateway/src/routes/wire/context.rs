use std::sync::Arc;

use axum::extract::{Path, Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rrouter_core::Error;
use uuid::Uuid;

use super::with_request_id;
use crate::routes::query_param;
use crate::state::dialect_of;
use crate::{error, AppState};

const PAGE_BYTES: usize = 3500;

const NOTE_RESERVE: usize = 160;

const QUERY_CHARS: usize = 256;

pub(super) async fn get(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    let inbound = dialect_of(req.uri());
    let request_id = Uuid::new_v4();
    let Some(id) = context_id(&id) else {
        return with_request_id(
            error::error_response(
                inbound,
                &Error::BadRequest("context id must be 32 lowercase hex characters".to_string()),
            ),
            request_id,
        );
    };
    let caller = match state.authenticate(&headers).await {
        Ok(caller) => caller,
        Err(err) => return with_request_id(error::error_response(inbound, &err), request_id),
    };
    let query = req.uri().query().unwrap_or_default();
    let response = match state.rtk_watermarks.cut_text(caller.key_id(), id) {
        None => error::error_response(
            inbound,
            &Error::NotFound(
                "no held text for this id with this key; it expired or never existed — re-run the tool with a narrower filter or range".to_string(),
            ),
        ),
        Some(text) => match page(&text, query) {
            Ok(body) => text_response(body),
            Err(message) => error::error_response(inbound, &Error::BadRequest(message)),
        },
    };
    with_request_id(response, request_id)
}

fn context_id(raw: &str) -> Option<&str> {
    let hex = raw.len() == 32
        && raw
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    hex.then_some(raw)
}

fn text_response(body: String) -> Response {
    (
        StatusCode::OK,
        [
            (CONTENT_TYPE, "text/plain; charset=utf-8"),
            (CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

fn page(text: &str, query: &str) -> Result<String, String> {
    if let Some(q) = query_param(query, "q") {
        let q: String = q.chars().take(QUERY_CHARS).collect();
        let q = one_line(q.trim());
        if !q.is_empty() {
            return Ok(matches_page(text, &q));
        }
    }
    let line = number(query, "offset")?.unwrap_or(1);
    let col = number(query, "col")?.unwrap_or(0);
    offset_page(text, line, col)
}

fn number(query: &str, key: &str) -> Result<Option<usize>, String> {
    match query_param(query, key) {
        None => Ok(None),
        Some(raw) => raw
            .trim()
            .parse()
            .map(Some)
            .map_err(|_| format!("{key} must be a whole number, got \"{}\"", one_line(&raw))),
    }
}

fn header_bytes(text_len: usize) -> usize {
    let digits = text_len.to_string().len();
    "[lines -]\n".len() + 2 * digits
}

fn matches_page(text: &str, q: &str) -> String {
    let spans = rrouter_rtk::ranked_spans(text, q);
    if spans.is_empty() {
        return format!(
            "No match for \"{q}\" in this text. Try ?offset=1 to read it line by line.\n"
        );
    }
    let header = header_bytes(text.len());
    let picked = pick_spans(spans, header);
    render_matches(text, &picked)
}

fn pick_spans(spans: Vec<(usize, usize)>, header: usize) -> Vec<(usize, usize)> {
    let mut picked: Vec<(usize, usize)> = Vec::new();
    let mut used = 0;
    for (start, end) in spans {
        if PAGE_BYTES - used < header + 1 {
            break;
        }
        let cost = header + (end - start) + 1;
        if used + cost > PAGE_BYTES {
            continue;
        }
        used += cost;
        picked.push((start, end));
    }
    picked.sort_unstable();
    picked
}

fn render_matches(text: &str, picked: &[(usize, usize)]) -> String {
    let mut out = String::with_capacity(PAGE_BYTES);
    let mut lines = 0;
    let mut at = 0;
    for (start, end) in picked {
        lines += text[at..*start]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count();
        let first = lines + 1;
        lines += text[*start..*end]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count();
        let last = if text[..*end].ends_with('\n') {
            lines
        } else {
            lines + 1
        };
        at = *end;
        out.push_str(&format!("[lines {first}-{last}]\n"));
        out.push_str(&text[*start..*end]);
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

fn offset_page(text: &str, line: usize, col: usize) -> Result<String, String> {
    let total = total_lines(text);
    if line == 0 || line > total {
        return Err(format!(
            "offset {line} is past the end: this text has {total} lines"
        ));
    }
    let mut line_start = line_start(text, line);
    let mut start = line_start
        .checked_add(col)
        .filter(|at| *at <= text.len())
        .ok_or_else(|| format!("col {col} is past the end of line {line}"))?;
    if !text.is_char_boundary(start) {
        return Err(format!(
            "col {col} is not a byte position inside line {line}"
        ));
    }
    let mut current = line;
    while current < total && start >= line_break(text, line_start) {
        line_start = line_break(text, line_start);
        current += 1;
    }
    if start >= text.len() {
        return Err(format!(
            "offset {line} col {col} is past the end of the text"
        ));
    }
    let first = current;
    let mut last = current;
    let capacity = PAGE_BYTES - NOTE_RESERVE;
    let mut out = String::with_capacity(PAGE_BYTES);
    let mut next: Option<(usize, usize)> = None;
    while start < text.len() {
        let end = line_break(text, start);
        let segment = &text[start..end];
        let room = capacity - out.len();
        if segment.len() <= room {
            out.push_str(segment);
            last = current;
            start = end;
            line_start = end;
            current += 1;
            continue;
        }
        if start == line_start && !out.is_empty() {
            next = Some((current, 0));
            break;
        }
        let take = match segment.floor_char_boundary(room) {
            0 => segment.chars().next().map_or(0, char::len_utf8),
            take => take,
        };
        out.push_str(&segment[..take]);
        next = Some((current, start - line_start + take));
        break;
    }
    if let Some((at, col)) = next {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if col == 0 {
            out.push_str(&format!(
                "[lines {first}-{last} of {total}; next: offset={at}]\n"
            ));
        } else {
            out.push_str(&format!(
                "[lines {first}-{last} of {total}; next: offset={at}&col={col}]\n"
            ));
        }
    }
    Ok(out)
}

fn total_lines(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.bytes().filter(|byte| *byte == b'\n').count() + usize::from(!text.ends_with('\n'))
    }
}

fn line_break(text: &str, from: usize) -> usize {
    text[from..]
        .find('\n')
        .map_or(text.len(), |at| from + at + 1)
}

fn line_start(text: &str, line: usize) -> usize {
    let mut at = 0;
    for _ in 1..line {
        at = line_break(text, at);
    }
    at
}

fn one_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> String {
        (1..=300)
            .map(|i| format!("line {i:03} filler filler filler filler\n"))
            .collect()
    }

    fn next_hint(body: &str) -> Option<(String, bool)> {
        let line = body.lines().last()?;
        let hint = line.strip_prefix("[lines ")?.strip_suffix(']')?;
        let (_, next) = hint.split_once("; next: ")?;
        match next.split_once("&col=") {
            Some((offset, col)) => Some((format!("{offset}&col={col}"), true)),
            None => Some((next.to_string(), false)),
        }
    }

    fn without_hint(body: &str) -> &str {
        let Some((_, mid_line)) = next_hint(body) else {
            return body;
        };
        let line = body.lines().last().expect("hint line");
        let mut end = body.len() - line.len() - 1;
        if mid_line && body.as_bytes().get(end - 1) == Some(&b'\n') {
            end -= 1;
        }
        &body[..end]
    }

    fn follow(text: &str, mut query: String) -> String {
        let mut out = String::new();
        for _ in 0..10_000 {
            let body = page(text, &query).expect("page");
            out.push_str(without_hint(&body));
            match next_hint(&body) {
                Some((next, _)) => query = next,
                None => return out,
            }
        }
        panic!("the hints never reached the end");
    }

    #[test]
    fn the_page_limit_stays_under_the_smallest_context_mode_trigger() {
        assert!(
            PAGE_BYTES < rrouter_rtk::ContextLevel::Aggressive.trigger_bytes(),
            "{PAGE_BYTES} must stay under the aggressive trigger"
        );
    }

    #[test]
    fn following_the_hints_reproduces_the_whole_text() {
        let text = sample();
        assert_eq!(follow(&text, "offset=1".to_string()), text);
    }

    #[test]
    fn following_the_hints_walks_a_single_long_line_by_column() {
        let text = format!("{}\ntail\n", "y".repeat(9_000));
        let walked = follow(&text, "offset=1".to_string());
        assert_eq!(walked.len(), text.len());
        assert_eq!(walked, text);
    }

    #[test]
    fn every_page_stays_inside_the_limit() {
        let text = sample();
        let mut query = "offset=1".to_string();
        for _ in 0..100 {
            let body = page(&text, &query).expect("page");
            assert!(body.len() <= PAGE_BYTES, "{} bytes", body.len());
            let Some((next, _)) = next_hint(&body) else {
                break;
            };
            query = next;
        }
    }

    #[test]
    fn impossible_offsets_and_columns_are_rejected() {
        let text = sample();
        assert!(page(&text, &format!("offset={}", usize::MAX)).is_err());
        assert!(page(&text, &format!("offset=1&col={}", usize::MAX)).is_err());
        assert!(page(&text, "offset=1&col=99999999999999999999999999").is_err());
    }

    #[test]
    fn a_matching_page_over_a_huge_text_builds_headers_only_for_its_spans() {
        let text: String = (0..4096)
            .map(|i| format!("needle {i:05} {}\n", "y".repeat(500)))
            .collect();
        assert!(text.len() >= 2 * 1024 * 1024);
        let spans = rrouter_rtk::ranked_spans(&text, "needle");
        assert!(spans.len() > 3_000, "{} spans", spans.len());
        let picked = pick_spans(spans, header_bytes(text.len()));
        assert!(!picked.is_empty());
        assert!(picked.len() <= 10, "{} spans picked", picked.len());
        let body = page(&text, "q=needle").unwrap();
        assert!(!body.is_empty());
        assert!(body.len() <= PAGE_BYTES, "{} bytes", body.len());
        assert!(body.starts_with("[lines "), "{body}");
    }

    #[test]
    fn a_page_starts_at_the_requested_line_and_column() {
        let text = "alpha\nbeta\ngamma\n";
        assert_eq!(page(text, "offset=2").unwrap(), "beta\ngamma\n");
        assert_eq!(page(text, "offset=2&col=2").unwrap(), "ta\ngamma\n");
        assert!(page(text, "offset=4").is_err());
        assert!(page(text, "offset=0").is_err());
        assert!(page(text, "offset=two").is_err());
    }

    fn chunked() -> String {
        (1..=40)
            .map(|i| {
                let label = if i == 3 || i == 30 {
                    "needle"
                } else {
                    "filler"
                };
                format!("{i:02} {label} {}\n", "x".repeat(490))
            })
            .collect()
    }

    #[test]
    fn query_pages_name_lines_in_document_order() {
        let text = chunked();
        let body = page(&text, "q=needle").unwrap();
        assert!(body.starts_with("[lines 3-3]\n03 needle"), "{body}");
        assert!(body.contains("[lines 30-30]\n30 needle"), "{body}");
        assert!(body.len() <= PAGE_BYTES);
        let body = page(&text, "q=absent").unwrap();
        assert!(body.starts_with("No match for \"absent\""), "{body}");
        assert!(body.contains("?offset=1"), "{body}");
    }

    #[test]
    fn query_wins_over_offset() {
        let text = chunked();
        assert_eq!(
            page(&text, "q=needle&offset=1").unwrap(),
            page(&text, "q=needle").unwrap()
        );
    }

    #[test]
    fn the_query_is_capped_and_flattened() {
        let long = "z".repeat(300);
        let body = page("a\nb\n", &format!("q={long}")).unwrap();
        assert!(
            body.starts_with(&format!("No match for \"{}\"", "z".repeat(QUERY_CHARS))),
            "{body}"
        );
        assert_eq!(body.lines().count(), 1, "{body}");
        let body = page("a\nb\n", "q=needle%0Amore").unwrap();
        assert!(body.starts_with("No match for \"needle more\""), "{body}");
    }

    #[test]
    fn ids_are_thirty_two_lowercase_hex_characters() {
        assert!(context_id("0123456789abcdef0123456789abcdef").is_some());
        assert!(context_id("0123456789ABCDEF0123456789abcdef").is_none());
        assert!(context_id("0123456789abcdef0123456789abcde").is_none());
        assert!(context_id("0123456789abcdef0123456789abcdeg").is_none());
    }
}
