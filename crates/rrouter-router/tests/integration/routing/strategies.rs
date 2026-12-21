use super::{conn, order, price, price_from};
use rrouter_core::Error;
use rrouter_router::{Catalog, PlanRequest, Planner, ProviderPolicy, ProviderSort, Strategy};
use rrouter_store::{ModelRow, Store};
use uuid::Uuid;

async fn least_latency_order(planner: &Planner, store: &Store) -> Vec<Uuid> {
    planner
        .plan(
            &Catalog::builtin(),
            store,
            PlanRequest {
                model: "openai/gpt-5",
                stream: false,
                affinity: None,
                strategy: Strategy::LeastLatency,
                policy: None,
                allowed_models: None,
                team_id: None,
                canary: None,
                canary_seed: 0,
                combo_start: None,
                default_group: None,
            },
        )
        .await
        .expect("plan")
        .candidates
        .iter()
        .map(|c| c.connection)
        .collect()
}

#[tokio::test]
async fn round_robin_alternates_equal_priority_connections() {
    let store = Store::open_in_memory().unwrap();
    let a = conn(&store, "openai", "gpt-5", 0).await;
    let b = conn(&store, "openai", "gpt-5", 0).await;
    let c = conn(&store, "openai", "gpt-5", 5).await;
    let planner = Planner::new();
    let catalog = Catalog::builtin();
    let first = planner
        .plan(
            &catalog,
            &store,
            PlanRequest {
                model: "openai/gpt-5",
                stream: false,
                affinity: None,
                strategy: Strategy::Priority,
                policy: None,
                allowed_models: None,
                team_id: None,
                canary: None,
                canary_seed: 0,
                combo_start: None,
                default_group: None,
            },
        )
        .await
        .unwrap();
    let second = planner
        .plan(
            &catalog,
            &store,
            PlanRequest {
                model: "openai/gpt-5",
                stream: false,
                affinity: None,
                strategy: Strategy::Priority,
                policy: None,
                allowed_models: None,
                team_id: None,
                canary: None,
                canary_seed: 0,
                combo_start: None,
                default_group: None,
            },
        )
        .await
        .unwrap();
    assert_ne!(
        first.candidates[0].connection,
        second.candidates[0].connection
    );
    assert_eq!(
        std::collections::HashSet::from([
            first.candidates[0].connection,
            second.candidates[0].connection
        ]),
        std::collections::HashSet::from([a, b])
    );
    assert_eq!(first.candidates[2].connection, c);
    assert_eq!(second.candidates[2].connection, c);
}

#[tokio::test]
async fn weighted_puts_the_heavy_account_first_eight_times_in_ten() {
    let store = Store::open_in_memory().unwrap();
    let heavy = conn(&store, "openai", "gpt-5", 0).await;
    let light = conn(&store, "openai", "gpt-5", 0).await;
    store.set_connection_weight(heavy, 3).await.unwrap();
    store.set_connection_weight(light, 1).await.unwrap();
    let planner = Planner::new();
    let catalog = Catalog::builtin();

    let mut heavy_first = 0;
    for _ in 0..10 {
        let plan = planner
            .plan(
                &catalog,
                &store,
                PlanRequest {
                    model: "openai/gpt-5",
                    stream: false,
                    affinity: None,
                    strategy: Strategy::Weighted,
                    policy: None,
                    allowed_models: None,
                    team_id: None,
                    canary: None,
                    canary_seed: 0,
                    combo_start: None,
                    default_group: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(plan.candidates.len(), 2, "both accounts stay in the plan");
        assert!(
            plan.candidates.iter().any(|c| c.connection == light),
            "the light account must never be dropped"
        );
        if plan.candidates[0].connection == heavy {
            heavy_first += 1;
        }
    }
    assert!(
        (7..=8).contains(&heavy_first),
        "3:1 should lead 7-8 plans out of 10, got {heavy_first}"
    );
}

#[tokio::test]
async fn weighted_and_latency_never_override_priority() {
    let store = Store::open_in_memory().unwrap();
    let first = conn(&store, "openai", "gpt-5", 0).await;
    let second = conn(&store, "openai", "gpt-5", 1).await;
    store.set_connection_weight(second, 1000).await.unwrap();
    store.set_connection_weight(first, 1).await.unwrap();
    store.record_connection_latency(first, 5_000).await.unwrap();
    store.record_connection_latency(second, 10).await.unwrap();

    let planner = Planner::new();
    let catalog = Catalog::builtin();
    for strategy in [Strategy::Weighted, Strategy::LeastLatency] {
        let plan = planner
            .plan(
                &catalog,
                &store,
                PlanRequest {
                    model: "openai/gpt-5",
                    stream: false,
                    affinity: None,
                    strategy,
                    policy: None,
                    allowed_models: None,
                    team_id: None,
                    canary: None,
                    canary_seed: 0,
                    combo_start: None,
                    default_group: None,
                },
            )
            .await
            .unwrap();
        let order: Vec<Uuid> = plan.candidates.iter().map(|c| c.connection).collect();
        assert_eq!(
            order,
            vec![first, second],
            "{strategy:?} reordered priority groups"
        );
    }
}

#[tokio::test]
async fn least_latency_orders_by_ewma_and_puts_unknown_connections_last() {
    let store = Store::open_in_memory().unwrap();
    let fast = conn(&store, "openai", "gpt-5", 0).await;
    let slow = conn(&store, "openai", "gpt-5", 0).await;
    let unknown_light = conn(&store, "openai", "gpt-5", 0).await;
    let unknown_heavy = conn(&store, "openai", "gpt-5", 0).await;
    store.set_connection_weight(unknown_light, 1).await.unwrap();
    store.set_connection_weight(unknown_heavy, 9).await.unwrap();
    store.set_connection_weight(fast, 1).await.unwrap();
    store.set_connection_weight(slow, 1).await.unwrap();

    for _ in 0..3 {
        store.record_connection_latency(fast, 100).await.unwrap();
    }
    store.record_connection_latency(slow, 1_000).await.unwrap();

    let planner = Planner::new();
    assert_eq!(
        least_latency_order(&planner, &store).await,
        vec![fast, slow, unknown_heavy, unknown_light],
        "measured latencies first, then unknown connections by weight"
    );

    store.record_connection_latency(fast, 10_000).await.unwrap();
    assert_eq!(
        least_latency_order(&planner, &store).await,
        vec![slow, fast, unknown_heavy, unknown_light],
        "one slow sample must reorder, and only that connection's EWMA moved"
    );
}

#[tokio::test]
async fn cheapest_puts_the_cheaper_provider_first() {
    let store = Store::open_in_memory().unwrap();
    let expensive = conn(&store, "openai", "gpt-4.1", 0).await;
    let cheap = conn(&store, "github", "gpt-4.1", 0).await;
    price(&store, "openai", "gpt-4.1", 10.0, 30.0).await;
    price(&store, "github", "gpt-4.1", 1.0, 2.0).await;

    assert_eq!(
        order(&store, "gpt-4.1", Strategy::Cheapest).await,
        vec![cheap, expensive],
        "40.0 vs 3.0 USD per million tokens"
    );
    assert_eq!(
        order(&store, "gpt-4.1", Strategy::Priority).await,
        vec![expensive, cheap],
        "catalog order must stay untouched under the default strategy"
    );
}

#[tokio::test]
async fn cheapest_keeps_input_order_when_prices_tie() {
    let store = Store::open_in_memory().unwrap();
    let first = conn(&store, "openai", "gpt-4.1", 0).await;
    let second = conn(&store, "github", "gpt-4.1", 0).await;
    price(&store, "openai", "gpt-4.1", 2.0, 4.0).await;
    price(&store, "github", "gpt-4.1", 1.0, 5.0).await;

    assert_eq!(
        order(&store, "gpt-4.1", Strategy::Cheapest).await,
        vec![first, second],
        "6.0 == 6.0 must keep the pre-strategy order"
    );
}

#[tokio::test]
async fn cheapest_puts_the_unpriced_provider_last() {
    let store = Store::open_in_memory().unwrap();
    let priced = conn(&store, "openai", "gpt-4.1", 0).await;
    let unpriced = conn(&store, "github", "gpt-4.1", 0).await;
    price(&store, "openai", "gpt-4.1", 100.0, 100.0).await;

    assert_eq!(
        order(&store, "gpt-4.1", Strategy::Cheapest).await,
        vec![priced, unpriced]
    );
}

#[tokio::test]
async fn cheapest_never_overrides_priority() {
    let store = Store::open_in_memory().unwrap();
    let expensive = conn(&store, "openai", "gpt-4.1", 0).await;
    let cheap = conn(&store, "github", "gpt-4.1", 1).await;
    price(&store, "openai", "gpt-4.1", 100.0, 100.0).await;
    price(&store, "github", "gpt-4.1", 0.01, 0.01).await;

    assert_eq!(
        order(&store, "gpt-4.1", Strategy::Cheapest).await,
        vec![expensive, cheap]
    );
}

#[tokio::test]
async fn cheapest_prefers_the_providers_row_over_the_vendor_row() {
    let store = Store::open_in_memory().unwrap();
    let openai = conn(&store, "openai", "gpt-4.1", 0).await;
    let github = conn(&store, "github", "gpt-4.1", 0).await;
    price(&store, "openai", "gpt-4.1", 10.0, 0.0).await;
    price_from(&store, "github", "gpt-4.1", "synced", 50.0, 0.0).await;
    price_from(&store, "github-copilot", "gpt-4.1", "custom", 0.5, 0.0).await;

    assert_eq!(
        order(&store, "gpt-4.1", Strategy::Cheapest).await,
        vec![openai, github]
    );
}

async fn price_cost(store: &Store, provider: &str, model: &str, cost: serde_json::Value) {
    store
        .upsert_model(&ModelRow {
            provider: provider.into(),
            model: model.into(),
            display: None,
            context: None,
            max_output: None,
            caps: serde_json::json!({}),
            cost: Some(cost),
            source: "custom".into(),
            updated_at: 0,
        })
        .await
        .expect("price row");
}

#[tokio::test]
async fn cheapest_factors_cache_rates_into_price_ranking() {
    let store = Store::open_in_memory().unwrap();
    let no_cache_discount = conn(&store, "openai", "gpt-4.1", 0).await;
    let cheap_cache = conn(&store, "github", "gpt-4.1", 0).await;
    price_cost(
        &store,
        "openai",
        "gpt-4.1",
        serde_json::json!({ "input": 10.0, "output": 10.0 }),
    )
    .await;
    price_cost(
        &store,
        "github",
        "gpt-4.1",
        serde_json::json!({ "input": 10.0, "output": 10.0, "cache_read": 1.0, "cache_write": 12.0 }),
    )
    .await;

    assert_eq!(
        order(&store, "gpt-4.1", Strategy::Cheapest).await,
        vec![cheap_cache, no_cache_discount]
    );
}

#[tokio::test]
async fn cheapest_does_not_treat_cache_only_price_row_as_free() {
    let store = Store::open_in_memory().unwrap();
    let cache_only = conn(&store, "openai", "gpt-4.1", 0).await;
    let cheaper = conn(&store, "github", "gpt-4.1", 0).await;
    price_cost(
        &store,
        "openai",
        "gpt-4.1",
        serde_json::json!({ "cache_read": 5.0 }),
    )
    .await;
    price_cost(
        &store,
        "github",
        "gpt-4.1",
        serde_json::json!({ "input": 1.0, "output": 1.0 }),
    )
    .await;

    assert_eq!(
        order(&store, "gpt-4.1", Strategy::Cheapest).await,
        vec![cheaper, cache_only]
    );
}

#[tokio::test]
async fn max_price_policy_checks_uncached_list_price_not_cached_discount() {
    let store = Store::open_in_memory().unwrap();
    let _discounted = conn(&store, "openai", "gpt-4.1", 0).await;
    let under_cap = conn(&store, "github", "gpt-4.1", 0).await;
    price_cost(
        &store,
        "openai",
        "gpt-4.1",
        serde_json::json!({ "input": 10.0, "output": 10.0, "cache_read": 0.1, "cache_write": 0.1 }),
    )
    .await;
    price_cost(
        &store,
        "github",
        "gpt-4.1",
        serde_json::json!({ "input": 8.0, "output": 8.0 }),
    )
    .await;

    let planner = Planner::new();
    let catalog = Catalog::builtin();
    let policy = ProviderPolicy {
        max_price_per_million: Some(18.0),
        sort: Some(ProviderSort::Price),
        ..ProviderPolicy::default()
    };
    let plan = planner
        .plan(
            &catalog,
            &store,
            PlanRequest {
                model: "gpt-4.1",
                stream: false,
                affinity: None,
                strategy: Strategy::Cheapest,
                policy: Some(&policy),
                allowed_models: None,
                team_id: None,
                canary: None,
                canary_seed: 0,
                combo_start: None,
                default_group: None,
            },
        )
        .await
        .expect("plan");
    let chosen: Vec<_> = plan.candidates.iter().map(|c| c.connection).collect();
    assert_eq!(chosen, vec![under_cap]);
}

#[tokio::test]
async fn affinity_pins_one_conversation_but_spreads_conversations() {
    let store = Store::open_in_memory().unwrap();
    let a = conn(&store, "openai", "gpt-5", 0).await;
    let b = conn(&store, "openai", "gpt-5", 0).await;
    let planner = Planner::new();
    let catalog = Catalog::builtin();
    let first_for = |key: u64| {
        planner.plan(
            &catalog,
            &store,
            PlanRequest {
                model: "openai/gpt-5",
                stream: false,
                affinity: Some(key),
                strategy: Strategy::Priority,
                policy: None,
                allowed_models: None,
                team_id: None,
                canary: None,
                canary_seed: 0,
                combo_start: None,
                default_group: None,
            },
        )
    };

    let pinned = first_for(7).await.unwrap().candidates[0].connection;
    for _ in 0..5 {
        assert_eq!(
            first_for(7).await.unwrap().candidates[0].connection,
            pinned,
            "the same conversation rotated accounts"
        );
    }

    let mut accounts = std::collections::HashSet::new();
    for key in 0..32u64 {
        accounts.insert(first_for(key).await.unwrap().candidates[0].connection);
    }
    assert_eq!(
        accounts,
        std::collections::HashSet::from([a, b]),
        "affinity stopped spreading"
    );
}

#[tokio::test]
async fn disabled_model_is_excluded() {
    let store = Store::open_in_memory().unwrap();
    let _ = conn(&store, "openai", "gpt-5", 0).await;
    store.set_disabled("gpt-5", true).await.unwrap();
    let planner = Planner::new();
    let err = planner
        .plan(
            &Catalog::builtin(),
            &store,
            PlanRequest {
                model: "openai/gpt-5",
                stream: false,
                affinity: None,
                strategy: Strategy::Priority,
                policy: None,
                allowed_models: None,
                team_id: None,
                canary: None,
                canary_seed: 0,
                combo_start: None,
                default_group: None,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::NoRoute { .. }), "{err:?}");
}
