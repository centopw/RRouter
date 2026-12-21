use axum::http::StatusCode;
use rrouter_store::ModelRow;
use serde_json::{json, Value};

use super::harness;

#[tokio::test]
async fn custom_row_wins_over_a_catalog_id_of_the_same_provider() {
    let h = harness();
    h.connect("codex", "http://127.0.0.1:9").await;
    let (status, body) = h
        .post(
            "/api/models/custom",
            json!({
                "provider": "codex",
                "id": "gpt-5",
                "display": "My Own GPT",
                "context": 999_999,
                "max_output": 4_096,
                "capabilities": {"vision": true},
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["source"], "custom");

    let item = h.item("codex/gpt-5").await;
    assert_eq!(item["source"], "custom");
    assert_eq!(item["display"], "My Own GPT");
    assert_eq!(item["context"], 999_999);
    assert_eq!(item["max_output"], 4_096);
    assert_eq!(item["capabilities"]["vision"], true);
    assert_eq!(item["capabilities"]["tools"], true);
    assert_eq!(item["capabilities"]["pdf"], false);
    assert_eq!(
        h.models()
            .await
            .iter()
            .filter(|i| i["ref"] == "codex/gpt-5")
            .count(),
        1,
        "a custom row must not duplicate the catalog entry"
    );
}
#[tokio::test]
async fn custom_post_delete_round_trip() {
    let h = harness();
    let (status, body) = h
        .post(
            "/api/models/custom",
            json!({
                "provider": "openai",
                "id": "my-model",
                "display": "My Model",
                "context": 128_000,
                "max_output": 8_000,
                "capabilities": {"tools": true, "vision": true, "search": true},
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ref"], "openai/my-model");
    assert_eq!(body["provider"], "openai");
    assert_eq!(body["id"], "my-model");
    assert_eq!(body["display"], "My Model");
    assert_eq!(body["context"], 128_000);
    assert_eq!(body["max_output"], 8_000);
    assert_eq!(body["source"], "custom");
    assert_eq!(body["capabilities"].as_object().expect("caps").len(), 9);
    assert_eq!(body["capabilities"]["vision"], true);
    assert_eq!(body["capabilities"]["search"], true);
    assert_eq!(body["capabilities"]["pdf"], false);

    let (status, body) = h
        .delete("/api/models/custom?provider=openai&id=my-model")
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted"], true);
    assert!(h
        .models()
        .await
        .iter()
        .all(|item| item["ref"] != "openai/my-model"));

    let (status, body) = h
        .delete("/api/models/custom?provider=openai&id=my-model")
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body["error"]["code"].is_string(), "{body}");
    assert!(body["error"]["message"].is_string(), "{body}");
    assert!(body["error"]["type"].is_string(), "{body}");
}
#[tokio::test]
async fn deleting_a_non_custom_row_is_a_404() {
    let h = harness();
    h.state
        .store
        .upsert_model(&ModelRow {
            provider: "openai".into(),
            model: "synced-only".into(),
            display: None,
            context: None,
            max_output: None,
            caps: json!({}),
            cost: None,
            source: "synced".into(),
            updated_at: 0,
        })
        .await
        .expect("row");
    let (status, _) = h
        .delete("/api/models/custom?provider=openai&id=synced-only")
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        !h.models()
            .await
            .iter()
            .any(|item| item["ref"] == "openai/synced-only"),
        "a synced row must not add a model to the registry"
    );
}
#[tokio::test]
async fn disabled_models_flips_enabled_to_false() {
    let h = harness();
    h.connect("codex", "http://127.0.0.1:9").await;
    h.connect("openai", "http://127.0.0.1:9").await;
    for provider in ["codex", "openai"] {
        let (status, body) = h
            .post(
                "/api/models/custom",
                json!({"provider": provider, "id": "shared-id", "display": "Shared"}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(h.item("codex/shared-id").await["enabled"], true);
    assert_eq!(h.item("openai/shared-id").await["enabled"], true);

    let (status, body) = h.send("PUT", "/api/disabled/shared-id", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(h.item("codex/shared-id").await["enabled"], false);
    assert_eq!(h.item("openai/shared-id").await["enabled"], false);

    let (status, _) = h
        .send("PUT", "/api/disabled/shared-id/enable", Value::Null)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(h.item("codex/shared-id").await["enabled"], true);
}
#[tokio::test]
async fn registry_lists_nothing_until_a_provider_is_connected() {
    let h = harness();
    assert!(h.models().await.is_empty(), "no connection means no models");

    h.state
        .store
        .upsert_model(&ModelRow {
            provider: "openai".into(),
            model: "gpt-4.1".into(),
            display: Some("GPT-4.1".into()),
            context: Some(400_000),
            max_output: Some(32_768),
            caps: json!({"vision": true}),
            cost: Some(json!({"input": 2.0, "output": 8.0})),
            source: "synced".into(),
            updated_at: 0,
        })
        .await
        .expect("synced row");
    assert!(
        h.models().await.is_empty(),
        "a synced row must not list a model"
    );

    h.connect("openai", "http://127.0.0.1:9").await;
    let item = h.item("openai/gpt-4.1").await;
    assert_eq!(item["source"], "catalog", "the catalog is why it exists");
    assert_eq!(item["context"], 400_000);
    assert_eq!(item["max_output"], 32_768);
    assert_eq!(item["capabilities"]["vision"], true);
    assert_eq!(item["cost"]["input"], 2.0);
    assert_eq!(item["cost"]["output"], 8.0);
}
#[tokio::test]
async fn custom_row_is_hidden_until_its_provider_is_connected() {
    let h = harness();
    let (status, body) = h
        .post(
            "/api/models/custom",
            json!({"provider": "openai", "id": "internal-model", "context": 8_000}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ref"], "openai/internal-model");
    assert_eq!(body["available"], false);
    assert!(!h
        .models()
        .await
        .iter()
        .any(|i| i["ref"] == "openai/internal-model"));

    h.connect("openai", "http://127.0.0.1:9").await;
    assert!(h
        .models()
        .await
        .iter()
        .any(|i| i["ref"] == "openai/internal-model"));
}
