use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rrouter_core::{ChatResponse, Error, FinishReason, Refusal, Usage};
use rrouter_router::dispatch::RetryPolicy;
use rrouter_router::{
    classify, Breaker, Candidate, Dispatcher, ErrorClass, FailurePolicy, Plan, RetryAction,
};
use uuid::Uuid;

fn resp(model: &str) -> ChatResponse {
    ChatResponse {
        id: "id-1".into(),
        model: model.into(),
        parts: Vec::new(),
        finish_reason: FinishReason::Stop,
        usage: Usage::default(),
    }
}

fn upstream(status: u16) -> Error {
    Error::Upstream {
        provider: "p".into(),
        status,
        body: String::new(),
        payload: None,
    }
}

fn upstream_body(status: u16, body: &str) -> Error {
    Error::Upstream {
        provider: "p".into(),
        status,
        body: body.into(),
        payload: None,
    }
}

fn upstream_hint(status: u16, secs: u64) -> Error {
    Error::Upstream {
        provider: "p".into(),
        status,
        body: String::new(),
        payload: Some(serde_json::json!({ "retry_after": secs })),
    }
}

fn plan_of(providers: &[&str]) -> Plan {
    Plan {
        model: "m".into(),
        candidates: providers
            .iter()
            .enumerate()
            .map(|(index, provider)| Candidate {
                provider: (*provider).to_string(),
                model: "m".into(),
                connection: Uuid::new_v4(),
                priority: i32::try_from(index).unwrap_or(i32::MAX),
                dialect: rrouter_core::Dialect::OpenAiChat,
            })
            .collect(),
        stream: false,
        route: Vec::new(),
    }
}

fn policy_dispatcher(attempts: usize, max_attempts: usize) -> Dispatcher {
    Dispatcher::new(Breaker::new())
        .with_max_attempts(max_attempts)
        .with_retry_policy(RetryPolicy {
            attempts,
            base: Duration::from_millis(1),
            max: Duration::from_millis(10),
            budget: Some(Duration::from_secs(5)),
        })
}

#[tokio::test]
async fn server_errors_retry_the_same_candidate_then_fail_over() {
    let dispatcher = policy_dispatcher(1, 4);
    let plan = plan_of(&["p"]);
    let seen = Arc::new(AtomicUsize::new(0));
    let err = dispatcher
        .run(&plan, |_c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                Err::<ChatResponse, _>(upstream(503))
            }
        })
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(
        seen.load(Ordering::SeqCst),
        2,
        "503 keeps the legacy single same-candidate retry"
    );
}

#[tokio::test]
async fn rate_limit_fails_over_without_replaying_the_same_candidate() {
    let dispatcher = policy_dispatcher(3, 4);
    let plan = plan_of(&["a", "b"]);
    let seen = Arc::new(AtomicUsize::new(0));
    let outcome = dispatcher
        .run(&plan, |c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                if c.provider == "a" {
                    Err(upstream(429))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .expect("the second candidate serves");
    assert_eq!(outcome.candidate.provider, "b");
    assert_eq!(
        seen.load(Ordering::SeqCst),
        2,
        "429 goes straight to the next candidate even with retries configured"
    );
}

#[tokio::test]
async fn auth_errors_fail_over_without_replaying_the_same_account() {
    let dispatcher = policy_dispatcher(1, 4);
    let plan = plan_of(&["a", "b"]);
    let seen = Arc::new(AtomicUsize::new(0));
    let outcome = dispatcher
        .run(&plan, |c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                if c.provider == "a" {
                    Err(upstream(401))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .expect("the second candidate serves");
    assert_eq!(outcome.candidate.provider, "b");
    assert_eq!(
        seen.load(Ordering::SeqCst),
        2,
        "a rejected credential fails over instead of replaying the dead account"
    );
}

#[tokio::test]
async fn bad_request_stops_without_failing_over() {
    let dispatcher = policy_dispatcher(2, 4);
    let plan = plan_of(&["a", "b"]);
    let seen = Arc::new(AtomicUsize::new(0));
    let outcome = dispatcher
        .run(&plan, |c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                if c.provider == "a" {
                    Err(upstream(400))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .expect("a stop is an attempt outcome, not a dispatch failure");
    assert!(matches!(
        outcome.result,
        Err(Error::Upstream { status: 400, .. })
    ));
    assert_eq!(
        seen.load(Ordering::SeqCst),
        1,
        "a malformed request must not be replayed on another candidate"
    );
}

#[tokio::test]
async fn context_length_is_its_own_class_and_stops() {
    let err = upstream_body(400, r#"{"code":"context_length_exceeded"}"#);
    assert_eq!(classify(&err), ErrorClass::ContextLength);
    assert_eq!(
        FailurePolicy::default().action(&err, None),
        RetryAction::Stop
    );

    let dispatcher = policy_dispatcher(2, 4);
    let plan = plan_of(&["a", "b"]);
    let seen = Arc::new(AtomicUsize::new(0));
    let outcome = dispatcher
        .run(&plan, |c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                if c.provider == "a" {
                    Err(upstream_body(400, r#"{"code":"context_length_exceeded"}"#))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .expect("outcome");
    assert!(matches!(
        outcome.result,
        Err(Error::Upstream { status: 400, .. })
    ));
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn content_policy_is_its_own_class_and_stops() {
    let err = upstream_body(400, r#"{"code":"content_policy_violation"}"#);
    assert_eq!(classify(&err), ErrorClass::ContentPolicy);
    let dispatcher = policy_dispatcher(2, 4);
    let plan = plan_of(&["a", "b"]);
    let seen = Arc::new(AtomicUsize::new(0));
    let _ = dispatcher
        .run(&plan, |_c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                Err::<ChatResponse, _>(upstream_body(400, r#"{"code":"content_policy_violation"}"#))
            }
        })
        .await;
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn retry_after_above_the_ceiling_skips_the_candidate_and_tells_the_breaker() {
    let breaker = Breaker::with_policy(1, Duration::from_secs(30), 1);
    let shared = Arc::new(breaker);
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&shared))
        .with_max_attempts(4)
        .with_retry_policy(RetryPolicy {
            attempts: 2,
            base: Duration::from_millis(1),
            max: Duration::from_millis(10),
            budget: Some(Duration::from_secs(5)),
        });
    let plan = plan_of(&["a", "b"]);
    let first = plan.candidates[0].connection;
    let seen = Arc::new(AtomicUsize::new(0));
    let started = tokio::time::Instant::now();
    let outcome = dispatcher
        .run(&plan, |c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                if c.provider == "a" {
                    Err(upstream_hint(503, 120))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .expect("the second candidate serves");
    assert_eq!(outcome.candidate.provider, "b");
    assert_eq!(
        seen.load(Ordering::SeqCst),
        2,
        "one send on the skipped candidate, one on the next"
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "no sleep for a hint above the ceiling: {:?}",
        started.elapsed()
    );
    assert!(
        shared.check(first).is_some(),
        "the skipped candidate was reported to the breaker"
    );
}

#[tokio::test]
async fn retry_after_inside_the_ceiling_keeps_the_same_candidate() {
    let dispatcher = policy_dispatcher(1, 4);
    let plan = plan_of(&["a"]);
    let seen = Arc::new(AtomicUsize::new(0));
    let err = dispatcher
        .run(&plan, |_c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                Err::<ChatResponse, _>(upstream_hint(503, 1))
            }
        })
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(seen.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn a_lowered_ceiling_skips_a_short_hint() {
    let policy = FailurePolicy {
        retry_after_ceiling_secs: 0,
        ..FailurePolicy::default()
    };
    let dispatcher = policy_dispatcher(3, 4).with_failure_policy(policy);
    let plan = plan_of(&["a"]);
    let seen = Arc::new(AtomicUsize::new(0));
    let started = tokio::time::Instant::now();
    let err = dispatcher
        .run(&plan, |_c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                Err::<ChatResponse, _>(upstream_hint(503, 1))
            }
        })
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn per_provider_overrides_apply_without_touching_other_providers() {
    let policy: FailurePolicy = serde_json::from_value(serde_json::json!({
        "providers": { "alpha": { "overload": "stop" } }
    }))
    .expect("policy parses");
    let dispatcher = policy_dispatcher(2, 4).with_failure_policy(policy);
    let plan = plan_of(&["alpha", "beta"]);
    let seen = Arc::new(AtomicUsize::new(0));
    let outcome = dispatcher
        .run(&plan, |c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                if c.provider == "alpha" {
                    Err(upstream(503))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .expect("outcome");
    assert!(matches!(
        outcome.result,
        Err(Error::Upstream { status: 503, .. })
    ));
    assert_eq!(
        seen.load(Ordering::SeqCst),
        1,
        "alpha's override stops on overload instead of retrying or failing over"
    );

    let dispatcher = policy_dispatcher(1, 4);
    let plan = plan_of(&["beta"]);
    let seen = Arc::new(AtomicUsize::new(0));
    let _ = dispatcher
        .run(&plan, |_c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                Err::<ChatResponse, _>(upstream(503))
            }
        })
        .await;
    assert_eq!(
        seen.load(Ordering::SeqCst),
        2,
        "beta keeps the default retry-same rule"
    );
}

#[tokio::test]
async fn timeouts_and_transport_failures_are_retried_on_the_same_candidate() {
    let dispatcher = policy_dispatcher(1, 4);
    let plan = plan_of(&["a"]);
    let seen = Arc::new(AtomicUsize::new(0));
    let _ = dispatcher
        .run(&plan, |_c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                Err::<ChatResponse, _>(Error::Timeout("t".into()))
            }
        })
        .await;
    assert_eq!(seen.load(Ordering::SeqCst), 2);

    let seen = Arc::new(AtomicUsize::new(0));
    let _ = dispatcher
        .run(&plan, |_c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                Err::<ChatResponse, _>(Error::Transport("t".into()))
            }
        })
        .await;
    assert_eq!(seen.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn account_refusals_fail_over() {
    let dispatcher = policy_dispatcher(0, 4);
    let plan = plan_of(&["a", "b"]);
    let seen = Arc::new(AtomicUsize::new(0));
    let outcome = dispatcher
        .run(&plan, |c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                if c.provider == "a" {
                    Err(Error::account_refused("a", Refusal::Terminated, "disabled"))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .expect("the second candidate serves");
    assert_eq!(outcome.candidate.provider, "b");
    assert_eq!(seen.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn streaming_opens_follow_the_same_policy() {
    use futures_util::stream;
    use rrouter_router::stream_dispatch::byte_stream;

    let dispatcher = policy_dispatcher(3, 4);
    let plan = plan_of(&["a", "b"]);
    let seen = Arc::new(AtomicUsize::new(0));
    let (candidate, _body, _verdict) = dispatcher
        .run_streaming(&plan, |c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                if c.provider == "a" {
                    Err(upstream(429))
                } else {
                    Ok(byte_stream(stream::empty()))
                }
            }
        })
        .await
        .expect("the second candidate opens");
    assert_eq!(candidate.provider, "b");
    assert_eq!(seen.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn streaming_stops_on_a_bad_request() {
    use futures_util::stream;
    use rrouter_router::stream_dispatch::byte_stream;

    let dispatcher = policy_dispatcher(2, 4);
    let plan = plan_of(&["a", "b"]);
    let seen = Arc::new(AtomicUsize::new(0));
    let err = dispatcher
        .run_streaming(&plan, |c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                if c.provider == "a" {
                    Err(upstream(400))
                } else {
                    Ok(byte_stream(stream::empty()))
                }
            }
        })
        .await
        .err()
        .expect("a bad request is surfaced");
    assert!(matches!(err, Error::Upstream { status: 400, .. }));
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

const SUBSCRIBE_BODY: &str = r#"{"error":{"code":"FORBIDDEN","message":"Please subscribe to model in the API Key: cy-deepseek-v4.1-flash","type":"permission_error"}}"#;

fn upstream_named(provider: &str, status: u16, body: &str) -> Error {
    Error::Upstream {
        provider: provider.into(),
        status,
        body: body.into(),
        payload: None,
    }
}

#[tokio::test]
async fn model_scoped_403_cools_only_that_model_and_fails_over() {
    let breaker = Arc::new(Breaker::new());
    let events: Arc<std::sync::Mutex<Vec<rrouter_router::BreakerEvent>>> = Arc::default();
    let sink = Arc::clone(&events);
    breaker.set_sync_hook(Some(Arc::new(move |event| {
        sink.lock().unwrap().push(event);
    })));
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker))
        .with_max_attempts(4)
        .with_retry_policy(RetryPolicy {
            attempts: 0,
            base: Duration::from_millis(1),
            max: Duration::from_millis(10),
            budget: Some(Duration::from_secs(5)),
        });
    let plan = plan_of(&["a", "b"]);
    let conn_a = plan.candidates[0].connection;
    let seen = Arc::new(AtomicUsize::new(0));
    let outcome = dispatcher
        .run(&plan, |c| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                if c.provider == "a" {
                    Err(upstream_named("a", 403, SUBSCRIBE_BODY))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .expect("the sibling candidate serves");
    assert_eq!(outcome.candidate.provider, "b");
    assert_eq!(
        seen.load(Ordering::SeqCst),
        2,
        "failover happens for the same model"
    );
    assert!(
        breaker.check(conn_a).is_none(),
        "a model-scoped 403 must not open the whole connection"
    );
    assert!(
        breaker
            .check_model(conn_a, "m")
            .is_some_and(|wait| wait.as_secs() >= 290),
        "the model cooldown uses the auth-error window"
    );
    assert!(
        breaker.check_candidate(conn_a, "other").is_none(),
        "another model on the same connection still routes"
    );

    let other_plan = Plan {
        model: "other".into(),
        candidates: vec![Candidate {
            provider: "a".into(),
            model: "other".into(),
            connection: conn_a,
            priority: 0,
            dialect: rrouter_core::Dialect::OpenAiChat,
        }],
        stream: false,
        route: Vec::new(),
    };
    let outcome = dispatcher
        .run(&other_plan, |_| async { Ok(resp("other")) })
        .await
        .expect("model B on the same connection still routes");
    assert_eq!(outcome.result.expect("model B answers").model, "other");

    let events = events.lock().unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, rrouter_router::BreakerEvent::ModelCooldown { model, .. } if model == "m")),
        "a model cooldown event is emitted: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, rrouter_router::BreakerEvent::ConnOpen { .. })),
        "no connection-open event: {events:?}"
    );
}

#[tokio::test]
async fn plain_403_still_opens_the_whole_connection() {
    let breaker = Arc::new(Breaker::new());
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker))
        .with_max_attempts(4)
        .with_retry_policy(RetryPolicy {
            attempts: 0,
            base: Duration::from_millis(1),
            max: Duration::from_millis(10),
            budget: Some(Duration::from_secs(5)),
        });
    let plan = plan_of(&["a", "b"]);
    let conn_a = plan.candidates[0].connection;
    let outcome = dispatcher
        .run(&plan, |c| async move {
            if c.provider == "a" {
                Err(upstream_named(
                    "a",
                    403,
                    r#"{"error":{"message":"invalid api key","type":"authentication_error"}}"#,
                ))
            } else {
                Ok(resp("m"))
            }
        })
        .await
        .expect("the second candidate serves");
    assert_eq!(outcome.candidate.provider, "b");
    assert!(
        breaker
            .check(conn_a)
            .is_some_and(|wait| wait.as_secs() >= 290),
        "a plain 403 opens the connection for the auth window"
    );
    assert!(
        breaker.check_model(conn_a, "m").is_none(),
        "a plain 403 is not a model cooldown"
    );
    assert!(
        breaker.check_candidate(conn_a, "other").is_some(),
        "every model on the connection is blocked"
    );
}

#[tokio::test]
async fn blocked_plan_carries_the_upstream_cause_and_uses_503_for_model_access() {
    let dispatcher = policy_dispatcher(0, 4);
    let plan = plan_of(&["vilao", "vilao"]);
    for _ in 0..2 {
        let _ = dispatcher
            .run(&plan, |_| async {
                Err::<ChatResponse, _>(upstream_named("vilao", 403, SUBSCRIBE_BODY))
            })
            .await;
    }
    let error = dispatcher
        .run(&plan, |_| async { Ok(resp("never sent")) })
        .await
        .expect_err("every candidate is cooling down");
    assert_eq!(error.status(), 503, "{error:?}");
    assert_eq!(error.code(), Some("all_candidates_unavailable"));
    let message = error.to_string();
    assert!(
        message.contains("cooling down after upstream 403 from vilao: Please subscribe to model"),
        "the cooldown names the cause: {message}"
    );
    assert!(
        error
            .retry_after_secs()
            .is_some_and(|secs| (290..=300).contains(&secs)),
        "{error:?}"
    );
}

#[tokio::test]
async fn blocked_plan_keeps_429_and_the_cause_for_rate_limits() {
    let dispatcher = policy_dispatcher(0, 4);
    let plan = plan_of(&["vilao", "vilao"]);
    let body =
        r#"{"error":{"message":"rate limit reached on this key","type":"rate_limit_error"}}"#;
    for _ in 0..2 {
        let _ = dispatcher
            .run(&plan, |_| async {
                Err::<ChatResponse, _>(upstream_named("vilao", 429, body))
            })
            .await;
    }
    let error = dispatcher
        .run(&plan, |_| async { Ok(resp("never sent")) })
        .await
        .expect_err("every candidate is cooling down");
    assert_eq!(error.status(), 429, "{error:?}");
    assert_eq!(error.code(), Some("all_candidates_cooling_down"));
    let message = error.to_string();
    assert!(
        message.contains("cooling down after upstream 429 from vilao: rate limit reached"),
        "the cooldown names the cause: {message}"
    );
    assert!(
        error
            .retry_after_secs()
            .is_some_and(|secs| (25..=30).contains(&secs)),
        "{error:?}"
    );
}

#[tokio::test]
async fn streaming_blocked_plan_matches_the_non_streaming_error() {
    use futures_util::stream;
    use rrouter_router::stream_dispatch::byte_stream;

    let dispatcher = policy_dispatcher(0, 2);
    let plan = plan_of(&["vilao", "vilao"]);
    let first = dispatcher
        .run_streaming(&plan, |_| async {
            Err(upstream_named("vilao", 403, SUBSCRIBE_BODY))
        })
        .await
        .err()
        .expect("both candidates failed to open");
    assert_eq!(first.status(), 403, "{first:?}");
    let blocked = dispatcher
        .run_streaming(&plan, |_| async { Ok(byte_stream(stream::empty())) })
        .await
        .err()
        .expect("every candidate is cooling down");
    assert_eq!(blocked.status(), 503, "{blocked:?}");
    assert_eq!(blocked.code(), Some("all_candidates_unavailable"));
    assert!(
        blocked
            .to_string()
            .contains("cooling down after upstream 403 from vilao: Please subscribe to model"),
        "{blocked}"
    );

    let rate = policy_dispatcher(0, 2);
    let plan = plan_of(&["vilao", "vilao"]);
    let _ = rate
        .run_streaming(&plan, |_| async {
            Err(upstream_named(
                "vilao",
                429,
                r#"{"error":{"message":"slow down","type":"rate_limit_error"}}"#,
            ))
        })
        .await;
    let blocked = rate
        .run_streaming(&plan, |_| async { Ok(byte_stream(stream::empty())) })
        .await
        .err()
        .expect("every candidate is cooling down");
    assert_eq!(blocked.status(), 429, "{blocked:?}");
    assert_eq!(blocked.code(), Some("all_candidates_cooling_down"));
    assert!(
        blocked
            .to_string()
            .contains("upstream 429 from vilao: slow down"),
        "{blocked}"
    );
}
