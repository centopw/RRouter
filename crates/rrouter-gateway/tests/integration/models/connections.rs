use axum::http::StatusCode;
use rrouter_auth::Credentials;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use super::{harness, start_mock, start_rich_mock, start_slow_mock};

#[tokio::test]
async fn quota_ping_api_lists_supported_accounts_and_validates_edits() {
    let h = harness();
    let openai = h.connect("openai", "http://127.0.0.1:9").await;
    let claude = h
        .state
        .store
        .create_connection(
            "claude",
            "oauth",
            Credentials {
                access_token: Some("claude-token".into()),
                ..Credentials::default()
            },
            Some("subscription"),
        )
        .await
        .expect("claude")
        .id;
    let _codex = h
        .state
        .store
        .create_connection(
            "codex",
            "oauth",
            Credentials {
                access_token: Some("codex-token".into()),
                ..Credentials::default()
            },
            Some("codex sub"),
        )
        .await
        .expect("codex")
        .id;

    let (status, body) = h.get("/api/quota-pings").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body["data"].as_array().expect("data");
    assert_eq!(rows.len(), 2, "only supported OAuth accounts: {body}");
    for row in rows {
        assert_eq!(row["mode"], "off");
        assert_eq!(row["anchor"], "09:30");
        assert_eq!(row["timezone"], "UTC");
        assert_eq!(row["window_hours"], 5.0);
        assert_eq!(row["slots_per_day"], 3);
        assert_eq!(row["smart"]["recent_requests"], 0);
    }

    let (status, body) = h
        .send(
            "PUT",
            &format!("/api/quota-pings/{claude}"),
            json!({
                "mode": "schedule",
                "anchor": "07:15",
                "timezone": "Europe/Berlin",
                "window_hours": 5,
                "slots_per_day": 4,
                "ping_model": "claude-haiku-4-5",
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "schedule");
    assert_eq!(body["anchor"], "07:15");
    assert_eq!(body["timezone"], "Europe/Berlin");
    assert_eq!(body["slots_per_day"], 4);
    assert!(body["next_ping_at"].as_i64().is_some());

    for invalid in [
        json!({"timezone": "Mars/Olympus"}),
        json!({"anchor": "7:15"}),
        json!({"window_hours": 0.4}),
        json!({"slots_per_day": 5}),
        json!({"mode": "sometimes"}),
        json!({"ping_model": 7}),
    ] {
        let (status, body) = h
            .send("PUT", &format!("/api/quota-pings/{claude}"), invalid)
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }

    let (status, body) = h
        .send(
            "PUT",
            &format!("/api/quota-pings/{claude}"),
            json!({"mode": "off"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "off");
    assert_eq!(body["next_ping_at"], Value::Null);

    let (status, _) = h
        .send(
            "PUT",
            &format!("/api/quota-pings/{openai}"),
            json!({"mode": "off"}),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "an API-key provider has no quota ping"
    );

    let (status, _) = h
        .send(
            "PUT",
            "/api/quota-pings/00000000-0000-0000-0000-000000000000",
            json!({"mode": "off"}),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
#[tokio::test]
async fn providers_report_connection_and_list_support() {
    let h = harness();
    let (status, body) = h.get("/api/models/providers").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let data = body["data"].as_array().expect("data");
    assert!(!data.is_empty());
    let codex = data.iter().find(|p| p["id"] == "codex").expect("codex");
    assert_eq!(codex["listed"], false);
    assert_eq!(codex["has_connection"], false);
    assert!(codex["display"]
        .as_str()
        .expect("display")
        .contains("Codex"));
    let openai = data.iter().find(|p| p["id"] == "openai").expect("openai");
    assert_eq!(openai["listed"], true);

    let mock = start_mock().await;
    h.connect("openai", &mock).await;
    let (_, body) = h.get("/api/models/providers").await;
    let openai = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|p| p["id"] == "openai")
        .expect("openai")
        .clone();
    assert_eq!(openai["has_connection"], true);
}
#[tokio::test]
async fn fetch_stores_upstream_ids_and_never_beats_custom() {
    let h = harness();
    let mock = start_mock().await;
    let connection_id = h.connect("openai", &mock).await;

    let (status, body) = h
        .post("/api/models/fetch", json!({"connection_id": connection_id}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["provider"], "openai");
    assert_eq!(body["status"], 200);
    assert_eq!(body["count"], 2);
    assert_eq!(body["added"], 2);
    assert_eq!(body["data"], json!(["alpha", "beta"]));

    let item = h.item("openai/alpha").await;
    assert_eq!(item["source"], "upstream");
    assert_eq!(item["available"], true);

    let (_, body) = h
        .post("/api/models/fetch", json!({"connection_id": connection_id}))
        .await;
    assert_eq!(body["added"], 0);

    h.post(
        "/api/models/custom",
        json!({"provider": "openai", "id": "alpha", "display": "Alpha Custom"}),
    )
    .await;
    h.post("/api/models/fetch", json!({"connection_id": connection_id}))
        .await;
    let item = h.item("openai/alpha").await;
    assert_eq!(item["source"], "custom");
    assert_eq!(item["display"], "Alpha Custom");
}
#[tokio::test]
async fn fetch_for_codex_is_a_400_admin_error() {
    let h = harness();
    let mock = start_mock().await;
    let connection_id = h.connect("codex", &mock).await;
    let (status, body) = h
        .post("/api/models/fetch", json!({"connection_id": connection_id}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["error"]["message"]
        .as_str()
        .expect("message")
        .contains("no model list endpoint"));
}
#[tokio::test]
async fn model_test_runs_a_real_completion() {
    let h = harness();
    let mock = start_mock().await;
    h.connect("openai", &mock).await;

    let (status, body) = h
        .post("/api/models/test", json!({"model": "openai/gpt-4.1"}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
    assert_eq!(body["status"], 200);
    assert_eq!(body["model"], "openai/gpt-4.1");
    assert_eq!(body["reply"], "pong");
    assert!(body["latency_ms"].is_number());
    assert!(body.get("error").is_none());
}
#[tokio::test]
async fn model_test_failure_keeps_http_200_and_reports_status() {
    let h = harness();
    let (status, body) = h
        .post(
            "/api/models/test",
            json!({"model": "no-such-provider/ghost"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], false);
    assert_eq!(body["status"], 404);
    assert!(body["error"].as_str().expect("error").contains("ghost"));
    assert!(body["latency_ms"].is_number());
}
#[tokio::test]
async fn providers_payload_flags_the_override_requirement() {
    let h = harness();
    let (status, body) = h.get("/api/models/providers").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let data = body["data"].as_array().expect("data");
    let row = |id: &str| {
        data.iter()
            .find(|p| p["id"] == id)
            .unwrap_or_else(|| panic!("{id} missing"))
            .clone()
    };

    let azure = row("azure");
    assert_eq!(azure["requires_base_url_override"], true);
    assert_eq!(
        azure["base_url_example"], "https://<resource>.openai.azure.com",
        "the example is the origin shape, not the manifest placeholder: {azure}"
    );
    assert_eq!(azure["kind"], "api_key");
    assert_eq!(
        azure["listed"], false,
        "Azure publishes no plain model list"
    );

    let openai = row("openai");
    assert_eq!(openai["requires_base_url_override"], false);
    assert_eq!(openai["base_url_example"], "https://api.openai.com");
    assert_eq!(openai["listed"], true);
    assert_eq!(openai["has_connection"], false);

    let text = body.to_string();
    assert!(!text.contains("api-key"), "{text}");
    assert!(!text.contains("Bearer "), "{text}");
}
#[tokio::test]
async fn an_azure_connection_needs_a_resource_url() {
    let h = harness();
    let (status, body) = h
        .post(
            "/api/connections",
            json!({
                "provider": "azure",
                "auth_type": "api_key",
                "credentials": {"api_key": "azure-secret"},
            }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = body["error"]["message"].as_str().expect("message");
    assert!(
        message.contains("requires a connection base URL"),
        "{message}"
    );
    assert!(
        !body.to_string().contains("azure-secret"),
        "the credential never echoes back: {body}"
    );

    let (status, list) = h.get("/api/connections").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        list["data"].as_array().expect("data").len(),
        0,
        "a refused save writes nothing"
    );
}
#[tokio::test]
async fn an_azure_connection_accepts_a_resource_url() {
    let h = harness();
    let (status, created) = h
        .post(
            "/api/connections",
            json!({
                "provider": "azure",
                "auth_type": "api_key",
                "name": "contoso",
                "credentials": {
                    "api_key": "azure-secret",
                    "base_url_override": "https://contoso.openai.azure.com",
                },
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["provider"], "azure");
    assert_eq!(
        created["base_url_override"],
        "https://contoso.openai.azure.com"
    );
    assert_eq!(created["has_api_key"], true);
    assert!(
        !created.to_string().contains("azure-secret"),
        "the row reports booleans, not the key: {created}"
    );

    let (status, body) = h.get("/api/models/providers").await;
    assert_eq!(status, StatusCode::OK);
    let azure = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|p| p["id"] == "azure")
        .expect("azure")
        .clone();
    assert_eq!(azure["has_connection"], true);
}
#[tokio::test]
async fn an_azure_placeholder_override_is_refused() {
    let h = harness();
    for placeholder in [
        "https://RESOURCE.openai.azure.com",
        "https://your-resource.openai.azure.com",
        "https://placeholder.openai.azure.com",
    ] {
        let (status, body) = h
            .post(
                "/api/connections",
                json!({
                    "provider": "azure",
                    "auth_type": "api_key",
                    "credentials": {
                        "api_key": "azure-secret",
                        "base_url_override": placeholder,
                    },
                }),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{placeholder}: {body}");
        let message = body["error"]["message"].as_str().expect("message");
        assert!(
            message.contains("placeholder host"),
            "{placeholder}: {message}"
        );
    }
    let (_, list) = h.get("/api/connections").await;
    assert_eq!(list["data"].as_array().expect("data").len(), 0);
}
#[tokio::test]
async fn updating_a_connection_keeps_or_replaces_the_override() {
    let h = harness();
    let (status, created) = h
        .post(
            "/api/connections",
            json!({
                "provider": "azure",
                "auth_type": "api_key",
                "credentials": {
                    "api_key": "azure-secret",
                    "base_url_override": "https://contoso.openai.azure.com",
                },
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().expect("id");

    let (status, kept) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"api_key": "rotated-secret"}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{kept}");
    assert_eq!(
        kept["base_url_override"],
        "https://contoso.openai.azure.com"
    );
    assert_eq!(kept["has_api_key"], true);

    let (status, replaced) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"base_url_override": "https://fabrikam.openai.azure.com"}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{replaced}");
    assert_eq!(
        replaced["base_url_override"],
        "https://fabrikam.openai.azure.com"
    );

    let (status, body) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"base_url_override": "https://RESOURCE.openai.azure.com"}}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, kept) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"base_url_override": null}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{kept}");
    assert_eq!(
        kept["base_url_override"],
        "https://fabrikam.openai.azure.com"
    );

    let (status, body) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"base_url_override": "  "}}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = body["error"]["message"].as_str().expect("message");
    assert!(message.contains("cannot be empty"), "{message}");

    let (_, after) = h.get("/api/connections").await;
    assert_eq!(
        after["data"][0]["base_url_override"], "https://fabrikam.openai.azure.com",
        "a refused clear writes nothing"
    );
}
#[tokio::test]
async fn providers_without_the_flag_stay_unchanged() {
    let h = harness();
    let (status, created) = h
        .post(
            "/api/connections",
            json!({
                "provider": "openai",
                "auth_type": "api_key",
                "credentials": {"api_key": "sk-test"},
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(
        created["base_url_override"],
        serde_json::Value::Null,
        "no override, no requirement"
    );

    let id = created["id"].as_str().expect("id");
    let mock = start_mock().await;
    let (status, override_url) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"base_url_override": mock}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{override_url}");
    assert_eq!(override_url["base_url_override"], mock);

    let (status, body) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"base_url_override": "https://RESOURCE.example.com"}}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}
#[tokio::test]
async fn connection_create_returns_after_the_model_fetch() {
    let h = harness();
    let mock = start_mock().await;
    let (status, created) = h
        .post(
            "/api/connections",
            json!({
                "provider": "openai",
                "auth_type": "api_key",
                "name": "catalogue",
                "credentials": {
                    "api_key": "test-key",
                    "base_url_override": mock,
                },
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let rows = h.state.store.list_models().await.expect("models");
    assert!(
        rows.iter()
            .any(|row| row.provider == "openai" && row.model == "alpha"),
        "the rows exist before the response: {rows:?}"
    );
}
#[tokio::test]
async fn connection_fetch_stores_and_lists_native_model_metadata() {
    let h = harness();
    let mock = start_rich_mock().await;
    let (status, created) = h
        .post(
            "/api/connections",
            json!({
                "provider": "openai",
                "auth_type": "api_key",
                "name": "rich-catalogue",
                "credentials": {
                    "api_key": "test-key",
                    "base_url_override": mock,
                },
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");

    let rows = h.state.store.list_models().await.expect("models");
    let row = rows
        .iter()
        .find(|row| row.provider == "openai" && row.model == "deepseek-flash")
        .expect("fetched row");
    assert_eq!(row.display.as_deref(), Some("DeepSeek-V4.1-Flash"));
    assert_eq!(row.context, Some(1_048_576));
    assert_eq!(row.max_output, Some(393_216));
    assert_eq!(row.caps["vision"], true);

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let model = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|model| model["id"] == "oai/deepseek-flash")
        .expect("listed model");
    assert_eq!(model["model"], "deepseek-flash");
    assert_eq!(model["name"], "DeepSeek-V4.1-Flash");
    assert_eq!(model["context_length"], 1_048_576);
    assert_eq!(model["max_completion_tokens"], 393_216);
    assert_eq!(model["input_modalities"], json!(["text", "image"]));
    assert_eq!(model["capabilities"]["vision"], true);
    assert_eq!(
        model["effort"]["supported_levels"],
        json!(["low", "high", "max"])
    );
    assert_eq!(
        model["reasoning"]["supported_efforts"],
        json!(["low", "high", "max"])
    );
    assert_eq!(model["reasoning"]["default_effort"], "high");
    assert_eq!(
        model["api_capabilities"]["anthropic_messages"]["system_prompt_update"],
        "in-history"
    );
}
#[tokio::test]
async fn connection_update_refreshes_models_on_credential_change() {
    let h = harness();
    let mock = start_mock().await;
    let id = h.connect("openai", &mock).await;
    h.state
        .store
        .clear_models_by_source("upstream")
        .await
        .expect("clear");

    let (status, updated) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"name": "renamed"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert!(
        h.state
            .store
            .list_models()
            .await
            .expect("models")
            .is_empty(),
        "a name-only edit must not fetch"
    );

    let (status, updated) = h
        .send(
            "PATCH",
            &format!("/api/connections/{id}"),
            json!({"credentials": {"api_key": "rotated"}}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    let rows = h.state.store.list_models().await.expect("models");
    assert!(
        rows.iter()
            .any(|row| row.provider == "openai" && row.model == "alpha"),
        "a credential edit refreshes before responding: {rows:?}"
    );
}
#[tokio::test]
async fn a_timed_out_initial_fetch_is_detached_not_aborted() {
    let h = harness();
    let (upstream, mock) = start_slow_mock().await;
    let id = uuid::Uuid::parse_str(&h.connect("openai", &upstream).await).expect("id");

    let waited = tokio::time::timeout(
        Duration::from_secs(1),
        rrouter_gateway::models_registry::wait_initial_fetch_within(
            Arc::clone(&h.state),
            id,
            Duration::from_millis(50),
        ),
    )
    .await;
    assert!(
        waited.is_ok(),
        "the wait must return at its bound, not the provider's pace"
    );
    mock.gate.open();

    let rows = crate::support::settle(
        "the detached initial fetch to write its rows",
        || async { h.state.store.list_models().await.expect("models") },
        |rows| {
            rows.iter()
                .any(|row| row.provider == "openai" && row.model == "alpha")
        },
    )
    .await;
    assert!(
        mock.hits.load(Ordering::SeqCst) >= 1,
        "the detached task ran"
    );
    assert!(
        rows.iter()
            .any(|row| row.provider == "openai" && row.model == "alpha"),
        "the detached task wrote its rows: {rows:?}"
    );
}
#[tokio::test]
async fn custom_provider_routes_by_code() {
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
    assert_eq!(id, "acme-gateway");
    assert_eq!(created["code"], "acme");
    assert_eq!(created["custom"], true);

    h.connect(&id, &mock).await;
    let (status, body) = h
        .post(
            "/api/models/custom",
            json!({"provider": id, "id": "acme-1"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (_, models) = h.get("/v1/models").await;
    assert!(
        models["data"]
            .as_array()
            .expect("data")
            .iter()
            .any(|model| model["id"] == "acme/acme-1"),
        "the custom provider advertises its code: {models}"
    );

    let (status, body) = h
        .post(
            "/v1/chat/completions",
            json!({
                "model": "acme/acme-1",
                "messages": [{"role": "user", "content": "ping"}],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = h
        .send(
            "PATCH",
            &format!("/api/models/providers/{id}"),
            json!({"code": "ac2"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, models) = h.get("/v1/models").await;
    assert!(
        models["data"]
            .as_array()
            .expect("data")
            .iter()
            .any(|model| model["id"] == "ac2/acme-1"),
        "the renamed code is advertised: {models}"
    );

    let (status, body) = h
        .send(
            "PATCH",
            &format!("/api/models/providers/{id}"),
            json!({"code": "oai"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}
#[tokio::test]
async fn a_custom_provider_wears_the_icon_of_its_own_site() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock as Stub, MockServer, ResponseTemplate};

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nmark";
    let site = MockServer::start().await;
    Stub::given(method("GET"))
        .and(path("/"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            r#"<link rel="icon" sizes="64x64" href="/private.png"><link rel="icon" href="/mark.png">"#,
            "text/html",
        ))
        .expect(1)
        .mount(&site)
        .await;
    Stub::given(method("GET"))
        .and(path("/private.png"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", "http://169.254.169.254/latest"),
        )
        .mount(&site)
        .await;
    Stub::given(method("GET"))
        .and(path("/mark.png"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(PNG))
        .mount(&site)
        .await;

    let h = harness();
    let (status, body) = h
        .post(
            "/api/models/providers",
            json!({"name": "Acme", "dialect": "openai", "base_url": format!("{}/v1", site.uri())}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    for _ in 0..2 {
        let (status, size, _) = h.get_with_bytes("/api/models/providers/acme/icon").await;
        assert_eq!((status, size), (StatusCode::OK, PNG.len()));
    }
    for provider in ["openai", "nobody"] {
        let (status, _) = h
            .get(&format!("/api/models/providers/{provider}/icon"))
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{provider}");
    }
}
