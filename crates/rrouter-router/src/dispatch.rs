use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rrouter_core::{Error, Result};
use uuid::Uuid;

use crate::breaker::{Blocked, Breaker, Liveness, ProbeTicket};
use crate::candidate::{Candidate, Plan};
pub(crate) use crate::retry::retry_after;
use crate::retry::{FailurePolicy, RetryAction};

pub(crate) const MAX_SKIP_WAIT: Duration = Duration::from_secs(2);
const MAX_PROBE_WAIT: Duration = Duration::from_secs(10);
const MAX_FAILOVER_WAIT: Duration = Duration::from_secs(5);
pub const DEFAULT_MAX_ATTEMPTS: usize = 4;
pub const MAX_CONFIGURABLE_ATTEMPTS: usize = 8;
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
            .and_then(|budget| tokio::time::Instant::now().into_std().checked_add(budget))
    }
}

fn clock_fraction() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| f64::from(since.subsec_nanos() % 10_000) / 10_000.0)
        .unwrap_or(0.5)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Stop,
    Retry(Duration),
    Failover,
}

#[derive(Debug)]
pub struct AttemptOutcome<T> {
    pub candidate: Candidate,
    pub result: Result<T>,
}

pub struct Dispatcher {
    pub(crate) breaker: Arc<Breaker>,
    max_attempts: usize,
    retry: std::sync::RwLock<RetryPolicy>,
    failure: FailurePolicy,
    hedge: Option<Duration>,
    attempt_notice: bool,
}

impl Dispatcher {
    pub fn new(breaker: Breaker) -> Self {
        Self {
            breaker: Arc::new(breaker),
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            retry: std::sync::RwLock::new(RetryPolicy::default()),
            failure: FailurePolicy::default(),
            hedge: None,
            attempt_notice: true,
        }
    }

    pub fn with_shared_breaker(breaker: Arc<Breaker>) -> Self {
        Self {
            breaker,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            retry: std::sync::RwLock::new(RetryPolicy::default()),
            failure: FailurePolicy::default(),
            hedge: None,
            attempt_notice: true,
        }
    }

    pub fn breaker_arc(&self) -> Arc<Breaker> {
        Arc::clone(&self.breaker)
    }

    pub fn with_max_attempts(mut self, max_attempts: usize) -> Self {
        self.max_attempts = max_attempts.max(1);
        self
    }

    pub(crate) fn attempt_notice(&self) -> bool {
        self.attempt_notice
    }

    pub fn without_attempt_notice(mut self) -> Self {
        self.attempt_notice = false;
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
        self.retry = std::sync::RwLock::new(RetryPolicy {
            attempts: retry.attempts.min(MAX_RETRY_ATTEMPTS),
            ..retry
        });
        self
    }

    pub fn retry_policy(&self) -> RetryPolicy {
        self.retry.read().map(|policy| *policy).unwrap_or_default()
    }

    pub fn set_retry_budget(&self, budget: Option<Duration>) {
        if let Ok(mut policy) = self.retry.write() {
            policy.budget = budget;
        }
    }

    pub fn set_retry_policy(&self, retry: RetryPolicy) {
        let clamped = RetryPolicy {
            attempts: retry.attempts.min(MAX_RETRY_ATTEMPTS),
            ..retry
        };
        if let Ok(mut policy) = self.retry.write() {
            *policy = clamped;
        }
    }

    pub fn with_failure_policy(mut self, failure: FailurePolicy) -> Self {
        self.failure = failure;
        self
    }

    pub fn failure_policy(&self) -> &FailurePolicy {
        &self.failure
    }

    pub fn breaker(&self) -> &Breaker {
        &self.breaker
    }

    pub fn liveness(&self) -> Liveness<'_> {
        self.breaker.liveness()
    }

    pub(crate) fn verdict(
        &self,
        err: &Error,
        provider: Option<&str>,
        retries: usize,
        sends: usize,
        deadline: Option<Instant>,
    ) -> Verdict {
        match self.failure.action(err, provider) {
            RetryAction::Stop => Verdict::Stop,
            RetryAction::Failover => Verdict::Failover,
            RetryAction::RetrySame => {
                let retry = self.retry_policy();
                if retries >= retry.attempts || sends >= self.max_attempts {
                    return Verdict::Failover;
                }
                let wait = retry.delay(retries, retry_after(err), clock_fraction());
                if within_budget(deadline, wait) {
                    Verdict::Retry(wait)
                } else {
                    Verdict::Failover
                }
            }
        }
    }

    pub fn max_attempts(&self) -> usize {
        self.max_attempts
    }

    pub async fn run<T, F, Fut>(&self, plan: &Plan, send: F) -> Result<AttemptOutcome<T>>
    where
        F: Fn(Candidate) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        let deadline = self.retry_policy().deadline();
        let (mut order, earliest) = self.attempt_order(plan, deadline).await;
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
            let Some((candidate, mut claim)) = self.next_claim(plan, &mut order, deadline).await
            else {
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
                    Err(err) => match self.verdict(
                        &err,
                        Some(&candidate.provider),
                        retries,
                        sends,
                        deadline,
                    ) {
                        Verdict::Stop => {
                            claim.succeed(&candidate.model);
                            return Ok(AttemptOutcome {
                                candidate,
                                result: Err(err),
                            });
                        }
                        Verdict::Retry(wait) => {
                            tracing::debug!(
                                connection = %candidate.connection,
                                class = ?self.failure.class_of(&err),
                                retry = retries + 1,
                                wait_ms = wait.as_millis() as u64,
                                "retrying candidate after transient upstream failure"
                            );
                            tokio::time::sleep(wait).await;
                            retries += 1;
                            continue;
                        }
                        Verdict::Failover => {
                            let ticket = claim.take_ticket();
                            self.breaker.record_error_for_ticket(
                                candidate.connection,
                                &candidate.model,
                                &err,
                                ticket,
                            );
                            last = Some(err);
                            break;
                        }
                    },
                }
            }
        }

        warn_truncated_plan(
            plan,
            self.attempt_notice,
            sends,
            self.max_attempts,
            order.len(),
        );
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
                    Err(err) => match self.failure.action(&err, Some(&primary.provider)) {
                        RetryAction::Stop => {
                            p_claim.succeed(&primary.model);
                            drop(h_claim);
                            Some(AttemptOutcome {
                                candidate: primary,
                                result: Err(err),
                            })
                        }
                        _ => {
                            let ticket = p_claim.take_ticket();
                            self.breaker.record_error_for_ticket(
                                primary.connection,
                                &primary.model,
                                &err,
                                ticket,
                            );
                            let result = hedge_fut.await;
                            self.settle_hedge(secondary, &mut h_claim, result, last)
                        }
                    },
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
                Err(err) => match self.failure.action(&err, Some(&secondary.provider)) {
                    RetryAction::Stop => {
                        h_claim.succeed(&secondary.model);
                        drop(p_claim);
                        Some(AttemptOutcome {
                            candidate: secondary,
                            result: Err(err),
                        })
                    }
                    _ => {
                        let ticket = h_claim.take_ticket();
                        self.breaker.record_error_for_ticket(
                            secondary.connection,
                            &secondary.model,
                            &err,
                            ticket,
                        );
                        let result = primary_fut.await;
                        self.settle_hedge(primary, &mut p_claim, result, last)
                    }
                },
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
            Err(err) => match self.failure.action(&err, Some(&primary.provider)) {
                RetryAction::Stop => {
                    p_claim.succeed(&primary.model);
                    drop(h_claim);
                    Some(AttemptOutcome {
                        candidate: primary,
                        result: Err(err),
                    })
                }
                _ => {
                    let ticket = p_claim.take_ticket();
                    self.breaker.record_error_for_ticket(
                        primary.connection,
                        &primary.model,
                        &err,
                        ticket,
                    );
                    *last = Some(err);
                    drop(h_claim);
                    order.push_front(b);
                    None
                }
            },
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
            Err(err) => match self.failure.action(&err, Some(&candidate.provider)) {
                RetryAction::Stop => {
                    claim.succeed(&candidate.model);
                    Some(AttemptOutcome {
                        candidate,
                        result: Err(err),
                    })
                }
                _ => {
                    let ticket = claim.take_ticket();
                    self.breaker.record_error_for_ticket(
                        candidate.connection,
                        &candidate.model,
                        &err,
                        ticket,
                    );
                    *last = Some(err);
                    None
                }
            },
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
        deadline: Option<Instant>,
    ) -> Option<(Candidate, ProbeClaim)> {
        let mut waited = Duration::ZERO;
        loop {
            let mut deferred: Vec<(usize, Duration)> = Vec::new();
            let mut claimed: Option<(Candidate, ProbeClaim)> = None;
            while let Some(idx) = order.pop_front() {
                let candidate = &plan.candidates[idx];
                match self
                    .breaker
                    .claim_candidate(candidate.connection, &candidate.model)
                {
                    Ok(ticket) => {
                        claimed = Some((
                            candidate.clone(),
                            ProbeClaim {
                                breaker: Arc::clone(&self.breaker),
                                conn: candidate.connection,
                                ticket,
                            },
                        ));
                        break;
                    }
                    Err(wait) if wait <= MAX_FAILOVER_WAIT => deferred.push((idx, wait)),
                    Err(_) => {}
                }
            }
            for (idx, _) in deferred.iter().rev() {
                order.push_front(*idx);
            }
            if claimed.is_some() {
                return claimed;
            }
            let &(_, wait) = deferred.iter().min_by_key(|(_, wait)| *wait)?;
            let step = wait.max(Duration::from_millis(10));
            if waited.saturating_add(step) > MAX_FAILOVER_WAIT || !within_budget(deadline, step) {
                return None;
            }
            tokio::time::sleep(step).await;
            waited = waited.saturating_add(step);
        }
    }

    pub(crate) async fn attempt_order(
        &self,
        plan: &Plan,
        deadline: Option<Instant>,
    ) -> (std::collections::VecDeque<usize>, Option<Blocked>) {
        let mut eligible = std::collections::VecDeque::with_capacity(plan.candidates.len());
        let mut remaining: Vec<usize> = (0..plan.candidates.len()).collect();
        let mut earliest: Option<Blocked> = None;
        let give_up_at = tokio::time::Instant::now().into_std() + MAX_PROBE_WAIT;
        loop {
            let mut blocked: Vec<(usize, Duration)> = Vec::new();
            for idx in remaining.drain(..) {
                let candidate = &plan.candidates[idx];
                match self
                    .breaker
                    .block_reason(candidate.connection, &candidate.model)
                {
                    None => eligible.push_back(idx),
                    Some(info) => {
                        let wait = info.wait;
                        earliest = Some(match earliest {
                            Some(seen) if seen.wait <= wait => seen,
                            _ => info,
                        });
                        blocked.push((idx, wait));
                    }
                }
            }
            if !eligible.is_empty() {
                blocked.sort_by_key(|(_, wait)| *wait);
                for (idx, _) in blocked {
                    eligible.push_back(idx);
                }
                return (eligible, earliest);
            }
            if blocked.is_empty() {
                return (eligible, earliest);
            }
            let Some(&(_, wait)) = blocked.iter().min_by_key(|(_, wait)| *wait) else {
                return (eligible, earliest);
            };
            let now = tokio::time::Instant::now().into_std();
            if wait > MAX_SKIP_WAIT || now >= give_up_at || expired(deadline) {
                return (eligible, earliest);
            }
            let mut step = wait.max(Duration::from_millis(10)).min(give_up_at - now);
            if let Some(at) = deadline {
                step = step.min(at.saturating_duration_since(now));
            }
            remaining = blocked.into_iter().map(|(idx, _)| idx).collect();
            if step.is_zero() {
                return (eligible, earliest);
            }
            tokio::time::sleep(step).await;
        }
    }
}

pub(crate) struct ProbeClaim {
    breaker: Arc<Breaker>,
    conn: Uuid,
    ticket: ProbeTicket,
}

impl ProbeClaim {
    pub(crate) fn succeed(&mut self, model: &str) {
        let ticket = std::mem::replace(&mut self.ticket, ProbeTicket::None);
        self.breaker
            .record_success_for_ticket(self.conn, model, ticket);
    }

    pub(crate) fn take_ticket(&mut self) -> ProbeTicket {
        std::mem::replace(&mut self.ticket, ProbeTicket::None)
    }

    pub(crate) fn settle_probe_on_open(&mut self, model: &str) -> ProbeTicket {
        match self.ticket {
            ProbeTicket::Probe { .. } => {
                self.succeed(model);
                ProbeTicket::None
            }
            _ => self.take_ticket(),
        }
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

pub(crate) fn blocked_plan(plan: &Plan, blocked: Option<Blocked>) -> Error {
    if plan.candidates.is_empty() {
        return no_route(plan, "no candidates");
    }
    let secs = blocked
        .as_ref()
        .map_or(1, |info| info.wait.as_secs())
        .max(1);
    let status = blocked.as_ref().map_or(0, |info| info.status);
    let model_access = blocked.as_ref().is_some_and(|info| info.model_access);
    let message = match blocked.as_ref().and_then(|info| info.cause.as_deref()) {
        Some(cause) if model_access => {
            format!(
                "every candidate for model {} is cooling down after {cause}; this account's key has no access to that model, so enable the model for that key at the provider, or remove that member from the combo; retry in {secs}s",
                plan.model
            )
        }
        Some(cause) if matches!(status, 401 | 403) => {
            format!(
                "every candidate for model {} is cooling down after {cause}; the provider refused this account's key or login, so renew it under Providers in the dashboard before retrying; retry in {secs}s",
                plan.model
            )
        }
        Some(cause) => format!(
            "every candidate for model {} is cooling down after {cause}; retry in {secs}s",
            plan.model
        ),
        None => format!(
            "every candidate for model {} is cooling down; retry in {secs}s",
            plan.model
        ),
    };
    if blocked.as_ref().is_some_and(|info| info.rate_limited) {
        Error::Limited {
            code: "all_candidates_cooling_down",
            message,
            retry_after_secs: secs,
        }
    } else {
        Error::Unavailable {
            code: "all_candidates_unavailable",
            message,
            retry_after_secs: secs,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TruncatedPlan {
    pub attempts: usize,
    pub limit: usize,
    pub untried: usize,
}

impl TruncatedPlan {
    pub(crate) fn detect(sends: usize, limit: usize, remaining: usize) -> Option<Self> {
        (sends >= limit && remaining > 0).then_some(Self {
            attempts: sends,
            limit,
            untried: remaining,
        })
    }

    pub(crate) fn advice(&self, combo: bool) -> &'static str {
        let below_ceiling = self.limit < MAX_CONFIGURABLE_ATTEMPTS;
        match (combo, below_ceiling) {
            (true, true) => "raise RROUTER_MAX_ATTEMPTS (at most 8) and restart, put the working member earlier in the combo, or lower RROUTER_RETRY_ATTEMPTS",
            (true, false) => {
                "put the working member earlier in the combo, or lower RROUTER_RETRY_ATTEMPTS"
            }
            (false, true) => {
                "raise RROUTER_MAX_ATTEMPTS (at most 8) and restart, or lower RROUTER_RETRY_ATTEMPTS"
            }
            (false, false) => "lower RROUTER_RETRY_ATTEMPTS",
        }
    }
}

pub(crate) fn warn_truncated_plan(
    plan: &Plan,
    notice: bool,
    sends: usize,
    limit: usize,
    remaining: usize,
) {
    if !notice {
        return;
    }
    let Some(truncated) = TruncatedPlan::detect(sends, limit, remaining) else {
        return;
    };
    let combo = plan
        .route
        .iter()
        .any(|step| matches!(step, crate::candidate::RouteStep::Combo { .. }));
    tracing::warn!(
        attempts = truncated.attempts,
        limit = truncated.limit,
        untried = truncated.untried,
        "attempt limit reached after {} sends (limit {}): {} untried candidate(s) were never sent, each one a provider/account/model; {}",
        truncated.attempts,
        truncated.limit,
        truncated.untried,
        truncated.advice(combo)
    );
}

pub(crate) fn expired(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|at| tokio::time::Instant::now().into_std() >= at)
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
    tokio::time::Instant::now()
        .into_std()
        .checked_add(wait)
        .is_some_and(|at| at <= deadline)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_plan_cut_by_the_attempt_limit_reports_the_untried_candidates() {
        let truncated = TruncatedPlan::detect(4, 4, 3).expect("a cut plan must warn");
        assert_eq!(truncated.attempts, 4);
        assert_eq!(truncated.limit, 4);
        assert_eq!(truncated.untried, 3);
        assert!(truncated
            .advice(true)
            .contains("raise RROUTER_MAX_ATTEMPTS"));
        let at_ceiling = TruncatedPlan::detect(8, 8, 2).expect("a cut plan must warn");
        assert!(!at_ceiling.advice(true).contains("raise"));
        assert!(!at_ceiling.advice(false).contains("combo"));
        assert_eq!(
            TruncatedPlan::detect(4, 4, 0),
            None,
            "all candidates were tried"
        );
        assert_eq!(
            TruncatedPlan::detect(2, 4, 2),
            None,
            "stopped before the limit"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn closed_breaker_claim_arms_no_release() {
        let breaker = Arc::new(Breaker::with_policy(1, Duration::from_secs(30), 1));
        let conn = Uuid::new_v4();

        assert_eq!(breaker.claim(conn), Ok(ProbeTicket::None));
        let a_guard = ProbeClaim {
            breaker: Arc::clone(&breaker),
            conn,
            ticket: ProbeTicket::None,
        };

        let start = tokio::time::Instant::now().into_std();
        breaker.record_failure_at(conn, 500, None, start);
        let later = start + Duration::from_secs(31);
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

    #[tokio::test(start_paused = true)]
    async fn stale_guard_cannot_release_a_newer_episode_probe() {
        let breaker = Arc::new(Breaker::with_policy(1, Duration::ZERO, 1));
        let conn = Uuid::new_v4();

        let start = tokio::time::Instant::now().into_std();
        breaker.record_failure_at(conn, 500, None, start);
        let later = start + Duration::from_secs(31);
        let Ok(old_ticket) = breaker.claim_at(conn, later) else {
            panic!("probe N must be taken")
        };

        breaker.record_failure_at(conn, 500, None, later);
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

    #[test]
    fn retry_policy_can_be_retuned_at_runtime() {
        let dispatcher = Dispatcher::new(Breaker::new()).with_retry_policy(RetryPolicy {
            attempts: 2,
            base: Duration::from_millis(5),
            max: Duration::from_millis(10),
            budget: Some(Duration::from_secs(60)),
        });
        dispatcher.set_retry_budget(Some(Duration::from_secs(1)));
        assert_eq!(
            dispatcher.retry_policy().budget,
            Some(Duration::from_secs(1)),
            "a reload rewrites the budget the next request reads"
        );
        assert_eq!(dispatcher.retry_policy().attempts, 2);

        dispatcher.set_retry_policy(RetryPolicy {
            attempts: 99,
            base: Duration::from_millis(5),
            max: Duration::from_millis(10),
            budget: None,
        });
        assert_eq!(dispatcher.retry_policy().attempts, MAX_RETRY_ATTEMPTS);
        assert_eq!(dispatcher.retry_policy().budget, None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_reloaded_budget_bounds_the_next_request() {
        let dispatcher = Dispatcher::new(Breaker::new())
            .with_max_attempts(2)
            .with_retry_policy(RetryPolicy {
                attempts: 1,
                base: Duration::from_secs(5),
                max: Duration::from_secs(5),
                budget: Some(Duration::from_secs(60)),
            });
        dispatcher.set_retry_budget(Some(Duration::from_millis(500)));

        let plan = Plan {
            model: "m".into(),
            candidates: vec![Candidate {
                provider: "p".into(),
                model: "m".into(),
                connection: Uuid::new_v4(),
                priority: 0,
                dialect: rrouter_core::Dialect::OpenAiChat,
            }],
            stream: false,
            route: Vec::new(),
        };
        let seen = std::sync::atomic::AtomicUsize::new(0);
        let started = tokio::time::Instant::now();
        let result = dispatcher
            .run(&plan, |_candidate| async {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Err::<(), Error>(Error::Upstream {
                    provider: "p".into(),
                    status: 503,
                    body: String::new(),
                    payload: None,
                })
            })
            .await;
        assert!(result.is_err());
        assert_eq!(
            seen.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the 5 s backoff no longer fits the reloaded 500 ms budget"
        );
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
