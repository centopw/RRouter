use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;

use rrouter_core::{ChatResponse, Error, FinishReason, Refusal, Usage};
use rrouter_router::breaker::{BreakerState, ProbeTicket};
use rrouter_router::dispatch::{AttemptOutcome, RetryPolicy};
use rrouter_router::stream_dispatch::{byte_stream, collect_stream};
use rrouter_router::{
    Breaker, Candidate, Catalog, Dispatcher, Plan, PlanRequest, Planner, ProviderPolicy,
    ProviderSort, RouteStep, Strategy,
};
use rrouter_store::{
    LayoutDocument, LayoutGroup, LayoutItem, ModelRow, Store, LAYOUT_SCHEMA_VERSION,
};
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

fn upstream_retry_after(status: u16, secs: u64) -> Error {
    Error::Upstream {
        provider: "p".into(),
        status,
        body: String::new(),
        payload: Some(serde_json::json!({ "retry_after": secs })),
    }
}

fn retrying(attempts: usize, base_ms: u64, max_ms: u64) -> Dispatcher {
    Dispatcher::new(Breaker::new()).with_retry_policy(RetryPolicy {
        attempts,
        base: Duration::from_millis(base_ms),
        max: Duration::from_millis(max_ms),
        budget: None,
    })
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

#[tokio::test]
async fn alias_resolves_chained_hops_recursively() {
    let store = Store::open_in_memory().unwrap();
    let id = conn(&store, "claude", "primary", 0).await;
    store
        .upsert_alias("fast", "claude/primary-x")
        .await
        .unwrap();
    store
        .upsert_alias("claude/primary-x", "claude/final-x")
        .await
        .unwrap();
    let planner = Planner::new();
    let plan = planner
        .plan(
            &Catalog::builtin(),
            &store,
            PlanRequest {
                model: "fast",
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
    assert_eq!(plan.candidates.len(), 1);
    assert_eq!(plan.candidates[0].provider, "claude");
    assert_eq!(plan.candidates[0].model, "final-x");
    assert_eq!(plan.candidates[0].connection, id);
    assert_eq!(
        plan.route,
        vec![
            RouteStep::Alias {
                name: "fast".to_string(),
                target: "claude/primary-x".to_string(),
            },
            RouteStep::Alias {
                name: "claude/primary-x".to_string(),
                target: "claude/final-x".to_string(),
            },
        ]
    );
}

#[tokio::test]
async fn plan_records_the_alias_and_combo_it_resolved_through() {
    let store = Store::open_in_memory().unwrap();
    conn(&store, "claude", "primary", 0).await;
    store
        .upsert_combo_with(
            "  Main Combo ",
            &[
                "claude/primary-x".to_string(),
                "claude/primary-y".to_string(),
            ],
            rrouter_store::ComboStrategy::Fallback,
            None,
        )
        .await
        .unwrap();
    store.upsert_alias("Fast Path", "Main Combo").await.unwrap();

    let plan = Planner::new()
        .plan(&Catalog::builtin(), &store, PlanRequest::new("main combo"))
        .await
        .expect("plan");
    assert_eq!(
        plan.route,
        vec![RouteStep::Combo {
            name: "main-combo".into(),
            strategy: "fallback",
            models: vec!["claude/primary-x".into(), "claude/primary-y".into()],
        },]
    );
    assert_eq!(
        plan.route[0].summary(),
        "combo main-combo (fallback): claude/primary-x, claude/primary-y"
    );

    let via_alias = Planner::new()
        .plan(&Catalog::builtin(), &store, PlanRequest::new("fast-path"))
        .await
        .expect("plan");
    assert_eq!(
        via_alias.route[0],
        RouteStep::Alias {
            name: "fast-path".into(),
            target: "Main Combo".into(),
        }
    );

    let bare = Planner::new()
        .plan(
            &Catalog::builtin(),
            &store,
            PlanRequest::new("claude/primary-x"),
        )
        .await
        .expect("plan");
    assert!(bare.route.is_empty());
}

#[tokio::test]
async fn no_route_error_names_the_combo_and_alias_it_resolved_through() {
    let store = Store::open_in_memory().unwrap();
    store
        .upsert_combo("Main Combo", &["claude/primary-x".to_string()])
        .await
        .unwrap();
    store.upsert_alias("fast", "main-combo").await.unwrap();
    let err = Planner::new()
        .plan(&Catalog::builtin(), &store, PlanRequest::new("fast"))
        .await
        .expect_err("nothing can serve it");
    let message = err.to_string();
    assert!(
        message.contains("alias fast -> main-combo"),
        "names the alias hop: {message}"
    );
    assert!(
        message.contains("combo main-combo (fallback): claude/primary-x"),
        "names the combo and its candidates: {message}"
    );
}

#[tokio::test]
async fn self_referential_alias_resolves_as_model_reference() {
    let store = Store::open_in_memory().unwrap();
    let id = conn(&store, "openai", "loop", 0).await;
    store.upsert_alias("loop", "loop").await.unwrap();
    let planner = Planner::new();
    let plan = planner
        .plan(&Catalog::builtin(), &store, PlanRequest::new("loop"))
        .await
        .expect("a revisited alias name resolves as a plain model");
    assert_eq!(plan.candidates.len(), 1);
    assert_eq!(plan.candidates[0].provider, "openai");
    assert_eq!(plan.candidates[0].model, "loop");
    assert_eq!(plan.candidates[0].connection, id);
    assert_eq!(
        plan.route,
        vec![RouteStep::Alias {
            name: "loop".to_string(),
            target: "loop".to_string(),
        }]
    );
}

#[tokio::test]
async fn alias_target_equal_to_its_name_does_not_reenter_same_named_combo() {
    let store = Store::open_in_memory().unwrap();
    let id = conn(&store, "openai", "oai", 0).await;
    store.upsert_alias("gpt-x", "gpt-x").await.unwrap();
    store
        .upsert_combo("gpt-x", &["openai/gpt-x".to_string()])
        .await
        .unwrap();
    let plan = Planner::new()
        .plan(&Catalog::builtin(), &store, PlanRequest::new("gpt-x"))
        .await
        .expect("alias targeting its own name resolves as a plain model");
    assert_eq!(plan.candidates.len(), 1);
    assert_eq!(plan.candidates[0].provider, "openai");
    assert_eq!(plan.candidates[0].model, "gpt-x");
    assert_eq!(plan.candidates[0].connection, id);
    assert_eq!(
        plan.route,
        vec![RouteStep::Alias {
            name: "gpt-x".to_string(),
            target: "gpt-x".to_string(),
        }]
    );
}

#[tokio::test]
async fn self_named_combo_member_resolves_model_on_every_provider() {
    let store = Store::open_in_memory().unwrap();
    let oai = conn(&store, "openai", "oai", 0).await;
    let orouter = conn(&store, "openrouter", "or", 0).await;
    store
        .upsert_combo(
            "gpt-x",
            &["gpt-x".to_string(), "openrouter/gpt-x".to_string()],
        )
        .await
        .unwrap();
    let plan = Planner::new()
        .plan(&Catalog::builtin(), &store, PlanRequest::new("gpt-x"))
        .await
        .expect("a combo member naming its own combo resolves as a plain model");
    let models: Vec<String> = plan
        .candidates
        .iter()
        .map(|c| format!("{}/{}", c.provider, c.model))
        .collect();
    assert_eq!(models, vec!["openai/gpt-x", "openrouter/gpt-x"]);
    assert_eq!(plan.candidates[0].connection, oai);
    assert_eq!(plan.candidates[1].connection, orouter);
}

#[tokio::test]
async fn combo_chain_revisiting_an_ancestor_resolves_it_as_model() {
    let store = Store::open_in_memory().unwrap();
    let id = conn(&store, "openai", "oai", 0).await;
    store
        .upsert_combo("chain-a", &["combo:chain-b".to_string()])
        .await
        .unwrap();
    store
        .upsert_combo("chain-b", &["chain-a".to_string()])
        .await
        .unwrap();
    let plan = Planner::new()
        .plan(&Catalog::builtin(), &store, PlanRequest::new("chain-a"))
        .await
        .expect("A -> B -> A terminates as model A");
    assert_eq!(plan.candidates.len(), 1);
    assert_eq!(plan.candidates[0].provider, "openai");
    assert_eq!(plan.candidates[0].model, "chain-a");
    assert_eq!(plan.candidates[0].connection, id);
}

async fn free_conn(store: &Store, provider: &str, name: &str) -> Uuid {
    let creds = rrouter_store::Credentials {
        free_mode: true,
        ..Default::default()
    };
    store
        .create_connection(provider, "api_key", creds, Some(name))
        .await
        .expect("create free connection")
        .id
}

async fn discover_free(store: &Store, provider: &str, model: &str) {
    store
        .upsert_free_model(&rrouter_store::FreeModel {
            provider: provider.to_string(),
            model: model.to_string(),
            free: true,
            price: Some(0.0),
            source: "provider-list".to_string(),
            connection_id: None,
            discovered_at: 0,
        })
        .await
        .expect("upsert free model");
}

#[tokio::test]
async fn alias_to_free_refs_routes_through_free_pool_and_records_steps() {
    let store = Store::open_in_memory().unwrap();
    let conn_id = free_conn(&store, "groq", "groq-free").await;
    discover_free(&store, "groq", "llama-3.3-70b").await;
    store.upsert_alias("cheap-pool", "free").await.unwrap();
    store
        .upsert_alias("cheap-model", "free/llama-3.3-70b")
        .await
        .unwrap();
    store
        .upsert_alias("cheap-prov", "free:groq/llama-3.3-70b")
        .await
        .unwrap();

    let planner = Planner::new();
    for (alias_name, target_ref) in [
        ("cheap-pool", "free"),
        ("cheap-model", "free/llama-3.3-70b"),
        ("cheap-prov", "free:groq/llama-3.3-70b"),
    ] {
        let plan = planner
            .plan(&Catalog::builtin(), &store, PlanRequest::new(alias_name))
            .await
            .expect("aliased free ref should plan");
        assert_eq!(plan.candidates.len(), 1);
        assert_eq!(plan.candidates[0].provider, "groq");
        assert_eq!(plan.candidates[0].model, "llama-3.3-70b");
        assert_eq!(plan.candidates[0].connection, conn_id);
        assert_eq!(
            plan.route,
            vec![
                RouteStep::Alias {
                    name: alias_name.to_string(),
                    target: target_ref.to_string(),
                },
                RouteStep::FreePool {
                    reference: target_ref.to_string(),
                    models: vec!["groq/llama-3.3-70b".to_string()],
                },
            ]
        );
    }
}

#[tokio::test]
async fn mixed_paid_and_free_combo_preserves_paid_candidate_without_free_filter() {
    let store = Store::open_in_memory().unwrap();
    let paid_conn = conn(&store, "claude", "paid", 0).await;
    let free_id = free_conn(&store, "groq", "groq-free").await;
    discover_free(&store, "groq", "llama-3.3-70b").await;
    store
        .upsert_combo(
            "paid-then-free",
            &["claude/claude-sonnet-4".to_string(), "free".to_string()],
        )
        .await
        .unwrap();

    let planner = Planner::new();
    let plan = planner
        .plan(
            &Catalog::builtin(),
            &store,
            PlanRequest::new("paid-then-free"),
        )
        .await
        .expect("mixed paid+free combo should plan");
    assert_eq!(plan.candidates.len(), 2);
    assert_eq!(plan.candidates[0].provider, "claude");
    assert_eq!(plan.candidates[0].model, "claude-sonnet-4");
    assert_eq!(plan.candidates[0].connection, paid_conn);
    assert_eq!(plan.candidates[1].provider, "groq");
    assert_eq!(plan.candidates[1].model, "llama-3.3-70b");
    assert_eq!(plan.candidates[1].connection, free_id);
}

#[tokio::test]
async fn nested_combos_expand_in_order() {
    let store = Store::open_in_memory().unwrap();
    let _c1 = conn(&store, "claude", "p1", 0).await;
    let _c2 = conn(&store, "openai", "p2", 0).await;
    let _c3 = conn(&store, "groq", "p3", 0).await;
    store
        .upsert_combo(
            "eu-backup",
            &["openai/gpt-5".to_string(), "groq/llama-3.3-70b".to_string()],
        )
        .await
        .unwrap();
    store
        .upsert_combo(
            "prod-chat",
            &[
                "claude/claude-sonnet-4".to_string(),
                "combo:eu-backup".to_string(),
            ],
        )
        .await
        .unwrap();

    let planner = Planner::new();
    let plan = planner
        .plan(&Catalog::builtin(), &store, PlanRequest::new("prod-chat"))
        .await
        .expect("nested combo should expand");
    let models: Vec<String> = plan
        .candidates
        .iter()
        .map(|c| format!("{}/{}", c.provider, c.model))
        .collect();
    assert_eq!(
        models,
        vec![
            "claude/claude-sonnet-4",
            "openai/gpt-5",
            "groq/llama-3.3-70b",
        ]
    );
}

#[tokio::test]
async fn combo_forwards_default_group_to_bare_model_id() {
    let store = Store::open_in_memory().unwrap();
    let _oai = conn(&store, "openai", "oai", 0).await;
    let _ant = conn(&store, "claude", "ant", 0).await;
    let layout = LayoutDocument {
        schema_version: LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![LayoutGroup {
            id: "grp-team".to_string(),
            name: "Team Default".to_string(),
            slug: Some("team-default".to_string()),
            provider: None,
            visible: true,
            access: Default::default(),
        }],
        items: vec![LayoutItem {
            provider: "claude".to_string(),
            id: "custom-bare-id".to_string(),
            group: Some("grp-team".to_string()),
            position: 0,
            visible: true,
            last_visible_position: None,
            hidden_at: None,
        }],
    };
    let preset = store
        .create_model_preset("Default", None, &layout, "test")
        .await
        .unwrap();
    store
        .set_default_model_preset(preset.id, "test")
        .await
        .unwrap();
    store
        .upsert_combo("team-combo", &["custom-bare-id".to_string()])
        .await
        .unwrap();

    let planner = Planner::new();
    let mut req = PlanRequest::new("team-combo");
    req.default_group = Some("team-default");
    let plan = planner
        .plan(&Catalog::builtin(), &store, req)
        .await
        .expect("combo should resolve bare id through default_group");
    assert_eq!(plan.candidates.len(), 1);
    assert_eq!(plan.candidates[0].provider, "claude");
    assert_eq!(plan.candidates[0].model, "custom-bare-id");
}

#[tokio::test]
async fn unresolved_explicit_prefixes_do_not_fall_back_to_hardcoded_providers() {
    let store = Store::open_in_memory().unwrap();
    let _ = conn(&store, "openrouter", "or", 0).await;
    let planner = Planner::new();
    for bad in [
        "combo:missing",
        "free:unknown-provider/x",
        "free/nonexistent",
    ] {
        let err = planner
            .plan(&Catalog::builtin(), &store, PlanRequest::new(bad))
            .await
            .expect_err("explicit prefix must not fall back to hardcoded providers");
        assert!(
            matches!(
                err,
                rrouter_core::Error::NotFound(_) | rrouter_core::Error::NoRoute { .. }
            ),
            "unexpected error for {bad}: {err:?}"
        );
    }
}

#[tokio::test]
async fn a_dotted_bare_id_with_no_catalog_entry_widens_to_active_providers() {
    let store = Store::open_in_memory().unwrap();
    let go = conn(&store, "opencode-go", "deepseek-v4.1-flash", 0).await;
    let planner = Planner::new();
    let plan = planner
        .plan(
            &Catalog::builtin(),
            &store,
            PlanRequest {
                model: "deepseek-v4.1-flash",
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
        .expect("bare dotted id is routable");
    assert_eq!(plan.candidates.len(), 1, "{:?}", plan.candidates);
    assert_eq!(plan.candidates[0].provider, "opencode-go");
    assert_eq!(plan.candidates[0].model, "deepseek-v4.1-flash");
    assert_eq!(plan.candidates[0].connection, go);
}

#[tokio::test]
async fn explicit_provider_is_not_widened_for_unknown_ids() {
    let store = Store::open_in_memory().unwrap();
    assert!(
        !Catalog::builtin().is_known("claude-opus-5-5"),
        "the test only means something while this id is outside the builtin catalog"
    );
    let claude = conn(&store, "claude", "claude-opus-5-5", 0).await;
    let _codex = conn(&store, "codex", "gpt-5", 0).await;
    let planner = Planner::new();
    let plan = planner
        .plan(
            &Catalog::builtin(),
            &store,
            PlanRequest {
                model: "claude/claude-opus-5-5",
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
    assert_eq!(plan.candidates.len(), 1);
    assert_eq!(plan.candidates[0].provider, "claude");
    assert_eq!(plan.candidates[0].model, "claude-opus-5-5");
    assert_eq!(plan.candidates[0].connection, claude);

    let bare = planner
        .plan(
            &Catalog::builtin(),
            &store,
            PlanRequest {
                model: "mystery-model",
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
    let providers: Vec<&str> = bare
        .candidates
        .iter()
        .map(|c| c.provider.as_str())
        .collect();
    assert!(providers.contains(&"claude"));
    assert!(providers.contains(&"codex"));
}

#[tokio::test]
async fn antigravity_explicit_id_resolves_with_the_cca_dialect() {
    let store = Store::open_in_memory().unwrap();
    let antigravity = conn(&store, "google-antigravity", "gemini-3-pro", 0).await;
    let _openai = conn(&store, "openai", "gpt-4.1", 0).await;
    let planner = Planner::new();
    let plan = planner
        .plan(
            &Catalog::builtin(),
            &store,
            PlanRequest {
                model: "google-antigravity/gemini-3-pro",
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
        .expect("explicit antigravity id resolves");
    assert_eq!(plan.candidates.len(), 1);
    assert_eq!(plan.candidates[0].provider, "google-antigravity");
    assert_eq!(plan.candidates[0].model, "gemini-3-pro");
    assert_eq!(plan.candidates[0].connection, antigravity);
    assert_eq!(
        plan.candidates[0].dialect,
        rrouter_core::Dialect::GoogleCodeAssist
    );

    let allowed = [String::from("openai/gpt-4.1")];
    let denied = planner
        .plan(
            &Catalog::builtin(),
            &store,
            PlanRequest {
                model: "google-antigravity/gemini-3-pro",
                stream: false,
                affinity: None,
                strategy: Strategy::Priority,
                policy: None,
                allowed_models: Some(&allowed),
                team_id: None,
                canary: None,
                canary_seed: 0,
                combo_start: None,
                default_group: None,
            },
        )
        .await
        .expect_err("the allowlist excludes antigravity");
    assert!(matches!(denied, Error::Forbidden { .. }), "{denied}");
}

#[tokio::test]
async fn combo_start_rotates_the_expanded_candidates() {
    let store = Store::open_in_memory().unwrap();
    let xai = conn(&store, "xai", "grok-4", 9).await;
    let openai = conn(&store, "openai", "gpt-5", 9).await;
    let claude = conn(&store, "claude", "claude-sonnet-4-5", 9).await;
    store
        .upsert_combo(
            "chain",
            &[
                "xai/grok-4".into(),
                "openai/gpt-5".into(),
                "claude/claude-sonnet-4-5".into(),
            ],
        )
        .await
        .unwrap();

    let plan = Planner::new()
        .plan(
            &Catalog::builtin(),
            &store,
            PlanRequest {
                model: "chain",
                stream: false,
                affinity: None,
                strategy: Strategy::Priority,
                policy: None,
                allowed_models: None,
                team_id: None,
                canary: None,
                canary_seed: 0,
                combo_start: Some(1),
                default_group: None,
            },
        )
        .await
        .unwrap();
    let order: Vec<uuid::Uuid> = plan.candidates.iter().map(|c| c.connection).collect();
    assert_eq!(order, vec![openai, claude, xai], "start 1 wraps the list");

    let wrapped = Planner::new()
        .plan(
            &Catalog::builtin(),
            &store,
            PlanRequest {
                model: "chain",
                stream: false,
                affinity: None,
                strategy: Strategy::Priority,
                policy: None,
                allowed_models: None,
                team_id: None,
                canary: None,
                canary_seed: 0,
                combo_start: Some(4),
                default_group: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        wrapped
            .candidates
            .iter()
            .map(|c| c.connection)
            .collect::<Vec<_>>(),
        vec![openai, claude, xai]
    );

    let allowed = [String::from("openai/gpt-5")];
    let filtered = Planner::new()
        .plan(
            &Catalog::builtin(),
            &store,
            PlanRequest {
                model: "chain",
                stream: false,
                affinity: None,
                strategy: Strategy::Priority,
                policy: None,
                allowed_models: Some(&allowed),
                team_id: None,
                canary: None,
                canary_seed: 0,
                combo_start: Some(1),
                default_group: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(filtered.candidates.len(), 1);
    assert_eq!(filtered.candidates[0].connection, openai);
}

#[tokio::test]
async fn group_ref_pins_the_provider_segment() {
    let store = Store::open_in_memory().unwrap();
    let openai = conn(&store, "openai", "gpt-4.1", 0).await;
    let github = conn(&store, "github", "gpt-4.1", 1).await;
    let layout = LayoutDocument {
        schema_version: LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![LayoutGroup {
            id: "g-main".into(),
            name: "main".into(),
            slug: None,
            provider: None,
            visible: true,
            access: None,
        }],
        items: vec![
            LayoutItem {
                provider: "openai".into(),
                id: "gpt-4.1".into(),
                group: Some("g-main".into()),
                position: 0,
                visible: true,
                last_visible_position: None,
                hidden_at: None,
            },
            LayoutItem {
                provider: "github".into(),
                id: "gpt-4.1".into(),
                group: Some("g-main".into()),
                position: 1,
                visible: true,
                last_visible_position: None,
                hidden_at: None,
            },
        ],
    };
    let preset = store
        .create_model_preset("boards", None, &layout, "test")
        .await
        .expect("preset");
    store
        .set_default_model_preset(preset.id, "test")
        .await
        .expect("default");
    let planner = Planner::new();
    let request = |model: &'static str| PlanRequest {
        model,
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
    };

    let pinned = planner
        .plan(&Catalog::builtin(), &store, request("main/github/gpt-4.1"))
        .await
        .expect("pinned");
    assert_eq!(pinned.candidates.len(), 1);
    assert_eq!(pinned.candidates[0].connection, github);

    let legacy = planner
        .plan(&Catalog::builtin(), &store, request("main/gpt-4.1"))
        .await;
    assert!(
        legacy
            .map(|plan| plan.candidates.iter().all(|c| c.model != "gpt-4.1"))
            .unwrap_or(true),
        "the legacy group/model alias must not fan out"
    );
    let bare = planner
        .plan(&Catalog::builtin(), &store, request("gpt-4.1"))
        .await
        .expect("bare");
    assert!(bare.candidates.len() >= 2);
    let _ = openai;
}

#[tokio::test]
async fn group_slug_legacy_name_and_default_group_matrix() {
    let store = Store::open_in_memory().unwrap();
    store
        .seed_provider_profile("opencode-go", "ocg")
        .await
        .expect("ocg code");
    let ocg = conn(&store, "opencode-go", "deepseek-v4.1-flash", 0).await;
    let openai = conn(&store, "openai", "gpt-4.1", 0).await;
    let github = conn(&store, "github", "gpt-4.1", 1).await;

    let initial = LayoutDocument {
        schema_version: LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![LayoutGroup {
            id: "g-main".into(),
            name: "main".into(),
            slug: None,
            provider: None,
            visible: true,
            access: None,
        }],
        items: vec![
            LayoutItem {
                provider: "opencode-go".into(),
                id: "deepseek-v4.1-flash".into(),
                group: Some("g-main".into()),
                position: 0,
                visible: true,
                last_visible_position: None,
                hidden_at: None,
            },
            LayoutItem {
                provider: "github".into(),
                id: "gpt-4.1".into(),
                group: Some("g-main".into()),
                position: 1,
                visible: true,
                last_visible_position: None,
                hidden_at: None,
            },
        ],
    };
    let preset = store
        .create_model_preset("matrix", None, &initial, "test")
        .await
        .expect("preset");
    let mut renamed = preset.layout.clone();
    renamed.groups[0].name = "Primary".into();
    store
        .update_model_preset_layout(preset.id, preset.revision, &renamed, "test")
        .await
        .expect("rename");
    store
        .set_default_model_preset(preset.id, "test")
        .await
        .expect("default");

    let planner = Planner::new();
    let catalog = Catalog::builtin();
    let plan_for = |model: &'static str, default_group: Option<&'static str>| {
        let mut req = PlanRequest::new(model);
        req.default_group = default_group;
        planner.plan(&catalog, &store, req)
    };

    for default_group in [None, Some("main")] {
        for spelling in [
            "main/ocg/deepseek-v4.1-flash",
            "main/opencode-go/deepseek-v4.1-flash",
            "Primary/ocg/deepseek-v4.1-flash",
            "ocg/deepseek-v4.1-flash",
            "opencode-go/deepseek-v4.1-flash",
            "deepseek-v4.1-flash",
        ] {
            let plan = plan_for(spelling, default_group).await.unwrap_or_else(|e| {
                panic!("spelling={spelling} default_group={default_group:?}: {e}")
            });
            assert!(
                plan.candidates.iter().any(|c| c.connection == ocg),
                "spelling={spelling} default_group={default_group:?} should hit ocg"
            );
            if spelling != "deepseek-v4.1-flash" || default_group.is_some() {
                assert_eq!(
                    plan.candidates.len(),
                    1,
                    "spelling={spelling} default_group={default_group:?} must not widen"
                );
                assert_eq!(plan.candidates[0].connection, ocg);
            }
        }
    }

    let bare_no_group = plan_for("gpt-4.1", None).await.expect("bare no group");
    let providers_no_group: Vec<&str> = bare_no_group
        .candidates
        .iter()
        .map(|c| c.provider.as_str())
        .collect();
    assert!(providers_no_group.contains(&"openai") && providers_no_group.contains(&"github"));

    let bare_with_group = plan_for("gpt-4.1", Some("main"))
        .await
        .expect("bare with default_group");
    assert_eq!(bare_with_group.candidates.len(), 1);
    assert_eq!(bare_with_group.candidates[0].connection, github);

    let pinned_with_group = plan_for("openai/gpt-4.1", Some("main"))
        .await
        .expect("pinned with default_group");
    assert_eq!(pinned_with_group.candidates.len(), 1);
    assert_eq!(pinned_with_group.candidates[0].connection, openai);

    let _oai_mini = conn(&store, "openai", "gpt-4.1-mini", 0).await;
    let fallback = plan_for("gpt-4.1-mini", Some("main"))
        .await
        .expect("bare not in default_group falls back");
    assert!(fallback.candidates.iter().any(|c| c.provider == "openai"));
}

#[tokio::test]
async fn explicit_provider_wins_over_catalog_guess() {
    let store = Store::open_in_memory().unwrap();
    let _ = conn(&store, "openai", "gpt-4.1", 0).await;
    let id = conn(&store, "github", "gpt-4.1", 0).await;
    let planner = Planner::new();
    let plan = planner
        .plan(
            &Catalog::builtin(),
            &store,
            PlanRequest {
                model: "github/gpt-4.1",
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
    assert_eq!(plan.candidates.len(), 1);
    assert_eq!(plan.candidates[0].provider, "github");
    assert_eq!(plan.candidates[0].connection, id);
}

#[tokio::test]
async fn combo_preserves_declared_order() {
    let store = Store::open_in_memory().unwrap();
    let a = conn(&store, "xai", "grok-4", 9).await;
    let b = conn(&store, "openai", "gpt-5", 9).await;
    store
        .upsert_combo("chain", &["xai/grok-4".into(), "openai/gpt-5".into()])
        .await
        .unwrap();
    let planner = Planner::new();
    let plan = planner
        .plan(
            &Catalog::builtin(),
            &store,
            PlanRequest {
                model: "combo:chain",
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
    assert_eq!(plan.candidates.len(), 2);
    assert_eq!(plan.candidates[0].connection, a);
    assert_eq!(plan.candidates[1].connection, b);

    let bare = planner
        .plan(
            &Catalog::builtin(),
            &store,
            PlanRequest {
                model: "chain",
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
    assert_eq!(bare.candidates, plan.candidates);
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

#[tokio::test(start_paused = true)]
async fn breaker_trips_opens_probes_and_reopens() {
    let breaker = Breaker::new();
    let id = Uuid::new_v4();
    assert!(breaker.check(id).is_none());

    for _ in 0..2 {
        breaker.record_failure(id, 500, None);
    }
    assert!(breaker.is_available(id), "2 failures must not trip");
    breaker.record_failure(id, 500, None);
    let wait = breaker.check(id).expect("open after 3 failures");
    assert!(
        wait > Duration::ZERO && wait <= Duration::from_secs(30),
        "{wait:?}"
    );
    assert!(matches!(breaker.state(id), BreakerState::Open { .. }));

    let later = tokio::time::Instant::now().into_std() + Duration::from_secs(31);
    assert!(breaker.check_at(id, later).is_none());
    assert!(matches!(
        breaker.state_at(id, later),
        BreakerState::HalfOpen { .. }
    ));
    breaker.record_success(id);
    assert_eq!(breaker.state(id), BreakerState::Closed);

    for _ in 0..3 {
        breaker.record_failure(id, 500, None);
    }
    let later = tokio::time::Instant::now().into_std() + Duration::from_secs(31);
    assert!(breaker.check_at(id, later).is_none());
    breaker.record_failure(id, 500, None);
    assert!(matches!(breaker.state(id), BreakerState::Open { .. }));
    assert!(breaker
        .check_at(id, tokio::time::Instant::now().into_std())
        .is_some());
}

#[tokio::test(start_paused = true)]
async fn half_open_admits_exactly_one_probe() {
    let breaker = Breaker::new();
    let id = Uuid::new_v4();
    for _ in 0..3 {
        breaker.record_failure(id, 500, None);
    }
    let later = tokio::time::Instant::now().into_std() + Duration::from_secs(31);

    assert!(breaker.check_at(id, later).is_none());
    assert!(breaker.check_at(id, later).is_none());

    assert!(matches!(
        breaker.claim_at(id, later),
        Ok(ProbeTicket::Probe { .. })
    ));
    assert!(breaker.claim_at(id, later).is_err());
    assert!(breaker.check_at(id, later).is_some());
    assert!(!breaker.is_available(id));

    breaker.record_failure_at(id, 500, None, later);
    assert_eq!(breaker.check_at(id, later).unwrap().as_secs(), 30);

    let later = later + Duration::from_secs(31);
    assert!(matches!(
        breaker.claim_at(id, later),
        Ok(ProbeTicket::Probe { .. })
    ));
    breaker.record_success(id);
    assert!(breaker.check(id).is_none());
}

#[tokio::test(start_paused = true)]
async fn unclaimed_candidate_never_leaks_a_probe_slot() {
    let breaker = Breaker::new();
    let id = Uuid::new_v4();
    for _ in 0..3 {
        breaker.record_failure(id, 500, None);
    }
    let later = tokio::time::Instant::now().into_std() + Duration::from_secs(31);
    assert!(breaker.check_at(id, later).is_none());
    assert!(matches!(
        breaker.claim_at(id, later),
        Ok(ProbeTicket::Probe { .. })
    ));
    breaker.record_success(id);
    assert!(breaker.check(id).is_none());
}

#[tokio::test]
async fn streamed_success_settles_the_breaker_on_drop() {
    let breaker = Arc::new(Breaker::new());
    let plan = plan_of(1);
    let conn = plan.candidates[0].connection;

    breaker.record_failure(conn, 500, None);
    breaker.record_failure(conn, 500, None);

    let (_, committed, _) = Dispatcher::with_shared_breaker(breaker.clone())
        .run_streaming(&plan, |_c| async {
            Ok(byte_stream(futures_util::stream::iter(vec![Ok(
                Bytes::from_static(b"data: x\n\n"),
            )])))
        })
        .await
        .expect("stream accepted");

    let mut committed = committed;
    while committed.next().await.is_some() {}
    drop(committed);

    for _ in 0..2 {
        breaker.record_failure(conn, 500, None);
    }
    assert!(
        matches!(breaker.state(conn), BreakerState::Closed),
        "dropping a healthy committed stream must count as a success; got {:?}",
        breaker.state(conn)
    );
    assert!(
        breaker.claim(conn).is_ok(),
        "no probe slot may be left taken"
    );
}

#[tokio::test(start_paused = true)]
async fn rate_limit_backoff_is_exponential_and_honors_retry_after() {
    let breaker = Breaker::new();
    let id = Uuid::new_v4();
    let now = tokio::time::Instant::now().into_std();
    let mut last = Duration::ZERO;
    for expected in [30u64, 60, 120] {
        breaker.record_failure_at(id, 429, None, now);
        let wait = breaker.check_at(id, now).expect("429 opens");
        assert_eq!(wait.as_secs(), expected);
        assert!(wait >= last);
        last = wait;
    }

    breaker.record_failure_at(id, 429, Some(Duration::from_secs(7)), now);
    assert_eq!(breaker.check_at(id, now).unwrap().as_secs(), 7);
    breaker.record_success(id);
    breaker.record_failure_at(id, 429, Some(Duration::from_secs(9_000)), now);
    assert_eq!(breaker.check_at(id, now).unwrap().as_secs(), 3600);

    breaker.record_failure_at(id, 401, None, now);
    assert_eq!(breaker.check_at(id, now).unwrap().as_secs(), 300);
}

#[test]
fn model_rate_limit_does_not_clear_connection_failure_streak() {
    let breaker = Breaker::new();
    let conn = Uuid::new_v4();
    for _ in 0..2 {
        breaker.record_failure_for(conn, "a", 500, None);
    }
    assert!(breaker.check(conn).is_none(), "two failures stay closed");

    breaker.record_failure_for(conn, "b", 429, None);
    assert!(breaker.check(conn).is_none(), "429 stays connection-closed");
    breaker.record_failure_for(conn, "a", 500, None);
    assert!(
        breaker.check(conn).is_some(),
        "the third server failure must still trip the breaker"
    );
}

#[tokio::test(start_paused = true)]
async fn rate_limit_answered_closes_half_open_without_resetting_failures() {
    let breaker = Breaker::new();
    let conn = Uuid::new_v4();
    let now = tokio::time::Instant::now().into_std();
    for _ in 0..3 {
        breaker.record_failure_for_at(conn, "a", 500, None, now);
    }
    assert!(matches!(
        breaker.state_at(conn, now),
        BreakerState::Open { .. }
    ));
    let probe = breaker
        .claim_candidate_at(conn, "a", now + Duration::from_secs(31))
        .expect("half-open probe");
    assert!(matches!(probe, ProbeTicket::Probe { .. }));
    breaker.record_failure_for_at(conn, "a", 429, None, now + Duration::from_secs(31));
    assert!(
        matches!(
            breaker.state_at(conn, now + Duration::from_secs(31)),
            BreakerState::Closed
        ),
        "a 429 answer closes the half-open probe"
    );
    breaker.record_failure_for_at(conn, "a", 500, None, now + Duration::from_secs(31));
    assert!(
        breaker
            .check_at(conn, now + Duration::from_secs(31))
            .is_some(),
        "the preserved failure count still trips on the next server error"
    );
}

#[tokio::test]
async fn fallback_uses_second_candidate_and_opens_first_breaker() {
    let dispatcher = Dispatcher::new(Breaker::new());
    let plan = plan_of(2);
    let first = plan.candidates[0].connection;
    let seen = AtomicUsize::new(0);
    let outcome: AttemptOutcome<ChatResponse> = dispatcher
        .run(&plan, |c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move {
                if c.connection == first {
                    Err(upstream(503))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .unwrap();
    assert_eq!(outcome.result.unwrap().model, "m");
    assert_eq!(outcome.candidate.connection, plan.candidates[1].connection);
    assert_eq!(seen.load(Ordering::SeqCst), 3);
    assert_eq!(dispatcher.breaker().state(first), BreakerState::Closed);
}

#[tokio::test]
async fn dead_credential_falls_through_to_the_next_account() {
    let dispatcher = Dispatcher::new(Breaker::new());
    let plan = plan_of(2);
    let dead = plan.candidates[0].connection;
    let seen = AtomicUsize::new(0);
    let outcome = dispatcher
        .run(&plan, |c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move {
                if c.connection == dead {
                    Err(Error::Unauthorized("provider claude refresh failed".into()))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .unwrap();
    assert_eq!(
        seen.load(Ordering::SeqCst),
        2,
        "a rejected credential fails over instead of replaying the dead account"
    );
    assert_eq!(outcome.candidate.connection, plan.candidates[1].connection);
    assert_eq!(outcome.result.unwrap().model, "m");
    assert!(matches!(
        dispatcher.breaker().state(dead),
        BreakerState::Open { .. }
    ));
}

#[tokio::test]
async fn non_retryable_error_stops_immediately() {
    let dispatcher = Dispatcher::new(Breaker::new());
    let plan = plan_of(3);
    let seen = AtomicUsize::new(0);
    let outcome = dispatcher
        .run(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err::<ChatResponse, _>(upstream(400)) }
        })
        .await
        .unwrap();
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    assert!(matches!(
        outcome.result,
        Err(Error::Upstream { status: 400, .. })
    ));
    assert!(dispatcher
        .breaker()
        .is_available(plan.candidates[0].connection));
}

#[tokio::test]
async fn streaming_retries_the_same_candidate_before_first_byte() {
    let dispatcher = retrying(2, 1, 50);
    let plan = plan_of(2);
    let first = plan.candidates[0].connection;
    let sent = Mutex::new(Vec::new());
    let (winner, stream, _) = dispatcher
        .run_streaming(&plan, |c| {
            let n = {
                let mut sent = sent.lock().unwrap();
                sent.push(c.connection);
                sent.len()
            };
            async move {
                if n < 3 {
                    Err(upstream(503))
                } else {
                    Ok(byte_stream(futures_util::stream::iter(vec![Ok(
                        Bytes::from_static(b"data: x\n\n"),
                    )])))
                }
            }
        })
        .await
        .unwrap();
    assert_eq!(winner.connection, first);
    assert_eq!(
        sent.into_inner().unwrap(),
        vec![first, first, first],
        "two retries stay on the same candidate, then it succeeds"
    );
    let body = collect_stream(stream).await.unwrap();
    assert_eq!(
        body, b"data: x\n\n",
        "the frame reaches the client exactly once"
    );
}

#[tokio::test]
async fn streaming_zero_retries_fails_over_immediately() {
    let dispatcher = retrying(0, 1, 50);
    let plan = plan_of(2);
    let first = plan.candidates[0].connection;
    let sent = Mutex::new(Vec::new());
    let (winner, stream, _) = dispatcher
        .run_streaming(&plan, |c| {
            sent.lock().unwrap().push(c.connection);
            async move {
                if c.connection == first {
                    Err(upstream(503))
                } else {
                    Ok(byte_stream(futures_util::stream::iter(vec![Ok(
                        Bytes::from_static(b"data: y\n\n"),
                    )])))
                }
            }
        })
        .await
        .unwrap();
    assert_eq!(winner.connection, plan.candidates[1].connection);
    assert_eq!(
        sent.into_inner().unwrap(),
        vec![plan.candidates[0].connection, plan.candidates[1].connection],
        "one open per candidate, no retry"
    );
    assert_eq!(collect_stream(stream).await.unwrap(), b"data: y\n\n");
}

#[tokio::test]
async fn streaming_client_error_is_never_retried() {
    let dispatcher = retrying(2, 1, 50);
    let plan = plan_of(2);
    let sent = Mutex::new(Vec::new());
    let err = match dispatcher
        .run_streaming(&plan, |c| {
            sent.lock().unwrap().push(c.connection);
            async move { Err(upstream(400)) }
        })
        .await
    {
        Ok(_) => panic!("a 400 must fail the request"),
        Err(err) => err,
    };
    assert!(matches!(err, Error::Upstream { status: 400, .. }));
    assert_eq!(
        sent.into_inner().unwrap(),
        vec![plan.candidates[0].connection],
        "a 400 must stop at the first send"
    );
    assert!(dispatcher
        .breaker()
        .is_available(plan.candidates[0].connection));
}

#[tokio::test]
async fn streaming_midstream_error_is_terminal_and_not_retried() {
    let dispatcher = retrying(2, 1, 50);
    let plan = plan_of(2);
    let sent = Mutex::new(Vec::new());
    let (winner, mut stream, _) = dispatcher
        .run_streaming(&plan, |c| {
            sent.lock().unwrap().push(c.connection);
            async move {
                Ok(byte_stream(futures_util::stream::iter(vec![
                    Ok(Bytes::from_static(b"partial")),
                    Err(upstream(502)),
                    Ok(Bytes::from_static(b"never")),
                ])))
            }
        })
        .await
        .unwrap();
    assert_eq!(winner.connection, plan.candidates[0].connection);
    assert_eq!(
        stream.next().await.expect("chunk").unwrap(),
        Bytes::from_static(b"partial")
    );
    let err = stream.next().await.expect("terminal error").unwrap_err();
    assert!(matches!(err, Error::Upstream { status: 502, .. }));
    assert!(
        stream.next().await.is_none(),
        "the error is terminal and surfaces once"
    );
    assert_eq!(
        sent.into_inner().unwrap(),
        vec![winner.connection],
        "no retry once bytes were emitted"
    );
    assert_eq!(
        dispatcher.breaker().state(winner.connection),
        BreakerState::Closed
    );
}

#[tokio::test]
async fn streaming_retries_count_as_one_breaker_failure() {
    let dispatcher = Dispatcher::with_shared_breaker(Arc::new(Breaker::with_policy(
        2,
        Duration::from_secs(30),
        1,
    )))
    .with_retry_policy(RetryPolicy {
        attempts: 2,
        base: Duration::from_millis(0),
        max: Duration::from_millis(0),
        budget: None,
    });
    let plan = plan_of(1);
    let conn = plan.candidates[0].connection;
    let seen = AtomicUsize::new(0);
    let err = match dispatcher
        .run_streaming(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err(upstream(503)) }
        })
        .await
    {
        Ok(_) => panic!("every open failed"),
        Err(err) => err,
    };
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(seen.load(Ordering::SeqCst), 3);
    assert_eq!(
        dispatcher.breaker().state(conn),
        BreakerState::Closed,
        "three sends of one candidate must not trip a threshold-2 breaker"
    );
}

#[tokio::test]
async fn streaming_retries_stay_inside_the_total_send_budget() {
    let dispatcher = retrying(5, 0, 0).with_max_attempts(3);
    let plan = plan_of(4);
    let seen = AtomicUsize::new(0);
    let err = match dispatcher
        .run_streaming(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err(upstream(503)) }
        })
        .await
    {
        Ok(_) => panic!("every open failed"),
        Err(err) => err,
    };
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(
        seen.load(Ordering::SeqCst),
        3,
        "the cap counts stream opens too"
    );
}

#[tokio::test]
async fn repeated_failures_open_the_first_candidate_and_skip_it() {
    let dispatcher = Dispatcher::new(Breaker::new());
    let plan = plan_of(2);
    let first = plan.candidates[0].connection;
    for _ in 0..3 {
        dispatcher.breaker().record_failure(first, 503, None);
    }
    assert!(!dispatcher.breaker().is_available(first));

    let seen = AtomicUsize::new(0);
    let outcome = dispatcher
        .run(&plan, |c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move {
                if c.connection == first {
                    Err(upstream(503))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .unwrap();
    assert_eq!(
        seen.load(Ordering::SeqCst),
        1,
        "open breaker must not be sent to"
    );
    assert_eq!(outcome.candidate.connection, plan.candidates[1].connection);
}

#[tokio::test]
async fn attempt_cap_is_honored() {
    let dispatcher = Dispatcher::new(Breaker::new());
    let plan = plan_of(6);
    let seen = AtomicUsize::new(0);
    let err = dispatcher
        .run(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err::<ChatResponse, _>(upstream(503)) }
        })
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(seen.load(Ordering::SeqCst), 4);
}

#[tokio::test(start_paused = true)]
async fn rate_limited_candidate_does_not_block_an_eligible_one() {
    let breaker = Arc::new(Breaker::new());
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker));
    let plan = plan_of(2);
    let blocked = plan.candidates[0].connection;
    let healthy = plan.candidates[1].connection;
    breaker.record_failure(blocked, 429, Some(Duration::from_secs(30)));

    let started = tokio::time::Instant::now();
    let outcome = dispatcher
        .run(&plan, move |c| async move {
            if c.connection == blocked {
                Err(upstream(429))
            } else {
                Ok(resp("m"))
            }
        })
        .await
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(outcome.candidate.connection, healthy);
}

#[tokio::test(start_paused = true)]
async fn rate_limited_account_is_not_retried_before_failing_over() {
    let breaker = Arc::new(Breaker::new());
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker));
    let plan = plan_of(2);
    let limited = plan.candidates[0].connection;
    let healthy = plan.candidates[1].connection;
    let first_sends = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&first_sends);

    let started = tokio::time::Instant::now();
    let outcome = dispatcher
        .run(&plan, move |c| {
            let first_sends = Arc::clone(&counter);
            async move {
                if c.connection == limited {
                    first_sends.fetch_add(1, Ordering::SeqCst);
                    Err(upstream(429))
                } else if c.connection == healthy {
                    Ok(resp("m"))
                } else {
                    unreachable!()
                }
            }
        })
        .await
        .unwrap();

    assert_eq!(outcome.candidate.connection, healthy);
    assert_eq!(
        first_sends.load(Ordering::SeqCst),
        1,
        "a 429 must not be retried on the same account"
    );
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "{:?}",
        started.elapsed()
    );
    assert!(
        breaker
            .check_model(limited, &plan.candidates[0].model)
            .is_some(),
        "the rate-limited model must be parked"
    );
    assert!(
        breaker.is_available(limited),
        "the connection itself must stay eligible for other models"
    );
}

#[tokio::test(start_paused = true)]
async fn skipped_candidate_is_waited_for_once_when_nothing_else_is_eligible() {
    let breaker = Arc::new(Breaker::with_policy(1, Duration::from_millis(300), 1));
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker));
    let plan = plan_of(1);
    let only = plan.candidates[0].connection;
    breaker.record_failure(only, 500, None);
    assert!(breaker.check(only).is_some());

    let started = tokio::time::Instant::now();
    let outcome = dispatcher
        .run(&plan, |_c| async move { Ok(resp("m")) })
        .await
        .unwrap();
    assert_eq!(outcome.candidate.connection, only);
    assert!(
        started.elapsed() >= Duration::from_millis(250),
        "{:?}",
        started.elapsed()
    );
    assert!(
        started.elapsed() <= Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn cancelled_attempt_releases_the_probe_slot() {
    let breaker = Arc::new(Breaker::with_policy(1, Duration::ZERO, 1));
    let plan = plan_of(1);
    let conn = plan.candidates[0].connection;

    breaker.record_failure(conn, 500, None);
    assert!(matches!(
        breaker.state(conn),
        BreakerState::Open { .. } | BreakerState::HalfOpen { .. }
    ));

    let dispatcher = Dispatcher::with_shared_breaker(breaker.clone());
    let cancelled = tokio::time::timeout(
        Duration::from_millis(50),
        dispatcher.run(&plan, |_c| async {
            std::future::pending::<Result<ChatResponse, Error>>().await
        }),
    )
    .await;
    assert!(
        cancelled.is_err(),
        "the attempt must have been cancelled mid-flight"
    );

    assert!(
        breaker.check(conn).is_none(),
        "a cancelled attempt must not leave the probe slot taken"
    );
    assert!(
        breaker.claim(conn).is_ok(),
        "account must be probeable again"
    );
}

#[tokio::test]
async fn client_error_does_not_trip_a_healthy_account() {
    let dispatcher = Dispatcher::new(Breaker::new());
    let plan = plan_of(1);
    let conn = plan.candidates[0].connection;

    for _ in 0..3 {
        let outcome = dispatcher
            .run(&plan, |_c| async {
                Err::<ChatResponse, _>(Error::BadRequest("messages is required".into()))
            })
            .await
            .unwrap();
        assert!(outcome.result.is_err());
    }
    assert!(
        matches!(dispatcher.breaker().state(conn), BreakerState::Closed),
        "client errors must not count toward the account's failure streak"
    );
    assert!(
        dispatcher.breaker().claim(conn).is_ok(),
        "account must stay eligible"
    );
}

#[tokio::test]
async fn transient_503_is_retried_on_the_same_candidate() {
    let dispatcher = retrying(2, 1, 50);
    let plan = plan_of(1);
    let seen = AtomicUsize::new(0);
    let outcome = dispatcher
        .run(&plan, |_c| {
            let n = seen.fetch_add(1, Ordering::SeqCst);
            async move {
                if n < 2 {
                    Err(upstream(503))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .unwrap();
    assert_eq!(seen.load(Ordering::SeqCst), 3, "two retries then success");
    assert_eq!(outcome.candidate.connection, plan.candidates[0].connection);
    assert_eq!(outcome.result.unwrap().model, "m");
}

#[tokio::test]
async fn zero_retries_send_each_candidate_once() {
    let dispatcher = retrying(0, 1, 50);
    let plan = plan_of(2);
    let sent = Mutex::new(Vec::new());
    let err = dispatcher
        .run(&plan, |c| {
            sent.lock().unwrap().push(c.connection);
            async move { Err::<ChatResponse, _>(upstream(503)) }
        })
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(
        sent.into_inner().unwrap(),
        vec![plan.candidates[0].connection, plan.candidates[1].connection]
    );
}

#[tokio::test]
async fn client_error_is_never_retried() {
    let dispatcher = retrying(5, 1, 50);
    let plan = plan_of(1);
    let seen = AtomicUsize::new(0);
    let outcome = dispatcher
        .run(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err::<ChatResponse, _>(upstream(400)) }
        })
        .await
        .unwrap();
    assert_eq!(
        seen.load(Ordering::SeqCst),
        1,
        "a 400 must stop at the first send"
    );
    assert!(matches!(
        outcome.result,
        Err(Error::Upstream { status: 400, .. })
    ));
}

#[tokio::test(start_paused = true)]
async fn retry_after_never_exceeds_the_backoff_ceiling() {
    let dispatcher = retrying(1, 1, 10);
    let plan = plan_of(1);
    let seen = AtomicUsize::new(0);
    let started = tokio::time::Instant::now();
    let err = dispatcher
        .run(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err::<ChatResponse, _>(upstream_retry_after(503, 60)) }
        })
        .await
        .unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(
        seen.load(Ordering::SeqCst),
        2,
        "capped wait, then one retry"
    );
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
}

#[tokio::test]
async fn retries_stay_inside_the_total_send_budget() {
    let dispatcher = retrying(5, 0, 0).with_max_attempts(3);
    let plan = plan_of(4);
    let seen = AtomicUsize::new(0);
    let err = dispatcher
        .run(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err::<ChatResponse, _>(upstream(503)) }
        })
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(seen.load(Ordering::SeqCst), 3, "the cap counts retries too");
}

#[tokio::test]
async fn retries_count_as_one_breaker_failure() {
    let dispatcher = retrying(2, 0, 0);
    let plan = plan_of(1);
    let conn = plan.candidates[0].connection;
    let seen = AtomicUsize::new(0);
    let err = dispatcher
        .run(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err::<ChatResponse, _>(upstream(503)) }
        })
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(seen.load(Ordering::SeqCst), 3);
    assert_eq!(
        dispatcher.breaker().state(conn),
        BreakerState::Closed,
        "three sends of one candidate must not trip a threshold-3 breaker"
    );
}

#[tokio::test(start_paused = true)]
async fn retry_sleep_never_passes_the_headers_deadline() {
    let dispatcher = Dispatcher::new(Breaker::new()).with_retry_policy(RetryPolicy {
        attempts: 2,
        base: Duration::from_millis(500),
        max: Duration::from_secs(5),
        budget: Some(Duration::from_millis(5)),
    });
    let plan = plan_of(1);
    let seen = AtomicUsize::new(0);
    let started = tokio::time::Instant::now();
    let err = dispatcher
        .run(&plan, |_c| {
            seen.fetch_add(1, Ordering::SeqCst);
            async move { Err::<ChatResponse, _>(upstream(503)) }
        })
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Upstream { status: 503, .. }));
    assert_eq!(
        seen.load(Ordering::SeqCst),
        1,
        "the 500 ms backoff cannot fit"
    );
    assert!(
        started.elapsed() < Duration::from_millis(200),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn backoff_doubles_caps_and_jitters_within_twenty_percent() {
    let policy = RetryPolicy {
        attempts: 5,
        base: Duration::from_millis(100),
        max: Duration::from_millis(500),
        budget: None,
    };
    assert_eq!(policy.delay(0, None, 0.5), Duration::from_millis(100));
    assert_eq!(policy.delay(1, None, 0.5), Duration::from_millis(200));
    assert_eq!(policy.delay(2, None, 0.5), Duration::from_millis(400));
    assert_eq!(
        policy.delay(3, None, 0.5),
        Duration::from_millis(500),
        "800 ms capped at the ceiling"
    );
    assert_eq!(
        policy.delay(3, None, 1.0),
        Duration::from_millis(500),
        "jitter never exceeds the ceiling"
    );
    assert_eq!(
        policy.delay(0, None, 0.0),
        Duration::from_millis(80),
        "-20%"
    );
    assert_eq!(
        policy.delay(0, None, 1.0),
        Duration::from_millis(120),
        "+20%"
    );
    assert_eq!(
        policy.delay(2, Some(Duration::from_millis(5)), 0.5),
        Duration::from_millis(5),
        "Retry-After caps the wait"
    );
    assert_eq!(
        policy.delay(2, Some(Duration::from_secs(60)), 0.5),
        Duration::from_millis(400),
        "a huge Retry-After cannot lengthen the wait past the curve"
    );
    assert_eq!(
        policy.delay(3, Some(Duration::from_secs(60)), 0.5),
        Duration::from_millis(500),
        "Retry-After is capped by the ceiling, not the other way round"
    );
}

fn plan_with(entries: &[(&str, i32)]) -> Plan {
    Plan {
        model: "m".into(),
        candidates: entries
            .iter()
            .map(|(provider, priority)| Candidate {
                provider: (*provider).to_string(),
                model: "m".into(),
                connection: Uuid::new_v4(),
                priority: *priority,
                dialect: rrouter_core::Dialect::OpenAiChat,
            })
            .collect(),
        stream: false,
        route: Vec::new(),
    }
}

fn hedging(attempts: usize, hedge_ms: u64) -> Dispatcher {
    Dispatcher::new(Breaker::new())
        .with_max_attempts(attempts)
        .with_hedge(Some(Duration::from_millis(hedge_ms)))
        .with_retry_policy(RetryPolicy {
            attempts: 0,
            ..RetryPolicy::default()
        })
}

struct DropFlag(Arc<AtomicUsize>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test(start_paused = true)]
async fn a_hedge_starts_after_the_threshold_and_wins() {
    let plan = plan_with(&[("slow", 0), ("fast", 0)]);
    let dispatcher = hedging(4, 20);
    let sent = Arc::new(AtomicUsize::new(0));
    let started = tokio::time::Instant::now();

    let outcome = dispatcher
        .run(&plan, |c| {
            let sent = Arc::clone(&sent);
            async move {
                sent.fetch_add(1, Ordering::SeqCst);
                if c.provider == "slow" {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                Ok::<String, Error>(c.provider.clone())
            }
        })
        .await
        .expect("the hedge answers");

    let elapsed = started.elapsed();
    assert_eq!(outcome.candidate.provider, "fast");
    assert!(
        elapsed >= Duration::from_millis(20),
        "the hedge held for the threshold: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_millis(300),
        "the slow leg was not awaited: {elapsed:?}"
    );
    assert_eq!(sent.load(Ordering::SeqCst), 2, "both legs were sent");
}

#[tokio::test]
async fn an_immediate_primary_wins_without_starting_the_hedge() {
    let plan = plan_with(&[("a", 0), ("b", 0)]);
    let dispatcher = hedging(4, 100);
    let sent = Arc::new(AtomicUsize::new(0));

    let outcome = dispatcher
        .run(&plan, |c| {
            let sent = Arc::clone(&sent);
            async move {
                sent.fetch_add(1, Ordering::SeqCst);
                Ok::<String, Error>(c.provider.clone())
            }
        })
        .await
        .expect("the primary answers");

    assert_eq!(outcome.candidate.provider, "a");
    assert_eq!(sent.load(Ordering::SeqCst), 1, "no hedge was launched");
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_hedge_leg_is_dropped() {
    let plan = plan_with(&[("a", 0), ("b", 0)]);
    let dispatcher = hedging(4, 10);
    let drops = Arc::new(AtomicUsize::new(0));

    let outcome = dispatcher
        .run(&plan, |c| {
            let drops = Arc::clone(&drops);
            async move {
                let _guard = DropFlag(drops);
                if c.provider == "a" {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                } else {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
                Ok::<String, Error>(c.provider.clone())
            }
        })
        .await
        .expect("the primary answers");

    assert_eq!(outcome.candidate.provider, "a");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        drops.load(Ordering::SeqCst),
        2,
        "the losing hedge future was cancelled, not awaited"
    );
}

#[tokio::test(start_paused = true)]
async fn a_hedge_never_crosses_a_priority_group() {
    let plan = plan_with(&[("a", 0), ("b", 1)]);
    let dispatcher = hedging(4, 10);
    let sent = Arc::new(AtomicUsize::new(0));
    let started = tokio::time::Instant::now();

    let outcome = dispatcher
        .run(&plan, |c| {
            let sent = Arc::clone(&sent);
            async move {
                sent.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(60)).await;
                Ok::<String, Error>(c.provider.clone())
            }
        })
        .await
        .expect("the primary answers");

    assert_eq!(outcome.candidate.provider, "a");
    assert!(started.elapsed() >= Duration::from_millis(60));
    assert_eq!(sent.load(Ordering::SeqCst), 1, "a lower tier is not hedged");
}

#[tokio::test(start_paused = true)]
async fn a_single_candidate_is_never_hedged() {
    let plan = plan_with(&[("only", 0)]);
    let dispatcher = hedging(4, 10);
    let sent = Arc::new(AtomicUsize::new(0));

    let outcome = dispatcher
        .run(&plan, |c| {
            let sent = Arc::clone(&sent);
            async move {
                sent.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(40)).await;
                Ok::<String, Error>(c.provider.clone())
            }
        })
        .await
        .expect("the only candidate answers");

    assert_eq!(outcome.candidate.provider, "only");
    assert_eq!(sent.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_hedge_race_falls_back_inside_the_budget() {
    let plan = plan_with(&[("a", 0), ("b", 0), ("c", 0)]);
    let dispatcher = hedging(4, 10);
    let sent = Arc::new(AtomicUsize::new(0));

    let outcome = dispatcher
        .run(&plan, |c| {
            let sent = Arc::clone(&sent);
            async move {
                sent.fetch_add(1, Ordering::SeqCst);
                match c.provider.as_str() {
                    "a" => {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        Err(upstream(503))
                    }
                    "b" => Err(upstream(503)),
                    _ => Ok("c".to_string()),
                }
            }
        })
        .await
        .expect("the third candidate answers");

    assert_eq!(outcome.candidate.provider, "c");
    assert_eq!(
        sent.load(Ordering::SeqCst),
        3,
        "two raced legs then fallback"
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_hedge_race_never_exceeds_the_send_budget() {
    let plan = plan_with(&[("a", 0), ("b", 0), ("c", 0)]);
    let dispatcher = hedging(2, 10);
    let sent = Arc::new(AtomicUsize::new(0));

    let err = dispatcher
        .run(&plan, |c| {
            let sent = Arc::clone(&sent);
            async move {
                sent.fetch_add(1, Ordering::SeqCst);
                if c.provider == "a" {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
                Err::<String, Error>(upstream(503))
            }
        })
        .await
        .expect_err("the budget is spent on the race");

    match err {
        Error::Upstream { status, .. } => assert_eq!(status, 503),
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(
        sent.load(Ordering::SeqCst),
        2,
        "the race spent the whole two-send budget"
    );
}

#[tokio::test]
async fn model_rate_limit_does_not_block_a_sibling_model() {
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a", "b"]);
    let breaker = Arc::new(Breaker::new());
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker));
    let outcome = dispatcher
        .run(&plan, |candidate| async move {
            if candidate.model == "a" {
                Err(upstream(429))
            } else {
                Ok(resp(&candidate.model))
            }
        })
        .await
        .expect("model b answers");
    assert_eq!(outcome.candidate.model, "b");
    assert!(
        breaker.check_model(connection, "a").is_some(),
        "the limited model cools down"
    );
    assert!(
        breaker.check_model(connection, "b").is_none(),
        "the sibling model is untouched"
    );
    assert!(
        breaker.check(connection).is_none(),
        "the connection-wide breaker stays closed"
    );
}

#[tokio::test]
async fn streamed_model_rate_limit_does_not_block_a_sibling_model() {
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a", "b"]);
    let breaker = Arc::new(Breaker::new());
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker));
    let (candidate, stream, _) = dispatcher
        .run_streaming(&plan, |candidate| async move {
            if candidate.model == "a" {
                Err(upstream(429))
            } else {
                Ok(byte_stream(futures_util::stream::once(async {
                    Ok(Bytes::from_static(b"ok"))
                })))
            }
        })
        .await
        .expect("model b streams");
    assert_eq!(candidate.model, "b");
    assert_eq!(collect_stream(stream).await.expect("body"), b"ok");
    assert!(breaker.check_model(connection, "a").is_some());
    assert!(breaker.check(connection).is_none());
}

#[tokio::test(start_paused = true)]
async fn an_account_refusal_fails_over_without_retrying_the_refused_account() {
    for refusal in [Refusal::Terminated, Refusal::Verification] {
        let plan = plan_of(2);
        let refused = plan.candidates[0].connection;
        let breaker = Arc::new(Breaker::new());
        let dispatcher =
            Dispatcher::with_shared_breaker(Arc::clone(&breaker)).with_retry_policy(RetryPolicy {
                attempts: 3,
                base: Duration::from_millis(1),
                max: Duration::from_millis(2),
                budget: None,
            });
        let seen: Arc<Mutex<Vec<Uuid>>> = Arc::default();
        let outcome = dispatcher
            .run(&plan, |candidate| {
                let seen = Arc::clone(&seen);
                async move {
                    seen.lock().unwrap().push(candidate.connection);
                    if candidate.connection == refused {
                        Err(Error::account_refused("p", refusal, "verify your account"))
                    } else {
                        Ok(resp("m"))
                    }
                }
            })
            .await
            .expect("the next candidate serves the request");
        assert_eq!(outcome.candidate.connection, plan.candidates[1].connection);
        assert_eq!(
            *seen.lock().unwrap(),
            vec![refused, plan.candidates[1].connection],
            "a refused account is contacted once per request, never retried ({refusal:?})"
        );
        assert!(
            breaker.check(refused).is_some(),
            "one refusal benches the account ({refusal:?})"
        );
        assert!(
            breaker
                .check_at(
                    refused,
                    tokio::time::Instant::now().into_std() + Duration::from_secs(301)
                )
                .is_none(),
            "the account is eligible again after the cooldown ({refusal:?})"
        );
    }
}

#[test]
fn connection_wide_failures_still_block_every_model() {
    for status in [401, 403, 500, 503] {
        let breaker = Breaker::new();
        let connection = Uuid::new_v4();
        for _ in 0..3 {
            breaker.record_failure_for(connection, "a", status, None);
        }
        assert!(
            breaker.check(connection).is_some(),
            "status {status} must open the connection breaker"
        );
        assert!(
            breaker.check_model(connection, "a").is_none(),
            "status {status} is not a model cooldown"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn model_cooldown_expires_and_success_clears_it() {
    let breaker = Breaker::new();
    let connection = Uuid::new_v4();
    let now = tokio::time::Instant::now().into_std();
    breaker.record_failure_for_at(connection, "a", 429, Some(Duration::from_secs(30)), now);
    assert_eq!(
        breaker
            .check_model_at(connection, "a", now)
            .map(|w| w.as_secs()),
        Some(30)
    );
    assert!(
        breaker
            .check_model_at(connection, "a", now + Duration::from_secs(31))
            .is_none(),
        "the cooldown expires"
    );

    breaker.record_failure_for_at(connection, "b", 429, None, now);
    assert!(breaker.check_model_at(connection, "b", now).is_some());
    breaker.record_success_for(connection, "b");
    assert!(breaker.check_model(connection, "b").is_none());
}

#[tokio::test(start_paused = true)]
async fn a_hedge_skips_a_cooling_model_on_the_same_connection() {
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a", "b"]);
    let breaker = Arc::new(Breaker::new());
    breaker.record_failure_for_at(
        connection,
        "a",
        429,
        Some(Duration::from_secs(30)),
        tokio::time::Instant::now().into_std(),
    );
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker))
        .with_max_attempts(4)
        .with_hedge(Some(Duration::from_millis(20)))
        .with_retry_policy(RetryPolicy {
            attempts: 0,
            ..RetryPolicy::default()
        });
    let sent: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let outcome = dispatcher
        .run(&plan, |candidate| {
            let sent = Arc::clone(&sent);
            async move {
                sent.lock().unwrap().push(candidate.model.clone());
                Ok(resp(&candidate.model))
            }
        })
        .await
        .expect("the sibling model answers");
    assert_eq!(outcome.candidate.model, "b");
    assert_eq!(*sent.lock().unwrap(), vec!["b".to_string()]);
    assert!(
        breaker.check_model(connection, "a").is_some(),
        "model a stays cooling down"
    );
    assert!(
        breaker.check(connection).is_none(),
        "a model cooldown must not open the connection breaker"
    );
}

#[tokio::test(start_paused = true)]
async fn all_candidates_cooling_down_is_a_429_not_a_404() {
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a", "b"]);
    let breaker = Arc::new(Breaker::new());
    let now = tokio::time::Instant::now().into_std();
    for model in ["a", "b"] {
        breaker.record_failure_for_at(connection, model, 429, None, now);
    }
    let dispatcher = Dispatcher::with_shared_breaker(Arc::clone(&breaker));
    let error = dispatcher
        .run(&plan, |_| async { Ok(resp("never sent")) })
        .await
        .expect_err("nothing is eligible");
    assert_eq!(error.status(), 429, "{error:?}");
    assert_eq!(error.code(), Some("all_candidates_cooling_down"));
    assert!(
        error.to_string().contains("combo"),
        "the message names the model: {error}"
    );
    assert!(
        error.retry_after_secs().is_some_and(|secs| secs >= 29),
        "{error:?}"
    );

    let empty = Plan {
        model: "missing".into(),
        candidates: Vec::new(),
        stream: false,
        route: Vec::new(),
    };
    let error = dispatcher
        .run(&empty, |_| async { Ok(resp("never sent")) })
        .await
        .expect_err("empty plan");
    assert_eq!(error.status(), 404, "{error:?}");
}

#[tokio::test(start_paused = true)]
async fn a_request_waits_for_an_in_flight_probe() {
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a"]);
    let breaker = Arc::new(Breaker::with_policy(1, Duration::ZERO, 1));
    breaker.record_failure(connection, 500, None);
    let probe = breaker.claim(connection).expect("half-open probe");
    assert!(matches!(probe, ProbeTicket::Probe { .. }));
    let release = Arc::clone(&breaker);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        release.record_success_for_ticket(connection, "a", probe);
    });
    let dispatcher =
        Dispatcher::with_shared_breaker(Arc::clone(&breaker)).with_retry_policy(RetryPolicy {
            attempts: 0,
            budget: Some(Duration::from_secs(3)),
            ..RetryPolicy::default()
        });
    let started = tokio::time::Instant::now();
    let outcome = dispatcher
        .run(&plan, |_| async { Ok::<_, Error>(resp("a")) })
        .await
        .expect("waits for the probe instead of failing");
    assert_eq!(outcome.candidate.connection, connection);
    assert!(
        started.elapsed() >= Duration::from_millis(100),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn a_probe_still_in_flight_reports_a_short_retry() {
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a"]);
    let breaker = Arc::new(Breaker::with_policy(1, Duration::ZERO, 1));
    breaker.record_failure(connection, 500, None);
    let _probe = breaker.claim(connection).expect("half-open probe");
    let dispatcher =
        Dispatcher::with_shared_breaker(Arc::clone(&breaker)).with_retry_policy(RetryPolicy {
            attempts: 0,
            budget: Some(Duration::from_millis(300)),
            ..RetryPolicy::default()
        });
    let started = tokio::time::Instant::now();
    let error = dispatcher
        .run(&plan, |_| async { Ok::<_, Error>(resp("a")) })
        .await
        .expect_err("probe still held");
    assert_eq!(error.status(), 503, "{error:?}");
    assert_eq!(
        error.code(),
        Some("all_candidates_unavailable"),
        "{error:?}"
    );
    assert!(
        error.retry_after_secs().is_some_and(|secs| secs <= 2),
        "{error:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn a_short_cooldown_after_failover_is_waited_for() {
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let plan = Plan {
        model: "m".into(),
        candidates: vec![
            Candidate {
                provider: "p".into(),
                model: "m".into(),
                connection: first,
                priority: 0,
                dialect: rrouter_core::Dialect::OpenAiChat,
            },
            Candidate {
                provider: "p".into(),
                model: "m".into(),
                connection: second,
                priority: 1,
                dialect: rrouter_core::Dialect::OpenAiChat,
            },
        ],
        stream: false,
        route: Vec::new(),
    };
    let breaker = Arc::new(Breaker::new());
    breaker.record_failure_for_at(
        second,
        "m",
        429,
        Some(Duration::from_millis(400)),
        tokio::time::Instant::now().into_std(),
    );
    let dispatcher =
        Dispatcher::with_shared_breaker(Arc::clone(&breaker)).with_retry_policy(RetryPolicy {
            attempts: 0,
            budget: Some(Duration::from_secs(3)),
            ..RetryPolicy::default()
        });
    let sent: Arc<Mutex<Vec<Uuid>>> = Arc::default();
    let started = tokio::time::Instant::now();
    let outcome = dispatcher
        .run(&plan, |candidate| {
            let sent = Arc::clone(&sent);
            async move {
                sent.lock().unwrap().push(candidate.connection);
                if candidate.connection == first {
                    Err::<ChatResponse, Error>(upstream(503))
                } else {
                    Ok(resp("m"))
                }
            }
        })
        .await
        .expect("second answers once its cooldown ends");
    assert_eq!(outcome.candidate.connection, second);
    assert!(
        started.elapsed() >= Duration::from_millis(300),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(sent.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_streamed_probe_closes_the_breaker_when_the_stream_opens() {
    let breaker = Arc::new(Breaker::with_policy(1, Duration::from_millis(50), 1));
    let connection = Uuid::new_v4();
    let plan = plan_models(connection, &["a"]);
    breaker.record_failure(connection, 500, None);
    assert!(matches!(
        breaker.state(connection),
        BreakerState::Open { .. }
    ));
    let (_, stream, _) = Dispatcher::with_shared_breaker(Arc::clone(&breaker))
        .run_streaming(&plan, |_c| async {
            Ok(byte_stream(futures_util::stream::iter(vec![Ok(
                Bytes::from_static(b"data: x\n\n"),
            )])))
        })
        .await
        .expect("probe accepted");
    assert!(
        matches!(breaker.state(connection), BreakerState::Closed),
        "got {:?}",
        breaker.state(connection)
    );
    assert!(breaker.check(connection).is_none());
    drop(stream);
}
