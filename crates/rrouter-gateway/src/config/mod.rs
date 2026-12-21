pub mod config_file;

mod defaults;
mod layer;
mod parse;
mod settings;
mod snapshot;

#[cfg(test)]
mod tests;

pub use defaults::{DEFAULT_DATA_DIR, DEFAULT_HOST, DEFAULT_PORT};
pub use layer::{Origin, SourceMap};
#[cfg(feature = "otel")]
pub use settings::OtelConfig;
pub use settings::{
    CacheMode, Changed, Config, HaConfig, Loaded, LogFormat, Redacted, RedisFailurePolicy,
    Rejected, ReloadOutcome, ReloadPlan, RestartRequired, RoutingSettings,
};
pub use snapshot::ConfigSnapshot;
