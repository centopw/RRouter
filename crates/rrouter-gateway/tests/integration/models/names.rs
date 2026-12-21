use axum::http::StatusCode;
use rrouter_store::{LayoutDocument, LayoutGroup, LayoutItem};
use serde_json::{json, Value};

use super::{harness, start_mock};

#[tokio::test]
async fn alias_and_combo_cannot_claim_one_name() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;

    let (status, body) = h
        .post(
            "/api/aliases",
            json!({"alias": "taken", "target": "openai/gpt-4.1"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = h
        .post(
            "/api/combos",
            json!({"name": "taken", "models": ["openai/gpt-4.1"]}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("alias"), "owner named in {body}");

    let (status, body) = h
        .post(
            "/api/combos",
            json!({"name": "owned", "models": ["openai/gpt-4.1"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = h
        .send(
            "PUT",
            "/api/aliases",
            json!({"alias": "owned", "target": "openai/gpt-4.1"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("combo"), "owner named in {body}");

    let (status, body) = h
        .post(
            "/api/combos",
            json!({"name": "owned", "models": ["openai/gpt-4.2"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["models"], json!(["openai/gpt-4.2"]), "{body}");
    let (status, body) = h
        .send(
            "PUT",
            "/api/aliases",
            json!({"alias": "taken", "target": "openai/gpt-4.2"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["target"], "openai/gpt-4.2");
}
#[tokio::test]
async fn names_are_stored_canonically_and_mixed_case_calls_still_resolve() {
    let mock = start_mock().await;
    let h = harness();
    h.connect("openai", &mock).await;

    let (status, body) = h
        .post(
            "/api/combos",
            json!({"name": "  Main Combo ", "models": ["openai/gpt-4.1"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], json!("main-combo"));

    let (status, body) = h
        .send(
            "PUT",
            "/api/aliases",
            json!({"alias": "MAIN COMBO", "target": "openai/gpt-4.1"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, body) = h.get("/api/combos").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let names: Vec<&str> = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .filter_map(|combo| combo["name"].as_str())
        .collect();
    assert_eq!(names, vec!["main-combo"]);

    let (status, body) = h
        .post(
            "/api/models/custom",
            json!({"provider": "openai", "id": "My Model"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], json!("my-model"));
}
#[tokio::test]
async fn colliding_alias_and_combo_list_once_and_the_combo_still_routes() {
    let mock = start_mock().await;
    let h = harness();
    h.connect("openai", &mock).await;
    h.state
        .store
        .upsert_alias("dual", "openai/alpha")
        .await
        .expect("alias");
    h.state
        .store
        .upsert_combo("dual", &["openai/alpha".into()])
        .await
        .expect("combo");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let entries: Vec<&Value> = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .filter(|model| model["id"] == "dual")
        .collect();
    assert_eq!(entries.len(), 1, "one entry for one name: {body}");
    assert_eq!(entries[0]["owned_by"], "rrouter");
    assert!(
        entries[0].get("members").is_none(),
        "the alias entry, not the combo: {body}"
    );

    let (status, body) = h.get("/v1/models/dual").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["owned_by"], "rrouter");
    assert!(body.get("members").is_none(), "{body}");

    let (status, body) = h
        .post(
            "/v1/chat/completions",
            json!({"model": "combo:dual", "messages": [{"role": "user", "content": "ping"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["choices"][0]["message"]["content"], "pong", "{body}");
}
#[tokio::test]
async fn stable_group_slug_reference_also_matches_and_normalization() {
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
    let rrouter_store::PresetUpdateOutcome::Updated(saved) = h
        .state
        .store
        .update_model_preset_layout(preset.id, preset.revision, &layout, "test")
        .await
        .expect("save")
    else {
        panic!("expected updated");
    };
    assert_eq!(saved.layout.groups[0].slug.as_deref(), Some("main"));

    let mut renamed = saved.layout.clone();
    renamed.groups[0].name = "Primary".into();
    h.state
        .store
        .update_model_preset_layout(preset.id, saved.revision, &renamed, "test")
        .await
        .expect("rename");

    let (status, body) = h.get("/api/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body["data"].as_array().expect("data");
    let grouped = rows
        .iter()
        .find(|row| row["provider"] == "openai" && row["id"] == "gpt-4.1")
        .expect("grouped gpt-4.1");
    assert_eq!(grouped["ref"], "openai/gpt-4.1");
    assert_eq!(grouped["reference"], "main/oai/gpt-4.1");
    let also: Vec<&str> = grouped["also_matches"]
        .as_array()
        .expect("also_matches")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(also.contains(&"main/openai/gpt-4.1"), "{also:?}");
    assert!(also.contains(&"primary/oai/gpt-4.1"), "{also:?}");
    assert!(also.contains(&"oai/gpt-4.1"), "{also:?}");
    assert!(also.contains(&"openai/gpt-4.1"), "{also:?}");
    assert!(also.contains(&"gpt-4.1"), "{also:?}");
    assert!(!also.contains(&"main/oai/gpt-4.1"), "{also:?}");

    let ungrouped = rows
        .iter()
        .find(|row| row["provider"] == "openai" && row["id"] == "gpt-4.1-mini")
        .expect("ungrouped gpt-4.1-mini");
    assert_eq!(ungrouped["ref"], "openai/gpt-4.1-mini");
    assert_eq!(ungrouped["reference"], "openai/gpt-4.1-mini");
    let ungrouped_also: Vec<&str> = ungrouped["also_matches"]
        .as_array()
        .expect("also_matches")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        ungrouped_also.contains(&"oai/gpt-4.1-mini"),
        "{ungrouped_also:?}"
    );
    assert!(
        ungrouped_also.contains(&"gpt-4.1-mini"),
        "{ungrouped_also:?}"
    );

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let group_entry = body["groups"]
        .as_array()
        .expect("groups")
        .iter()
        .find(|g| g["id"] == "g-main")
        .expect("g-main");
    assert_eq!(
        group_entry["name"], "primary",
        "the rename is stored canonical"
    );
    assert_eq!(group_entry["slug"], "main");
    assert!(
        body["data"]
            .as_array()
            .expect("data")
            .iter()
            .any(|m| m["id"] == "main/oai/gpt-4.1"),
        "v1/models uses stable slug: {body}"
    );

    for path in [
        "/v1/models/main/oai/gpt-4.1",
        "/v1/models/Primary/oai/gpt-4.1",
    ] {
        let (status, body) = h.get(path).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert_eq!(body["id"], "main/oai/gpt-4.1");
    }

    let (status, body) = h
        .post(
            "/v1/chat/completions",
            json!({
                "model": "Primary/openai/gpt-4.1",
                "messages": [{"role": "user", "content": "ping"}],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let events = crate::support::settle(
        "the usage row for the request",
        || async {
            h.state
                .store
                .recent_usage(&rrouter_store::UsageQuery {
                    limit: 10,
                    ..Default::default()
                })
                .await
                .expect("usage")
        },
        |events| !events.is_empty(),
    )
    .await;
    let latest = events.first().expect("usage row");
    assert_eq!(
        latest.requested_model.as_deref(),
        Some("primary/openai/gpt-4.1"),
        "usage requested_model is the client's string in stored (canonical) spelling"
    );
    assert_eq!(
        latest.model, "main/oai/gpt-4.1",
        "routing model is normalized to canonical slug/code/id"
    );
}
