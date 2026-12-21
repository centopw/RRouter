use std::time::Duration;

use rrouter_router::breaker::ProbeTicket;
use rrouter_router::health::{Health, HealthConfig, HealthSignal, HealthView};
use rrouter_router::Breaker;
use uuid::Uuid;

fn signal_of(health: &Health, conn: Uuid, model: &str) -> HealthSignal {
    health.signal(conn, model)
}

#[tokio::test(start_paused = true)]
async fn rolling_error_rate_tracks_only_the_window() {
    let health = Health::new(HealthConfig {
        window_secs: 60,
        ..HealthConfig::default()
    });
    let conn = Uuid::new_v4();
    let start = tokio::time::Instant::now().into_std();

    for index in 0..4 {
        health.record_at(conn, "m", true, Some(Duration::from_millis(100)), start);
        let _ = index;
    }
    health.record_at(conn, "m", false, None, start);
    let signal = health.signal_at(conn, "m", start);
    assert_eq!(signal.samples, 5);
    assert_eq!(signal.failures, 1);
    assert!((signal.error_rate - 0.2).abs() < 1e-9, "{signal:?}");
    assert_eq!(signal.mean_latency, Some(Duration::from_millis(100)));

    let later = start + Duration::from_secs(61);
    let signal = health.signal_at(conn, "m", later);
    assert!(signal.is_empty(), "samples older than the window expire");
    assert_eq!(health.tracked(), 0, "an idle candidate is dropped");
}

#[tokio::test(start_paused = true)]
async fn allowed_fails_benches_the_candidate_for_the_cooldown() {
    let health = Health::new(HealthConfig {
        allowed_fails: 3,
        cooldown_time_secs: 45,
        window_secs: 300,
        min_samples: 10,
        ..HealthConfig::default()
    });
    let conn = Uuid::new_v4();
    let start = tokio::time::Instant::now().into_std();

    for _ in 0..2 {
        health.record_at(conn, "m", false, None, start);
    }
    assert!(
        health.signal_at(conn, "m", start).benched_for.is_none(),
        "allowed_fails 3 means two failures are free"
    );

    health.record_at(conn, "m", false, None, start);
    let signal = health.signal_at(conn, "m", start);
    assert_eq!(signal.benched_for, Some(Duration::from_secs(45)));
    assert!(
        !health.config().is_degraded(&signal),
        "min_samples not reached"
    );

    let later = start + Duration::from_secs(46);
    assert!(
        health.signal_at(conn, "m", later).benched_for.is_none(),
        "the cooldown expires on its own"
    );
}

#[tokio::test(start_paused = true)]
async fn error_rate_threshold_benches_before_allowed_fails() {
    let health = Health::new(HealthConfig {
        allowed_fails: 50,
        cooldown_time_secs: 30,
        min_samples: 4,
        error_rate: 0.5,
        window_secs: 300,
        ..HealthConfig::default()
    });
    let conn = Uuid::new_v4();
    let start = tokio::time::Instant::now().into_std();

    for _ in 0..2 {
        health.record_at(conn, "m", true, None, start);
    }
    for _ in 0..2 {
        health.record_at(conn, "m", false, None, start);
    }
    let signal = health.signal_at(conn, "m", start);
    assert!((signal.error_rate - 0.5).abs() < 1e-9);
    assert_eq!(signal.benched_for, Some(Duration::from_secs(30)));

    health.record_at(conn, "m", true, Some(Duration::from_millis(20)), start);
    let signal = health.signal_at(conn, "m", start);
    assert!(
        signal.benched_for.is_none(),
        "a success clears the bench; the rate alone keeps ranking it down"
    );
    assert!(signal.error_rate < 0.5);
}

#[test]
fn cooldown_is_capped_and_config_is_sanitized() {
    let config = HealthConfig {
        allowed_fails: 0,
        cooldown_time_secs: 0,
        window_secs: 0,
        min_samples: 0,
        error_rate: f64::NAN,
        latency_threshold_ms: 0,
        probes: 0,
    }
    .sanitized();
    assert_eq!(config.allowed_fails, 1);
    assert_eq!(config.cooldown(), Duration::from_secs(1));
    assert_eq!(config.window(), Duration::from_secs(1));
    assert_eq!(config.min_samples, 1);
    assert_eq!(config.error_rate, 0.5);
    assert_eq!(config.probes, 1);

    let clamped = HealthConfig {
        error_rate: 4.0,
        ..HealthConfig::default()
    }
    .sanitized();
    assert_eq!(clamped.error_rate, 1.0);
}

#[tokio::test(start_paused = true)]
async fn samples_are_bounded_per_candidate() {
    let health = Health::new(HealthConfig {
        window_secs: 3600,
        ..HealthConfig::default()
    });
    let conn = Uuid::new_v4();
    let start = tokio::time::Instant::now().into_std();
    for _ in 0..200 {
        health.record_at(conn, "m", true, None, start);
    }
    assert_eq!(health.signal_at(conn, "m", start).samples, 64);
}

#[test]
fn serde_round_trip_accepts_litellm_keys() {
    let parsed: HealthConfig = serde_json::from_str(
        r#"{"allowed_fails": 2, "cooldown_time": 90, "window_secs": 120, "error_rate": 0.25}"#,
    )
    .expect("litellm-style keys");
    assert_eq!(parsed.allowed_fails, 2);
    assert_eq!(parsed.cooldown_time_secs, 90);
    assert_eq!(parsed.window_secs, 120);
    assert_eq!(parsed.error_rate, 0.25);
    assert_eq!(parsed.min_samples, HealthConfig::default().min_samples);

    let encoded = serde_json::to_value(parsed).expect("encode");
    assert_eq!(encoded["cooldown_time_secs"], 90);
    assert!(
        serde_json::from_str::<HealthConfig>(r#"{"allowed_fail": 2}"#).is_err(),
        "unknown keys are rejected"
    );
}

#[tokio::test(start_paused = true)]
async fn planner_view_scores_and_skips_unhealthy_candidates() {
    let health = Health::new(HealthConfig {
        allowed_fails: 3,
        cooldown_time_secs: 30,
        min_samples: 4,
        error_rate: 0.5,
        latency_threshold_ms: 100,
        window_secs: 300,
        ..HealthConfig::default()
    });
    let healthy = Uuid::new_v4();
    let sick = Uuid::new_v4();
    let start = tokio::time::Instant::now().into_std();

    for _ in 0..4 {
        health.record_at(healthy, "m", true, Some(Duration::from_millis(50)), start);
    }
    for _ in 0..4 {
        health.record_at(sick, "m", false, None, start);
    }

    let view = health.view_at(start);
    assert_eq!(view.len(), 2);
    assert!(!view.is_unhealthy(healthy, "m"));
    assert!(view.is_unhealthy(sick, "m"));
    assert_eq!(view.wait(sick, "m"), Some(Duration::from_secs(30)));
    assert!(view.score(healthy, "m") < view.score(sick, "m"));
    assert_eq!(view.score(Uuid::new_v4(), "m"), 0.0);
    assert!(view.config().latency_threshold().is_some());

    let ranked: Vec<Uuid> = {
        let mut rows: Vec<(f64, Uuid)> = view
            .iter()
            .map(|(conn, model, _)| (view.score(conn, model), conn))
            .collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        rows.into_iter().map(|(_, conn)| conn).collect()
    };
    assert_eq!(ranked, vec![healthy, sick]);
}

#[tokio::test(start_paused = true)]
async fn breaker_benches_a_degraded_candidate_without_opening_the_connection() {
    let breaker = Breaker::with_health(HealthConfig {
        allowed_fails: 10,
        cooldown_time_secs: 30,
        min_samples: 4,
        error_rate: 0.5,
        window_secs: 300,
        ..HealthConfig::default()
    });
    let conn = Uuid::new_v4();
    let now = tokio::time::Instant::now().into_std();

    for _ in 0..4 {
        breaker.record_failure_for_at(conn, "m", 500, None, now);
    }
    assert!(
        breaker.check_at(conn, now).is_none(),
        "four failures under allowed_fails 10 leave the connection closed"
    );
    assert!(
        breaker.check_model_at(conn, "m", now).is_none(),
        "a plain failure is not a model cooldown"
    );
    assert_eq!(
        breaker
            .check_candidate_at(conn, "m", now)
            .map(|wait| wait.as_secs()),
        Some(30),
        "the rolling error rate benches the candidate on its own"
    );
    assert_eq!(
        breaker.health_view_at(now).wait(conn, "m"),
        Some(Duration::from_secs(30))
    );
    assert!(breaker.is_unhealthy(conn, "m"));

    assert!(
        breaker
            .check_candidate_at(conn, "m", now + Duration::from_secs(31))
            .is_none(),
        "the bench expires on its own"
    );

    breaker.record_success_for(conn, "m");
    assert!(
        breaker.check_candidate_at(conn, "m", now).is_none(),
        "a success clears the bench and the model cooldown"
    );
}

#[tokio::test(start_paused = true)]
async fn breaker_retry_after_benches_the_candidate_for_every_status() {
    let breaker = Breaker::new();
    let conn = Uuid::new_v4();
    let now = tokio::time::Instant::now().into_std();

    breaker.record_failure_for_at(conn, "m", 503, Some(Duration::from_secs(120)), now);
    assert_eq!(
        breaker
            .check_candidate_at(conn, "m", now)
            .map(|wait| wait.as_secs()),
        Some(120),
        "a 503 with Retry-After: 120 benches the candidate for the hint"
    );
    assert_eq!(
        breaker
            .check_model_at(conn, "m", now)
            .map(|wait| wait.as_secs()),
        Some(120)
    );
    assert!(
        breaker.check_at(conn, now).is_none(),
        "one failure does not open the connection breaker"
    );

    breaker.record_success_for(conn, "m");
    assert!(breaker.check_candidate_at(conn, "m", now).is_none());
}

#[tokio::test(start_paused = true)]
async fn retry_after_is_capped_at_the_backoff_ceiling() {
    let breaker = Breaker::new();
    let conn = Uuid::new_v4();
    let now = tokio::time::Instant::now().into_std();
    breaker.record_failure_for_at(conn, "m", 503, Some(Duration::from_secs(86_400)), now);
    assert_eq!(
        breaker
            .check_candidate_at(conn, "m", now)
            .map(|wait| wait.as_secs()),
        Some(3600)
    );
}

#[tokio::test(start_paused = true)]
async fn a_probe_ok_follows_the_epoch_bound_path() {
    let breaker = Breaker::new();
    let conn = Uuid::new_v4();
    let start = tokio::time::Instant::now().into_std();
    for _ in 0..3 {
        breaker.record_failure_at(conn, 500, None, start);
    }
    let stale = breaker
        .claim_at(conn, start + Duration::from_secs(31))
        .expect("first half-open probe");
    breaker.record_failure_at(conn, 500, None, start + Duration::from_secs(32));
    assert!(
        !breaker.record_probe_ok(conn, "m", stale),
        "a stale probe epoch cannot close the breaker"
    );
    assert!(breaker
        .check_at(conn, start + Duration::from_secs(32))
        .is_some());
    assert_eq!(
        breaker.health_signal(conn, "m").samples,
        0,
        "a rejected probe result does not feed the window"
    );

    let current = breaker
        .claim_at(conn, start + Duration::from_secs(63))
        .expect("second half-open probe");
    assert!(breaker.record_probe_ok(conn, "m", current));
    assert!(breaker
        .check_at(conn, start + Duration::from_secs(63))
        .is_none());
    assert_eq!(breaker.health_signal(conn, "m").samples, 1);
}

#[tokio::test(start_paused = true)]
async fn a_stale_probe_ok_cannot_close_a_reopened_breaker() {
    let breaker = Breaker::with_health(HealthConfig {
        window_secs: 3600,
        ..HealthConfig::default()
    });
    let conn = Uuid::new_v4();
    let start = tokio::time::Instant::now().into_std();

    breaker.record_failure_for_at(conn, "m", 429, Some(Duration::from_secs(3600)), start);
    for _ in 0..3 {
        breaker.record_failure_for_at(conn, "m", 500, None, start);
    }

    let first = breaker
        .claim_at(conn, start + Duration::from_secs(31))
        .expect("half-open probe");
    breaker.record_failure_for_at(conn, "m", 500, None, start + Duration::from_secs(31));
    assert!(breaker
        .check_at(conn, start + Duration::from_secs(31))
        .is_some());

    let second = breaker
        .claim_at(conn, start + Duration::from_secs(62))
        .expect("half-open probe of the new epoch");
    let before = breaker.health_signal(conn, "m");
    assert!(
        !breaker.record_probe_ok_at(conn, "m", first, start + Duration::from_secs(62)),
        "the probe belongs to a half-open window that has already reopened"
    );
    assert_eq!(
        breaker.health_signal(conn, "m").samples,
        before.samples,
        "a rejected probe result records nothing"
    );
    assert_eq!(
        breaker
            .check_model_at(conn, "m", start + Duration::from_secs(62))
            .map(|wait| wait.as_secs()),
        Some(3538),
        "a rejected probe result must not clear another failure's cooldown"
    );

    assert!(breaker.record_probe_ok_at(conn, "m", second, start + Duration::from_secs(62)));
    assert!(
        breaker
            .check_model_at(conn, "m", start + Duration::from_secs(62))
            .is_none(),
        "a current probe that answers ok clears the model cooldown"
    );
    assert_eq!(breaker.health_signal(conn, "m").samples, before.samples + 1);
}

#[tokio::test(start_paused = true)]
async fn a_probe_fail_records_a_failure_through_the_same_path() {
    let breaker = Breaker::with_health(HealthConfig {
        allowed_fails: 1,
        cooldown_time_secs: 30,
        ..HealthConfig::default()
    });
    let conn = Uuid::new_v4();
    let start = tokio::time::Instant::now().into_std();

    assert!(breaker.record_probe_fail(conn, "m", 500, None, ProbeTicket::None));
    assert!(
        breaker.check_at(conn, start).is_some(),
        "one allowed fail trips"
    );
    assert_eq!(breaker.health_signal(conn, "m").failures, 1);
    assert_eq!(breaker.health_signal(conn, "m").samples, 1);

    let stale = ProbeTicket::Probe { epoch: 99 };
    assert!(
        !breaker.record_probe_fail(conn, "m", 500, None, stale),
        "a probe for an epoch that is not current is ignored"
    );
    assert_eq!(breaker.health_signal(conn, "m").samples, 1);
}

#[test]
fn health_view_is_a_plain_snapshot() {
    let health = Health::new(HealthConfig::default());
    let conn = Uuid::new_v4();
    health.record(conn, "m", true, Some(Duration::from_millis(5)));
    let view: HealthView = health.view();
    assert_eq!(view.len(), 1);
    assert_eq!(
        view.get(conn, "m")
            .and_then(|s| s.mean_latency)
            .map(|d| d.as_millis()),
        Some(5)
    );

    health.clear();
    assert_eq!(health.tracked(), 0);
    assert_eq!(signal_of(&health, conn, "m"), HealthSignal::default());
}
