use super::{plan_models, plan_of, resp, upstream};
use bytes::Bytes;
use futures_util::StreamExt;
use rrouter_core::{ChatResponse, Error};
use rrouter_router::breaker::{BreakerState, ProbeOutcome, ProbeTicket};
use rrouter_router::dispatch::RetryPolicy;
use rrouter_router::stream_dispatch::{byte_stream, collect_stream};
use rrouter_router::{Breaker, Candidate, Dispatcher, Plan};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

#[tokio::test(start_paused = true)]
async fn breaker_trips_opens_probes_and_reopens() {
    let breaker = Breaker::new();
    let id = Uuid::new_v4();
    assert!(breaker.check(id).is_none());

    for _ in 0..2 {
        breaker.record_failure(id, 500, None);
    }
    assert!(breaker.is_available(id), "2 failures must not trip");
    breaker.record_failure(id, 500, None);
    let wait = breaker.check(id).expect("open after 3 failures");
    assert!(
        wait > Duration::ZERO && wait <= Duration::from_secs(30),
        "{wait:?}"
    );
    assert!(matches!(breaker.state(id), BreakerState::Open { .. }));

    let later = tokio::time::Instant::now().into_std() + Duration::from_secs(31);
    assert!(breaker.check_at(id, later).is_none());
    assert!(matches!(
        breaker.state_at(id, later),
        BreakerState::HalfOpen { .. }
    ));
    breaker.record_success(id);
    assert_eq!(breaker.state(id), BreakerState::Closed);

    for _ in 0..3 {
        breaker.record_failure(id, 500, None);
    }
    let later = tokio::time::Instant::now().into_std() + Duration::from_secs(31);
    assert!(breaker.check_at(id, later).is_none());
    breaker.record_failure(id, 500, None);
    assert!(matches!(breaker.state(id), BreakerState::Open { .. }));
    assert!(breaker
        .check_at(id, tokio::time::Instant::now().into_std())
        .is_some());
}

#[tokio::test(start_paused = true)]
async fn half_open_admits_exactly_one_probe() {
    let breaker = Breaker::new();
    let id = Uuid::new_v4();
    for _ in 0..3 {
        breaker.record_failure(id, 500, None);
    }
    let later = tokio::time::Instant::now().into_std() + Duration::from_secs(31);

    assert!(breaker.check_at(id, later).is_none());
    assert!(breaker.check_at(id, later).is_none());

    assert!(matches!(
        breaker.claim_at(id, later),
        Ok(ProbeTicket::Probe { .. })
    ));
    assert!(breaker.claim_at(id, later).is_err());
    assert!(breaker.check_at(id, later).is_some());
    assert!(!breaker.is_available(id));

    breaker.record_failure_at(id, 500, None, later);
    assert_eq!(breaker.check_at(id, later).unwrap().as_secs(), 30);

    let later = later + Duration::from_secs(31);
    assert!(matches!(
        breaker.claim_at(id, later),
        Ok(ProbeTicket::Probe { .. })
    ));
    breaker.record_success(id);
    assert!(breaker.check(id).is_none());
}

#[tokio::test(start_paused = true)]
async fn unclaimed_candidate_never_leaks_a_probe_slot() {
    let breaker = Breaker::new();
    let id = Uuid::new_v4();
    for _ in 0..3 {
        breaker.record_failure(id, 500, None);
    }
    let later = tokio::time::Instant::now().into_std() + Duration::from_secs(31);
    assert!(breaker.check_at(id, later).is_none());
    assert!(matches!(
        breaker.claim_at(id, later),
        Ok(ProbeTicket::Probe { .. })
    ));
    breaker.record_success(id);
    assert!(breaker.check(id).is_none());
}

#[tokio::test]
async fn streamed_success_settles_the_breaker_on_drop() {
    let breaker = Arc::new(Breaker::new());
    let plan = plan_of(1);
    let conn = plan.candidates[0].connection;

    breaker.record_failure(conn, 500, None);
    breaker.record_failure(conn, 500, None);

    let (_, committed, _) = Dispatcher::with_shared_breaker(breaker.clone())
        .run_streaming(&plan, |_c| async {
            Ok(byte_stream(futures_util::stream::iter(vec![Ok(
                Bytes::from_static(b"data: x\n\n"),
            )])))
        })
        .await
        .expect("stream accepted");

    let mut committed = committed;
    while committed.next().await.is_some() {}
    drop(committed);

    for _ in 0..2 {
        breaker.record_failure(conn, 500, None);
    }
    assert!(
        matches!(breaker.state(conn), BreakerState::Closed),
        "dropping a healthy committed stream must count as a success; got {:?}",
        breaker.state(conn)
    );
    assert!(
        breaker.claim(conn).is_ok(),
        "no probe slot may be left taken"
    );
}

#[test]
fn model_rate_limit_does_not_clear_connection_failure_streak() {
    let breaker = Breaker::new();
    let conn = Uuid::new_v4();
    for _ in 0..2 {
        breaker.record_failure_for(conn, "a", 500, None);
    }
    assert!(breaker.check(conn).is_none(), "two failures stay closed");

    breaker.record_failure_for(conn, "b", 429, None);
    assert!(breaker.check(conn).is_none(), "429 stays connection-closed");
    breaker.record_failure_for(conn, "a", 500, None);
    assert!(
        breaker.check(conn).is_some(),
        "the third server failure must still trip the breaker"
    );
}

#[tokio::test(start_paused = true)]
async fn rate_limit_answered_closes_half_open_without_resetting_failures() {
    let breaker = Breaker::new();
    let conn = Uuid::new_v4();
    let now = tokio::time::Instant::now().into_std();
    for _ in 0..3 {
        breaker.record_failure_for_at(conn, "a", 500, None, now);
    }
    assert!(matches!(
        breaker.state_at(conn, now),
        BreakerState::Open { .. }
    ));
    let probe = breaker
        .claim_candidate_at(conn, "a", now + Duration::from_secs(31))
        .expect("half-open probe");
    assert!(matches!(probe, ProbeTicket::Probe { .. }));
    breaker.record_failure_for_ticket_at(
        conn,
        "a",
        429,
        None,
        probe,
        now + Duration::from_secs(31),
    );
    assert!(
        matches!(
            breaker.state_at(conn, now + Duration::from_secs(31)),
            BreakerState::Closed
        ),
        "a 429 answer closes the half-open probe"
    );
    breaker.record_failure_for_at(conn, "a", 500, None, now + Duration::from_secs(31));
    assert!(
        breaker
            .check_at(conn, now + Duration::from_secs(31))
            .is_some(),
        "the preserved failure count still trips on the next server error"
    );
}

#[tokio::test]
async fn repeated_failures_open_the_first_candidate_and_skip_it() {
    let dispatcher = Dispatcher::new(Breaker::new());
    let plan = plan_of(2);
    let first = plan.candidates[0].connection;
    for _ in 0..3 {
        dispatcher.breaker().record_failure(first, 503, None);
    }
    assert!(!dispatcher.breaker().is_available(first));

    let seen = AtomicUsize::new(0);
    let outcome = dispatcher
        .run(&plan, |c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move {
                if c.connection == first {
                    Err(upstream(503))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .unwrap();
    assert_eq!(
        seen.load(Ordering::SeqCst),
        1,
        "open breaker must not be sent to"
    );
    assert_eq!(outcome.candidate.connection, plan.candidates[1].connection);
}

#[tokio::test(start_paused = true)]
async fn rate_limited_candidate_does_not_block_an_eligible_one() {
    let breaker = Arc::new(Breaker::new());
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker));
    let plan = plan_of(2);
    let blocked = plan.candidates[0].connection;
    let healthy = plan.candidates[1].connection;
    breaker.record_failure(blocked, 429, Some(Duration::from_secs(30)));

    let started = tokio::time::Instant::now();
    let outcome = dispatcher
        .run(&plan, move |c| async move {
            if c.connection == blocked {
                Err(upstream(429))
            } else {
                Ok(resp("m"))
            }
        })
        .await
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(outcome.candidate.connection, healthy);
}

#[tokio::test(start_paused = true)]
async fn skipped_candidate_is_waited_for_once_when_nothing_else_is_eligible() {
    let breaker = Arc::new(Breaker::with_policy(1, Duration::from_millis(300), 1));
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker));
    let plan = plan_of(1);
    let only = plan.candidates[0].connection;
    breaker.record_failure(only, 500, None);
    assert!(breaker.check(only).is_some());

    let started = tokio::time::Instant::now();
    let outcome = dispatcher
        .run(&plan, |_c| async move { Ok(resp("m")) })
        .await
        .unwrap();
    assert_eq!(outcome.candidate.connection, only);
    assert!(
        started.elapsed() >= Duration::from_millis(250),
        "{:?}",
        started.elapsed()
    );
    assert!(
        started.elapsed() <= Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn cancelled_attempt_releases_the_probe_slot() {
    let breaker = Arc::new(Breaker::with_policy(1, Duration::ZERO, 1));
    let plan = plan_of(1);
    let conn = plan.candidates[0].connection;

    breaker.record_failure(conn, 500, None);
    assert!(matches!(
        breaker.state(conn),
        BreakerState::Open { .. } | BreakerState::HalfOpen { .. }
    ));

    let dispatcher = Dispatcher::with_shared_breaker(breaker.clone());
    let cancelled = tokio::time::timeout(
        Duration::from_millis(50),
        dispatcher.run(&plan, |_c| async {
            std::future::pending::<Result<ChatResponse, Error>>().await
        }),
    )
    .await;
    assert!(
        cancelled.is_err(),
        "the attempt must have been cancelled mid-flight"
    );

    assert!(
        breaker.check(conn).is_none(),
        "a cancelled attempt must not leave the probe slot taken"
    );
    assert!(
        breaker.claim(conn).is_ok(),
        "account must be probeable again"
    );
}

#[tokio::test]
async fn client_error_does_not_trip_a_healthy_account() {
    let dispatcher = Dispatcher::new(Breaker::new());
    let plan = plan_of(1);
    let conn = plan.candidates[0].connection;

    for _ in 0..3 {
        let outcome = dispatcher
            .run(&plan, |_c| async {
                Err::<ChatResponse, _>(Error::BadRequest("messages is required".into()))
            })
            .await
            .unwrap();
        assert!(outcome.result.is_err());
    }
    assert!(
        matches!(dispatcher.breaker().state(conn), BreakerState::Closed),
        "client errors must not count toward the account's failure streak"
    );
    assert!(
        dispatcher.breaker().claim(conn).is_ok(),
        "account must stay eligible"
    );
}

#[tokio::test]
async fn model_rate_limit_does_not_block_a_sibling_model() {
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a", "b"]);
    let breaker = Arc::new(Breaker::new());
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker));
    let outcome = dispatcher
        .run(&plan, |candidate| async move {
            if candidate.model == "a" {
                Err(upstream(429))
            } else {
                Ok(resp(&candidate.model))
            }
        })
        .await
        .expect("model b answers");
    assert_eq!(outcome.candidate.model, "b");
    assert!(
        breaker.check_model(connection, "a").is_some(),
        "the limited model cools down"
    );
    assert!(
        breaker.check_model(connection, "b").is_none(),
        "the sibling model is untouched"
    );
    assert!(
        breaker.check(connection).is_none(),
        "the connection-wide breaker stays closed"
    );
}

#[tokio::test]
async fn streamed_model_rate_limit_does_not_block_a_sibling_model() {
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a", "b"]);
    let breaker = Arc::new(Breaker::new());
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker));
    let (candidate, stream, _) = dispatcher
        .run_streaming(&plan, |candidate| async move {
            if candidate.model == "a" {
                Err(upstream(429))
            } else {
                Ok(byte_stream(futures_util::stream::once(async {
                    Ok(Bytes::from_static(b"ok"))
                })))
            }
        })
        .await
        .expect("model b streams");
    assert_eq!(candidate.model, "b");
    assert_eq!(collect_stream(stream).await.expect("body"), b"ok");
    assert!(breaker.check_model(connection, "a").is_some());
    assert!(breaker.check(connection).is_none());
}

#[test]
fn connection_wide_failures_still_block_every_model() {
    for status in [401, 403, 500, 503] {
        let breaker = Breaker::new();
        let connection = Uuid::new_v4();
        for _ in 0..3 {
            breaker.record_failure_for(connection, "a", status, None);
        }
        assert!(
            breaker.check(connection).is_some(),
            "status {status} must open the connection breaker"
        );
        assert!(
            breaker.check_model(connection, "a").is_none(),
            "status {status} is not a model cooldown"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn model_cooldown_expires_and_success_clears_it() {
    let breaker = Breaker::new();
    let connection = Uuid::new_v4();
    let now = tokio::time::Instant::now().into_std();
    breaker.record_failure_for_at(connection, "a", 429, Some(Duration::from_secs(30)), now);
    assert_eq!(
        breaker
            .check_model_at(connection, "a", now)
            .map(|w| w.as_secs()),
        Some(30)
    );
    assert!(
        breaker
            .check_model_at(connection, "a", now + Duration::from_secs(31))
            .is_none(),
        "the cooldown expires"
    );

    breaker.record_failure_for_at(connection, "b", 429, None, now);
    assert!(breaker.check_model_at(connection, "b", now).is_some());
    breaker.record_success_for(connection, "b");
    assert!(breaker.check_model(connection, "b").is_none());
}

#[tokio::test(start_paused = true)]
async fn all_candidates_cooling_down_is_a_429_not_a_404() {
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a", "b"]);
    let breaker = Arc::new(Breaker::new());
    let now = tokio::time::Instant::now().into_std();
    for model in ["a", "b"] {
        breaker.record_failure_for_at(connection, model, 429, None, now);
    }
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker));
    let error = dispatcher
        .run(&plan, |_| async { Ok(resp("never sent")) })
        .await
        .expect_err("nothing is eligible");
    assert_eq!(error.status(), 429, "{error:?}");
    assert_eq!(error.code(), Some("all_candidates_cooling_down"));
    assert!(
        error.to_string().contains("combo"),
        "the message names the model: {error}"
    );
    assert!(
        error.retry_after_secs().is_some_and(|secs| secs >= 29),
        "{error:?}"
    );

    let empty = Plan {
        model: "missing".into(),
        candidates: Vec::new(),
        stream: false,
        route: Vec::new(),
    };
    let error = dispatcher
        .run(&empty, |_| async { Ok(resp("never sent")) })
        .await
        .expect_err("empty plan");
    assert_eq!(error.status(), 404, "{error:?}");
}

#[tokio::test(start_paused = true)]
async fn a_request_waits_for_an_in_flight_probe() {
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a"]);
    let breaker = Arc::new(Breaker::with_policy(1, Duration::ZERO, 1));
    breaker.record_failure(connection, 500, None);
    let probe = breaker.claim(connection).expect("half-open probe");
    assert!(matches!(probe, ProbeTicket::Probe { .. }));
    let release = Arc::clone(&breaker);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        release.record_success_for_ticket(connection, "a", probe);
    });
    let dispatcher =
        Dispatcher::with_shared_breaker(Arc::clone(&breaker)).with_retry_policy(RetryPolicy {
            attempts: 0,
            budget: Some(Duration::from_secs(3)),
            ..RetryPolicy::default()
        });
    let started = tokio::time::Instant::now();
    let outcome = dispatcher
        .run(&plan, |_| async { Ok::<_, Error>(resp("a")) })
        .await
        .expect("waits for the probe instead of failing");
    assert_eq!(outcome.candidate.connection, connection);
    assert!(
        started.elapsed() >= Duration::from_millis(100),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn a_probe_still_in_flight_reports_a_short_retry() {
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a"]);
    let breaker = Arc::new(Breaker::with_policy(1, Duration::ZERO, 1));
    breaker.record_failure(connection, 500, None);
    let _probe = breaker.claim(connection).expect("half-open probe");
    let dispatcher =
        Dispatcher::with_shared_breaker(Arc::clone(&breaker)).with_retry_policy(RetryPolicy {
            attempts: 0,
            budget: Some(Duration::from_millis(300)),
            ..RetryPolicy::default()
        });
    let started = tokio::time::Instant::now();
    let error = dispatcher
        .run(&plan, |_| async { Ok::<_, Error>(resp("a")) })
        .await
        .expect_err("probe still held");
    assert_eq!(error.status(), 503, "{error:?}");
    assert_eq!(
        error.code(),
        Some("all_candidates_unavailable"),
        "{error:?}"
    );
    assert!(
        error.retry_after_secs().is_some_and(|secs| secs <= 2),
        "{error:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn a_short_cooldown_after_failover_is_waited_for() {
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let plan = Plan {
        model: "m".into(),
        candidates: vec![
            Candidate {
                provider: "p".into(),
                model: "m".into(),
                connection: first,
                priority: 0,
                dialect: rrouter_core::Dialect::OpenAiChat,
            },
            Candidate {
                provider: "p".into(),
                model: "m".into(),
                connection: second,
                priority: 1,
                dialect: rrouter_core::Dialect::OpenAiChat,
            },
        ],
        stream: false,
        route: Vec::new(),
    };
    let breaker = Arc::new(Breaker::new());
    breaker.record_failure_for_at(
        second,
        "m",
        429,
        Some(Duration::from_millis(400)),
        tokio::time::Instant::now().into_std(),
    );
    let dispatcher =
        Dispatcher::with_shared_breaker(Arc::clone(&breaker)).with_retry_policy(RetryPolicy {
            attempts: 0,
            budget: Some(Duration::from_secs(3)),
            ..RetryPolicy::default()
        });
    let sent: Arc<Mutex<Vec<Uuid>>> = Arc::default();
    let started = tokio::time::Instant::now();
    let outcome = dispatcher
        .run(&plan, |candidate| {
            let sent = Arc::clone(&sent);
            async move {
                sent.lock().unwrap().push(candidate.connection);
                if candidate.connection == first {
                    Err::<ChatResponse, Error>(upstream(503))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .expect("second answers once its cooldown ends");
    assert_eq!(outcome.candidate.connection, second);
    assert!(
        started.elapsed() >= Duration::from_millis(300),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(sent.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_streamed_probe_closes_the_breaker_when_the_stream_opens() {
    let breaker = Arc::new(Breaker::with_policy(1, Duration::from_millis(50), 1));
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a"]);
    breaker.record_failure(connection, 500, None);
    assert!(matches!(
        breaker.state(connection),
        BreakerState::Open { .. }
    ));
    let (_, stream, _) = Dispatcher::with_shared_breaker(Arc::clone(&breaker))
        .run_streaming(&plan, |_c| async {
            Ok(byte_stream(futures_util::stream::iter(vec![Ok(
                Bytes::from_static(b"data: x\n\n"),
            )])))
        })
        .await
        .expect("probe accepted");
    assert!(
        matches!(breaker.state(connection), BreakerState::Closed),
        "got {:?}",
        breaker.state(connection)
    );
    assert!(breaker.check(connection).is_none());
    drop(stream);
}

fn model_access_refusal() -> Error {
    Error::Upstream {
        provider: "p".into(),
        status: 403,
        body: r#"{"error":{"message":"Please subscribe to model in the API Key: m","type":"permission_error"}}"#
            .into(),
        payload: None,
    }
}

#[tokio::test(start_paused = true)]
async fn a_model_access_refusal_gives_the_half_open_probe_back() {
    let breaker = Breaker::new();
    let conn = Uuid::new_v4();
    let now = tokio::time::Instant::now().into_std();
    for _ in 0..3 {
        breaker.record_failure_for_at(conn, "a", 500, None, now);
    }
    let later = now + Duration::from_secs(31);
    let probe = breaker
        .claim_candidate_at(conn, "a", later)
        .expect("half-open probe");
    assert!(matches!(probe, ProbeTicket::Probe { .. }));

    breaker.record_error_for_ticket_at(conn, "a", &model_access_refusal(), probe, later);

    assert_eq!(
        breaker.state_at(conn, later),
        BreakerState::Closed,
        "an account that answered was reachable, so the probe slot is back"
    );
    assert!(
        breaker.check_model_at(conn, "a", later).is_some(),
        "the refused model stays paused"
    );
    assert!(
        matches!(
            breaker.claim_candidate_at(conn, "b", later),
            Ok(ProbeTicket::None)
        ),
        "another model on the same account is sent at once"
    );
}

fn open_half_open(breaker: &Breaker, conn: Uuid, now: std::time::Instant) -> std::time::Instant {
    for _ in 0..3 {
        breaker.record_failure_for_at(conn, "a", 500, None, now);
    }
    now + Duration::from_secs(31)
}

#[tokio::test(start_paused = true)]
async fn a_stale_model_access_refusal_leaves_the_newer_probe_alone() {
    let breaker = Breaker::new();
    let conn = Uuid::new_v4();
    let now = tokio::time::Instant::now().into_std();
    let first = open_half_open(&breaker, conn, now);
    let stale = breaker
        .claim_candidate_at(conn, "a", first)
        .expect("first probe");
    breaker.record_failure_for_at(conn, "a", 500, None, first);
    let second = first + Duration::from_secs(31);
    let current = breaker
        .claim_candidate_at(conn, "a", second)
        .expect("probe of the newer epoch");
    assert!(matches!(current, ProbeTicket::Probe { .. }));

    breaker.record_error_for_ticket_at(conn, "a", &model_access_refusal(), stale, second);

    assert!(
        matches!(
            breaker.state_at(conn, second),
            BreakerState::HalfOpen { .. }
        ),
        "a ticket from an older epoch must not close the newer probe"
    );
    assert!(
        breaker.check_model_at(conn, "a", second).is_some(),
        "the refused model is still cooled"
    );
    assert!(
        breaker.claim_candidate_at(conn, "b", second).is_err(),
        "the newer probe still owns the only slot"
    );
    breaker.record_success_for_ticket(conn, "b", current);
    assert_eq!(breaker.state_at(conn, second), BreakerState::Closed);
}

#[tokio::test(start_paused = true)]
async fn a_committed_stream_failure_leaves_another_requests_probe_alone() {
    let breaker = Breaker::new();
    let conn = Uuid::new_v4();
    let now = tokio::time::Instant::now().into_std();
    let later = open_half_open(&breaker, conn, now);
    let probe = breaker
        .claim_candidate_at(conn, "a", later)
        .expect("half-open probe");

    breaker.record_error_for_at(conn, "a", &model_access_refusal(), later);

    assert!(
        matches!(breaker.state_at(conn, later), BreakerState::HalfOpen { .. }),
        "the committed stream consumed its ticket at open, so it owns no slot"
    );
    assert!(breaker.check_model_at(conn, "a", later).is_some());
    assert!(breaker.claim_candidate_at(conn, "b", later).is_err());
    breaker.record_success_ticket(conn, probe);
}

#[tokio::test(start_paused = true)]
async fn a_model_access_probe_does_not_lock_the_account_for_the_next_model() {
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a", "b"]);
    let breaker = Arc::new(Breaker::new());
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker)).with_max_attempts(2);
    for _ in 0..3 {
        breaker.record_failure(connection, 503, None);
    }
    tokio::time::advance(Duration::from_secs(31)).await;

    let outcome = dispatcher
        .run(&plan, |candidate| async move {
            if candidate.model == "a" {
                Err(model_access_refusal())
            } else {
                Ok(resp("b"))
            }
        })
        .await
        .expect("the sibling model on the same account is sent");
    assert_eq!(outcome.candidate.model, "b");
    assert_eq!(outcome.result.expect("b answers").model, "b");
    assert!(
        breaker.check_model(connection, "a").is_some(),
        "the refused model stays paused"
    );
    assert!(
        breaker.check(connection).is_none(),
        "the account answers again"
    );
}

#[tokio::test(start_paused = true)]
async fn a_streamed_model_access_probe_does_not_lock_the_account_for_the_next_model() {
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a", "b"]);
    let breaker = Arc::new(Breaker::new());
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker)).with_max_attempts(2);
    for _ in 0..3 {
        breaker.record_failure(connection, 503, None);
    }
    tokio::time::advance(Duration::from_secs(31)).await;

    let (candidate, stream, _) = dispatcher
        .run_streaming(&plan, |candidate| async move {
            if candidate.model == "a" {
                Err(model_access_refusal())
            } else {
                Ok(byte_stream(futures_util::stream::once(async {
                    Ok(Bytes::from_static(b"ok"))
                })))
            }
        })
        .await
        .expect("the sibling model streams");
    assert_eq!(candidate.model, "b");
    assert_eq!(collect_stream(stream).await.expect("body"), b"ok");
    assert!(breaker.check_model(connection, "a").is_some());
    assert!(breaker.check(connection).is_none());
}

#[tokio::test(start_paused = true)]
async fn a_slow_ordinary_request_cannot_close_a_newer_probe() {
    let breaker = Breaker::new();
    let conn = Uuid::new_v4();
    let now = tokio::time::Instant::now().into_std();
    let later = open_half_open(&breaker, conn, now);
    let probe = breaker
        .claim_candidate_at(conn, "a", later)
        .expect("probe of the new epoch");

    breaker.record_error_for_at(conn, "a", &model_access_refusal(), later);

    assert!(
        matches!(breaker.state_at(conn, later), BreakerState::HalfOpen { .. }),
        "an ordinary request that owns no slot cannot close the probe"
    );
    assert!(
        breaker.check_model_at(conn, "a", later).is_some(),
        "the refused model is still paused"
    );
    assert!(
        breaker.claim_candidate_at(conn, "b", later).is_err(),
        "the probe still holds the only slot"
    );
    breaker.record_success_ticket(conn, probe);
}

#[tokio::test(start_paused = true)]
async fn a_health_ping_429_gives_the_probe_slot_back() {
    let breaker = Breaker::new();
    let conn = Uuid::new_v4();
    let now = tokio::time::Instant::now().into_std();
    let later = open_half_open(&breaker, conn, now);
    let probe = breaker.claim_candidate_at(conn, "a", later).expect("probe");
    assert!(breaker.record_probe_fail_at(conn, "a", 429, None, probe, later));
    assert_eq!(
        breaker.state_at(conn, later),
        BreakerState::Closed,
        "the ping answered, so the probe slot is back"
    );
    assert!(
        matches!(
            breaker.claim_candidate_at(conn, "b", later),
            Ok(ProbeTicket::None)
        ),
        "another model is sent at once"
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_health_ping_outcome_gives_the_probe_slot_back() {
    let breaker = Breaker::new();
    let conn = Uuid::new_v4();
    let now = tokio::time::Instant::now().into_std();
    let later = open_half_open(&breaker, conn, now);
    let probe = breaker
        .claim_candidate_at(conn, "a", later)
        .expect("probe");

    breaker.liveness().settle_at(
        conn,
        "a",
        probe,
        later,
        ProbeOutcome::Failed {
            status: 429,
            retry_after: None,
        },
    );

    assert_eq!(
        breaker.state_at(conn, later),
        BreakerState::Closed,
        "the health ping answered, so the probe slot is back"
    );
    assert!(
        matches!(
            breaker.claim_candidate_at(conn, "b", later),
            Ok(ProbeTicket::None)
        ),
        "another model is sent at once"
    );
}
