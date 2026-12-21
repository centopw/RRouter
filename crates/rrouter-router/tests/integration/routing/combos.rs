use super::conn;
use rrouter_router::{Catalog, PlanRequest, Planner, RouteStep, Strategy};
use rrouter_store::{LayoutDocument, LayoutGroup, LayoutItem, Store, LAYOUT_SCHEMA_VERSION};
use uuid::Uuid;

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
