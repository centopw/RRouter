use axum::http::StatusCode;
use rrouter_store::{LayoutDocument, LayoutGroup, LayoutItem};
use serde_json::json;

use super::{harness, start_mock};

#[tokio::test]
async fn key_default_group_crud_and_admit_enforcement() {
    let h = harness();
    let mock = start_mock().await;
    h.connect("openai", &mock).await;
    let preset = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset")
        .expect("default");

    let (allowed_secret, allowed_key) = h
        .state
        .store
        .create_api_key(Some("allowed"))
        .await
        .expect("allowed key");
    let (denied_secret, denied_key) = h
        .state
        .store
        .create_api_key(Some("denied"))
        .await
        .expect("denied key");

    let layout = LayoutDocument {
        schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![LayoutGroup {
            id: "g-main".into(),
            name: "Main Pool".into(),
            slug: None,
            provider: None,
            visible: true,
            access: Some(rrouter_store::GroupAccess {
                keys: vec![allowed_key.id],
                ..Default::default()
            }),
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
        .expect("save layout");

    let (status, created) = h
        .post(
            "/api/keys",
            json!({ "name": "with-group", "default_group": "Main Pool" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["default_group"], "main-pool");
    let created_id = created["id"].as_str().expect("id");

    let (status, bad) = h
        .post(
            "/api/keys",
            json!({ "name": "bad-group", "default_group": "nonexistent" }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");

    let (status, patched) = h
        .patch(
            &format!("/api/keys/{created_id}"),
            json!({ "default_group": null }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert!(patched["default_group"].is_null(), "{patched}");

    for id in [allowed_key.id, denied_key.id] {
        let (status, body) = h
            .patch(
                &format!("/api/keys/{id}"),
                json!({ "default_group": "main-pool" }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["default_group"], "main-pool");
    }

    let (status, ok_body) = h
        .post_as(
            "/v1/chat/completions",
            &allowed_secret,
            json!({
                "model": "gpt-4.1",
                "messages": [{"role": "user", "content": "ping"}],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{ok_body}");

    let (status, denied_body) = h
        .post_as(
            "/v1/chat/completions",
            &denied_secret,
            json!({
                "model": "gpt-4.1",
                "messages": [{"role": "user", "content": "ping"}],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied_body}");
}

#[tokio::test]
async fn a_combo_answers_to_its_group_prefix_and_its_bare_name() {
    let h = harness();
    let mock = start_mock().await;
    h.connect("openai", &mock).await;
    let (status, combo) = h
        .post(
            "/api/combos",
            json!({ "name": "quick", "models": ["openai/gpt-4.1"] }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{combo}");
    assert_eq!(combo["reference"], "quick");

    let preset = h
        .state
        .store
        .default_model_preset()
        .await
        .expect("preset")
        .expect("default");
    let group = |id: &str, name: &str| LayoutGroup {
        id: id.into(),
        name: name.into(),
        slug: Some(name.into()),
        provider: None,
        visible: true,
        access: None,
    };
    let layout = LayoutDocument {
        schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
        auto_include_new: true,
        groups: vec![group("g-main", "main"), group("g-other", "other")],
        items: vec![LayoutItem {
            provider: "rrouter".into(),
            id: "quick".into(),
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
        .expect("save layout");

    let (_, combos) = h.get("/api/combos").await;
    assert_eq!(combos["data"][0]["reference"], "main/quick", "{combos}");

    for (sent, routed) in [
        ("main/quick", "quick"),
        ("quick", "quick"),
        ("other/quick", "other/quick"),
        ("main/unknown", "main/unknown"),
    ] {
        let mapped = h.state.mapped_model(None, sent).await.expect("mapped");
        assert_eq!(mapped, routed);
    }
    for model in ["main/quick", "quick"] {
        let (status, body) = h
            .post(
                "/v1/chat/completions",
                json!({ "model": model, "messages": [{"role": "user", "content": "ping"}] }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{model}: {body}");
    }
    let (status, body) = h.get("/v1/models/main/quick").await;
    assert_eq!(status, StatusCode::OK, "{body}");
}
