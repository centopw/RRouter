use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::header::{HeaderMap, HeaderValue, AUTHORIZATION};
use axum::http::StatusCode;
use rrouter_core::Error;
use rrouter_gateway::auth_cache::{AuthCache, ENTRY_TTL};
use rrouter_gateway::state::InternalCall;
use rrouter_store::{ApiKeyPatch, KeyModel};

mod support;

use support::gateway::Gateway;

fn bearer(token: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {token}")).expect("header"),
    );
    headers
}

fn requiring_key() -> Gateway {
    Gateway::with(|config| config.require_api_key = true)
}

#[tokio::test]
async fn repeated_requests_hit_the_key_cache_after_one_store_read() {
    let gw = requiring_key();
    let (plaintext, key) = gw
        .state
        .store
        .create_api_key(Some("cached"))
        .await
        .expect("key");
    let headers = bearer(&plaintext);
    for _ in 0..5 {
        let caller = gw.state.authenticate(&headers).await.expect("auth");
        assert_eq!(caller.key_id(), Some(key.id));
    }
    let stats = gw.state.auth.cache.stats();
    assert_eq!(stats.misses, 1, "one store read fills the entry: {stats:?}");
    assert_eq!(stats.hits, 4, "{stats:?}");
}

#[tokio::test]
async fn a_revoked_key_is_rejected_once_its_entry_is_dropped() {
    let gw = requiring_key();
    let (plaintext, key) = gw
        .state
        .store
        .create_api_key(Some("revoked"))
        .await
        .expect("key");
    gw.state
        .authenticate(&bearer(&plaintext))
        .await
        .expect("accepted before revocation");
    gw.state.store.delete_api_key(key.id).await.expect("delete");
    assert!(
        gw.state.authenticate(&bearer(&plaintext)).await.is_ok(),
        "a cached entry outlives its row inside the TTL window"
    );
    gw.state.auth.cache.invalidate_key(key.id);
    let err = gw
        .state
        .authenticate(&bearer(&plaintext))
        .await
        .expect_err("revoked key must be refused");
    assert!(
        matches!(err, Error::Unauthorized(_)),
        "unexpected error: {err:?}"
    );
}

#[tokio::test]
async fn an_updated_rate_limit_applies_to_the_next_request() {
    let gw = requiring_key();
    let (plaintext, key) = gw
        .state
        .store
        .create_api_key(Some("limited"))
        .await
        .expect("key");
    gw.state
        .store
        .update_api_key(
            key.id,
            &ApiKeyPatch {
                rpm: Some(1),
                ..ApiKeyPatch::default()
            },
        )
        .await
        .expect("patch");

    let caller = gw
        .state
        .authenticate(&bearer(&plaintext))
        .await
        .expect("auth");
    gw.state.admit_key(&caller).await.expect("first request");
    let refused = gw
        .state
        .admit_key(&caller)
        .await
        .expect_err("second request");
    assert!(
        matches!(&refused, Error::Limited { code, .. } if *code == "rate_limited"),
        "unexpected error: {refused:?}"
    );

    gw.state
        .store
        .update_api_key(
            key.id,
            &ApiKeyPatch {
                rpm: Some(100),
                ..ApiKeyPatch::default()
            },
        )
        .await
        .expect("raise");
    gw.state.auth.cache.invalidate_key(key.id);

    let caller = gw
        .state
        .authenticate(&bearer(&plaintext))
        .await
        .expect("auth");
    gw.state
        .admit_key(&caller)
        .await
        .expect("raised limit applies at once");
}

#[tokio::test]
async fn key_model_mappings_are_cached_and_invalidated() {
    let gw = requiring_key();
    let (_, key) = gw
        .state
        .store
        .create_api_key(Some("mapped"))
        .await
        .expect("key");
    let mapping = |to: &str| KeyModel {
        from: "quick".into(),
        to: to.into(),
    };
    gw.state
        .store
        .replace_key_models(key.id, &[mapping("deep")])
        .await
        .expect("models");
    assert_eq!(
        gw.state
            .mapped_model(Some(key.id), "quick")
            .await
            .expect("map"),
        "deep"
    );

    gw.state
        .store
        .replace_key_models(key.id, &[mapping("other")])
        .await
        .expect("models");
    assert_eq!(
        gw.state
            .mapped_model(Some(key.id), "quick")
            .await
            .expect("cached"),
        "deep"
    );

    gw.state.auth.cache.invalidate_key(key.id);
    assert_eq!(
        gw.state
            .mapped_model(Some(key.id), "quick")
            .await
            .expect("fresh"),
        "other"
    );
}

#[tokio::test]
async fn aliases_are_snapshotted_and_invalidated() {
    let gw = Gateway::new();
    gw.state
        .store
        .upsert_alias("fast", "anthropic/fast-model")
        .await
        .expect("alias");
    assert_eq!(
        gw.state.resolve_alias("fast").await.expect("resolve"),
        "anthropic/fast-model"
    );

    gw.state
        .store
        .upsert_alias("fast", "openai/gpt-mini")
        .await
        .expect("re-alias");
    assert_eq!(
        gw.state.resolve_alias("fast").await.expect("cached"),
        "anthropic/fast-model"
    );

    gw.state.auth.cache.invalidate_config();
    assert_eq!(
        gw.state.resolve_alias("fast").await.expect("fresh"),
        "openai/gpt-mini"
    );
}

#[tokio::test]
async fn the_default_preset_snapshot_is_shared_between_reads() {
    let gw = Gateway::new();
    let first = gw.state.default_preset().await.expect("preset");
    let second = gw.state.default_preset().await.expect("preset");
    assert!(Arc::ptr_eq(&first, &second), "reads must not refetch");

    gw.state.auth.cache.invalidate_config();
    let third = gw.state.default_preset().await.expect("preset");
    assert!(!Arc::ptr_eq(&first, &third), "invalidation refetches");
}

#[test]
fn a_zero_ttl_cache_never_serves_a_loaded_entry() {
    let cache = AuthCache::with_ttl(Duration::ZERO);
    cache.put_key("hash", cache.generation(), None);
    assert!(cache.get_key("hash").is_none());

    let cache = AuthCache::with_ttl(ENTRY_TTL);
    cache.put_key("hash", cache.generation(), None);
    assert!(matches!(cache.get_key("hash"), Some(None)));
}

#[test]
fn a_load_started_before_an_invalidation_is_not_cached() {
    let cache = AuthCache::with_ttl(ENTRY_TTL);
    let generation = cache.generation();
    cache.invalidate_admission();
    cache.put_key("hash", generation, None);
    assert!(
        cache.get_key("hash").is_none(),
        "a stale load must not install an entry after invalidation"
    );
}

fn internal_request() -> axum::extract::Request {
    axum::extract::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "model": "gpt-4o-mini",
                "messages": [{"role": "user", "content": "hello"}]
            })
            .to_string(),
        ))
        .expect("request")
}

#[tokio::test]
async fn an_internal_call_reaches_the_proxy_without_a_key() {
    let gw = requiring_key();
    let mut request = internal_request();
    request.extensions_mut().insert(InternalCall);
    let response = rrouter_gateway::proxy::proxy(State(Arc::clone(&gw.state)), request).await;
    assert_ne!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "an in-process capability probe must not need an API key"
    );
    assert_ne!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn an_external_call_without_a_key_is_still_rejected() {
    let gw = requiring_key();
    let response =
        rrouter_gateway::proxy::proxy(State(Arc::clone(&gw.state)), internal_request()).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
#[ignore = "per-call cost probe for ADR 0092; run with --ignored --nocapture"]
async fn store_call_costs() {
    use rrouter_store::ConnectionScope;

    const N: usize = 2_000;
    let gw = requiring_key();
    let (plaintext, key) = gw
        .state
        .store
        .create_api_key(Some("cost"))
        .await
        .expect("key");
    let since = rrouter_store::window_start(key.budget_window, rrouter_gateway::now_unix());
    let headers = bearer(&plaintext);
    let store = Arc::clone(&gw.state.store);
    let state = Arc::clone(&gw.state);

    async fn cost<F, Fut>(label: &str, n: usize, mut f: F)
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        for _ in 0..50 {
            f().await;
        }
        let mut samples = Vec::with_capacity(n);
        for _ in 0..n {
            let started = std::time::Instant::now();
            f().await;
            samples.push(started.elapsed().as_secs_f64() * 1e6);
        }
        samples.sort_by(|a, b| a.partial_cmp(b).expect("order"));
        println!(
            "{label:<28} p50 {:>10.1} us  p99 {:>10.1} us",
            samples[n / 2],
            samples[n * 99 / 100]
        );
    }

    let s = Arc::clone(&store);
    cost("verify_api_key", N, move || {
        let s = Arc::clone(&s);
        let token = plaintext.clone();
        Box::pin(async move {
            s.verify_api_key(&token).await.expect("verify");
        })
    })
    .await;

    let s = Arc::clone(&store);
    cost("key_team_row", N, move || {
        let s = Arc::clone(&s);
        Box::pin(async move {
            s.key_team_row(key.id).await.expect("team");
        })
    })
    .await;

    let s = Arc::clone(&store);
    cost("key_models", N, move || {
        let s = Arc::clone(&s);
        Box::pin(async move {
            s.key_models(key.id).await.expect("models");
        })
    })
    .await;

    let s = Arc::clone(&store);
    cost("list_aliases", N, move || {
        let s = Arc::clone(&s);
        Box::pin(async move {
            s.list_aliases().await.expect("aliases");
        })
    })
    .await;

    let s = Arc::clone(&store);
    cost("default_model_preset", N, move || {
        let s = Arc::clone(&s);
        Box::pin(async move {
            s.default_model_preset().await.expect("preset");
        })
    })
    .await;

    let s = Arc::clone(&store);
    cost("api_key_spend", N, move || {
        let s = Arc::clone(&s);
        Box::pin(async move {
            s.api_key_spend(key.id, since).await.expect("spend");
        })
    })
    .await;

    let s = Arc::clone(&store);
    cost("touch_api_key_last_used", N, move || {
        let s = Arc::clone(&s);
        Box::pin(async move {
            s.touch_api_key_last_used(key.id, rrouter_gateway::now_unix())
                .await
                .expect("touch");
        })
    })
    .await;

    let s = Arc::clone(&store);
    cost("disabled_models", N, move || {
        let s = Arc::clone(&s);
        Box::pin(async move {
            s.disabled_models().await.expect("disabled");
        })
    })
    .await;

    let s = Arc::clone(&store);
    cost("list_provider_profiles", N, move || {
        let s = Arc::clone(&s);
        Box::pin(async move {
            s.list_provider_profiles().await.expect("profiles");
        })
    })
    .await;

    let s = Arc::clone(&store);
    cost("list_connections_scoped", N, move || {
        let s = Arc::clone(&s);
        Box::pin(async move {
            s.list_connections_scoped(ConnectionScope::for_team(None), None)
                .await
                .expect("connections");
        })
    })
    .await;

    let st = Arc::clone(&state);
    let h = headers.clone();
    cost("authenticate (cached)", N, move || {
        let st = Arc::clone(&st);
        let h = h.clone();
        Box::pin(async move {
            st.authenticate(&h).await.expect("auth");
        })
    })
    .await;

    let stats = state.auth.cache.stats();
    println!("cache stats after probe: {stats:?}");
}
