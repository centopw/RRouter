use super::conn;
use rrouter_core::Error;
use rrouter_router::{Catalog, PlanRequest, Planner, Strategy};
use rrouter_store::{LayoutDocument, LayoutGroup, LayoutItem, Store, LAYOUT_SCHEMA_VERSION};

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
