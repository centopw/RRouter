pub mod breaker;
pub mod candidate;
pub mod capabilities;
pub mod catalog;
pub mod dispatch;
pub mod free_mode;
pub mod health;
pub mod planner;
pub mod policy;
pub mod retry;
pub mod rules;
pub mod stream_dispatch;

pub use breaker::{Breaker, BreakerEvent, BreakerState, BreakerSyncHook, Liveness, ProbeOutcome};
pub use candidate::{Candidate, CapacityHint, CapacityHints, Plan, RouteStep};
pub use capabilities::{capabilities, ProviderCapabilities, QUANTIZATIONS};
pub use catalog::{Catalog, ModelInfo};
pub use dispatch::{AttemptOutcome, Dispatcher, DEFAULT_MAX_ATTEMPTS};
pub use free_mode::FreeRotation;
pub use planner::{
    canary_seed, estimate_prompt_tokens, member_listing_state, member_provider_model,
    request_models, requested_max_tokens, retain_by_context, validate_route_graph, BusyGuard,
    CanaryRule, ContextFit, ContextLengthExceeded, LeaseConfig, MemberListing, MemberListingState,
    PlanRequest, Planner, Strategy, CONTEXT_LENGTH_EXCEEDED, DEFAULT_HEADROOM_HYSTERESIS_DELTA,
    DEFAULT_LEASE_MAX_ENTRIES, DEFAULT_LEASE_TTL_SECS, MAX_RESOLUTION_DEPTH,
};
pub use policy::{candidate_allowed, model_allowed, DataCollection, ProviderPolicy, ProviderSort};
pub use retry::{
    classify, retry_after, ClassRules, ErrorClass, FailurePolicy, RetryAction,
    DEFAULT_RETRY_AFTER_CEILING_SECS,
};
pub use rules::{
    Decision as RuleDecision, Rule, RuleAction, RuleContext, RuleFile, RuleSet, RULES_VERSION,
};
pub use stream_dispatch::{
    peek_first_frame, with_idle_timeout, ByteStream, Peeked, StreamVerdict, PEEK_LIMIT,
};
