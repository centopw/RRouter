use axum::body::Body;
use axum::http::{Request, StatusCode};
use rrouter_gateway::models_registry::SOURCE_UPSTREAM;
use rrouter_store::{LayoutDocument, LayoutGroup, LayoutItem, ModelRow};
use serde_json::{json, Value};
use std::time::Duration;
use tower::ServiceExt;

use super::{harness, start_mock, CAPABILITY_KEYS};

#[tokio::test]
async fn catalog_rows_have_nine_capabilities_and_are_sorted_newest_first() {
    let h = harness();
    h.connect("codex", "http://127.0.0.1:9").await;
    let data = h.models().await;
    assert!(!data.is_empty());

    for item in &data {
        let caps = item["capabilities"]
            .as_object()
            .expect("capabilities object");
        assert_eq!(caps.len(), 9, "{} has {caps:?}", item["ref"]);
        for key in CAPABILITY_KEYS {
            assert!(caps[key].is_boolean(), "{} lacks {key}", item["ref"]);
        }
    }

    let order: Vec<(String, String)> = data
        .iter()
        .map(|item| {
            (
                item["provider"].as_str().expect("provider").to_string(),
                item["id"].as_str().expect("id").to_string(),
            )
        })
        .collect();
    let newest: Vec<(String, String)> = vec![
        ("codex".into(), "gpt-6.3-astra".into()),
        ("codex".into(), "gpt-6.2-astra".into()),
        ("codex".into(), "gpt-6.2-sol".into()),
        ("codex".into(), "gpt-6.1-sol".into()),
        ("codex".into(), "gpt-6.1-terra".into()),
        ("codex".into(), "gpt-6-astra".into()),
        ("codex".into(), "gpt-6-luna".into()),
        ("codex".into(), "gpt-6-sol".into()),
        ("codex".into(), "gpt-5.6-luna".into()),
        ("codex".into(), "gpt-5.6-sol".into()),
        ("codex".into(), "gpt-5.6-terra".into()),
        ("codex".into(), "gpt-reserve".into()),
    ];
    assert_eq!(
        order, newest,
        "items must be grouped by provider, newest first"
    );

    let codex = h.item("codex/gpt-5.6-luna").await;
    assert_eq!(codex["source"], "catalog");
    assert_eq!(codex["provider"], "codex");
    assert_eq!(codex["id"], "gpt-5.6-luna");
    assert_eq!(codex["capabilities"]["tools"], true);
    assert_eq!(codex["capabilities"]["vision"], false);
    assert_eq!(codex["enabled"], true);
    assert_eq!(
        codex["available"], true,
        "a listing implies an active connection"
    );
    assert_eq!(codex["max_output"], 128_000);
}
#[tokio::test]
async fn shared_id_lists_one_v1_entry_per_provider() {
    let h = harness();
    for provider in ["openai", "github"] {
        h.connect(provider, "http://127.0.0.1:9").await;
        let (status, body) = h
            .post(
                "/api/models/custom",
                json!({"provider": provider, "id": "shared-model"}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    let (_, models) = h.get("/v1/models").await;
    let shared: Vec<&Value> = models["data"]
        .as_array()
        .expect("v1 data")
        .iter()
        .filter(|row| row["model"] == "shared-model")
        .collect();
    assert_eq!(shared.len(), 2, "one entry per provider: {models}");
    let mut owners: Vec<&str> = shared
        .iter()
        .map(|row| row["owned_by"].as_str().expect("owned_by"))
        .collect();
    owners.sort_unstable();
    assert_eq!(owners, vec!["github", "openai"]);
    let mut ids: Vec<&str> = shared
        .iter()
        .map(|row| row["id"].as_str().expect("id"))
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, vec!["gh/shared-model", "oai/shared-model"]);

    let (status, _) = h
        .send(
            "PUT",
            "/api/models/preference",
            json!({"model": "shared-model", "provider": "github"}),
        )
        .await;
    assert!(
        status.is_client_error(),
        "preference write answered {status}"
    );
}
#[tokio::test]
async fn v1_models_carry_limits_capabilities_and_native_metadata() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;
    let row = |model: &str, context: u32, max_output: u32, vision: bool, reasoning: bool| {
        let levels = if reasoning {
            json!(["low", "high"])
        } else {
            json!(["low"])
        };
        ModelRow {
            provider: "openai".into(),
            model: model.into(),
            display: Some(model.to_uppercase()),
            context: Some(context),
            max_output: Some(max_output),
            caps: json!({
                "vision": vision,
                "reasoning": reasoning,
                "tools": true,
                "native": {"thinkingFormat": "openai"},
                "effort": {"supported_levels": levels, "default_level": "high"},
                "api_capabilities": {"anthropic_messages": {"tool_update": "addition-only"}},
            }),
            cost: None,
            source: SOURCE_UPSTREAM.into(),
            updated_at: 0,
        }
    };
    h.state
        .store
        .upsert_model(&row("rich-flash", 1_048_576, 393_216, true, true))
        .await
        .expect("first model");
    h.state
        .store
        .upsert_model(&row("rich-pro", 200_000, 64_000, true, false))
        .await
        .expect("second model");
    h.state
        .store
        .upsert_alias("fast", "oai/rich-flash")
        .await
        .expect("alias");
    h.state
        .store
        .upsert_combo("mix", &["oai/rich-flash".into(), "oai/rich-pro".into()])
        .await
        .expect("combo");
    h.state
        .store
        .upsert_combo("partial", &["oai/rich-flash".into(), "missing/x".into()])
        .await
        .expect("partial combo");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let find = |id: &str| {
        body["data"]
            .as_array()
            .expect("data")
            .iter()
            .find(|model| model["id"] == id)
            .unwrap_or_else(|| panic!("{id} missing: {body}"))
    };

    let flash = find("oai/rich-flash");
    assert_eq!(flash["model"], "rich-flash");
    assert_eq!(flash["owned_by"], "openai");
    assert_eq!(flash["name"], "RICH-FLASH");
    assert_eq!(flash["context_window"], 1_048_576);
    assert_eq!(flash["context_length"], 1_048_576);
    assert_eq!(flash["max_output_tokens"], 393_216);
    assert_eq!(flash["max_completion_tokens"], 393_216);
    assert_eq!(flash["input_modalities"], json!(["text", "image"]));
    assert_eq!(flash["output_modalities"], json!(["text"]));
    assert_eq!(flash["capabilities"]["vision"], true);
    assert_eq!(flash["capabilities"]["reasoning"], true);
    assert_eq!(flash["capabilities"]["tools"], true);
    assert_eq!(flash["capabilities"]["contextWindow"], 1_048_576);
    assert_eq!(flash["capabilities"]["maxOutput"], 393_216);
    assert_eq!(flash["capabilities"]["thinkingFormat"], "openai");
    assert_eq!(flash["effort"]["default_level"], "high");
    assert_eq!(
        flash["reasoning"]["supported_efforts"],
        json!(["low", "high"])
    );
    assert_eq!(flash["reasoning"]["default_effort"], "high");
    assert_eq!(flash["reasoning"]["default_enabled"], true);
    assert_eq!(flash["reasoning"]["supports_max_tokens"], false);
    assert_eq!(
        flash["api_capabilities"]["anthropic_messages"]["tool_update"],
        "addition-only"
    );

    let alias = find("fast");
    assert_eq!(alias["owned_by"], "rrouter");
    assert_eq!(alias["context_length"], 1_048_576);
    assert_eq!(alias["capabilities"]["vision"], true);
    assert!(alias.get("name").is_none(), "an alias name is the id");

    let combo = find("mix");
    assert_eq!(combo["owned_by"], "rrouter");
    assert_eq!(combo["context_length"], 200_000, "smallest member window");
    assert_eq!(combo["max_completion_tokens"], 64_000);
    assert_eq!(combo["capabilities"]["vision"], true);
    assert_eq!(combo["capabilities"]["tools"], true);
    assert_eq!(combo["capabilities"]["reasoning"], false);
    assert!(
        combo.get("effort").is_none(),
        "members disagree on effort levels"
    );

    let partial = find("partial");
    assert!(
        partial.get("context_length").is_none(),
        "an unresolved member makes the combo limits unknown"
    );
}
#[tokio::test]
async fn free_form_group_name_is_a_routable_alias() {
    let h = harness();
    let mock = start_mock().await;
    h.connect("openai", &mock).await;
    let preset = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset lookup")
        .expect("seeded default");
    let layout = LayoutDocument {
        schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![LayoutGroup {
            id: "g-main".into(),
            name: "main".into(),
            slug: None,
            provider: None,
            visible: true,
            access: None,
        }],
        items: vec![LayoutItem {
            provider: "openai".into(),
            id: "gpt-4.1".into(),
            group: Some("g-main".into()),
            position: 0,
            visible: true,
            last_visible_position: None,
            hidden_at: None,
        }],
    };
    h.state
        .store
        .update_model_preset_layout(preset.id, preset.revision, &layout, "test")
        .await
        .expect("layout write");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listed = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|model| model["id"] == "main/oai/gpt-4.1")
        .unwrap_or_else(|| panic!("group-qualified id missing: {body}"));
    assert_eq!(listed["model"], "gpt-4.1");
    assert_eq!(listed["owned_by"], "openai");
    assert_eq!(listed["group"], "g-main");

    let (status, body) = h.get("/v1/models/main/oai/gpt-4.1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], "main/oai/gpt-4.1");
    assert_eq!(body["model"], "gpt-4.1");
    assert_eq!(body["owned_by"], "openai");

    let (status, body) = h
        .post(
            "/v1/chat/completions",
            json!({
                "model": "main/oai/gpt-4.1",
                "messages": [{"role": "user", "content": "ping"}],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["choices"][0]["message"]["content"], "pong");
}
#[tokio::test]
async fn group_access_scopes_discovery_lookup_and_routing() {
    let h = harness();
    let mock = start_mock().await;
    h.connect("openai", &mock).await;
    let (allowed_secret, allowed) = h
        .state
        .store
        .create_api_key(Some("group-allowed"))
        .await
        .expect("allowed key");
    let (denied_secret, _) = h
        .state
        .store
        .create_api_key(Some("group-denied"))
        .await
        .expect("denied key");
    let preset = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset lookup")
        .expect("seeded default");
    let layout = LayoutDocument {
        schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![LayoutGroup {
            id: "g-main".into(),
            name: "main".into(),
            slug: None,
            provider: None,
            visible: true,
            access: None,
        }],
        items: vec![LayoutItem {
            provider: "openai".into(),
            id: "gpt-4.1".into(),
            group: Some("g-main".into()),
            position: 0,
            visible: true,
            last_visible_position: None,
            hidden_at: None,
        }],
    };
    h.state
        .store
        .update_model_preset_layout(preset.id, preset.revision, &layout, "test")
        .await
        .expect("layout write");
    let (status, body) = h
        .send(
            "PUT",
            "/api/model-groups/g-main/access",
            json!({"keys": [allowed.id]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["group_id"], "g-main");
    assert_eq!(body["access"]["keys"], json!([allowed.id]));

    let listed = |body: &Value| {
        body["data"]
            .as_array()
            .expect("data")
            .iter()
            .any(|model| model["id"] == "main/oai/gpt-4.1")
    };
    let (_, anonymous) = h.get("/v1/models").await;
    assert!(!listed(&anonymous), "anonymous sees no restricted group");
    let (_, permitted) = h.get_as("/v1/models", &allowed_secret).await;
    assert!(listed(&permitted), "granted key sees the group");
    let (_, denied) = h.get_as("/v1/models", &denied_secret).await;
    assert!(!listed(&denied), "ungranted key sees no restricted group");

    assert_eq!(
        h.get("/v1/models/main/oai/gpt-4.1").await.0,
        StatusCode::NOT_FOUND
    );
    let (status, body) = h
        .get_as("/v1/models/main/oai/gpt-4.1", &allowed_secret)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], "main/oai/gpt-4.1");

    let chat = json!({
        "model": "main/oai/gpt-4.1",
        "messages": [{"role": "user", "content": "ping"}],
    });
    assert_eq!(
        h.post("/v1/chat/completions", chat.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        h.post_as("/v1/chat/completions", &denied_secret, chat.clone())
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, body) = h
        .post_as("/v1/chat/completions", &allowed_secret, chat)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["choices"][0]["message"]["content"], "pong");
}
#[tokio::test]
async fn v1_models_groups_follow_the_default_preset() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;
    h.connect("anthropic", "http://127.0.0.1:9").await;

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let groups = body["groups"].as_array().expect("groups");
    assert!(
        groups
            .iter()
            .any(|group| group["id"] == "provider:openai" && group["name"] == "OpenAI"),
        "implicit provider buckets are the default: {groups:?}"
    );
    let gpt = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|model| model["id"] == "oai/gpt-4.1" && model["owned_by"] == "openai")
        .expect("gpt-4.1");
    assert_eq!(gpt["group"], "provider:openai");

    let preset = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset lookup")
        .expect("seeded default");
    let layout = LayoutDocument {
        schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![
            LayoutGroup {
                id: "g-fast".into(),
                name: "Fast".into(),
                slug: None,
                provider: None,
                visible: true,
                access: None,
            },
            LayoutGroup {
                id: "provider:openai".into(),
                name: "OpenAI custom".into(),
                slug: None,
                provider: Some("openai".into()),
                visible: true,
                access: None,
            },
            LayoutGroup {
                id: "provider:anthropic".into(),
                name: "Anthropic custom".into(),
                slug: None,
                provider: Some("anthropic".into()),
                visible: true,
                access: None,
            },
        ],
        items: vec![
            LayoutItem {
                provider: "openai".into(),
                id: "gpt-4.1".into(),
                group: Some("g-fast".into()),
                position: 0,
                visible: true,
                last_visible_position: None,
                hidden_at: None,
            },
            LayoutItem {
                provider: "anthropic".into(),
                id: "claude-sonnet-4-5".into(),
                group: None,
                position: 1,
                visible: true,
                last_visible_position: None,
                hidden_at: None,
            },
        ],
    };
    h.state
        .store
        .update_model_preset_layout(preset.id, preset.revision, &layout, "test")
        .await
        .expect("layout write");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let groups = body["groups"].as_array().expect("groups");
    assert_eq!(groups[0]["id"], "g-fast");
    assert_eq!(
        groups[0]["name"], "fast",
        "a group name is stored canonical"
    );
    assert_eq!(groups[0]["slug"], "fast");
    assert_eq!(groups[0]["provider"], Value::Null);
    assert_eq!(groups[1]["id"], "provider:openai");
    assert_eq!(groups[1]["name"], "OpenAI custom");
    assert_eq!(groups[2]["id"], "provider:anthropic");

    let data = body["data"].as_array().expect("data");
    let gpt = data
        .iter()
        .find(|model| model["id"] == "fast/oai/gpt-4.1" && model["owned_by"] == "openai")
        .expect("gpt-4.1 after grouping");
    assert_eq!(gpt["group"], "g-fast");
    let claude = data
        .iter()
        .find(|model| model["id"] == "ant/claude-sonnet-4-5" && model["owned_by"] == "anthropic")
        .expect("claude after grouping");
    assert_eq!(claude["group"], "provider:anthropic");
    assert_eq!(
        data.first().map(|model| model["id"].clone()),
        Some(Value::String("fast/oai/gpt-4.1".into())),
        "the custom group is first: {body}"
    );
    assert!(
        data.iter().all(|model| model["group"].is_string()),
        "{body}"
    );

    let current = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset lookup")
        .expect("default");
    let mut stale = current.layout.clone();
    stale.groups.push(LayoutGroup {
        id: "provider:gone".into(),
        name: "Gone".into(),
        slug: None,
        provider: Some("gone".into()),
        visible: true,
        access: None,
    });
    stale.items.push(LayoutItem {
        provider: "gone".into(),
        id: "old-model".into(),
        group: None,
        position: 2,
        visible: true,
        last_visible_position: None,
        hidden_at: None,
    });
    h.state
        .store
        .update_model_preset_layout(current.id, current.revision, &stale, "test")
        .await
        .expect("stale layout write");
    let (_, body) = h.get("/v1/models").await;
    assert!(
        body["groups"]
            .as_array()
            .expect("groups")
            .iter()
            .all(|group| group["id"] != "provider:gone"),
        "a disconnected provider's bucket is not advertised: {body}"
    );
    assert!(
        body["data"]
            .as_array()
            .expect("data")
            .iter()
            .all(|model| model["id"] != "gone/old-model"),
        "a disconnected provider's stale model is not advertised: {body}"
    );

    let current = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset lookup")
        .expect("default");
    let hidden = LayoutDocument {
        schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![LayoutGroup {
            id: "g-hidden".into(),
            name: "Hidden".into(),
            slug: None,
            provider: None,
            visible: false,
            access: None,
        }],
        items: vec![
            LayoutItem {
                provider: "anthropic".into(),
                id: "claude-sonnet-4-5".into(),
                group: None,
                position: 0,
                visible: true,
                last_visible_position: None,
                hidden_at: None,
            },
            LayoutItem {
                provider: "openai".into(),
                id: "gpt-4.1".into(),
                group: None,
                position: 0,
                visible: false,
                last_visible_position: Some(1),
                hidden_at: Some(1),
            },
            LayoutItem {
                provider: "anthropic".into(),
                id: "claude-opus-4-1".into(),
                group: Some("g-hidden".into()),
                position: 1,
                visible: true,
                last_visible_position: None,
                hidden_at: None,
            },
        ],
    };
    h.state
        .store
        .update_model_preset_layout(current.id, current.revision, &hidden, "test")
        .await
        .expect("visibility layout write");
    let (_, body) = h.get("/v1/models").await;
    let data = body["data"].as_array().expect("data");
    assert!(
        data.iter().all(|model| model["id"] != "oai/gpt-4.1"),
        "a hidden item is omitted: {body}"
    );
    assert!(
        data.iter()
            .all(|model| model["id"] != "ant/claude-opus-4-1"),
        "a hidden group's models are omitted: {body}"
    );
    assert!(
        data.iter()
            .any(|model| model["id"] == "ant/claude-sonnet-4-5"),
        "a visible item remains listed: {body}"
    );
    assert!(
        body["groups"]
            .as_array()
            .expect("groups")
            .iter()
            .all(|group| group["id"] != "g-hidden"),
        "a hidden group is not advertised: {body}"
    );

    h.state
        .store
        .upsert_alias("fast", "openai/gpt-4.1")
        .await
        .expect("alias");
    h.state
        .store
        .upsert_combo("duo", &["openai/gpt-4.1".to_string()])
        .await
        .expect("combo");
    let (_, body) = h.get("/v1/models").await;
    let data = body["data"].as_array().expect("data");
    assert!(
        data.iter()
            .any(|model| model["id"] == "fast" && model["owned_by"] == "rrouter"),
        "alias is listed: {body}"
    );
    assert!(
        data.iter()
            .any(|model| model["id"] == "duo" && model["owned_by"] == "rrouter"),
        "combo is listed: {body}"
    );

    let current = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset lookup")
        .expect("default");
    let mut aliases_hidden = current.layout.clone();
    aliases_hidden.groups.push(LayoutGroup {
        id: "g-hidden-names".into(),
        name: "Hidden names".into(),
        slug: None,
        provider: None,
        visible: false,
        access: None,
    });
    aliases_hidden.items.extend([
        LayoutItem {
            provider: "rrouter".into(),
            id: "fast".into(),
            group: None,
            position: 1,
            visible: false,
            last_visible_position: Some(2),
            hidden_at: Some(1),
        },
        LayoutItem {
            provider: "rrouter".into(),
            id: "duo".into(),
            group: Some("g-hidden-names".into()),
            position: 2,
            visible: true,
            last_visible_position: None,
            hidden_at: None,
        },
    ]);
    h.state
        .store
        .update_model_preset_layout(current.id, current.revision, &aliases_hidden, "test")
        .await
        .expect("alias layout write");
    let (_, body) = h.get("/v1/models").await;
    let data = body["data"].as_array().expect("data");
    assert!(
        data.iter().all(|model| model["id"] != "fast"),
        "hidden alias is omitted: {body}"
    );
    assert!(
        data.iter().all(|model| model["id"] != "duo"),
        "combo in a hidden group is omitted: {body}"
    );
}
#[tokio::test]
async fn v1_models_omits_disabled_models_and_keeps_preferred_ownership() {
    let h = harness();
    for provider in ["openai", "github"] {
        h.connect(provider, "http://127.0.0.1:9").await;
        let (status, body) = h
            .post(
                "/api/models/custom",
                json!({"provider": provider, "id": "shared-id"}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    h.send(
        "PUT",
        "/api/models/preference",
        json!({"model": "shared-id", "provider": "github"}),
    )
    .await;

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let shared = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|row| row["id"] == "gh/shared-id")
        .expect("enabled shared id");
    assert_eq!(shared["owned_by"], "github", "preference still wins");

    let (status, body) = h.send("PUT", "/api/disabled/shared-id", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, body) = h.get("/v1/models").await;
    assert!(
        !body["data"]
            .as_array()
            .expect("data")
            .iter()
            .any(|row| row["id"]
                .as_str()
                .is_some_and(|id| id.ends_with("/shared-id"))),
        "a disabled model is not advertised: {body}"
    );

    let (status, _) = h
        .send("PUT", "/api/disabled/shared-id/enable", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, body) = h.get("/v1/models").await;
    let shared = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|row| row["id"] == "gh/shared-id")
        .expect("re-enabled id returns");
    assert_eq!(shared["owned_by"], "github");

    h.state
        .store
        .set_connection_active(
            h.state
                .store
                .list_connections(Some("github"))
                .await
                .expect("connections")[0]
                .id,
            false,
        )
        .await
        .expect("disable connection");
    let (_, body) = h.get("/v1/models").await;
    let shared = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|row| row["id"] == "oai/shared-id")
        .expect("one enabled provider still lists the id");
    assert_eq!(shared["owned_by"], "openai");
}
#[tokio::test]
async fn models_count_matches_registry_list_across_states() {
    let h = harness();

    let (status, count_body) = h.get("/api/models/count").await;
    assert_eq!(status, StatusCode::OK, "{count_body}");
    let (list_status, list_body) = h.get("/api/models").await;
    assert_eq!(list_status, StatusCode::OK, "{list_body}");
    assert_eq!(count_body["count"], 0);
    assert_eq!(
        count_body["count"].as_u64(),
        Some(list_body["data"].as_array().expect("data").len() as u64)
    );

    h.state
        .store
        .upsert_model(&ModelRow {
            provider: "openai".into(),
            model: "synced-only-model".into(),
            display: Some("Synced Only".into()),
            context: Some(128_000),
            max_output: Some(4_096),
            caps: json!({}),
            cost: None,
            source: "synced".into(),
            updated_at: 0,
        })
        .await
        .expect("synced row");

    let (status, count_body) = h.get("/api/models/count").await;
    assert_eq!(status, StatusCode::OK, "{count_body}");
    let (list_status, list_body) = h.get("/api/models").await;
    assert_eq!(list_status, StatusCode::OK, "{list_body}");
    assert_eq!(count_body["count"], 0);
    assert_eq!(
        count_body["count"].as_u64(),
        Some(list_body["data"].as_array().expect("data").len() as u64)
    );

    let mock = start_mock().await;
    let openai_conn = h.connect("openai", &mock).await;

    let (status, count_body) = h.get("/api/models/count").await;
    assert_eq!(status, StatusCode::OK, "{count_body}");
    let (list_status, list_body) = h.get("/api/models").await;
    assert_eq!(list_status, StatusCode::OK, "{list_body}");
    let connected_len = list_body["data"].as_array().expect("data").len() as u64;
    assert!(connected_len > 0);
    assert_eq!(count_body["count"].as_u64(), Some(connected_len));

    h.state
        .store
        .upsert_model(&ModelRow {
            provider: "openai".into(),
            model: "custom-model-1".into(),
            display: Some("Custom 1".into()),
            context: Some(64_000),
            max_output: Some(8_192),
            caps: json!({}),
            cost: None,
            source: "custom".into(),
            updated_at: 0,
        })
        .await
        .expect("custom row");
    h.state
        .store
        .upsert_model(&ModelRow {
            provider: "unknown-provider".into(),
            model: "ignored-upstream".into(),
            display: None,
            context: None,
            max_output: None,
            caps: json!({}),
            cost: None,
            source: SOURCE_UPSTREAM.into(),
            updated_at: 0,
        })
        .await
        .expect("unknown upstream row");

    let (status, count_body) = h.get("/api/models/count").await;
    assert_eq!(status, StatusCode::OK, "{count_body}");
    let (list_status, list_body) = h.get("/api/models").await;
    assert_eq!(list_status, StatusCode::OK, "{list_body}");
    let with_custom_len = list_body["data"].as_array().expect("data").len() as u64;
    assert_eq!(with_custom_len, connected_len + 1);
    assert_eq!(count_body["count"].as_u64(), Some(with_custom_len));

    h.state
        .store
        .set_disabled("custom-model-1", true)
        .await
        .expect("disable");
    let (status, count_body) = h.get("/api/models/count").await;
    assert_eq!(status, StatusCode::OK, "{count_body}");
    let (list_status, list_body) = h.get("/api/models").await;
    assert_eq!(list_status, StatusCode::OK, "{list_body}");
    assert_eq!(
        count_body["count"].as_u64(),
        Some(list_body["data"].as_array().expect("data").len() as u64)
    );

    let conn_id = uuid::Uuid::parse_str(&openai_conn).expect("uuid");
    h.state
        .store
        .set_connection_active(conn_id, false)
        .await
        .expect("pause");
    let (status, count_body) = h.get("/api/models/count").await;
    assert_eq!(status, StatusCode::OK, "{count_body}");
    assert_eq!(count_body["count"], 0);
}
#[tokio::test]
async fn models_count_allows_non_admin_readers() {
    let h = harness();
    let mock = start_mock().await;
    h.connect("openai", &mock).await;

    let setup_code = h.state.auth.code().expect("setup code");
    let setup_req = Request::builder()
        .method("POST")
        .uri("/api/auth/setup")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "setup_code": setup_code,
                "name": "Owner",
                "email": "owner@example.com",
                "password": "correct horse battery",
            })
            .to_string(),
        ))
        .expect("setup req");
    let setup_res = h.router.clone().oneshot(setup_req).await.expect("setup");
    assert_eq!(setup_res.status(), StatusCode::CREATED);
    let owner_cookie = setup_res
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.split(';').next())
        .expect("owner cookie")
        .to_string();

    let invite_req = Request::builder()
        .method("POST")
        .uri("/api/users/invites")
        .header("content-type", "application/json")
        .header("cookie", &owner_cookie)
        .header("x-rrouter-csrf", "1")
        .body(Body::from(
            json!({"email": "member@example.com", "role": "member"}).to_string(),
        ))
        .expect("invite req");
    let (invite_status, invite_body) = h.call(invite_req).await;
    assert_eq!(invite_status, StatusCode::CREATED, "{invite_body}");
    let token = invite_body["token"].as_str().expect("token");

    let signup_req = Request::builder()
        .method("POST")
        .uri("/api/auth/signup")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "token": token,
                "name": "Member",
                "password": "another long password",
            })
            .to_string(),
        ))
        .expect("signup req");
    let signup_res = h.router.clone().oneshot(signup_req).await.expect("signup");
    assert_eq!(signup_res.status(), StatusCode::CREATED);
    let member_cookie = signup_res
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.split(';').next())
        .expect("member cookie")
        .to_string();

    let system_req = Request::builder()
        .method("GET")
        .uri("/api/system")
        .header("cookie", &member_cookie)
        .body(Body::empty())
        .expect("system req");
    let (system_status, _) = h.call(system_req).await;
    assert_eq!(system_status, StatusCode::FORBIDDEN);

    let count_req = Request::builder()
        .method("GET")
        .uri("/api/models/count")
        .header("cookie", &member_cookie)
        .body(Body::empty())
        .expect("count req");
    let (count_status, count_body) = h.call(count_req).await;
    assert_eq!(count_status, StatusCode::OK, "{count_body}");
    assert!(count_body["count"].as_u64().expect("count") > 0);
}
#[tokio::test]
async fn registry_list_benchmark_large_layout_and_count_payload() {
    let h = harness();
    let mock = start_mock().await;
    let (status, created) = h
        .post(
            "/api/models/providers",
            json!({
                "name": "Bench Provider",
                "code": "bench",
                "base_url": mock,
                "dialect": "openai",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let provider_id = created["id"].as_str().expect("provider id").to_string();
    h.connect(&provider_id, &mock).await;

    for idx in 0..500usize {
        h.state
            .store
            .upsert_model(&ModelRow {
                provider: provider_id.clone(),
                model: format!("bench-model-{idx:04}"),
                display: Some(format!("Bench Model {idx}")),
                context: Some(128_000),
                max_output: Some(16_384),
                caps: json!({"vision": true, "tools": true}),
                cost: Some(json!({"input": 1.0, "output": 2.0})),
                source: "custom".into(),
                updated_at: 0,
            })
            .await
            .expect("upsert bench model");
    }

    let preset = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset lookup")
        .expect("default preset");

    let mut groups = Vec::with_capacity(200);
    for g in 0..200usize {
        let is_free = g % 2 == 0;
        let id = if is_free {
            format!("g-{g:03}")
        } else {
            format!("provider:other-provider-{g}")
        };
        groups.push(LayoutGroup {
            id,
            name: format!("Group {g}"),
            slug: if is_free {
                Some(format!("group-{g:03}"))
            } else {
                None
            },
            provider: if is_free {
                None
            } else {
                Some(format!("other-provider-{g}"))
            },
            visible: true,
            access: None,
        });
    }

    let mut items = Vec::with_capacity(5_000);
    for i in 0..5_000usize {
        let (prov, model_id, group) = if i >= 4_500 {
            let model_idx = i - 4_500;
            let group_idx = (model_idx * 2) % 200;
            (
                provider_id.clone(),
                format!("bench-model-{model_idx:04}"),
                Some(format!("g-{group_idx:03}")),
            )
        } else {
            let g = i % 200;
            if g % 2 == 0 {
                (
                    format!("decoy-provider-{}", i % 20),
                    format!("decoy-model-{i:04}"),
                    Some(format!("g-{g:03}")),
                )
            } else {
                (
                    format!("other-provider-{g}"),
                    format!("decoy-model-{i:04}"),
                    Some(format!("provider:other-provider-{g}")),
                )
            }
        };
        items.push(LayoutItem {
            provider: prov,
            id: model_id,
            group,
            position: i as u32,
            visible: true,
            last_visible_position: None,
            hidden_at: None,
        });
    }

    let layout = LayoutDocument {
        schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups,
        items,
    };
    h.state
        .store
        .update_model_preset_layout(preset.id, preset.revision, &layout, "bench")
        .await
        .expect("layout write");

    let (list_status, list_bytes, list_body) =
        tokio::time::timeout(Duration::from_secs(5), h.get_with_bytes("/api/models"))
            .await
            .expect("the model list answers within its bound");
    assert_eq!(list_status, StatusCode::OK);
    let listed = list_body["data"].as_array().expect("data");
    assert_eq!(listed.len(), 500);
    assert!(listed.iter().all(|item| {
        item["reference"]
            .as_str()
            .is_some_and(|r| r.starts_with("group-") && r.contains("/bench/bench-model-"))
    }));

    let (count_status, count_bytes, count_body) = tokio::time::timeout(
        Duration::from_secs(5),
        h.get_with_bytes("/api/models/count"),
    )
    .await
    .expect("the model count answers within its bound");
    assert_eq!(count_status, StatusCode::OK);
    assert_eq!(count_body["count"], 500);
    assert!(count_bytes < list_bytes);

    eprintln!(
        "BENCHMARK models=500 items=5000 groups=200 list_bytes={} count_bytes={}",
        list_bytes, count_bytes
    );
}
