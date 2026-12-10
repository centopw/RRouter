use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dialect {
    OpenAiChat,
    OpenAiResponses,
    AnthropicMessages,
    OpenAiEmbeddings,
    GoogleCodeAssist,
    QoderAgent,
}

impl Dialect {
    pub fn from_path(path: &str) -> Option<Self> {
        let path = path.split('?').next().unwrap_or(path);
        match path {
            "/v1/chat/completions" => Some(Self::OpenAiChat),
            "/v1/responses" | "/v1/responses/compact" => Some(Self::OpenAiResponses),
            "/v1/messages" => Some(Self::AnthropicMessages),
            "/v1/embeddings" => Some(Self::OpenAiEmbeddings),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai_chat",
            Self::OpenAiResponses => "openai_responses",
            Self::AnthropicMessages => "anthropic_messages",
            Self::OpenAiEmbeddings => "openai_embeddings",
            Self::GoogleCodeAssist => "google_code_assist",
            Self::QoderAgent => "qoder_agent",
        }
    }

    pub const fn is_event_framed(self) -> bool {
        matches!(self, Self::AnthropicMessages)
    }
}

impl std::fmt::Display for Dialect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_paths_with_query_and_trailing_segments() {
        assert_eq!(
            Dialect::from_path("/v1/messages?beta=1"),
            Some(Dialect::AnthropicMessages)
        );
        assert_eq!(
            Dialect::from_path("/v1/chat/completions"),
            Some(Dialect::OpenAiChat)
        );
        assert_eq!(Dialect::from_path("/v1/models"), None);
    }

    #[test]
    fn google_code_assist_is_upstream_only() {
        assert_eq!(Dialect::GoogleCodeAssist.as_str(), "google_code_assist");
        assert_eq!(Dialect::from_path("/v1internal:generateContent"), None);
        assert!(!Dialect::GoogleCodeAssist.is_event_framed());
    }

    #[test]
    fn qoder_agent_is_upstream_only() {
        assert_eq!(Dialect::QoderAgent.as_str(), "qoder_agent");
        assert_eq!(Dialect::from_path("/algo/api/v2/model/list"), None);
        assert!(!Dialect::QoderAgent.is_event_framed());
    }
}
