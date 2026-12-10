use std::collections::BTreeMap;
use std::time::Duration;

use rrouter_core::Error;
use serde::{Deserialize, Serialize};

pub const DEFAULT_RETRY_AFTER_CEILING_SECS: u64 = 60;

const CONTEXT_MARKERS: &[&str] = &[
    "context_length",
    "context length",
    "context window",
    "maximum context",
    "too many tokens",
    "prompt is too long",
    "input is too long",
    "reduce the length",
    "maximum tokens",
];

const POLICY_MARKERS: &[&str] = &[
    "content_policy",
    "content policy",
    "content_filter",
    "content filter",
    "moderation",
    "safety_system",
    "safety system",
    "responsible ai",
    "flagged",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    Auth,
    RateLimit,
    Overload,
    Server,
    Timeout,
    Transport,
    ContextLength,
    ContentPolicy,
    Refusal,
    BadRequest,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryAction {
    RetrySame,
    Failover,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClassRules {
    pub auth: RetryAction,
    pub rate_limit: RetryAction,
    pub overload: RetryAction,
    pub server: RetryAction,
    pub timeout: RetryAction,
    pub transport: RetryAction,
    pub context_length: RetryAction,
    pub content_policy: RetryAction,
    pub refusal: RetryAction,
    pub bad_request: RetryAction,
    pub other: RetryAction,
}

impl Default for ClassRules {
    fn default() -> Self {
        Self {
            auth: RetryAction::RetrySame,
            rate_limit: RetryAction::Failover,
            overload: RetryAction::RetrySame,
            server: RetryAction::RetrySame,
            timeout: RetryAction::RetrySame,
            transport: RetryAction::RetrySame,
            context_length: RetryAction::Stop,
            content_policy: RetryAction::Stop,
            refusal: RetryAction::Failover,
            bad_request: RetryAction::Stop,
            other: RetryAction::Stop,
        }
    }
}

impl ClassRules {
    pub fn action(&self, class: ErrorClass) -> RetryAction {
        match class {
            ErrorClass::Auth => self.auth,
            ErrorClass::RateLimit => self.rate_limit,
            ErrorClass::Overload => self.overload,
            ErrorClass::Server => self.server,
            ErrorClass::Timeout => self.timeout,
            ErrorClass::Transport => self.transport,
            ErrorClass::ContextLength => self.context_length,
            ErrorClass::ContentPolicy => self.content_policy,
            ErrorClass::Refusal => self.refusal,
            ErrorClass::BadRequest => self.bad_request,
            ErrorClass::Other => self.other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FailurePolicy {
    pub retry_after_ceiling_secs: u64,
    pub classes: ClassRules,
    pub providers: BTreeMap<String, ClassRules>,
}

impl Default for FailurePolicy {
    fn default() -> Self {
        Self {
            retry_after_ceiling_secs: DEFAULT_RETRY_AFTER_CEILING_SECS,
            classes: ClassRules::default(),
            providers: BTreeMap::new(),
        }
    }
}

impl FailurePolicy {
    pub fn ceiling(&self) -> Duration {
        Duration::from_secs(self.retry_after_ceiling_secs)
    }

    pub fn rules_for(&self, provider: Option<&str>) -> ClassRules {
        provider
            .and_then(|name| self.providers.get(name))
            .copied()
            .unwrap_or(self.classes)
    }

    pub fn class_of(&self, err: &Error) -> ErrorClass {
        classify(err)
    }

    pub fn action(&self, err: &Error, provider: Option<&str>) -> RetryAction {
        let action = self.rules_for(provider).action(classify(err));
        if action == RetryAction::RetrySame && self.exceeds_ceiling(err) {
            return RetryAction::Failover;
        }
        action
    }

    pub fn exceeds_ceiling(&self, err: &Error) -> bool {
        retry_after(err).is_some_and(|wait| wait > self.ceiling())
    }
}

pub fn classify(err: &Error) -> ErrorClass {
    match err {
        Error::Unauthorized(_) => ErrorClass::Auth,
        Error::Limited { .. } => ErrorClass::RateLimit,
        Error::AccountRefused { .. } => ErrorClass::Refusal,
        Error::Timeout(_) => ErrorClass::Timeout,
        Error::Transport(_) => ErrorClass::Transport,
        Error::BadRequest(message) => classify_text(message),
        Error::Upstream { status, body, .. } => classify_status(*status, body),
        _ => ErrorClass::Other,
    }
}

fn classify_status(status: u16, body: &str) -> ErrorClass {
    match status {
        401 | 403 => ErrorClass::Auth,
        429 => ErrorClass::RateLimit,
        503 | 529 => ErrorClass::Overload,
        408 | 409 | 425 => ErrorClass::Server,
        413 => ErrorClass::ContextLength,
        400..=499 => classify_text(body),
        _ => ErrorClass::Server,
    }
}

fn classify_text(body: &str) -> ErrorClass {
    let text = body.to_ascii_lowercase();
    if CONTEXT_MARKERS.iter().any(|marker| text.contains(marker)) {
        return ErrorClass::ContextLength;
    }
    if POLICY_MARKERS.iter().any(|marker| text.contains(marker)) {
        return ErrorClass::ContentPolicy;
    }
    ErrorClass::BadRequest
}

pub fn retry_after(err: &Error) -> Option<Duration> {
    match err {
        Error::Limited {
            retry_after_secs, ..
        } => Some(Duration::from_secs(*retry_after_secs)),
        Error::Upstream { payload, .. } => {
            let value = payload.as_ref()?.get("retry_after")?;
            if let Some(secs) = value.as_f64() {
                return Duration::try_from_secs_f64(secs.max(0.0)).ok();
            }
            value
                .as_str()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .map(Duration::from_secs)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn upstream(status: u16, body: &str) -> Error {
        Error::Upstream {
            provider: "p".into(),
            status,
            body: body.into(),
            payload: None,
        }
    }

    fn upstream_hint(status: u16, secs: u64) -> Error {
        Error::Upstream {
            provider: "p".into(),
            status,
            body: String::new(),
            payload: Some(json!({ "retry_after": secs })),
        }
    }

    #[test]
    fn every_status_lands_in_its_class() {
        let cases = [
            (401, "", ErrorClass::Auth),
            (403, "", ErrorClass::Auth),
            (429, "", ErrorClass::RateLimit),
            (503, "", ErrorClass::Overload),
            (529, "", ErrorClass::Overload),
            (500, "", ErrorClass::Server),
            (502, "", ErrorClass::Server),
            (504, "", ErrorClass::Server),
            (408, "", ErrorClass::Server),
            (409, "", ErrorClass::Server),
            (425, "", ErrorClass::Server),
            (413, "", ErrorClass::ContextLength),
            (404, "", ErrorClass::BadRequest),
            (422, "", ErrorClass::BadRequest),
            (
                400,
                r#"{"error":{"code":"context_length_exceeded"}}"#,
                ErrorClass::ContextLength,
            ),
            (
                400,
                r#"{"error":{"message":"The prompt is too long"}}"#,
                ErrorClass::ContextLength,
            ),
            (
                400,
                r#"{"error":{"code":"content_policy_violation"}}"#,
                ErrorClass::ContentPolicy,
            ),
        ];
        for (status, body, expected) in cases {
            assert_eq!(
                classify(&upstream(status, body)),
                expected,
                "status {status} body {body}"
            );
        }
        assert_eq!(classify(&Error::Timeout("t".into())), ErrorClass::Timeout);
        assert_eq!(
            classify(&Error::Transport("t".into())),
            ErrorClass::Transport
        );
        assert_eq!(
            classify(&Error::AccountRefused {
                refusal: rrouter_core::Refusal::Terminated,
                message: String::new(),
            }),
            ErrorClass::Refusal
        );
        assert_eq!(classify(&Error::Store("s".into())), ErrorClass::Other);
        assert_eq!(
            classify(&Error::Limited {
                code: "all_candidates_cooling_down",
                message: String::new(),
                retry_after_secs: 3,
            }),
            ErrorClass::RateLimit
        );
    }

    #[test]
    fn defaults_match_the_legacy_predicate() {
        let policy = FailurePolicy::default();
        for status in [500u16, 502, 503, 504, 529, 408, 409, 425] {
            assert_eq!(
                policy.action(&upstream(status, ""), None),
                RetryAction::RetrySame,
                "status {status} was retried on the same candidate before"
            );
        }
        assert_eq!(
            policy.action(&upstream(429, ""), None),
            RetryAction::Failover
        );
        assert_eq!(policy.action(&upstream(400, ""), None), RetryAction::Stop);
        assert_eq!(policy.action(&upstream(404, ""), None), RetryAction::Stop);
        assert_eq!(
            policy.action(&Error::Timeout("t".into()), None),
            RetryAction::RetrySame
        );
        assert_eq!(
            policy.action(&Error::Transport("t".into()), None),
            RetryAction::RetrySame
        );
        assert_eq!(
            policy.action(
                &Error::AccountRefused {
                    refusal: rrouter_core::Refusal::Verification,
                    message: String::new(),
                },
                None
            ),
            RetryAction::Failover
        );
        assert_eq!(
            policy.action(&upstream(401, ""), None),
            RetryAction::RetrySame,
            "the legacy one same-candidate retry before failover"
        );
        assert_eq!(
            policy.action(
                &Error::Json(serde_json::from_str::<serde_json::Value>("{").unwrap_err()),
                None
            ),
            RetryAction::Stop
        );
    }

    #[test]
    fn retry_after_above_the_ceiling_skips_the_candidate() {
        let policy = FailurePolicy::default();
        assert_eq!(
            policy.action(&upstream_hint(503, 120), None),
            RetryAction::Failover
        );
        assert_eq!(
            policy.action(&upstream_hint(503, 60), None),
            RetryAction::RetrySame
        );
        assert_eq!(
            policy.action(&upstream_hint(429, 120), None),
            RetryAction::Failover
        );
        let tight = FailurePolicy {
            retry_after_ceiling_secs: 5,
            ..FailurePolicy::default()
        };
        assert_eq!(
            tight.action(&upstream_hint(503, 6), None),
            RetryAction::Failover
        );
    }

    #[test]
    fn stop_and_failover_classes_ignore_the_ceiling() {
        let policy = FailurePolicy::default();
        assert_eq!(
            policy.action(&upstream_hint(400, 120), None),
            RetryAction::Stop
        );
        assert_eq!(
            policy.action(&upstream_hint(401, 120), None),
            RetryAction::Failover
        );
    }

    #[test]
    fn provider_overrides_apply_per_class() {
        let policy: FailurePolicy = serde_json::from_value(json!({
            "classes": { "overload": "retry_same" },
            "providers": {
                "openai": { "overload": "stop" },
                "anthropic": { "auth": "stop" }
            }
        }))
        .expect("policy parses");
        assert_eq!(
            policy.action(&upstream(503, ""), Some("openai")),
            RetryAction::Stop
        );
        assert_eq!(
            policy.action(&upstream(503, ""), Some("anthropic")),
            RetryAction::RetrySame
        );
        assert_eq!(
            policy.action(&upstream(503, ""), Some("other")),
            RetryAction::RetrySame
        );
        assert_eq!(
            policy.action(&upstream(401, ""), Some("anthropic")),
            RetryAction::Stop
        );
        assert_eq!(
            policy.action(&upstream(401, ""), None),
            RetryAction::RetrySame,
            "the legacy one same-candidate retry before failover"
        );
    }

    #[test]
    fn policy_round_trips_and_rejects_unknown_keys() {
        let policy = FailurePolicy::default();
        let text = serde_json::to_string(&policy).expect("serializes");
        let back: FailurePolicy = serde_json::from_str(&text).expect("deserializes");
        assert_eq!(back, policy);

        let partial: FailurePolicy =
            serde_json::from_str(r#"{"retry_after_ceiling_secs": 5}"#).expect("partial");
        assert_eq!(partial.retry_after_ceiling_secs, 5);
        assert_eq!(partial.classes, ClassRules::default());

        assert!(
            serde_json::from_str::<FailurePolicy>(r#"{"retry_after_ceiling": 5}"#).is_err(),
            "an unknown policy key must not be ignored"
        );
        assert!(
            serde_json::from_str::<FailurePolicy>(r#"{"classes": {"rate_limit": "later"}}"#)
                .is_err(),
            "an unknown action must not be ignored"
        );
    }

    #[test]
    fn ceiling_ignores_errors_without_a_hint() {
        let policy = FailurePolicy::default();
        assert!(!policy.exceeds_ceiling(&upstream(503, "")));
        assert!(policy.exceeds_ceiling(&upstream_hint(503, 61)));
    }
}
