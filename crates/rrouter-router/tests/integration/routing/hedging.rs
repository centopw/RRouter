use super::{plan_models, resp, upstream};
use rrouter_core::Error;
use rrouter_router::dispatch::RetryPolicy;
use rrouter_router::{Breaker, Candidate, Dispatcher, Plan};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

fn plan_with(entries: &[(&str, i32)]) -> Plan {
    Plan {
        model: "m".into(),
        candidates: entries
            .iter()
            .map(|(provider, priority)| Candidate {
                provider: (*provider).to_string(),
                model: "m".into(),
                connection: Uuid::new_v4(),
                priority: *priority,
                dialect: rrouter_core::Dialect::OpenAiChat,
            })
            .collect(),
        stream: false,
        route: Vec::new(),
    }
}

fn hedging(attempts: usize, hedge_ms: u64) -> Dispatcher {
    Dispatcher::new(Breaker::new())
        .with_max_attempts(attempts)
        .with_hedge(Some(Duration::from_millis(hedge_ms)))
        .with_retry_policy(RetryPolicy {
            attempts: 0,
            ..RetryPolicy::default()
        })
}

struct DropFlag(Arc<AtomicUsize>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test(start_paused = true)]
async fn a_hedge_starts_after_the_threshold_and_wins() {
    let plan = plan_with(&[("slow", 0), ("fast", 0)]);
    let dispatcher = hedging(4, 20);
    let sent = Arc::new(AtomicUsize::new(0));
    let started = tokio::time::Instant::now();

    let outcome = dispatcher
        .run(&plan, |c| {
            let sent = Arc::clone(&sent);
            async move {
                sent.fetch_add(1, Ordering::SeqCst);
                if c.provider == "slow" {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                Ok::<String, Error>(c.provider.clone())
            }
        })
        .await
        .expect("the hedge answers");

    let elapsed = started.elapsed();
    assert_eq!(outcome.candidate.provider, "fast");
    assert!(
        elapsed >= Duration::from_millis(20),
        "the hedge held for the threshold: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_millis(300),
        "the slow leg was not awaited: {elapsed:?}"
    );
    assert_eq!(sent.load(Ordering::SeqCst), 2, "both legs were sent");
}

#[tokio::test]
async fn an_immediate_primary_wins_without_starting_the_hedge() {
    let plan = plan_with(&[("a", 0), ("b", 0)]);
    let dispatcher = hedging(4, 100);
    let sent = Arc::new(AtomicUsize::new(0));

    let outcome = dispatcher
        .run(&plan, |c| {
            let sent = Arc::clone(&sent);
            async move {
                sent.fetch_add(1, Ordering::SeqCst);
                Ok::<String, Error>(c.provider.clone())
            }
        })
        .await
        .expect("the primary answers");

    assert_eq!(outcome.candidate.provider, "a");
    assert_eq!(sent.load(Ordering::SeqCst), 1, "no hedge was launched");
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_hedge_leg_is_dropped() {
    let plan = plan_with(&[("a", 0), ("b", 0)]);
    let dispatcher = hedging(4, 10);
    let drops = Arc::new(AtomicUsize::new(0));

    let outcome = dispatcher
        .run(&plan, |c| {
            let drops = Arc::clone(&drops);
            async move {
                let _guard = DropFlag(drops);
                if c.provider == "a" {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                } else {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
                Ok::<String, Error>(c.provider.clone())
            }
        })
        .await
        .expect("the primary answers");

    assert_eq!(outcome.candidate.provider, "a");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        drops.load(Ordering::SeqCst),
        2,
        "the losing hedge future was cancelled, not awaited"
    );
}

#[tokio::test(start_paused = true)]
async fn a_hedge_never_crosses_a_priority_group() {
    let plan = plan_with(&[("a", 0), ("b", 1)]);
    let dispatcher = hedging(4, 10);
    let sent = Arc::new(AtomicUsize::new(0));
    let started = tokio::time::Instant::now();

    let outcome = dispatcher
        .run(&plan, |c| {
            let sent = Arc::clone(&sent);
            async move {
                sent.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(60)).await;
                Ok::<String, Error>(c.provider.clone())
            }
        })
        .await
        .expect("the primary answers");

    assert_eq!(outcome.candidate.provider, "a");
    assert!(started.elapsed() >= Duration::from_millis(60));
    assert_eq!(sent.load(Ordering::SeqCst), 1, "a lower tier is not hedged");
}

#[tokio::test(start_paused = true)]
async fn a_single_candidate_is_never_hedged() {
    let plan = plan_with(&[("only", 0)]);
    let dispatcher = hedging(4, 10);
    let sent = Arc::new(AtomicUsize::new(0));

    let outcome = dispatcher
        .run(&plan, |c| {
            let sent = Arc::clone(&sent);
            async move {
                sent.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(40)).await;
                Ok::<String, Error>(c.provider.clone())
            }
        })
        .await
        .expect("the only candidate answers");

    assert_eq!(outcome.candidate.provider, "only");
    assert_eq!(sent.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_hedge_race_falls_back_inside_the_budget() {
    let plan = plan_with(&[("a", 0), ("b", 0), ("c", 0)]);
    let dispatcher = hedging(4, 10);
    let sent = Arc::new(AtomicUsize::new(0));

    let outcome = dispatcher
        .run(&plan, |c| {
            let sent = Arc::clone(&sent);
            async move {
                sent.fetch_add(1, Ordering::SeqCst);
                match c.provider.as_str() {
                    "a" => {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        Err(upstream(503))
                    }
                    "b" => Err(upstream(503)),
                    _ => Ok("c".to_string()),
                }
            }
        })
        .await
        .expect("the third candidate answers");

    assert_eq!(outcome.candidate.provider, "c");
    assert_eq!(
        sent.load(Ordering::SeqCst),
        3,
        "two raced legs then fallback"
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_hedge_race_never_exceeds_the_send_budget() {
    let plan = plan_with(&[("a", 0), ("b", 0), ("c", 0)]);
    let dispatcher = hedging(2, 10);
    let sent = Arc::new(AtomicUsize::new(0));

    let err = dispatcher
        .run(&plan, |c| {
            let sent = Arc::clone(&sent);
            async move {
                sent.fetch_add(1, Ordering::SeqCst);
                if c.provider == "a" {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
                Err::<String, Error>(upstream(503))
            }
        })
        .await
        .expect_err("the budget is spent on the race");

    match err {
        Error::Upstream { status, .. } => assert_eq!(status, 503),
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(
        sent.load(Ordering::SeqCst),
        2,
        "the race spent the whole two-send budget"
    );
}

#[tokio::test(start_paused = true)]
async fn a_hedge_skips_a_cooling_model_on_the_same_connection() {
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a", "b"]);
    let breaker = Arc::new(Breaker::new());
    breaker.record_failure_for_at(
        connection,
        "a",
        429,
        Some(Duration::from_secs(30)),
        tokio::time::Instant::now().into_std(),
    );
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker))
        .with_max_attempts(4)
        .with_hedge(Some(Duration::from_millis(20)))
        .with_retry_policy(RetryPolicy {
            attempts: 0,
            ..RetryPolicy::default()
        });
    let sent: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let outcome = dispatcher
        .run(&plan, |candidate| {
            let sent = Arc::clone(&sent);
            async move {
                sent.lock().unwrap().push(candidate.model.clone());
                Ok(resp(&candidate.model))
            }
        })
        .await
        .expect("the sibling model answers");
    assert_eq!(outcome.candidate.model, "b");
    assert_eq!(*sent.lock().unwrap(), vec!["b".to_string()]);
    assert!(
        breaker.check_model(connection, "a").is_some(),
        "model a stays cooling down"
    );
    assert!(
        breaker.check(connection).is_none(),
        "a model cooldown must not open the connection breaker"
    );
}
