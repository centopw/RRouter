use axum::http::StatusCode;
use rrouter_auth::Credentials;
use rrouter_gateway::routes::catalog::providers::migrate_legacy_custom_endpoints;
use rrouter_store::{FreeModel, ModelRow};
use serde_json::json;

use super::Harness;
use super::{harness, start_mock};

fn legacy_model_row(provider: &str, model: &str, source: &str) -> ModelRow {
    ModelRow {
        provider: provider.to_string(),
        model: model.to_string(),
        display: None,
        context: None,
        max_output: None,
        caps: json!({}),
        cost: None,
        source: source.to_string(),
        updated_at: 0,
    }
}

async fn legacy_endpoint(
    h: &Harness,
    protocol: &str,
    name: &str,
    base_url: &str,
) -> rrouter_store::Connection {
    h.state
        .store
        .create_connection(
            protocol,
            "api_key",
            Credentials {
                api_key: Some(format!("sk-{name}")),
                base_url_override: Some(base_url.to_string()),
                ..Credentials::default()
            },
            Some(name),
        )
        .await
        .expect("legacy connection")
}
#[tokio::test]
async fn legacy_named_endpoint_moves_onto_a_custom_provider() {
    let h = harness();
    h.state.reload_providers().await.expect("catalog");
    let free = legacy_endpoint(&h, "openai", "freellm", "https://freellm.example/v1/").await;

    for (model, source) in [
        ("endpoint-model", "custom"),
        ("discovered-model", "upstream"),
        ("gpt-4.1", "synced"),
    ] {
        h.state
            .store
            .upsert_model(&legacy_model_row("openai", model, source))
            .await
            .expect("model row");
    }
    h.state
        .store
        .upsert_free_model(&FreeModel {
            provider: "openai".into(),
            model: "free-model".into(),
            free: true,
            price: None,
            source: "provider-list".into(),
            connection_id: Some(free.id),
            discovered_at: 1,
        })
        .await
        .expect("free row");

    let report = migrate_legacy_custom_endpoints(&h.state)
        .await
        .expect("migration");
    assert_eq!(
        (report.migrated, report.skipped),
        (1, 0),
        "one endpoint moves, nothing is skipped: {report:?}"
    );

    let profile = h
        .state
        .store
        .provider_profile("freellm")
        .await
        .expect("profile read")
        .expect("freellm provider");
    assert_eq!(profile.code, "freellm");
    assert_eq!(profile.display.as_deref(), Some("freellm"));
    assert_eq!(profile.dialect.as_deref(), Some("openai"));
    assert_eq!(
        profile.base_url.as_deref(),
        Some("https://freellm.example/v1"),
        "the trailing slash is normalized away, like the create route does"
    );
    assert!(h.state.provider_is_custom("freellm"));
    assert_eq!(h.state.provider_code("freellm"), "freellm");

    let moved = h
        .state
        .store
        .get_connection(free.id)
        .await
        .expect("connection read")
        .expect("connection survives");
    assert_eq!(
        moved.provider, "freellm",
        "the account now points at its own provider"
    );
    assert_eq!(
        moved.credentials.base_url_override.as_deref(),
        Some("https://freellm.example/v1/"),
        "the account keeps the address dispatch actually uses"
    );

    let models = h.state.store.list_models().await.expect("models");
    let owner = |provider: &str, model: &str| {
        models
            .iter()
            .any(|row| row.provider == provider && row.model == model)
    };
    assert!(owner("freellm", "endpoint-model"), "custom row follows");
    assert!(owner("freellm", "discovered-model"), "upstream row follows");
    assert!(
        owner("openai", "gpt-4.1"),
        "the compiled provider's catalog row stays where it belongs"
    );
    let free_rows = h.state.store.list_free_models().await.expect("free models");
    assert!(
        free_rows
            .iter()
            .any(|row| row.provider == "freellm" && row.model == "free-model"),
        "a discovered free row follows the account that proved it: {free_rows:?}"
    );

    let again = migrate_legacy_custom_endpoints(&h.state)
        .await
        .expect("second migration");
    assert_eq!((again.migrated, again.skipped), (0, 0), "one-time");

    let later = legacy_endpoint(&h, "openai", "later", "https://later.example/v1").await;
    let after = migrate_legacy_custom_endpoints(&h.state)
        .await
        .expect("after the marker");
    assert_eq!(after.migrated, 0, "the marker stops a second pass");
    let later = h
        .state
        .store
        .get_connection(later.id)
        .await
        .expect("read")
        .expect("row");
    assert_eq!(later.provider, "openai", "a later look-alike is left alone");
}
#[tokio::test]
async fn legacy_migration_leaves_plain_accounts_alone() {
    let h = harness();
    h.state.reload_providers().await.expect("catalog");
    let official = rrouter_auth::get("openai").expect("openai spec").base_url;

    let plain = legacy_endpoint(&h, "openai", "prod-key", official).await;
    let unnamed = h
        .state
        .store
        .create_connection(
            "openai",
            "api_key",
            Credentials {
                api_key: Some("sk-proxy".into()),
                base_url_override: Some("https://relay.example/v1".into()),
                ..Credentials::default()
            },
            None,
        )
        .await
        .expect("unnamed account");
    let broken = legacy_endpoint(&h, "openai", "Broken", "not a url").await;
    let colliding = legacy_endpoint(&h, "openai", "OpenAI", "https://second.example/v1").await;

    let report = migrate_legacy_custom_endpoints(&h.state)
        .await
        .expect("migration");
    assert_eq!(
        (report.migrated, report.skipped),
        (1, 2),
        "the endpoint moves; the official-host and unusable ones are skipped: {report:?}"
    );

    for (id, provider) in [
        (plain.id, "openai"),
        (unnamed.id, "openai"),
        (broken.id, "openai"),
    ] {
        let row = h
            .state
            .store
            .get_connection(id)
            .await
            .expect("read")
            .expect("row");
        assert_eq!(row.provider, provider, "account {id} must not move");
    }
    assert!(
        h.state
            .store
            .provider_profile("broken")
            .await
            .expect("read")
            .is_none(),
        "a skipped account creates no provider"
    );

    let moved = h
        .state
        .store
        .get_connection(colliding.id)
        .await
        .expect("read")
        .expect("row");
    assert_eq!(moved.provider, "openai-2");
    let profile = h
        .state
        .store
        .provider_profile("openai-2")
        .await
        .expect("read")
        .expect("provider");
    assert_eq!(profile.code, "openai-2");
    assert_eq!(profile.display.as_deref(), Some("OpenAI"));

    let models = h.state.store.list_models().await.expect("models");
    assert!(
        models.iter().all(|row| row.provider != "openai-2"),
        "no model row is claimed while the protocol provider is shared"
    );
}
#[tokio::test]
async fn custom_provider_connection_needs_no_base_url_override() {
    let h = harness();
    let mock = start_mock().await;
    let (status, created) = h
        .post(
            "/api/models/providers",
            json!({
                "name": "Acme Gateway",
                "code": "acme",
                "base_url": mock,
                "dialect": "openai",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = created["id"].as_str().expect("provider id").to_string();

    let (status, body) = h
        .post(
            "/api/connections",
            json!({"provider": id, "auth_type": "api_key", "credentials": {"api_key": "sk-1"}}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["base_url_override"], mock, "{body}");

    let (status, body) = h
        .post(
            "/api/connections",
            json!({
                "provider": id,
                "auth_type": "api_key",
                "credentials": {"api_key": "sk-2", "base_url_override": ""},
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["base_url_override"], mock, "{body}");
}
