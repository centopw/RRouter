use rrouter_router::planner::{ContextFit, PlanRequest, Planner};
use rrouter_router::{Catalog, Plan, Strategy, CONTEXT_LENGTH_EXCEEDED};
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

async fn declare_model(store: &Store, provider: &str, model: &str, context: u32) {
    store
        .upsert_model(&ModelRow {
            provider: provider.to_string(),
            model: model.to_string(),
            display: None,
            context: Some(context),
            max_output: None,
            caps: json!({}),
            cost: Some(json!({"input": 1.0})),
            source: "custom".to_string(),
            updated_at: 0,
        })
        .await
        .expect("model row");
}

fn connections(plan: &Plan) -> Vec<Uuid> {
    plan.candidates
        .iter()
        .map(|candidate| candidate.connection)
        .collect()
}

fn request(model: &str, strategy: Strategy) -> PlanRequest<'_> {
    PlanRequest {
        strategy,
        ..PlanRequest::new(model)
    }
}

async fn record_tokens(store: &Store, connection: Uuid, tokens: u32) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    store
        .record_usage(&UsageRecord {
            ts: now,
            request_id: Some(Uuid::new_v4()),
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            connection_id: Some(connection),
            latency_ms: 10,
            output_tokens: tokens,
            status: 200,
            ..UsageRecord::default()
        })
        .await
        .expect("usage");
}

#[tokio::test]
async fn least_busy_orders_the_idle_account_first() {
    let store = store_with(&[("openai", 0), ("openai", 0)]).await;
    let ids = store
        .list_connections(None)
        .await
        .expect("connections")
        .into_iter()
        .map(|conn| conn.id)
        .collect::<Vec<_>>();
    let (busy, idle) = (ids[0], ids[1]);
    let planner = Planner::new();
    let _first = planner.enter_busy(busy);
    let _second = planner.enter_busy(busy);

    let plan = planner
        .plan(
            &Catalog::builtin(),
            &store,
            request("gpt-4.1", Strategy::LeastBusy),
        )
        .await
        .expect("plan");

    assert_eq!(connections(&plan)[0], idle, "{:?}", connections(&plan));
    assert_eq!(connections(&plan)[1], busy);
}

#[tokio::test]
async fn usage_based_orders_the_lightest_account_first() {
    let store = store_with(&[("openai", 0), ("openai", 0)]).await;
    let ids = store
        .list_connections(None)
        .await
        .expect("connections")
        .into_iter()
        .map(|conn| conn.id)
        .collect::<Vec<_>>();
    let (heavy, light) = (ids[0], ids[1]);
    record_tokens(&store, heavy, 5_000).await;

    let plan = Planner::new()
        .plan(
            &Catalog::builtin(),
            &store,
            request("gpt-4.1", Strategy::UsageBased),
        )
        .await
        .expect("plan");

    assert_eq!(connections(&plan)[0], light, "{:?}", connections(&plan));
    assert_eq!(connections(&plan)[1], heavy);
}

#[tokio::test]
async fn priority_still_outranks_the_activity_strategies() {
    let store = store_with(&[("openai", 1), ("openai", 0)]).await;
    let rows = store.list_connections(None).await.expect("connections");
    let high = rows
        .iter()
        .find(|conn| conn.priority == 0)
        .expect("priority 0")
        .id;
    let low = rows
        .iter()
        .find(|conn| conn.priority == 1)
        .expect("priority 1")
        .id;
    record_tokens(&store, high, 9_000).await;

    let plan = Planner::new()
        .plan(
            &Catalog::builtin(),
            &store,
            request("gpt-4.1", Strategy::UsageBased),
        )
        .await
        .expect("plan");

    assert_eq!(connections(&plan)[0], high, "priority 0 first");
    assert_eq!(connections(&plan)[1], low);
}

#[tokio::test]
async fn context_windows_load_once_and_refresh_after_invalidation() {
    let store = store_with(&[("openai", 0)]).await;
    declare_model(&store, "openai", "gpt-4.1", 200_000).await;
    let planner = Planner::new();
    let fit = ContextFit {
        prompt_tokens: 50_000,
        max_tokens: None,
        models: &[],
    };

    for _ in 0..3 {
        planner
            .plan_fitted(
                &Catalog::builtin(),
                &store,
                PlanRequest::new("gpt-4.1"),
                fit,
                None,
                0.0,
            )
            .await
            .expect("plan fits");
    }
    assert_eq!(
        planner.windows_loads(),
        1,
        "one table read serves many plans"
    );

    declare_model(&store, "openai", "gpt-4.1", 1_000).await;
    planner
        .plan_fitted(
            &Catalog::builtin(),
            &store,
            PlanRequest::new("gpt-4.1"),
            fit,
            None,
            0.0,
        )
        .await
        .expect("the cached window still fits");

    planner.invalidate_models();
    let err = planner
        .plan_fitted(
            &Catalog::builtin(),
            &store,
            PlanRequest::new("gpt-4.1"),
            fit,
            None,
            0.0,
        )
        .await
        .expect_err("the refreshed window is too small");
    assert!(err.to_string().contains(CONTEXT_LENGTH_EXCEEDED), "{err}");
    assert_eq!(planner.windows_loads(), 2);
}

#[allow(dead_code)]
fn unused(_: Value) {}
