use rrouter_core::Error;
use rrouter_router::planner::{
    estimate_prompt_tokens, request_models, requested_max_tokens, ContextFit, PlanRequest, Planner,
    CONTEXT_LENGTH_EXCEEDED,
};
use rrouter_router::{Catalog, Plan, ProviderPolicy, RouteStep};
use rrouter_store::{Credentials, ModelRow, Store, UsageRecord};
use serde_json::{json, Value};
use uuid::Uuid;

async fn store_with(accounts: &[(&str, i32)]) -> Store {
    let store = Store::open_in_memory().expect("store");
    for (provider, priority) in accounts {
        let conn = store
            .create_connection(
                provider,
                "api_key",
                Credentials {
                    api_key: Some("test-key".to_string()),
                    ..Credentials::default()
                },
                None,
            )
            .await
            .expect("connection");
        store
            .set_connection_priority(conn.id, *priority)
            .await
            .expect("priority");
    }
    store
}

async fn declare_model(store: &Store, provider: &str, model: &str, context: u32, cost: Value) {
    store
        .upsert_model(&ModelRow {
            provider: provider.to_string(),
            model: model.to_string(),
            display: None,
            context: Some(context),
            max_output: None,
            caps: json!({}),
            cost: Some(cost),
            source: "custom".to_string(),
            updated_at: 0,
        })
        .await
        .expect("model row");
}

fn policy(body: Value) -> ProviderPolicy {
    ProviderPolicy::from_body(&body)
        .expect("policy")
        .expect("provider object")
}

fn providers(plan: &Plan) -> Vec<&str> {
    plan.candidates
        .iter()
        .map(|candidate| candidate.provider.as_str())
        .collect()
}

async fn record(
    store: &Store,
    provider: &str,
    model: &str,
    connection: Uuid,
    output_tokens: u32,
    latency_ms: u32,
) {
    store
        .record_usage(&UsageRecord {
            ts: 1_900_000_000,
            request_id: Some(Uuid::new_v4()),
            provider: provider.to_string(),
            model: model.to_string(),
            connection_id: Some(connection),
            latency_ms,
            output_tokens,
            status: 200,
            ..UsageRecord::default()
        })
        .await
        .expect("usage");
}

#[tokio::test]
async fn price_sort_puts_the_cheaper_provider_first() {
    let store = store_with(&[("openai", 0), ("github", 0)]).await;
    declare_model(
        &store,
        "openai",
        "gpt-4.1",
        1_000_000,
        json!({"input": 5.0, "output": 5.0}),
    )
    .await;
    declare_model(
        &store,
        "github",
        "gpt-4.1",
        1_000_000,
        json!({"input": 1.0, "output": 1.0}),
    )
    .await;
    let policy = policy(json!({"provider": {"sort": "price"}}));

    let mut req = PlanRequest::new("gpt-4.1");
    req.policy = Some(&policy);
    let plan = Planner::new()
        .plan(&Catalog::builtin(), &store, req)
        .await
        .expect("plan");

    assert_eq!(providers(&plan)[0], "github", "{:?}", providers(&plan));
}

#[tokio::test]
async fn latency_sort_puts_the_faster_account_first() {
    let store = store_with(&[("openai", 0), ("openai", 0)]).await;
    let conns = store.list_connections(None).await.expect("connections");
    store
        .record_connection_latency(conns[0].id, 2_000)
        .await
        .expect("latency");
    store
        .record_connection_latency(conns[1].id, 100)
        .await
        .expect("latency");
    let policy = policy(json!({"provider": {"sort": "latency"}}));

    let mut req = PlanRequest::new("gpt-4.1");
    req.policy = Some(&policy);
    let plan = Planner::new()
        .plan(&Catalog::builtin(), &store, req)
        .await
        .expect("plan");

    let first = plan.candidates[0].connection;
    let ewma = store.connection_latencies().await.expect("latencies");
    assert_eq!(ewma.get(&first).copied(), Some(100.0));
}

#[tokio::test]
async fn throughput_sort_puts_the_higher_rate_first() {
    let store = store_with(&[("openai", 0), ("github", 0)]).await;
    let conns = store.list_connections(None).await.expect("connections");
    let openai = conns
        .iter()
        .find(|conn| conn.provider == "openai")
        .expect("openai")
        .id;
    let github = conns
        .iter()
        .find(|conn| conn.provider == "github")
        .expect("github")
        .id;
    record(&store, "openai", "gpt-4.1", openai, 1, 1_000).await;
    record(&store, "github", "gpt-4.1", github, 100, 1_000).await;
    let policy = policy(json!({"provider": {"sort": "throughput"}}));

    let mut req = PlanRequest::new("gpt-4.1");
    req.policy = Some(&policy);
    let plan = Planner::new()
        .plan(&Catalog::builtin(), &store, req)
        .await
        .expect("plan");

    assert_eq!(providers(&plan)[0], "github", "{:?}", providers(&plan));
}

#[test]
fn prompt_estimate_and_models_chain_are_read_from_the_body() {
    let body = json!({
        "model": "gpt-4.1",
        "models": ["gpt-5", "gpt-5", " gpt-4.1-mini "],
        "max_tokens": 512,
        "messages": [{"role": "user", "content": "x".repeat(400)}]
    });
    assert_eq!(
        request_models(&body).expect("models"),
        ["gpt-5", "gpt-4.1-mini"]
    );
    assert_eq!(requested_max_tokens(&body), Some(512));
    let tokens = estimate_prompt_tokens(&body);
    assert!((99..=110).contains(&tokens), "{tokens}");
    let err = request_models(&json!({"models": "gpt-5"})).unwrap_err();
    assert_eq!(err.status(), 400);
}

#[tokio::test]
async fn context_fit_drops_candidates_with_too_small_a_window() {
    let store = store_with(&[("openai", 0), ("github", 0)]).await;
    declare_model(&store, "openai", "gpt-4.1", 8_000, json!({"input": 1.0})).await;
    declare_model(&store, "github", "gpt-4.1", 200_000, json!({"input": 1.0})).await;
    let fit = ContextFit {
        prompt_tokens: 100_000,
        max_tokens: None,
        models: &[],
    };

    let plan = Planner::new()
        .plan_fitted(
            &Catalog::builtin(),
            &store,
            PlanRequest::new("gpt-4.1"),
            fit,
            None,
            0.0,
        )
        .await
        .expect("plan");

    assert_eq!(providers(&plan), ["github"]);
}

#[tokio::test]
async fn every_candidate_too_small_is_a_named_context_length_error() {
    let store = store_with(&[("openai", 0), ("github", 0)]).await;
    declare_model(&store, "openai", "gpt-4.1", 1_000, json!({"input": 1.0})).await;
    declare_model(&store, "github", "gpt-4.1", 2_000, json!({"input": 1.0})).await;
    let fit = ContextFit {
        prompt_tokens: 5_000,
        max_tokens: Some(100),
        models: &[],
    };

    let err = Planner::new()
        .plan_fitted(
            &Catalog::builtin(),
            &store,
            PlanRequest::new("gpt-4.1"),
            fit,
            None,
            0.0,
        )
        .await
        .expect_err("no window fits");

    assert_eq!(err.status(), 400);
    let message = err.to_string();
    assert!(message.contains(CONTEXT_LENGTH_EXCEEDED), "{message}");
    assert!(message.contains("2000"), "{message}");
    assert!(message.contains("github/gpt-4.1"), "{message}");
    assert!(matches!(err, Error::BadRequest(_)));
}

#[tokio::test]
async fn models_chain_moves_to_the_next_model_on_context_failure() {
    let store = store_with(&[("openai", 0)]).await;
    declare_model(&store, "openai", "gpt-4.1", 1_000, json!({"input": 1.0})).await;
    declare_model(&store, "openai", "gpt-5", 200_000, json!({"input": 1.0})).await;
    let chain = vec!["gpt-5".to_string()];
    let fit = ContextFit {
        prompt_tokens: 4_000,
        max_tokens: None,
        models: &chain,
    };

    let plan = Planner::new()
        .plan_fitted(
            &Catalog::builtin(),
            &store,
            PlanRequest::new("gpt-4.1"),
            fit,
            None,
            0.0,
        )
        .await
        .expect("fallback model fits");

    assert_eq!(plan.model, "gpt-5");
    assert!(
        plan.route
            .iter()
            .any(|step| matches!(step, RouteStep::Fallback { to, .. } if to == "gpt-5")),
        "{:?}",
        plan.route
    );
}

#[test]
fn unknown_provider_keys_are_refused() {
    let err = ProviderPolicy::from_body(&json!({"provider": {"max_price": 1, "srot": "price"}}))
        .unwrap_err();
    assert_eq!(err.status(), 400);
}
