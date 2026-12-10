pub mod breaker;
pub mod candidate;
pub mod capabilities;
pub mod catalog;
pub mod dispatch;
pub mod free_mode;
pub mod planner;
pub mod policy;
pub mod stream_dispatch;

pub use breaker::{Breaker, BreakerState};
pub use candidate::{Candidate, CapacityHint, CapacityHints, Plan, RouteStep};
pub use capabilities::{capabilities, ProviderCapabilities, QUANTIZATIONS};
pub use catalog::{Catalog, ModelInfo};
pub use dispatch::{AttemptOutcome, Dispatcher, DEFAULT_MAX_ATTEMPTS};
pub use free_mode::FreeRotation;
pub use planner::{canary_seed, CanaryRule, PlanRequest, Planner, Strategy};
pub use policy::{candidate_allowed, model_allowed, DataCollection, ProviderPolicy};
pub use stream_dispatch::{
    peek_first_frame, with_idle_timeout, ByteStream, Peeked, StreamVerdict, PEEK_LIMIT,
};
