use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Terminated,
    Entitlement,
    ClientOutdated,
    Verification,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::Terminated => "account_suspended",
            Self::Entitlement => "account_not_entitled",
            Self::ClientOutdated => "client_version_rejected",
            Self::Verification => "account_verification_required",
        }
    }

    pub fn status(self) -> u16 {
        match self {
            Self::Terminated | Self::Entitlement => 403,
            Self::ClientOutdated => 502,
            Self::Verification => 503,
        }
    }

    pub fn upstream_status(self) -> u16 {
        match self {
            Self::Terminated | Self::Entitlement | Self::Verification => 403,
            Self::ClientOutdated => 400,
        }
    }

    pub fn is_permanent(self) -> bool {
        matches!(self, Self::Terminated | Self::Entitlement)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    BadRequest(String),

    #[error("{0}")]
    Unauthorized(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("{message}")]
    Forbidden { code: &'static str, message: String },

    #[error("{message}")]
    Limited {
        code: &'static str,
        message: String,
        retry_after_secs: u64,
    },

    #[error("{message}")]
    Unavailable {
        code: &'static str,
        message: String,
        retry_after_secs: u64,
    },

    #[error("no eligible upstream for model {model}: {detail}")]
    NoRoute { model: String, detail: String },

    #[error("upstream {provider} returned {status}: {body}")]
    Upstream {
        provider: String,
        status: u16,
        body: String,
        payload: Option<Value>,
    },

    #[error("{message}")]
    AccountRefused { refusal: Refusal, message: String },

    #[error("{0}")]
    Translation(String),

    #[error("storage failure: {0}")]
    Store(String),

    #[error("transport failure: {0}")]
    Transport(String),

    #[error("timed out: {0}")]
    Timeout(String),

    #[error(transparent)]
    Json(#[from] serde_json::Error),

    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn status(&self) -> u16 {
        match self {
            Self::BadRequest(_) | Self::Translation(_) => 400,
            Self::Unauthorized(_) => 401,
            Self::Forbidden { .. } => 403,
            Self::NotFound(_) | Self::NoRoute { .. } => 404,
            Self::Limited { .. } => 429,
            Self::Unavailable { .. } => 503,
            Self::AccountRefused { refusal, .. } => refusal.status(),
            Self::Upstream { status, .. } => *status,
            Self::Timeout(_) => 504,
            Self::Store(_) | Self::Transport(_) | Self::Json(_) | Self::Io(_) => 502,
        }
    }

    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::Forbidden { code, .. }
            | Self::Limited { code, .. }
            | Self::Unavailable { code, .. } => Some(code),
            Self::AccountRefused { refusal, .. } => Some(refusal.code()),
            _ => None,
        }
    }

    pub fn retry_after_secs(&self) -> Option<u64> {
        match self {
            Self::Limited {
                retry_after_secs, ..
            }
            | Self::Unavailable {
                retry_after_secs, ..
            } => Some(*retry_after_secs),
            _ => None,
        }
    }

    pub fn is_retryable_upstream(&self) -> bool {
        match self {
            Self::Upstream { status, .. } => {
                matches!(
                    status,
                    401 | 403 | 408 | 409 | 425 | 429 | 500 | 502 | 503 | 504 | 529
                )
            }
            Self::Transport(_) | Self::Timeout(_) | Self::Unauthorized(_) => true,
            Self::AccountRefused { .. } => true,
            _ => false,
        }
    }

    pub fn is_rate_limited(&self) -> bool {
        matches!(self, Self::Upstream { status: 429, .. })
    }

    pub fn upstream_status(&self) -> u16 {
        match self {
            Self::AccountRefused { refusal, .. } => refusal.upstream_status(),
            _ => self.status(),
        }
    }

    pub fn refusal(&self) -> Option<Refusal> {
        match self {
            Self::AccountRefused { refusal, .. } => Some(*refusal),
            _ => None,
        }
    }

    pub fn account_refused(provider: &str, refusal: Refusal, detail: &str) -> Self {
        let head = match refusal {
            Refusal::Terminated => format!(
                "upstream account suspended: the {provider} account was disabled by the \
                 provider and has been removed from rotation"
            ),
            Refusal::Entitlement => format!(
                "upstream credential not entitled: the {provider} credential is not \
                 authorized for this request (plan, client fingerprint or organization \
                 policy) and the account has been removed from rotation until it is \
                 re-enabled"
            ),
            Refusal::ClientOutdated => format!(
                "upstream rejected the gateway's client version: {provider} requires a newer \
                 client than this build declares, so no account can serve until RRouter is \
                 upgraded"
            ),
            Refusal::Verification => format!(
                "upstream account needs verification: the {provider} account must complete \
                 the provider's verification before it can serve requests"
            ),
        };
        let detail = detail.trim();
        let message = if detail.is_empty() {
            head
        } else {
            format!("{head} ({detail})")
        };
        Self::AccountRefused { refusal, message }
    }

    pub fn missing_model() -> Self {
        Self::BadRequest(
            "the request body must include a string \"model\" field naming the model to use, \
             for example {\"model\": \"provider/model\"}; list the models this key can use with \
             GET /v1/models"
                .to_string(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn governance_errors_map_to_403_and_429_with_their_code() {
        let forbidden = Error::Forbidden {
            code: "model_not_allowed",
            message: "model not allowed".into(),
        };
        assert_eq!(forbidden.status(), 403);
        assert_eq!(forbidden.code(), Some("model_not_allowed"));
        assert_eq!(forbidden.retry_after_secs(), None);

        let limited = Error::Limited {
            code: "rate_limited",
            message: "slow down".into(),
            retry_after_secs: 1,
        };
        assert_eq!(limited.status(), 429);
        assert_eq!(limited.code(), Some("rate_limited"));
        assert_eq!(limited.retry_after_secs(), Some(1));

        assert!(!forbidden.is_retryable_upstream());
        assert!(!limited.is_retryable_upstream());
    }

    #[test]
    fn a_terminated_account_is_terminal_and_a_verification_is_recoverable() {
        let banned = Error::account_refused(
            "google-antigravity",
            Refusal::Terminated,
            "The service has been disabled in this account for violation of our Terms of Service.",
        );
        assert_eq!(
            banned.status(),
            403,
            "a dead account is not a gateway fault"
        );
        assert_eq!(banned.code(), Some("account_suspended"));
        assert_eq!(banned.refusal(), Some(Refusal::Terminated));
        assert!(banned.refusal().is_some_and(Refusal::is_permanent));
        assert!(banned.is_retryable_upstream());
        let text = banned.to_string();
        assert!(
            text.contains("account suspended"),
            "the message must name the suspension rather than read as a translation error"
        );
        assert!(
            text.to_lowercase().contains("terms of service"),
            "the provider's own wording must ride along"
        );

        let verify = Error::account_refused(
            "google-antigravity",
            Refusal::Verification,
            "Verify your account to continue",
        );
        assert_eq!(
            verify.status(),
            503,
            "temporarily unavailable, not forbidden"
        );
        assert_eq!(verify.code(), Some("account_verification_required"));
        assert_eq!(
            verify.upstream_status(),
            403,
            "bookkeeping keeps the provider's own number: that is the breaker's cooldown key"
        );
        assert_eq!(verify.refusal(), Some(Refusal::Verification));
        assert!(
            !verify.refusal().is_some_and(Refusal::is_permanent),
            "verification must never retire an account"
        );
        assert!(verify.is_retryable_upstream());
        assert!(verify.to_string().contains("needs verification"));
        assert_eq!(Refusal::Terminated.code(), "account_suspended");
        assert_eq!(
            Refusal::Verification.code(),
            "account_verification_required"
        );
    }

    #[test]
    fn refusal_messages_survive_an_empty_detail() {
        let bare = Error::account_refused("p", Refusal::Terminated, "  ");
        let text = bare.to_string();
        assert!(
            text.ends_with("removed from rotation"),
            "the sentence must still end properly when the provider gave no wording"
        );
        assert!(!text.contains("()"), "no empty parenthetical");

        let plain = Error::Upstream {
            provider: "p".into(),
            status: 403,
            body: "forbidden".into(),
            payload: None,
        };
        assert_eq!(plain.refusal(), None, "an ordinary 403 is not a refusal");
    }

    #[test]
    fn entitlement_retires_and_a_stale_client_identity_never_does() {
        let entitled = Error::account_refused(
            "claude",
            Refusal::Entitlement,
            "This credential is only authorized for use with Claude Code",
        );
        assert!(entitled.refusal().is_some_and(Refusal::is_permanent));
        assert_eq!(entitled.status(), 403);
        assert_eq!(entitled.code(), Some("account_not_entitled"));
        assert_eq!(entitled.upstream_status(), 403);
        assert!(
            entitled.is_retryable_upstream(),
            "another account may serve"
        );
        let text = entitled.to_string();
        assert!(text.contains("not entitled"), "{text}");
        assert!(
            text.contains("This credential is only authorized"),
            "the provider's own wording rides along: {text}"
        );

        let stale = Error::account_refused(
            "claude",
            Refusal::ClientOutdated,
            "version 2.1.280 or newer is required",
        );
        assert!(
            !stale.refusal().is_some_and(Refusal::is_permanent),
            "a stale fingerprint is our defect: retiring accounts for it would empty rotation"
        );
        assert_eq!(stale.status(), 502);
        assert_eq!(stale.code(), Some("client_version_rejected"));
        assert_eq!(stale.upstream_status(), 400);
        assert!(stale.to_string().contains("client version"));

        let classes = [
            Refusal::Terminated,
            Refusal::Entitlement,
            Refusal::ClientOutdated,
            Refusal::Verification,
        ];
        let mut codes: Vec<&str> = classes.iter().map(|class| class.code()).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), classes.len(), "codes must be distinct");
        assert_eq!(
            classes.iter().filter(|class| class.is_permanent()).count(),
            2,
            "only a termination and an entitlement leave rotation"
        );
    }
}
