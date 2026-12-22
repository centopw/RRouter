mod admission;
mod cache;
mod capture;
mod dispatch;
mod embeddings;
mod guard;
mod handle;
mod outbound;
mod passthrough;
mod policy;
mod stream;
mod trace;
mod upstream;
mod wire;

use rrouter_auth::ProviderSpec;
use rrouter_core::Dialect;

pub(crate) use admission::provider_policy;
pub use dispatch::{complete, complete_for};
pub use embeddings::embeddings;
pub(crate) use handle::gateway_chat;
pub use handle::proxy;
pub use passthrough::{compact, count_tokens, images, speech, transcriptions, voices};
pub(crate) use upstream::qoder_stream;
pub(crate) use wire::{read_capped, read_truncated};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    Images,
    Speech,
    Transcriptions,
    Voices,
}

impl Pass {
    fn dialect(self) -> Dialect {
        Dialect::OpenAiChat
    }

    fn native(self, spec: &ProviderSpec) -> Option<&'static str> {
        match self {
            Self::Images => spec.images_url,
            Self::Speech => spec.audio_speech_url,
            Self::Transcriptions => spec.audio_transcriptions_url,
            Self::Voices => spec.audio_voices_url,
        }
    }

    fn endpoint(self) -> &'static str {
        match self {
            Self::Images => "/v1/images/generations",
            Self::Speech => "/v1/audio/speech",
            Self::Transcriptions => "/v1/audio/transcriptions",
            Self::Voices => "/v1/audio/voices",
        }
    }

    fn unsupported(self) -> &'static str {
        match self {
            Self::Images => "POST /v1/images/generations for this provider",
            Self::Speech => "POST /v1/audio/speech for this provider",
            Self::Transcriptions => "POST /v1/audio/transcriptions for this provider",
            Self::Voices => "GET /v1/audio/voices for this provider",
        }
    }
}
