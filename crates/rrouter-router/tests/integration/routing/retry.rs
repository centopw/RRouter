use super::{plan_of, resp, upstream};
use bytes::Bytes;
use futures_util::StreamExt;
use rrouter_core::{ChatResponse, Error, Refusal};
use rrouter_router::breaker::BreakerState;
use rrouter_router::dispatch::{AttemptOutcome, RetryPolicy};
use rrouter_router::stream_dispatch::{byte_stream, collect_stream};
use rrouter_router::{Breaker, Dispatcher};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

fn upstream_retry_after(status: u16, secs: u64) -> Error {
    Error::Upstream {
        provider: "p".into(),
        status,
        body: String::new(),
        payload: Some(serde_json::json!({ "retry_after": secs })),
    }
}

fn retrying(attempts: usize, base_ms: u64, max_ms: u64) -> Dispatcher {
    Dispatcher::new(Breaker::new()).with_retry_policy(RetryPolicy {
        attempts,
        base: Duration::from_millis(base_ms),
        max: Duration::from_millis(max_ms),
        budget: None,
    })
}

#[tokio::test(start_paused = true)]
async fn rate_limit_backoff_is_exponential_and_honors_retry_after() {
    let breaker = Breaker::new();
    let id = Uuid::new_v4();
    let now = tokio::time::Instant::now().into_std();
    let mut last = Duration::ZERO;
    for expected in [30u64, 60, 120] {
        breaker.record_failure_at(id, 429, None, now);
        let wait = breaker.check_at(id, now).expect("429 opens");
        assert_eq!(wait.as_secs(), expected);
        assert!(wait >= last);
        last = wait;
    }

    breaker.record_failure_at(id, 429, Some(Duration::from_secs(7)), now);
    assert_eq!(breaker.check_at(id, now).unwrap().as_secs(), 7);
    breaker.record_success(id);
    breaker.record_failure_at(id, 429, Some(Duration::from_secs(9_000)), now);
    assert_eq!(breaker.check_at(id, now).unwrap().as_secs(), 3600);

    breaker.record_failure_at(id, 401, None, now);
    assert_eq!(breaker.check_at(id, now).unwrap().as_secs(), 300);
}

#[tokio::test]
async fn fallback_uses_second_candidate_and_opens_first_breaker() {
    let dispatcher = Dispatcher::new(Breaker::new());
    let plan = plan_of(2);
    let first = plan.candidates[0].connection;
    let seen = AtomicUsize::new(0);
    let outcome: AttemptOutcome<ChatResponse> = dispatcher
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
    assert_eq!(outcome.result.unwrap().model, "m");
    assert_eq!(outcome.candidate.connection, plan.candidates[1].connection);
    assert_eq!(seen.load(Ordering::SeqCst), 3);
    assert_eq!(dispatcher.breaker().state(first), BreakerState::Closed);
}

#[tokio::test]
async fn dead_credential_falls_through_to_the_next_account() {
    let dispatcher = Dispatcher::new(Breaker::new());
    let plan = plan_of(2);
    let dead = plan.candidates[0].connection;
    let seen = AtomicUsize::new(0);
    let outcome = dispatcher
        .run(&plan, |c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move {
                if c.connection == dead {
                    Err(Error::Unauthorized("provider claude refresh failed".into()))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .unwrap();
    assert_eq!(
        seen.load(Ordering::SeqCst),
        2,
        "a rejected credential fails over instead of replaying the dead account"
    );
    assert_eq!(outcome.candidate.connection, plan.candidates[1].connection);
    assert_eq!(outcome.result.unwrap().model, "m");
    assert!(matches!(
        dispatcher.breaker().state(dead),
        BreakerState::Open { .. }
    ));
}

#[tokio::test]
async fn non_retryable_error_stops_immediately() {
    let dispatcher = Dispatcher::new(Breaker::new());
    let plan = plan_of(3);
    let seen = AtomicUsize::new(0);
    let outcome = dispatcher
        .run(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err::<ChatResponse, _>(upstream(400)) }
        })
        .await
        .unwrap();
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    assert!(matches!(
        outcome.result,
        Err(Error::Upstream { status: 400, .. })
    ));
    assert!(dispatcher
        .breaker()
        .is_available(plan.candidates[0].connection));
}

#[tokio::test]
async fn streaming_retries_the_same_candidate_before_first_byte() {
    let dispatcher = retrying(2, 1, 50);
    let plan = plan_of(2);
    let first = plan.candidates[0].connection;
    let sent = Mutex::new(Vec::new());
    let (winner, stream, _) = dispatcher
        .run_streaming(&plan, |c| {
            let n = {
                let mut sent = sent.lock().unwrap();
                sent.push(c.connection);
                sent.len()
            };
            async move {
                if n < 3 {
                    Err(upstream(503))
                } else {
                    Ok(byte_stream(futures_util::stream::iter(vec![Ok(
                        Bytes::from_static(b"data: x\n\n"),
                    )])))
                }
            }
        })
        .await
        .unwrap();
    assert_eq!(winner.connection, first);
    assert_eq!(
        sent.into_inner().unwrap(),
        vec![first, first, first],
        "two retries stay on the same candidate, then it succeeds"
    );
    let body = collect_stream(stream).await.unwrap();
    assert_eq!(
        body, b"data: x\n\n",
        "the frame reaches the client exactly once"
    );
}

#[tokio::test]
async fn streaming_zero_retries_fails_over_immediately() {
    let dispatcher = retrying(0, 1, 50);
    let plan = plan_of(2);
    let first = plan.candidates[0].connection;
    let sent = Mutex::new(Vec::new());
    let (winner, stream, _) = dispatcher
        .run_streaming(&plan, |c| {
            sent.lock().unwrap().push(c.connection);
            async move {
                if c.connection == first {
                    Err(upstream(503))
                } else {
                    Ok(byte_stream(futures_util::stream::iter(vec![Ok(
                        Bytes::from_static(b"data: y\n\n"),
                    )])))
                }
            }
        })
        .await
        .unwrap();
    assert_eq!(winner.connection, plan.candidates[1].connection);
    assert_eq!(
        sent.into_inner().unwrap(),
        vec![plan.candidates[0].connection, plan.candidates[1].connection],
        "one open per candidate, no retry"
    );
    assert_eq!(collect_stream(stream).await.unwrap(), b"data: y\n\n");
}

#[tokio::test]
async fn streaming_client_error_is_never_retried() {
    let dispatcher = retrying(2, 1, 50);
    let plan = plan_of(2);
    let sent = Mutex::new(Vec::new());
    let err = match dispatcher
        .run_streaming(&plan, |c| {
            sent.lock().unwrap().push(c.connection);
            async move { Err(upstream(400)) }
        })
        .await
    {
        Ok(_) => panic!("a 400 must fail the request"),
        Err(err) => err,
    };
    assert!(matches!(err, Error::Upstream { status: 400, .. }));
    assert_eq!(
        sent.into_inner().unwrap(),
        vec![plan.candidates[0].connection],
        "a 400 must stop at the first send"
    );
    assert!(dispatcher
        .breaker()
        .is_available(plan.candidates[0].connection));
}

#[tokio::test]
async fn streaming_midstream_error_is_terminal_and_not_retried() {
    let dispatcher = retrying(2, 1, 50);
    let plan = plan_of(2);
    let sent = Mutex::new(Vec::new());
    let (winner, mut stream, _) = dispatcher
        .run_streaming(&plan, |c| {
            sent.lock().unwrap().push(c.connection);
            async move {
                Ok(byte_stream(futures_util::stream::iter(vec![
                    Ok(Bytes::from_static(b"partial")),
                    Err(upstream(502)),
                    Ok(Bytes::from_static(b"never")),
                ])))
            }
        })
        .await
        .unwrap();
    assert_eq!(winner.connection, plan.candidates[0].connection);
    assert_eq!(
        stream.next().await.expect("chunk").unwrap(),
        Bytes::from_static(b"partial")
    );
    let err = stream.next().await.expect("terminal error").unwrap_err();
    assert!(matches!(err, Error::Upstream { status: 502, .. }));
    assert!(
        stream.next().await.is_none(),
        "the error is terminal and surfaces once"
    );
    assert_eq!(
        sent.into_inner().unwrap(),
        vec![winner.connection],
        "no retry once bytes were emitted"
    );
    assert_eq!(
        dispatcher.breaker().state(winner.connection),
        BreakerState::Closed
    );
}

#[tokio::test]
async fn streaming_retries_count_as_one_breaker_failure() {
    let dispatcher = Dispatcher::with_shared_breaker(Arc::new(Breaker::with_policy(
        2,
        Duration::from_secs(30),
        1,
    )))
    .with_retry_policy(RetryPolicy {
        attempts: 2,
        base: Duration::from_millis(0),
        max: Duration::from_millis(0),
        budget: None,
    });
    let plan = plan_of(1);
    let conn = plan.candidates[0].connection;
    let seen = AtomicUsize::new(0);
    let err = match dispatcher
        .run_streaming(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err(upstream(503)) }
        })
        .await
    {
        Ok(_) => panic!("every open failed"),
        Err(err) => err,
    };
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(seen.load(Ordering::SeqCst), 3);
    assert_eq!(
        dispatcher.breaker().state(conn),
        BreakerState::Closed,
        "three sends of one candidate must not trip a threshold-2 breaker"
    );
}

#[tokio::test]
async fn streaming_retries_stay_inside_the_total_send_budget() {
    let dispatcher = retrying(5, 0, 0).with_max_attempts(3);
    let plan = plan_of(4);
    let seen = AtomicUsize::new(0);
    let err = match dispatcher
        .run_streaming(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err(upstream(503)) }
        })
        .await
    {
        Ok(_) => panic!("every open failed"),
        Err(err) => err,
    };
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(
        seen.load(Ordering::SeqCst),
        3,
        "the cap counts stream opens too"
    );
}

#[tokio::test]
async fn attempt_cap_is_honored() {
    let dispatcher = Dispatcher::new(Breaker::new());
    let plan = plan_of(6);
    let seen = AtomicUsize::new(0);
    let err = dispatcher
        .run(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err::<ChatResponse, _>(upstream(503)) }
        })
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(seen.load(Ordering::SeqCst), 4);
}

#[tokio::test(start_paused = true)]
async fn rate_limited_account_is_not_retried_before_failing_over() {
    let breaker = Arc::new(Breaker::new());
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker));
    let plan = plan_of(2);
    let limited = plan.candidates[0].connection;
    let healthy = plan.candidates[1].connection;
    let first_sends = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&first_sends);

    let started = tokio::time::Instant::now();
    let outcome = dispatcher
        .run(&plan, move |c| {
            let first_sends = Arc::clone(&counter);
            async move {
                if c.connection == limited {
                    first_sends.fetch_add(1, Ordering::SeqCst);
                    Err(upstream(429))
                } else if c.connection == healthy {
                    Ok(resp("m"))
                } else {
                    unreachable!()
                }
            }
        })
        .await
        .unwrap();

    assert_eq!(outcome.candidate.connection, healthy);
    assert_eq!(
        first_sends.load(Ordering::SeqCst),
        1,
        "a 429 must not be retried on the same account"
    );
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "{:?}",
        started.elapsed()
    );
    assert!(
        breaker
            .check_model(limited, &plan.candidates[0].model)
            .is_some(),
        "the rate-limited model must be parked"
    );
    assert!(
        breaker.is_available(limited),
        "the connection itself must stay eligible for other models"
    );
}

#[tokio::test]
async fn transient_503_is_retried_on_the_same_candidate() {
    let dispatcher = retrying(2, 1, 50);
    let plan = plan_of(1);
    let seen = AtomicUsize::new(0);
    let outcome = dispatcher
        .run(&plan, |_c| {
            let n = seen.fetch_add(1, Ordering::SeqCst);
            async move {
                if n < 2 {
                    Err(upstream(503))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .unwrap();
    assert_eq!(seen.load(Ordering::SeqCst), 3, "two retries then success");
    assert_eq!(outcome.candidate.connection, plan.candidates[0].connection);
    assert_eq!(outcome.result.unwrap().model, "m");
}

#[tokio::test]
async fn zero_retries_send_each_candidate_once() {
    let dispatcher = retrying(0, 1, 50);
    let plan = plan_of(2);
    let sent = Mutex::new(Vec::new());
    let err = dispatcher
        .run(&plan, |c| {
            sent.lock().unwrap().push(c.connection);
            async move { Err::<ChatResponse, _>(upstream(503)) }
        })
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(
        sent.into_inner().unwrap(),
        vec![plan.candidates[0].connection, plan.candidates[1].connection]
    );
}

#[tokio::test]
async fn client_error_is_never_retried() {
    let dispatcher = retrying(5, 1, 50);
    let plan = plan_of(1);
    let seen = AtomicUsize::new(0);
    let outcome = dispatcher
        .run(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err::<ChatResponse, _>(upstream(400)) }
        })
        .await
        .unwrap();
    assert_eq!(
        seen.load(Ordering::SeqCst),
        1,
        "a 400 must stop at the first send"
    );
    assert!(matches!(
        outcome.result,
        Err(Error::Upstream { status: 400, .. })
    ));
}

#[tokio::test(start_paused = true)]
async fn retry_after_never_exceeds_the_backoff_ceiling() {
    let dispatcher = retrying(1, 1, 10);
    let plan = plan_of(1);
    let seen = AtomicUsize::new(0);
    let started = tokio::time::Instant::now();
    let err = dispatcher
        .run(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err::<ChatResponse, _>(upstream_retry_after(503, 60)) }
        })
        .await
        .unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(
        seen.load(Ordering::SeqCst),
        2,
        "capped wait, then one retry"
    );
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
}

#[tokio::test]
async fn retries_stay_inside_the_total_send_budget() {
    let dispatcher = retrying(5, 0, 0).with_max_attempts(3);
    let plan = plan_of(4);
    let seen = AtomicUsize::new(0);
    let err = dispatcher
        .run(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err::<ChatResponse, _>(upstream(503)) }
        })
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(seen.load(Ordering::SeqCst), 3, "the cap counts retries too");
}

#[tokio::test]
async fn retries_count_as_one_breaker_failure() {
    let dispatcher = retrying(2, 0, 0);
    let plan = plan_of(1);
    let conn = plan.candidates[0].connection;
    let seen = AtomicUsize::new(0);
    let err = dispatcher
        .run(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err::<ChatResponse, _>(upstream(503)) }
        })
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(seen.load(Ordering::SeqCst), 3);
    assert_eq!(
        dispatcher.breaker().state(conn),
        BreakerState::Closed,
        "three sends of one candidate must not trip a threshold-3 breaker"
    );
}

#[tokio::test(start_paused = true)]
async fn retry_sleep_never_passes_the_headers_deadline() {
    let dispatcher = Dispatcher::new(Breaker::new()).with_retry_policy(RetryPolicy {
        attempts: 2,
        base: Duration::from_millis(500),
        max: Duration::from_secs(5),
        budget: Some(Duration::from_millis(5)),
    });
    let plan = plan_of(1);
    let seen = AtomicUsize::new(0);
    let started = tokio::time::Instant::now();
    let err = dispatcher
        .run(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err::<ChatResponse, _>(upstream(503)) }
        })
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(
        seen.load(Ordering::SeqCst),
        1,
        "the 500 ms backoff cannot fit"
    );
    assert!(
        started.elapsed() < Duration::from_millis(200),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn backoff_doubles_caps_and_jitters_within_twenty_percent() {
    let policy = RetryPolicy {
        attempts: 5,
        base: Duration::from_millis(100),
        max: Duration::from_millis(500),
        budget: None,
    };
    assert_eq!(policy.delay(0, None, 0.5), Duration::from_millis(100));
    assert_eq!(policy.delay(1, None, 0.5), Duration::from_millis(200));
    assert_eq!(policy.delay(2, None, 0.5), Duration::from_millis(400));
    assert_eq!(
        policy.delay(3, None, 0.5),
        Duration::from_millis(500),
        "800 ms capped at the ceiling"
    );
    assert_eq!(
        policy.delay(3, None, 1.0),
        Duration::from_millis(500),
        "jitter never exceeds the ceiling"
    );
    assert_eq!(
        policy.delay(0, None, 0.0),
        Duration::from_millis(80),
        "-20%"
    );
    assert_eq!(
        policy.delay(0, None, 1.0),
        Duration::from_millis(120),
        "+20%"
    );
    assert_eq!(
        policy.delay(2, Some(Duration::from_millis(5)), 0.5),
        Duration::from_millis(5),
        "Retry-After caps the wait"
    );
    assert_eq!(
        policy.delay(2, Some(Duration::from_secs(60)), 0.5),
        Duration::from_millis(400),
        "a huge Retry-After cannot lengthen the wait past the curve"
    );
    assert_eq!(
        policy.delay(3, Some(Duration::from_secs(60)), 0.5),
        Duration::from_millis(500),
        "Retry-After is capped by the ceiling, not the other way round"
    );
}

#[tokio::test(start_paused = true)]
async fn an_account_refusal_fails_over_without_retrying_the_refused_account() {
    for refusal in [Refusal::Terminated, Refusal::Verification] {
        let plan = plan_of(2);
        let refused = plan.candidates[0].connection;
        let breaker = Arc::new(Breaker::new());
        let dispatcher =
            Dispatcher::with_shared_breaker(Arc::clone(&breaker)).with_retry_policy(RetryPolicy {
                attempts: 3,
                base: Duration::from_millis(1),
                max: Duration::from_millis(2),
                budget: None,
            });
        let seen: Arc<Mutex<Vec<Uuid>>> = Arc::default();
        let outcome = dispatcher
            .run(&plan, |candidate| {
                let seen = Arc::clone(&seen);
                async move {
                    seen.lock().unwrap().push(candidate.connection);
                    if candidate.connection == refused {
                        Err(Error::account_refused("p", refusal, "verify your account"))
                    } else {
                        Ok(resp("m"))
                    }
                }
            })
            .await
            .expect("the next candidate serves the request");
        assert_eq!(outcome.candidate.connection, plan.candidates[1].connection);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![refused, plan.candidates[1].connection],
            "a refused account is contacted once per request, never retried ({refusal:?})"
        );
        assert!(
            breaker.check(refused).is_some(),
            "one refusal benches the account ({refusal:?})"
        );
        assert!(
            breaker
                .check_at(
                    refused,
                    tokio::time::Instant::now().into_std() + Duration::from_secs(301)
                )
                .is_none(),
            "the account is eligible again after the cooldown ({refusal:?})"
        );
    }
}
