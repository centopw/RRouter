use super::trace::RequestTrace;
use crate::state::{AppState, Caller, Slot};
use axum::http::HeaderMap;
use bytes::Bytes;
use rrouter_core::{Error, Result};
use rrouter_router::ProviderPolicy;
use serde_json::Value;
use std::sync::Arc;

pub(crate) fn provider_policy(body: &Value, headers: &HeaderMap) -> Result<Option<ProviderPolicy>> {
    ProviderPolicy::from_request(body, |name| {
        headers.get(name).and_then(|value| value.to_str().ok())
    })
}

pub(super) async fn admit_model_or_explain(
    state: &crate::state::AppState,
    caller: &Caller,
    model: &str,
    trace: &RequestTrace,
) -> Result<()> {
    let _ = trace;
    state.admit_model(caller, model).await
}

pub(super) async fn admit_or_explain(
    state: &crate::state::AppState,
    caller: &Caller,
    model: &str,
    trace: &RequestTrace,
) -> Result<()> {
    let hold = state.budget_hold(caller).await?;
    match state.admit(caller, model).await {
        Ok(limits) => {
            trace.set_budget_hold(hold);
            if let Some(limits) = limits {
                trace.set_rate_limits(limits);
            }
            Ok(())
        }
        Err(err) => {
            if let Some(limits) = state.refused_limits(caller) {
                trace.set_rate_limits(limits);
            }
            Err(err)
        }
    }
}

pub(super) async fn authenticate_headers(
    state: &Arc<AppState>,
    trace: &RequestTrace,
    headers: &HeaderMap,
) -> Result<Caller> {
    let caller = trace.authenticate(state, headers).await?;
    let hold = match state.budget_hold(&caller).await {
        Ok(hold) => hold,
        Err(err) => return Err(err),
    };
    match state.admit_key(&caller).await {
        Ok(limits) => {
            trace.set_budget_hold(hold);
            if let Some(limits) = limits {
                trace.set_rate_limits(limits);
            }
            Ok(caller)
        }
        Err(err) => {
            if let Some(limits) = state.refused_limits(&caller) {
                trace.set_rate_limits(limits);
            }
            Err(err)
        }
    }
}

pub(super) async fn read_body(
    state: &Arc<AppState>,
    body: axum::body::Body,
    limit: usize,
) -> Result<Bytes> {
    let timeout = state.body_read_timeout();
    let read = axum::body::to_bytes(body, limit);
    let read = match timeout {
        Some(budget) => match tokio::time::timeout(budget, read).await {
            Ok(result) => result,
            Err(_) => {
                return Err(Error::Timeout(format!(
                    "request body not fully received within {}s; send it faster or check the connection",
                    budget.as_secs()
                )))
            }
        },
        None => read.await,
    };
    read.map_err(|e| Error::BadRequest(format!("request body could not be read: {e}")))
}

pub(super) async fn take_slot(
    state: &Arc<AppState>,
) -> std::result::Result<Option<crate::state::SlotGuard>, Slot> {
    match state.acquire_slot().await {
        Ok(Some(guard)) => Ok(Some(guard)),
        Ok(None) | Err(_) => Err(Slot::Full),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn request_policy_reads_headers_and_body() {
        let mut headers = HeaderMap::new();
        headers.insert("x-rrouter-data-policy", HeaderValue::from_static("deny"));
        let body = serde_json::json!({"provider": {"only": ["anthropic"]}});
        let policy = provider_policy(&body, &headers)
            .expect("policy")
            .expect("some");
        assert_eq!(policy.only, ["anthropic"]);
        assert!(matches!(
            policy.data_collection,
            Some(rrouter_router::DataCollection::Deny)
        ));
        assert!(provider_policy(&serde_json::json!({}), &HeaderMap::new())
            .expect("policy")
            .is_none());
    }

    #[test]
    fn malformed_request_policy_is_a_bad_request() {
        let body = serde_json::json!({"provider": {"allow_fallbacks": "sometimes"}});
        let err = provider_policy(&body, &HeaderMap::new()).expect_err("bad value");
        assert_eq!(err.status(), 400);
    }
}
