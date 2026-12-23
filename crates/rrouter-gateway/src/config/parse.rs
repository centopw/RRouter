use super::config_file::FileLayer;
use super::defaults::{
    DEFAULT_PORT, DEFAULT_SEMANTIC_THRESHOLD, DEFAULT_SESSION_HEADER, MAX_ATTEMPTS_CEILING,
    MAX_CACHE_ENTRIES, MAX_CACHE_TTL_SECS,
};
use super::layer::Raw;
use rrouter_router::CanaryRule;
use rrouter_router::Strategy;

pub(super) fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string())
}

pub fn parse_port(raw: &str) -> Result<u16, String> {
    raw.trim().parse::<u16>().map_err(|_| {
        format!(
            "is not a port number; use a whole number from 0 to 65535 \
             (default {DEFAULT_PORT}, 0 picks a free port)"
        )
    })
}

pub(super) fn bool_var(raw: Option<Raw>, default: bool, problems: &mut Vec<String>) -> bool {
    match raw {
        None => default,
        Some(raw) => raw.flag(problems, default),
    }
}

pub(super) fn secs_var(raw: Option<Raw>, default: u64, problems: &mut Vec<String>) -> u64 {
    secs_var_in(raw, default, false, problems)
}

pub(super) fn secs_var_allow_zero(
    raw: Option<Raw>,
    default: u64,
    problems: &mut Vec<String>,
) -> u64 {
    secs_var_in(raw, default, true, problems)
}

fn secs_var_in(
    raw: Option<Raw>,
    default: u64,
    allow_zero: bool,
    problems: &mut Vec<String>,
) -> u64 {
    match raw {
        None => default,
        Some(raw) => raw.secs(problems, allow_zero, default),
    }
}

pub(super) fn usize_var(raw: Option<Raw>, default: usize, problems: &mut Vec<String>) -> usize {
    match raw {
        None => default,
        Some(raw) => raw.count(problems, default),
    }
}

pub(super) fn clamp_attempts(raw: usize) -> usize {
    raw.clamp(1, MAX_ATTEMPTS_CEILING)
}

pub(super) fn clamped_var(
    raw: Option<Raw>,
    default: usize,
    min: usize,
    max: usize,
    problems: &mut Vec<String>,
) -> usize {
    match raw {
        None => default,
        Some(raw) => raw
            .number::<usize>(problems, "is not a non-negative integer")
            .map_or(default, |value| value.clamp(min, max)),
    }
}

pub(super) fn clamp_cache_ttl(raw: usize) -> usize {
    raw.clamp(1, MAX_CACHE_TTL_SECS)
}

pub(super) fn clamp_cache_entries(raw: usize) -> usize {
    raw.clamp(1, MAX_CACHE_ENTRIES)
}

pub(super) fn session_header_setting(
    file: Option<&FileLayer>,
    problems: &mut Vec<String>,
) -> Option<String> {
    let Some(raw) = file.and_then(FileLayer::session_header) else {
        return Some(DEFAULT_SESSION_HEADER.to_string());
    };
    if raw.is_empty() {
        return None;
    }
    let name = raw.trim().to_ascii_lowercase();
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !valid {
        problems.push(format!("session_header {raw:?} is not an HTTP header name"));
        return Some(DEFAULT_SESSION_HEADER.to_string());
    }
    Some(name)
}

pub(super) fn budget_diversion_percent_setting(
    file: Option<&FileLayer>,
    problems: &mut Vec<String>,
) -> u8 {
    match file.and_then(FileLayer::budget_diversion_percent) {
        None => 0,
        Some(percent) if percent <= 100 => percent,
        Some(percent) => {
            problems.push(format!(
                "budget_diversion_percent {percent} is not a percentage between 0 and 100"
            ));
            0
        }
    }
}

pub(super) fn budget_diversion_model_setting(file: Option<&FileLayer>) -> Option<String> {
    file.and_then(FileLayer::budget_diversion_model)
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty())
}

pub(super) fn strategy_setting(raw: Option<Raw>, problems: &mut Vec<String>) -> Strategy {
    match raw {
        None => Strategy::Priority,
        Some(raw) => Strategy::parse(raw.untrimmed()).unwrap_or_else(|| {
            problems.push(format!(
                "{} is not one of priority, weighted, least_latency, least_busy,                  usage_based, cheapest",
                raw.describe()
            ));
            Strategy::Priority
        }),
    }
}

pub(super) fn access_log_setting(raw: Option<Raw>, problems: &mut Vec<String>) -> bool {
    match raw {
        None => true,
        Some(raw) => raw.flag(problems, true),
    }
}

pub(super) fn canary_setting(raw: Option<Raw>, problems: &mut Vec<String>) -> Option<CanaryRule> {
    let raw = raw?;
    let value = raw.text();
    if value.is_empty() || value.eq_ignore_ascii_case("off") {
        return None;
    }
    let parsed = value.split_once('=').and_then(|(model, rest)| {
        rest.rsplit_once(':')
            .map(|(provider, percent)| (model, provider, percent))
    });
    let Some((model, provider, percent)) = parsed else {
        problems.push(format!(
            "{} must be model=provider:percent (for example gpt-4.1=azure:10)",
            raw.describe()
        ));
        return None;
    };
    let model = model.trim();
    let provider = provider.trim();
    if model.is_empty() || rrouter_auth::get(provider).is_none() {
        problems.push(format!(
            "{} must name a model ref and a registered provider (got {value:?})",
            raw.describe()
        ));
        return None;
    }
    let Ok(percent) = percent.trim().parse::<u8>() else {
        problems.push(format!(
            "{} has a percentage that is not 0..=100",
            raw.describe()
        ));
        return None;
    };
    if percent > 100 {
        problems.push(format!(
            "{} has a percentage that is not 0..=100",
            raw.describe()
        ));
        return None;
    }
    Some(CanaryRule {
        model: model.to_string(),
        provider: provider.to_string(),
        percent,
    })
}

pub(super) fn threshold_setting(raw: Option<Raw>, problems: &mut Vec<String>) -> f64 {
    match raw {
        None => DEFAULT_SEMANTIC_THRESHOLD,
        Some(raw) => match raw.text().parse::<f64>() {
            Ok(value) if (0.0..=1.0).contains(&value) => value,
            _ => {
                problems.push(format!("{} must be a number in 0..=1", raw.describe()));
                DEFAULT_SEMANTIC_THRESHOLD
            }
        },
    }
}

pub(super) fn headroom_hysteresis_setting(raw: Option<Raw>, problems: &mut Vec<String>) -> f64 {
    match raw {
        None => rrouter_router::DEFAULT_HEADROOM_HYSTERESIS_DELTA,
        Some(raw) => match raw.text().parse::<f64>() {
            Ok(value) if value.is_finite() && (0.0..=1.0).contains(&value) => value,
            _ => {
                problems.push(format!("{} must be a number in 0..=1", raw.describe()));
                rrouter_router::DEFAULT_HEADROOM_HYSTERESIS_DELTA
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::super::defaults::{
        DEFAULT_HEDGE_MS, DEFAULT_RETRY_ATTEMPTS, DEFAULT_RETRY_BASE_MS, DEFAULT_RETRY_MAX_MS,
        DEFAULT_USAGE_RETENTION_DAYS, MAX_ATTEMPTS_CEILING, MAX_CACHE_ENTRIES, MAX_CACHE_TTL_SECS,
        MAX_HEDGE_MS, MAX_RETRY_ATTEMPTS, MAX_RETRY_BASE_MS, MAX_RETRY_MAX_MS,
        MAX_USAGE_RETENTION_DAYS, USAGE_RETENTION_VAR,
    };
    use super::super::layer::Raw;
    use super::super::tests::raw_env;
    use super::{
        canary_setting, clamp_attempts, clamp_cache_entries, clamp_cache_ttl, clamped_var,
        strategy_setting, var,
    };
    use rrouter_router::CanaryRule;
    use rrouter_router::Strategy;

    #[test]
    fn canary_setting_parses_and_refuses_garbage() {
        let mut problems = Vec::new();
        assert_eq!(
            canary_setting(raw_env("RROUTER_CANARY", "gpt-4.1=azure:10"), &mut problems),
            Some(CanaryRule {
                model: "gpt-4.1".to_string(),
                provider: "azure".to_string(),
                percent: 10,
            })
        );
        assert!(canary_setting(raw_env("RROUTER_CANARY", "off"), &mut problems).is_none());
        assert!(canary_setting(None, &mut problems).is_none());
        assert!(problems.is_empty(), "{problems:?}");

        for bad in [
            "nonsense",
            "gpt-4.1=nope:10",
            "gpt-4.1=azure:101",
            "gpt-4.1=azure:x",
            "=azure:10",
        ] {
            let mut problems = Vec::new();
            assert!(
                canary_setting(raw_env("RROUTER_CANARY", bad), &mut problems).is_none(),
                "{bad} must be refused"
            );
            assert_eq!(problems.len(), 1, "{bad}");
            assert!(
                problems[0].contains("RROUTER_CANARY"),
                "{bad}: {:?}",
                problems[0]
            );
        }
    }

    #[test]
    fn hedge_delay_is_clamped_and_garbage_is_refused() {
        let mut problems = Vec::new();
        assert_eq!(
            clamped_var(
                raw_env("RROUTER_HEDGE_MS", "50"),
                DEFAULT_HEDGE_MS,
                0,
                MAX_HEDGE_MS,
                &mut problems
            ),
            50
        );
        assert_eq!(
            clamped_var(
                raw_env("RROUTER_HEDGE_MS", "999999"),
                DEFAULT_HEDGE_MS,
                0,
                MAX_HEDGE_MS,
                &mut problems
            ),
            MAX_HEDGE_MS,
            "an oversized delay is clamped, not refused"
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            clamped_var(
                raw_env("RROUTER_HEDGE_MS", "soon"),
                DEFAULT_HEDGE_MS,
                0,
                MAX_HEDGE_MS,
                &mut problems
            ),
            DEFAULT_HEDGE_MS
        );
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn strategy_names_parse_and_unknown_values_are_refused() {
        assert_eq!(Strategy::parse("priority"), Some(Strategy::Priority));
        assert_eq!(Strategy::parse(" Weighted "), Some(Strategy::Weighted));
        assert_eq!(
            Strategy::parse("least_latency"),
            Some(Strategy::LeastLatency)
        );
        assert_eq!(Strategy::parse("CHEAPEST"), Some(Strategy::Cheapest));
        assert_eq!(Strategy::parse("least-latency"), None);
        assert_eq!(Strategy::parse(""), None);
        let mut problems = Vec::new();
        assert_eq!(strategy_setting(None, &mut problems), Strategy::Priority);
        assert_eq!(
            strategy_setting(raw_env("RROUTER_STRATEGY", "cheapest"), &mut problems),
            Strategy::Cheapest
        );
        assert!(
            problems.is_empty(),
            "valid settings must not report problems"
        );
        assert_eq!(
            strategy_setting(raw_env("RROUTER_STRATEGY", "round_robin"), &mut problems),
            Strategy::Priority
        );
        assert_eq!(problems.len(), 1);
        for name in ["priority", "weighted", "least_latency", "cheapest"] {
            assert!(
                problems[0].contains(name),
                "{name} missing from {:?}",
                problems[0]
            );
        }
        assert!(
            problems[0].contains("RROUTER_STRATEGY"),
            "the error must name the source: {:?}",
            problems[0]
        );
    }

    #[test]
    fn cache_numbers_are_clamped_into_the_supported_range() {
        assert_eq!(
            clamp_cache_ttl(0),
            1,
            "zero would make every entry expire at once"
        );
        assert_eq!(clamp_cache_ttl(300), 300);
        assert_eq!(clamp_cache_ttl(86_400), 86_400);
        assert_eq!(clamp_cache_ttl(usize::MAX), MAX_CACHE_TTL_SECS);
        assert_eq!(clamp_cache_entries(0), 1);
        assert_eq!(clamp_cache_entries(1_000), 1_000);
        assert_eq!(clamp_cache_entries(100_000), 100_000);
        assert_eq!(clamp_cache_entries(usize::MAX), MAX_CACHE_ENTRIES);
    }

    #[test]
    fn attempts_are_clamped_into_the_supported_range() {
        assert_eq!(clamp_attempts(0), 1, "zero sends would fail every request");
        assert_eq!(clamp_attempts(1), 1);
        assert_eq!(clamp_attempts(4), 4);
        assert_eq!(clamp_attempts(8), 8);
        assert_eq!(clamp_attempts(100), MAX_ATTEMPTS_CEILING);
        assert_eq!(clamp_attempts(usize::MAX), MAX_ATTEMPTS_CEILING);
    }

    #[test]
    fn retry_settings_default_clamp_and_refuse_garbage() {
        static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV.lock().unwrap_or_else(|p| p.into_inner());
        let read = |name: &str, default: usize, max: usize, problems: &mut Vec<String>| {
            clamped_var(
                var(name).map(|value| Raw::env(name, value)),
                default,
                0,
                max,
                problems,
            )
        };

        for name in [
            "RROUTER_RETRY_ATTEMPTS",
            "RROUTER_RETRY_BASE_MS",
            "RROUTER_RETRY_MAX_MS",
        ] {
            std::env::remove_var(name);
        }
        let mut problems = Vec::new();
        assert_eq!(
            read(
                "RROUTER_RETRY_ATTEMPTS",
                DEFAULT_RETRY_ATTEMPTS,
                MAX_RETRY_ATTEMPTS,
                &mut problems
            ),
            1,
            "one retry per candidate is the default"
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_BASE_MS",
                DEFAULT_RETRY_BASE_MS,
                MAX_RETRY_BASE_MS,
                &mut problems
            ),
            200
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_MAX_MS",
                DEFAULT_RETRY_MAX_MS,
                MAX_RETRY_MAX_MS,
                &mut problems
            ),
            5_000
        );
        assert!(problems.is_empty());

        std::env::set_var("RROUTER_RETRY_ATTEMPTS", "2");
        std::env::set_var("RROUTER_RETRY_BASE_MS", "1");
        std::env::set_var("RROUTER_RETRY_MAX_MS", "50");
        let mut problems = Vec::new();
        assert_eq!(
            read(
                "RROUTER_RETRY_ATTEMPTS",
                DEFAULT_RETRY_ATTEMPTS,
                MAX_RETRY_ATTEMPTS,
                &mut problems
            ),
            2
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_BASE_MS",
                DEFAULT_RETRY_BASE_MS,
                MAX_RETRY_BASE_MS,
                &mut problems
            ),
            1
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_MAX_MS",
                DEFAULT_RETRY_MAX_MS,
                MAX_RETRY_MAX_MS,
                &mut problems
            ),
            50
        );
        assert!(problems.is_empty());

        std::env::set_var("RROUTER_RETRY_ATTEMPTS", "0");
        std::env::set_var("RROUTER_RETRY_BASE_MS", "0");
        std::env::set_var("RROUTER_RETRY_MAX_MS", "0");
        let mut problems = Vec::new();
        assert_eq!(
            read(
                "RROUTER_RETRY_ATTEMPTS",
                DEFAULT_RETRY_ATTEMPTS,
                MAX_RETRY_ATTEMPTS,
                &mut problems
            ),
            0,
            "zero retries is a legitimate off switch"
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_BASE_MS",
                DEFAULT_RETRY_BASE_MS,
                MAX_RETRY_BASE_MS,
                &mut problems
            ),
            0
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_MAX_MS",
                DEFAULT_RETRY_MAX_MS,
                MAX_RETRY_MAX_MS,
                &mut problems
            ),
            0
        );
        assert!(problems.is_empty());

        std::env::set_var("RROUTER_RETRY_ATTEMPTS", "99");
        std::env::set_var("RROUTER_RETRY_BASE_MS", "999999");
        std::env::set_var("RROUTER_RETRY_MAX_MS", "999999");
        let mut problems = Vec::new();
        assert_eq!(
            read(
                "RROUTER_RETRY_ATTEMPTS",
                DEFAULT_RETRY_ATTEMPTS,
                MAX_RETRY_ATTEMPTS,
                &mut problems
            ),
            MAX_RETRY_ATTEMPTS
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_BASE_MS",
                DEFAULT_RETRY_BASE_MS,
                MAX_RETRY_BASE_MS,
                &mut problems
            ),
            MAX_RETRY_BASE_MS
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_MAX_MS",
                DEFAULT_RETRY_MAX_MS,
                MAX_RETRY_MAX_MS,
                &mut problems
            ),
            MAX_RETRY_MAX_MS
        );
        assert!(
            problems.is_empty(),
            "an oversized bound is clamped, not refused"
        );

        std::env::set_var("RROUTER_RETRY_ATTEMPTS", "many");
        std::env::set_var("RROUTER_RETRY_BASE_MS", "-1");
        std::env::set_var("RROUTER_RETRY_MAX_MS", "5s");
        let mut problems = Vec::new();
        assert_eq!(
            read(
                "RROUTER_RETRY_ATTEMPTS",
                DEFAULT_RETRY_ATTEMPTS,
                MAX_RETRY_ATTEMPTS,
                &mut problems
            ),
            DEFAULT_RETRY_ATTEMPTS,
            "garbage falls back to the default"
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_BASE_MS",
                DEFAULT_RETRY_BASE_MS,
                MAX_RETRY_BASE_MS,
                &mut problems
            ),
            DEFAULT_RETRY_BASE_MS
        );
        assert_eq!(
            read(
                "RROUTER_RETRY_MAX_MS",
                DEFAULT_RETRY_MAX_MS,
                MAX_RETRY_MAX_MS,
                &mut problems
            ),
            DEFAULT_RETRY_MAX_MS
        );
        assert_eq!(
            problems.len(),
            3,
            "each bad value must fail startup: {problems:?}"
        );

        for name in [
            "RROUTER_RETRY_ATTEMPTS",
            "RROUTER_RETRY_BASE_MS",
            "RROUTER_RETRY_MAX_MS",
        ] {
            std::env::remove_var(name);
        }
    }

    #[test]
    fn usage_retention_defaults_to_zero_and_is_clamped() {
        static ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV.lock().unwrap_or_else(|p| p.into_inner());
        let read = |problems: &mut Vec<String>| {
            clamped_var(
                var(USAGE_RETENTION_VAR).map(|value| Raw::env(USAGE_RETENTION_VAR, value)),
                DEFAULT_USAGE_RETENTION_DAYS,
                0,
                MAX_USAGE_RETENTION_DAYS,
                problems,
            )
        };

        std::env::remove_var(USAGE_RETENTION_VAR);
        let mut problems = Vec::new();
        assert_eq!(read(&mut problems), 0, "unset keeps history forever");
        assert!(problems.is_empty());

        std::env::set_var(USAGE_RETENTION_VAR, "30");
        let mut problems = Vec::new();
        assert_eq!(read(&mut problems), 30);
        assert!(problems.is_empty());

        std::env::set_var(USAGE_RETENTION_VAR, "99999");
        let mut problems = Vec::new();
        assert_eq!(read(&mut problems), MAX_USAGE_RETENTION_DAYS);
        assert!(
            problems.is_empty(),
            "an oversized bound is clamped, not refused"
        );

        std::env::set_var(USAGE_RETENTION_VAR, "-1");
        let mut problems = Vec::new();
        assert_eq!(
            read(&mut problems),
            0,
            "a bad value falls back to the default"
        );
        assert_eq!(problems.len(), 1, "garbage must fail startup: {problems:?}");

        std::env::remove_var(USAGE_RETENTION_VAR);
    }
}
