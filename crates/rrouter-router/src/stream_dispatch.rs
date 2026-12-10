use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures_util::stream::BoxStream;
use futures_util::{Stream, StreamExt};
use rrouter_core::{Error, Result};

use crate::breaker::Breaker;
use crate::candidate::Candidate;
use crate::dispatch::{no_route, retry_after, retry_wait, status_of};
use crate::Dispatcher;

pub type ByteStream = BoxStream<'static, Result<Bytes>>;

impl Dispatcher {
    pub async fn run_streaming<F, Fut>(
        &self,
        plan: &crate::candidate::Plan,
        open: F,
    ) -> Result<(Candidate, ByteStream)>
    where
        F: Fn(Candidate) -> Fut,
        Fut: Future<Output = Result<ByteStream>>,
    {
        let deadline = self.retry.deadline();
        let (mut order, earliest) = self.attempt_order(plan).await;
        if order.is_empty() {
            return Err(crate::dispatch::blocked_plan(plan, earliest));
        }

        let mut last: Option<Error> = None;
        let mut sends = 0usize;
        while sends < self.max_attempts() {
            let Some((candidate, mut claim)) = self.next_claim(plan, &mut order).await else {
                break;
            };
            let mut retries = 0usize;
            loop {
                sends += 1;
                let opened = open(candidate.clone()).await;
                match opened {
                    Ok(stream) => {
                        claim.disarm();
                        let committed = Committed::new(
                            stream,
                            self.breaker_arc(),
                            candidate.connection,
                            candidate.model.clone(),
                        );
                        return Ok((candidate, Box::pin(committed)));
                    }
                    Err(err) if !err.is_retryable_upstream() => {
                        claim.disarm();
                        self.breaker
                            .record_success_for(candidate.connection, &candidate.model);
                        return Err(err);
                    }
                    Err(err) => {
                        if let Some(wait) = retry_wait(
                            &self.retry,
                            &err,
                            retries,
                            sends,
                            self.max_attempts(),
                            deadline,
                        ) {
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
        Err(last.unwrap_or_else(|| no_route(plan, "attempt cap reached")))
    }
}

struct Committed {
    inner: ByteStream,
    breaker: std::sync::Arc<Breaker>,
    conn: uuid::Uuid,
    model: String,
    settled: bool,
}

impl Committed {
    fn new(
        inner: ByteStream,
        breaker: std::sync::Arc<Breaker>,
        conn: uuid::Uuid,
        model: String,
    ) -> Self {
        Self {
            inner,
            breaker,
            conn,
            model,
            settled: false,
        }
    }

    fn settle_success(&mut self) {
        if !self.settled {
            self.settled = true;
            self.breaker.record_success_for(self.conn, &self.model);
        }
    }
}

impl Drop for Committed {
    fn drop(&mut self) {
        self.settle_success();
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
                this.settled = true;
                this.breaker.record_failure_for(
                    this.conn,
                    &this.model,
                    status_of(&err),
                    retry_after(&err),
                );
                Poll::Ready(Some(Err(err)))
            }
            Poll::Ready(None) => {
                this.settle_success();
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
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
