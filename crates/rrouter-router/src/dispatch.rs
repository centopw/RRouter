use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rrouter_core::{Error, Result};
use uuid::Uuid;

use crate::breaker::{Breaker, ProbeTicket};
use crate::candidate::{Candidate, Plan};

pub(crate) const MAX_SKIP_WAIT: Duration = Duration::from_secs(2);
pub const DEFAULT_MAX_ATTEMPTS: usize = 4;
pub const DEFAULT_RETRY_ATTEMPTS: usize = 1;
pub const MAX_RETRY_ATTEMPTS: usize = 5;
pub const DEFAULT_RETRY_BASE: Duration = Duration::from_millis(200);
pub const DEFAULT_RETRY_MAX: Duration = Duration::from_millis(5_000);

#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    pub attempts: usize,
    pub base: Duration,
    pub max: Duration,
    pub budget: Option<Duration>,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            attempts: DEFAULT_RETRY_ATTEMPTS,
            base: DEFAULT_RETRY_BASE,
            max: DEFAULT_RETRY_MAX,
            budget: None,
        }
    }
}

impl RetryPolicy {
    pub fn delay(
        &self,
        retry_index: usize,
        retry_after: Option<Duration>,
        fraction: f64,
    ) -> Duration {
        let doublings = 1u32 << retry_index.min(16);
        let capped = self.base.saturating_mul(doublings).min(self.max);
        let thousandths = 800 + (400.0 * fraction.clamp(0.0, 1.0)).round() as u64;
        let jittered_nanos = capped.as_nanos() * u128::from(thousandths) / 1_000;
        let jittered =
            Duration::from_nanos(u64::try_from(jittered_nanos).unwrap_or(u64::MAX)).min(self.max);
        match retry_after {
            Some(wait) => jittered.min(wait).min(self.max),
            None => jittered,
        }
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.budget
            .and_then(|budget| Instant::now().checked_add(budget))
    }
}

fn clock_fraction() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| f64::from(since.subsec_nanos() % 10_000) / 10_000.0)
        .unwrap_or(0.5)
}

#[derive(Debug)]
pub struct AttemptOutcome<T> {
    pub candidate: Candidate,
    pub result: Result<T>,
}

pub struct Dispatcher {
    pub(crate) breaker: Arc<Breaker>,
    max_attempts: usize,
    pub(crate) retry: RetryPolicy,
    hedge: Option<Duration>,
}

impl Dispatcher {
    pub fn new(breaker: Breaker) -> Self {
        Self {
            breaker: Arc::new(breaker),
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            retry: RetryPolicy::default(),
            hedge: None,
        }
    }

    pub fn with_shared_breaker(breaker: Arc<Breaker>) -> Self {
        Self {
            breaker,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            retry: RetryPolicy::default(),
            hedge: None,
        }
    }

    pub fn breaker_arc(&self) -> Arc<Breaker> {
        Arc::clone(&self.breaker)
    }

    pub fn with_max_attempts(mut self, max_attempts: usize) -> Self {
        self.max_attempts = max_attempts.max(1);
        self
    }

    pub fn with_hedge(mut self, hedge: Option<Duration>) -> Self {
        self.hedge = hedge.filter(|delay| !delay.is_zero());
        self
    }

    pub fn hedge(&self) -> Option<Duration> {
        self.hedge
    }

    pub fn with_retry_policy(mut self, retry: RetryPolicy) -> Self {
        self.retry = RetryPolicy {
            attempts: retry.attempts.min(MAX_RETRY_ATTEMPTS),
            ..retry
        };
        self
    }

    pub fn breaker(&self) -> &Breaker {
        &self.breaker
    }

    pub fn max_attempts(&self) -> usize {
        self.max_attempts
    }

    pub async fn run<T, F, Fut>(&self, plan: &Plan, send: F) -> Result<AttemptOutcome<T>>
    where
        F: Fn(Candidate) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let deadline = self.retry.deadline();
        let (mut order, earliest) = self.attempt_order(plan).await;
        if order.is_empty() {
            return Err(blocked_plan(plan, earliest));
        }

        let mut last: Option<Error> = None;
        let mut sends = 0usize;
        if let Some(hedge) = self.hedge {
            if let Some(outcome) = self
                .run_hedged(
                    plan, &mut order, &send, hedge, deadline, &mut sends, &mut last,
                )
                .await
            {
                return Ok(outcome);
            }
        }
        self.run_remaining(plan, order, sends, last, deadline, &send)
            .await
    }

    async fn run_remaining<T, F, Fut>(
        &self,
        plan: &Plan,
        mut order: std::collections::VecDeque<usize>,
        mut sends: usize,
        mut last: Option<Error>,
        deadline: Option<Instant>,
        send: &F,
    ) -> Result<AttemptOutcome<T>>
    where
        F: Fn(Candidate) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        while sends < self.max_attempts {
            if expired(deadline) {
                last.get_or_insert_with(deadline_error);
                break;
            }
            let Some((candidate, mut claim)) = self.next_claim(plan, &mut order).await else {
                break;
            };
            let mut retries = 0usize;
            loop {
                sends += 1;
                let result = bounded(deadline, send(candidate.clone())).await;
                match result {
                    Ok(resp) => {
                        claim.succeed(&candidate.model);
                        return Ok(AttemptOutcome {
                            candidate,
                            result: Ok(resp),
                        });
                    }
                    Err(err) if !err.is_retryable_upstream() => {
                        claim.succeed(&candidate.model);
                        return Ok(AttemptOutcome {
                            candidate,
                            result: Err(err),
                        });
                    }
                    Err(err) => {
                        if let Some(wait) = retry_wait(
                            &self.retry,
                            &err,
                            retries,
                            sends,
                            self.max_attempts,
                            deadline,
                        ) {
                            tracing::debug!(
                                connection = %candidate.connection,
                                retry = retries + 1,
                                wait_ms = wait.as_millis() as u64,
                                "retrying candidate after transient upstream failure"
                            );
                            tokio::time::sleep(wait).await;
                            retries += 1;
                            continue;
                        }
                        claim.disarm();
                        self.breaker.record_failure_for(
                            candidate.connection,
                            &candidate.model,
                            status_of(&err),
                            retry_after(&err),
                        );
                        last = Some(err);
                        break;
                    }
                }
            }
        }

        Err(last.unwrap_or_else(|| no_route(plan, "no attempt could be sent")))
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_hedged<T, F, Fut>(
        &self,
        plan: &Plan,
        order: &mut std::collections::VecDeque<usize>,
        send: &F,
        hedge: Duration,
        deadline: Option<Instant>,
        sends: &mut usize,
        last: &mut Option<Error>,
    ) -> Option<AttemptOutcome<T>>
    where
        F: Fn(Candidate) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        if self.max_attempts < 2 || !within_budget(deadline, hedge) {
            return None;
        }
        let (a, b) = self.hedge_pair(plan, order)?;
        let primary = plan.candidates[a].clone();
        let secondary = plan.candidates[b].clone();

        let Ok(p_ticket) = self
            .breaker
            .claim_candidate(primary.connection, &primary.model)
        else {
            return None;
        };
        let Ok(h_ticket) = self
            .breaker
            .claim_candidate(secondary.connection, &secondary.model)
        else {
            self.breaker.release_probe(primary.connection, p_ticket);
            return None;
        };
        let mut p_claim = ProbeClaim {
            breaker: Arc::clone(&self.breaker),
            conn: primary.connection,
            ticket: p_ticket,
        };
        let mut h_claim = ProbeClaim {
            breaker: Arc::clone(&self.breaker),
            conn: secondary.connection,
            ticket: h_ticket,
        };
        order.retain(|idx| *idx != a && *idx != b);

        let primary_fut = bounded(deadline, send(primary.clone()));
        tokio::pin!(primary_fut);

        let early = tokio::select! {
            biased;
            result = &mut primary_fut => Some(result),
            () = tokio::time::sleep(hedge) => None,
        };

        let Some(result) = early else {
            *sends += 2;
            let hedge_fut = bounded(deadline, send(secondary.clone()));
            tokio::pin!(hedge_fut);
            let (primary_first, result) = tokio::select! {
                biased;
                result = &mut primary_fut => (true, result),
                result = &mut hedge_fut => (false, result),
            };
            if primary_first {
                return match result {
                    Ok(resp) => {
                        p_claim.succeed(&primary.model);
                        drop(h_claim);
                        Some(AttemptOutcome {
                            candidate: primary,
                            result: Ok(resp),
                        })
                    }
                    Err(err) if !err.is_retryable_upstream() => {
                        p_claim.succeed(&primary.model);
                        drop(h_claim);
                        Some(AttemptOutcome {
                            candidate: primary,
                            result: Err(err),
                        })
                    }
                    Err(err) => {
                        p_claim.disarm();
                        self.breaker.record_failure_for(
                            primary.connection,
                            &primary.model,
                            status_of(&err),
                            retry_after(&err),
                        );
                        let result = hedge_fut.await;
                        self.settle_hedge(secondary, &mut h_claim, result, last)
                    }
                };
            }
            return match result {
                Ok(resp) => {
                    h_claim.succeed(&secondary.model);
                    drop(p_claim);
                    Some(AttemptOutcome {
                        candidate: secondary,
                        result: Ok(resp),
                    })
                }
                Err(err) if !err.is_retryable_upstream() => {
                    h_claim.succeed(&secondary.model);
                    drop(p_claim);
                    Some(AttemptOutcome {
                        candidate: secondary,
                        result: Err(err),
                    })
                }
                Err(err) => {
                    h_claim.disarm();
                    self.breaker.record_failure_for(
                        secondary.connection,
                        &secondary.model,
                        status_of(&err),
                        retry_after(&err),
                    );
                    let result = primary_fut.await;
                    self.settle_hedge(primary, &mut p_claim, result, last)
                }
            };
        };

        *sends += 1;
        match result {
            Ok(resp) => {
                p_claim.succeed(&primary.model);
                drop(h_claim);
                Some(AttemptOutcome {
                    candidate: primary,
                    result: Ok(resp),
                })
            }
            Err(err) if !err.is_retryable_upstream() => {
                p_claim.succeed(&primary.model);
                drop(h_claim);
                Some(AttemptOutcome {
                    candidate: primary,
                    result: Err(err),
                })
            }
            Err(err) => {
                p_claim.disarm();
                self.breaker.record_failure_for(
                    primary.connection,
                    &primary.model,
                    status_of(&err),
                    retry_after(&err),
                );
                *last = Some(err);
                drop(h_claim);
                order.push_front(b);
                None
            }
        }
    }

    fn settle_hedge<T>(
        &self,
        candidate: Candidate,
        claim: &mut ProbeClaim,
        result: Result<T>,
        last: &mut Option<Error>,
    ) -> Option<AttemptOutcome<T>> {
        match result {
            Ok(resp) => {
                claim.succeed(&candidate.model);
                Some(AttemptOutcome {
                    candidate,
                    result: Ok(resp),
                })
            }
            Err(err) if !err.is_retryable_upstream() => {
                claim.succeed(&candidate.model);
                Some(AttemptOutcome {
                    candidate,
                    result: Err(err),
                })
            }
            Err(err) => {
                claim.disarm();
                self.breaker.record_failure_for(
                    candidate.connection,
                    &candidate.model,
                    status_of(&err),
                    retry_after(&err),
                );
                *last = Some(err);
                None
            }
        }
    }

    fn hedge_pair(
        &self,
        plan: &Plan,
        order: &std::collections::VecDeque<usize>,
    ) -> Option<(usize, usize)> {
        let mut indices = order.iter();
        let a = *indices.next()?;
        let b = *indices.next()?;
        let (first, second) = (&plan.candidates[a], &plan.candidates[b]);
        (first.priority == second.priority && first.connection != second.connection)
            .then_some((a, b))
    }

    pub(crate) async fn next_claim(
        &self,
        plan: &Plan,
        order: &mut std::collections::VecDeque<usize>,
    ) -> Option<(Candidate, ProbeClaim)> {
        while let Some(idx) = order.pop_front() {
            let candidate = plan.candidates[idx].clone();
            if let Ok(ticket) = self
                .breaker
                .claim_candidate(candidate.connection, &candidate.model)
            {
                let claim = ProbeClaim {
                    breaker: Arc::clone(&self.breaker),
                    conn: candidate.connection,
                    ticket,
                };
                return Some((candidate, claim));
            }
        }
        None
    }

    pub(crate) async fn attempt_order(
        &self,
        plan: &Plan,
    ) -> (std::collections::VecDeque<usize>, Option<Duration>) {
        let mut eligible = std::collections::VecDeque::with_capacity(plan.candidates.len());
        let mut skipped: Vec<(usize, Duration)> = Vec::new();
        let mut earliest: Option<Duration> = None;
        for (idx, c) in plan.candidates.iter().enumerate() {
            match self.breaker.check_candidate(c.connection, &c.model) {
                None => eligible.push_back(idx),
                Some(wait) => {
                    earliest = Some(earliest.map_or(wait, |seen| seen.min(wait)));
                    if wait <= MAX_SKIP_WAIT {
                        skipped.push((idx, wait));
                    }
                }
            }
        }
        if eligible.is_empty() && !skipped.is_empty() {
            skipped.sort_by_key(|(_, wait)| *wait);
            let (idx, wait) = skipped[0];
            tokio::time::sleep(wait.min(MAX_SKIP_WAIT)).await;
            let candidate = &plan.candidates[idx];
            if let Some(wait) = self
                .breaker
                .check_candidate(candidate.connection, &candidate.model)
            {
                earliest = Some(earliest.map_or(wait, |seen| seen.min(wait)));
            } else {
                eligible.push_back(idx);
            }
        }
        (eligible, earliest)
    }
}

pub(crate) struct ProbeClaim {
    breaker: Arc<Breaker>,
    conn: Uuid,
    ticket: ProbeTicket,
}

impl ProbeClaim {
    pub(crate) fn disarm(&mut self) {
        self.ticket = ProbeTicket::None;
    }

    pub(crate) fn succeed(&mut self, model: &str) {
        let ticket = std::mem::replace(&mut self.ticket, ProbeTicket::None);
        self.breaker
            .record_success_for_ticket(self.conn, model, ticket);
    }

    pub(crate) fn take_ticket(&mut self) -> ProbeTicket {
        std::mem::replace(&mut self.ticket, ProbeTicket::None)
    }
}

impl Drop for ProbeClaim {
    fn drop(&mut self) {
        self.breaker.release_probe(self.conn, self.ticket);
    }
}

pub(crate) fn no_route(plan: &Plan, detail: &str) -> Error {
    Error::NoRoute {
        model: plan.model.clone(),
        detail: detail.to_string(),
    }
}

pub(crate) fn blocked_plan(plan: &Plan, wait: Option<Duration>) -> Error {
    if plan.candidates.is_empty() {
        return no_route(plan, "no candidates");
    }
    let secs = wait.unwrap_or(Duration::from_secs(1)).as_secs().max(1);
    Error::Limited {
        code: "all_candidates_cooling_down",
        message: format!(
            "every candidate for model {} is cooling down; retry in {secs}s",
            plan.model
        ),
        retry_after_secs: secs,
    }
}

pub(crate) fn expired(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|at| Instant::now() >= at)
}

pub(crate) fn deadline_error() -> Error {
    Error::Timeout("request deadline exceeded".to_string())
}

pub(crate) async fn bounded<T>(
    deadline: Option<Instant>,
    attempt: impl Future<Output = Result<T>>,
) -> Result<T> {
    let Some(at) = deadline else {
        return attempt.await;
    };
    match tokio::time::timeout_at(at.into(), attempt).await {
        Ok(result) => result,
        Err(_) => Err(deadline_error()),
    }
}

fn within_budget(deadline: Option<Instant>, wait: Duration) -> bool {
    let Some(deadline) = deadline else {
        return true;
    };
    Instant::now()
        .checked_add(wait)
        .is_some_and(|at| at <= deadline)
}

pub(crate) fn retry_wait(
    retry: &RetryPolicy,
    err: &Error,
    retries: usize,
    sends: usize,
    max_attempts: usize,
    deadline: Option<Instant>,
) -> Option<Duration> {
    if retries >= retry.attempts || sends >= max_attempts {
        return None;
    }
    if err.is_rate_limited() {
        return None;
    }
    if err.refusal().is_some() {
        return None;
    }
    let wait = retry.delay(retries, retry_after(err), clock_fraction());
    within_budget(deadline, wait).then_some(wait)
}

pub(crate) fn status_of(err: &Error) -> u16 {
    match err {
        Error::Upstream { status, .. } => *status,
        Error::Timeout(_) | Error::Transport(_) => 0,
        _ => err.upstream_status(),
    }
}

pub(crate) fn retry_after(err: &Error) -> Option<Duration> {
    let Error::Upstream { payload, .. } = err else {
        return None;
    };
    let value = payload.as_ref()?.get("retry_after")?;
    if let Some(secs) = value.as_f64() {
        return Duration::try_from_secs_f64(secs.max(0.0)).ok();
    }
    value
        .as_str()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn closed_breaker_claim_arms_no_release() {
        use std::time::Instant;
        let breaker = Arc::new(Breaker::with_policy(1, Duration::from_secs(30), 1));
        let conn = Uuid::new_v4();

        assert_eq!(breaker.claim(conn), Ok(ProbeTicket::None));
        let a_guard = ProbeClaim {
            breaker: Arc::clone(&breaker),
            conn,
            ticket: ProbeTicket::None,
        };

        breaker.record_failure(conn, 500, None);
        let later = Instant::now() + Duration::from_secs(31);
        assert!(
            matches!(breaker.claim_at(conn, later), Ok(ProbeTicket::Probe { .. })),
            "B holds the only probe"
        );

        drop(a_guard);

        assert!(
            breaker.claim_at(conn, later).is_err(),
            "a cancelled closed-state attempt must not free another request's probe"
        );
    }

    #[test]
    fn probe_claim_guard_releases_only_its_own_slot() {
        let breaker = Arc::new(Breaker::with_policy(1, Duration::ZERO, 1));
        let conn = Uuid::new_v4();
        breaker.record_failure(conn, 500, None);
        assert!(matches!(breaker.claim(conn), Ok(ProbeTicket::Probe { .. })));
        drop(ProbeClaim {
            breaker: Arc::clone(&breaker),
            conn,
            ticket: ProbeTicket::Probe { epoch: 1 },
        });
        assert!(
            matches!(breaker.claim(conn), Ok(ProbeTicket::Probe { .. })),
            "the slot was returned"
        );
    }

    #[test]
    fn stale_guard_cannot_release_a_newer_episode_probe() {
        use std::time::Instant;
        let breaker = Arc::new(Breaker::with_policy(1, Duration::ZERO, 1));
        let conn = Uuid::new_v4();

        breaker.record_failure(conn, 500, None);
        let later = Instant::now() + Duration::from_secs(31);
        let Ok(old_ticket) = breaker.claim_at(conn, later) else {
            panic!("probe N must be taken")
        };

        breaker.record_failure(conn, 500, None);
        let later2 = later + Duration::from_secs(31);
        assert!(
            matches!(
                breaker.claim_at(conn, later2),
                Ok(ProbeTicket::Probe { .. })
            ),
            "probe N+1 taken"
        );

        breaker.release_probe(conn, old_ticket);
        assert!(
            breaker.claim_at(conn, later2).is_err(),
            "a stale guard must not release a newer episode's probe"
        );
    }
}
