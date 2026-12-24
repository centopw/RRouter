use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::stream::BoxStream;
use futures_util::{Stream, StreamExt};
use rrouter_core::{Error, Result};

use crate::breaker::{Breaker, ProbeTicket};
use crate::candidate::Candidate;
use crate::dispatch::{no_route, Verdict};
use crate::retry::{classify, failure_cause, failure_status, retry_after, ErrorClass};
use crate::Dispatcher;

pub type ByteStream = BoxStream<'static, Result<Bytes>>;

#[derive(Debug, Clone)]
enum Settled {
    Ok,
    Failed {
        status: u16,
        retry_after: Option<Duration>,
        class: Option<ErrorClass>,
        cause: Option<String>,
    },
}

#[derive(Debug, Clone, Default)]
pub struct StreamVerdict(Arc<Mutex<Option<Settled>>>);

impl StreamVerdict {
    pub fn ok(&self) {
        self.slot().get_or_insert(Settled::Ok);
    }

    pub fn fail(&self, status: u16, retry_after: Option<Duration>) {
        *self.slot() = Some(Settled::Failed {
            status,
            retry_after,
            class: None,
            cause: None,
        });
    }

    pub fn fail_error(&self, err: &Error) {
        *self.slot() = Some(Settled::Failed {
            status: failure_status(err),
            retry_after: retry_after(err),
            class: Some(classify(err)),
            cause: Some(failure_cause(err)),
        });
    }

    fn get(&self) -> Option<Settled> {
        self.slot().clone()
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Settled>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Dispatcher {
    pub async fn run_streaming<F, Fut>(
        &self,
        plan: &crate::candidate::Plan,
        open: F,
    ) -> Result<(Candidate, ByteStream, StreamVerdict)>
    where
        F: Fn(Candidate) -> Fut,
        Fut: Future<Output = Result<ByteStream>>,
    {
        let deadline = self.retry_policy().deadline();
        let (mut order, earliest) = self.attempt_order(plan, deadline).await;
        if order.is_empty() {
            return Err(crate::dispatch::blocked_plan(plan, earliest));
        }

        let mut last: Option<Error> = None;
        let mut sends = 0usize;
        while sends < self.max_attempts() {
            if crate::dispatch::expired(deadline) {
                last.get_or_insert_with(crate::dispatch::deadline_error);
                break;
            }
            let Some((candidate, mut claim)) = self.next_claim(plan, &mut order, deadline).await
            else {
                break;
            };
            let mut retries = 0usize;
            loop {
                sends += 1;
                let opened = crate::dispatch::bounded(deadline, open(candidate.clone())).await;
                match opened {
                    Ok(stream) => {
                        let verdict = StreamVerdict::default();
                        let ticket = claim.settle_probe_on_open(&candidate.model);
                        let committed = Committed::new(
                            stream,
                            self.breaker_arc(),
                            candidate.connection,
                            candidate.model.clone(),
                            ticket,
                            verdict.clone(),
                        );
                        return Ok((candidate, Box::pin(committed), verdict));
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
                            return Err(err);
                        }
                        Verdict::Retry(wait) => {
                            tracing::debug!(
                                connection = %candidate.connection,
                                retry = retries + 1,
                                wait_ms = wait.as_millis() as u64,
                                "retrying stream open after transient upstream failure"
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
        crate::dispatch::warn_truncated_plan(
            plan,
            self.attempt_notice(),
            sends,
            self.max_attempts(),
            order.len(),
        );
        Err(last.unwrap_or_else(|| no_route(plan, "attempt cap reached")))
    }
}

struct Committed {
    inner: ByteStream,
    breaker: Arc<Breaker>,
    conn: uuid::Uuid,
    model: String,
    ticket: ProbeTicket,
    verdict: StreamVerdict,
    settled: bool,
    ended: bool,
}

impl Committed {
    fn new(
        inner: ByteStream,
        breaker: Arc<Breaker>,
        conn: uuid::Uuid,
        model: String,
        ticket: ProbeTicket,
        verdict: StreamVerdict,
    ) -> Self {
        Self {
            inner,
            breaker,
            conn,
            model,
            ticket,
            verdict,
            settled: false,
            ended: false,
        }
    }

    fn settle(&mut self, reached_end: bool) {
        if self.settled {
            return;
        }
        self.settled = true;
        match self.verdict.get() {
            Some(Settled::Failed {
                status,
                retry_after,
                class,
                cause,
            }) => self.breaker.record_failure_for_detail(
                self.conn,
                &self.model,
                status,
                retry_after,
                class,
                cause.as_deref(),
            ),
            Some(Settled::Ok) => {
                self.breaker
                    .record_success_for_ticket(self.conn, &self.model, self.ticket)
            }
            None if reached_end => {
                self.breaker
                    .record_success_for_ticket(self.conn, &self.model, self.ticket)
            }
            None => self.breaker.release_probe(self.conn, self.ticket),
        }
    }
}

impl Drop for Committed {
    fn drop(&mut self) {
        let ended = self.ended;
        self.settle(ended);
    }
}

impl Stream for Committed {
    type Item = Result<Bytes>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.settled {
            return Poll::Ready(None);
        }
        match this.inner.poll_next_unpin(cx) {
            Poll::Ready(Some(Ok(chunk))) => Poll::Ready(Some(Ok(chunk))),
            Poll::Ready(Some(Err(err))) => {
                this.verdict.fail_error(&err);
                this.settle(false);
                Poll::Ready(Some(Err(err)))
            }
            Poll::Ready(None) => {
                this.ended = true;
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

pub const PEEK_LIMIT: usize = 256 * 1024;

pub struct Peeked {
    pub stream: ByteStream,
    pub committed: bool,
}

pub async fn peek_first_frame<F>(
    stream: ByteStream,
    limit: usize,
    wait: Duration,
    mut meaningful: F,
) -> Result<Peeked>
where
    F: FnMut(&[u8]) -> Result<bool>,
{
    let deadline = (!wait.is_zero()).then(|| tokio::time::Instant::now() + wait);
    let mut inner = stream;
    let mut buffered: Vec<u8> = Vec::new();
    loop {
        let next = match deadline {
            Some(at) => match tokio::time::timeout_at(at, inner.next()).await {
                Ok(next) => next,
                Err(_) => {
                    return Err(Error::Timeout(format!(
                        "upstream stream produced no first frame within {}s",
                        wait.as_secs().max(1)
                    )))
                }
            },
            None => inner.next().await,
        };
        match next {
            Some(Err(err)) => return Err(err),
            Some(Ok(chunk)) => {
                buffered.extend_from_slice(&chunk);
                if meaningful(&chunk)? {
                    let head = Bytes::from(buffered);
                    let rest = futures_util::stream::once(async move { Ok(head) }).chain(inner);
                    return Ok(Peeked {
                        stream: Box::pin(rest),
                        committed: true,
                    });
                }
                if buffered.len() >= limit {
                    return Err(Error::Upstream {
                        provider: String::new(),
                        status: 502,
                        body: format!(
                            "upstream sent {} KiB without completing a first frame",
                            limit / 1024
                        ),
                        payload: None,
                    });
                }
            }
            None => {
                return Err(Error::Transport(
                    "upstream stream ended before its first frame".to_string(),
                ))
            }
        }
    }
}

pub fn with_idle_timeout(inner: ByteStream, first: Duration, idle: Duration) -> ByteStream {
    Box::pin(futures_util::stream::unfold(
        (inner, first, false),
        move |(mut inner, wait, done)| async move {
            if done {
                return None;
            }
            let next = if wait.is_zero() {
                Ok(inner.next().await)
            } else {
                tokio::time::timeout(wait, inner.next()).await
            };
            match next {
                Ok(Some(item)) => Some((item, (inner, idle, false))),
                Ok(None) => None,
                Err(_) => Some((
                    Err(Error::Timeout(format!(
                        "upstream stream produced no data for {}s",
                        wait.as_secs().max(1)
                    ))),
                    (inner, idle, true),
                )),
            }
        },
    ))
}

pub fn byte_stream<S>(stream: S) -> ByteStream
where
    S: Stream<Item = Result<Bytes>> + Send + 'static,
{
    Box::pin(stream)
}

pub async fn collect_stream(mut stream: ByteStream) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(chunk) = stream.next().await {
        out.extend_from_slice(&chunk?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use rrouter_core::{Dialect, Error};

    use crate::breaker::Breaker;
    use crate::candidate::{Candidate, Plan};
    use crate::dispatch::RetryPolicy;
    use crate::Dispatcher;

    fn plan_of(providers: &[&str]) -> Plan {
        Plan {
            model: "m".into(),
            candidates: providers
                .iter()
                .enumerate()
                .map(|(index, provider)| Candidate {
                    provider: (*provider).to_string(),
                    model: "m".into(),
                    connection: uuid::Uuid::new_v4(),
                    priority: i32::try_from(index).unwrap_or(i32::MAX),
                    dialect: Dialect::OpenAiChat,
                })
                .collect(),
            stream: true,
            route: Vec::new(),
        }
    }

    fn upstream() -> Error {
        Error::Upstream {
            provider: "p".into(),
            status: 500,
            body: String::new(),
            payload: None,
        }
    }

    fn dispatcher(max_attempts: usize) -> Dispatcher {
        Dispatcher::new(Breaker::new())
            .with_max_attempts(max_attempts)
            .with_hedge(None)
            .with_retry_policy(RetryPolicy {
                attempts: 0,
                ..RetryPolicy::default()
            })
    }

    #[tokio::test]
    async fn a_stream_plan_stops_at_the_attempt_limit_with_candidates_left() {
        let plan = plan_of(&["a", "b", "c"]);
        let opened = Arc::new(AtomicUsize::new(0));
        let result = dispatcher(2)
            .run_streaming(&plan, |_| {
                let opened = Arc::clone(&opened);
                async move {
                    opened.fetch_add(1, Ordering::SeqCst);
                    Err::<_, Error>(upstream())
                }
            })
            .await;
        assert!(result.is_err(), "a cut stream plan fails");
        assert_eq!(
            opened.load(Ordering::SeqCst),
            2,
            "the limit sends two of the three candidates"
        );
        assert!(plan.candidates.len() > 2, "a candidate is left untried");
    }

    #[tokio::test]
    async fn a_stream_plan_with_room_tries_every_candidate() {
        let plan = plan_of(&["a", "b", "c"]);
        let opened = Arc::new(AtomicUsize::new(0));
        let result = dispatcher(3)
            .run_streaming(&plan, |_| {
                let opened = Arc::clone(&opened);
                async move {
                    opened.fetch_add(1, Ordering::SeqCst);
                    Err::<_, Error>(upstream())
                }
            })
            .await;
        assert!(result.is_err(), "a failing stream plan fails");
        assert_eq!(opened.load(Ordering::SeqCst), 3, "every candidate is tried");
    }
}
