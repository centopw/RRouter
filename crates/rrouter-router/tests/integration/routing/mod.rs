mod breaker;
mod combos;
mod hedging;
mod refs;
mod retry;
mod strategies;

use rrouter_core::{ChatResponse, Error, FinishReason, Usage};
use rrouter_router::{Candidate, Catalog, Plan, PlanRequest, Planner, Strategy};
use rrouter_store::{ModelRow, Store};
use uuid::Uuid;

fn resp(model: &str) -> ChatResponse {
    ChatResponse {
        id: "id-1".into(),
        model: model.into(),
        parts: Vec::new(),
        finish_reason: FinishReason::Stop,
        usage: Usage::default(),
    }
}

fn upstream(status: u16) -> Error {
    Error::Upstream {
        provider: "p".into(),
        status,
        body: String::new(),
        payload: None,
    }
}

async fn conn(store: &Store, provider: &str, model_hint: &str, priority: i32) -> Uuid {
    let c = store
        .create_connection(provider, "api_key", Default::default(), Some(model_hint))
        .await
        .expect("create connection");
    store
        .set_connection_priority(c.id, priority)
        .await
        .expect("priority");
    c.id
}

fn plan_of(n: usize) -> Plan {
    Plan {
        model: "m".into(),
        candidates: (0..n)
            .map(|i| Candidate {
                provider: "p".into(),
                model: "m".into(),
                connection: Uuid::new_v4(),
                priority: i as i32,
                dialect: rrouter_core::Dialect::OpenAiChat,
            })
            .collect(),
        stream: false,
        route: Vec::new(),
    }
}

async fn order(store: &Store, model: &str, strategy: Strategy) -> Vec<Uuid> {
    Planner::new()
        .plan(
            &Catalog::builtin(),
            store,
            PlanRequest {
                model,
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
        .expect("plan")
        .candidates
        .iter()
        .map(|c| c.connection)
        .collect()
}

fn plan_models(connection: Uuid, models: &[&str]) -> Plan {
    Plan {
        model: "combo".into(),
        candidates: models
            .iter()
            .map(|model| Candidate {
                provider: "p".into(),
                model: (*model).to_string(),
                connection,
                priority: 0,
                dialect: rrouter_core::Dialect::OpenAiChat,
            })
            .collect(),
        stream: false,
        route: Vec::new(),
    }
}

async fn price(store: &Store, provider: &str, model: &str, input: f64, output: f64) {
    price_from(store, provider, model, "custom", input, output).await;
}

async fn price_from(
    store: &Store,
    provider: &str,
    model: &str,
    source: &str,
    input: f64,
    output: f64,
) {
    store
        .upsert_model(&ModelRow {
            provider: provider.into(),
            model: model.into(),
            display: None,
            context: None,
            max_output: None,
            caps: serde_json::json!({}),
            cost: Some(serde_json::json!({ "input": input, "output": output })),
            source: source.into(),
            updated_at: 0,
        })
        .await
        .expect("price row");
}
