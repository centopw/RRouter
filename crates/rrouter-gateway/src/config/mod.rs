pub mod config_file;

mod defaults;
mod env_names;
mod layer;
mod parse;
mod settings;
mod snapshot;
mod warnings;

#[cfg(test)]
mod tests;

pub use defaults::{DEFAULT_DATA_DIR, DEFAULT_HOST, DEFAULT_PORT};
pub use env_names::unknown_env_vars;
pub use layer::{Origin, SourceMap};
pub use parse::parse_port;
#[cfg(feature = "otel")]
pub use settings::OtelConfig;
pub use settings::{
    CacheMode, Changed, Config, HaConfig, Loaded, LogFormat, Redacted, RedisFailurePolicy,
    Rejected, ReloadOutcome, ReloadPlan, RestartRequired, RoutingSettings,
};
pub use snapshot::ConfigSnapshot;
pub use warnings::warnings;
