use axum::http::StatusCode;
use rrouter_gateway::models_registry::{SOURCE_CUSTOM, SOURCE_UPSTREAM};
use rrouter_store::{provider_model_list_key, ModelRow};
use serde_json::{json, Value};

use super::harness;

fn combo_row(
    provider: &str,
    model: &str,
    context: u32,
    max_output: u32,
    price: Option<(f64, f64)>,
) -> ModelRow {
    ModelRow {
        provider: provider.into(),
        model: model.into(),
        display: None,
        context: Some(context),
        max_output: Some(max_output),
        caps: json!({"vision": false, "tools": true}),
        cost: price.map(|(input, output)| json!({"input": input, "output": output})),
        source: SOURCE_UPSTREAM.into(),
        updated_at: 0,
    }
}

fn find_model<'a>(body: &'a Value, id: &str) -> &'a Value {
    body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|model| model["id"] == id)
        .unwrap_or_else(|| panic!("{id} missing: {body}"))
}

fn find_combo<'a>(body: &'a Value, name: &str) -> &'a Value {
    body["data"]
        .as_array()
        .expect("data")
        .iter()
        .find(|combo| combo["name"] == name)
        .unwrap_or_else(|| panic!("{name} missing: {body}"))
}
#[tokio::test]
async fn combo_with_a_1m_member_advertises_1m_when_every_target_supports_it() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;
    h.connect("anthropic", "http://127.0.0.1:9").await;
    h.state
        .store
        .upsert_model(&combo_row("openai", "shared", 1_048_576, 393_216, None))
        .await
        .expect("openai row");
    h.state
        .store
        .upsert_model(&combo_row("anthropic", "shared", 262_144, 64_000, None))
        .await
        .expect("anthropic row");
    h.state
        .store
        .upsert_combo("pin", &["oai/shared".into()])
        .await
        .expect("combo");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let combo = find_model(&body, "pin");
    assert_eq!(
        combo["context_length"], 1_048_576,
        "the pinned provider's window, not another provider's: {combo}"
    );
    assert_eq!(combo["max_completion_tokens"], 393_216);
    assert_eq!(combo["aggregate"]["context"]["min"], 1_048_576);
    assert_eq!(combo["aggregate"]["context"]["max"], 1_048_576);
    let member = &combo["members"][0];
    assert_eq!(member["ref"], "oai/shared");
    assert_eq!(member["state"], "exact");
    assert_eq!(member["targets"].as_array().expect("targets").len(), 1);
    assert_eq!(member["targets"][0]["ref"], "openai/shared");

    h.state
        .store
        .upsert_combo("both", &["oai/shared".into(), "ant/shared".into()])
        .await
        .expect("mixed combo");
    let (status, body) = h.get("/v1/models/both").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["context_length"], 262_144, "guaranteed floor: {body}");
    assert_eq!(body["aggregate"]["context"]["min"], 262_144);
    assert_eq!(body["aggregate"]["context"]["max"], 1_048_576);
}
#[tokio::test]
async fn fanout_combo_advertises_the_guaranteed_floor_and_the_best_case() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;
    h.connect("anthropic", "http://127.0.0.1:9").await;
    h.state
        .store
        .upsert_model(&combo_row("openai", "shared", 1_048_576, 393_216, None))
        .await
        .expect("openai row");
    h.state
        .store
        .upsert_model(&combo_row("anthropic", "shared", 262_144, 64_000, None))
        .await
        .expect("anthropic row");
    h.state
        .store
        .upsert_combo("fanned", &["shared".into()])
        .await
        .expect("combo");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let combo = find_model(&body, "fanned");
    assert_eq!(combo["context_length"], 262_144, "flat field is the floor");
    assert_eq!(combo["aggregate"]["context"]["min"], 262_144);
    assert_eq!(combo["aggregate"]["context"]["max"], 1_048_576);
    let member = &combo["members"][0];
    assert_eq!(member["state"], "fanout");
    let targets: Vec<&str> = member["targets"]
        .as_array()
        .expect("targets")
        .iter()
        .map(|target| target["ref"].as_str().expect("ref"))
        .collect();
    assert_eq!(
        targets,
        vec!["anthropic/shared", "openai/shared"],
        "sorted by (provider, id)"
    );
}
#[tokio::test]
async fn combo_members_carry_per_target_price_and_capabilities() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;
    h.state
        .store
        .upsert_model(&combo_row(
            "openai",
            "priced",
            1_048_576,
            393_216,
            Some((2.5, 10.0)),
        ))
        .await
        .expect("row");
    h.state
        .store
        .upsert_combo("priced-combo", &["oai/priced".into()])
        .await
        .expect("combo");

    let (status, body) = h.get("/api/combos").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let combo = find_combo(&body, "priced-combo");
    let target = &combo["members"][0]["targets"][0];
    assert_eq!(target["cost"]["input"], 2.5);
    assert_eq!(target["cost"]["output"], 10.0);
    assert_eq!(target["capabilities"]["tools"], true);
    let pricing = &combo["aggregate"]["pricing"];
    assert_eq!(pricing["input"]["min"], 2.5);
    assert_eq!(pricing["input"]["max"], 2.5);
    assert_eq!(pricing["known"], 1);
    assert_eq!(pricing["total"], 1);
    assert_eq!(combo["aggregate"]["availability"], "ok");
}
#[tokio::test]
async fn combo_members_report_whether_their_provider_still_lists_them() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;
    h.connect("anthropic", "http://127.0.0.1:9").await;
    h.state
        .store
        .upsert_model(&combo_row("openai", "known", 1_000, 100, None))
        .await
        .expect("upstream row");
    h.state
        .store
        .upsert_model(&ModelRow {
            provider: "openai".into(),
            model: "pinned".into(),
            display: None,
            context: None,
            max_output: None,
            caps: json!({}),
            cost: None,
            source: SOURCE_CUSTOM.into(),
            updated_at: 0,
        })
        .await
        .expect("custom row");
    h.state
        .store
        .set_kv_setting(
            &provider_model_list_key("openai"),
            &json!({"complete": true, "at": 1_700_000_000}).to_string(),
        )
        .await
        .expect("marker");
    let members = [
        "oai/known",
        "oai/ghost",
        "oai/pinned",
        "anthropic/elsewhere",
        "bare-model",
    ];
    h.state
        .store
        .upsert_combo(
            "audit-chain",
            &members.iter().map(|m| m.to_string()).collect::<Vec<_>>(),
        )
        .await
        .expect("combo");

    let (status, body) = h.get("/api/combos").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let combo = find_combo(&body, "audit-chain");
    let members = combo["members"].as_array().expect("members");
    let listing = |index: usize| members[index]["listing"].clone();
    assert_eq!(
        listing(0),
        json!({"state": "listed", "provider": "openai"}),
        "an upstream row that the complete list carries is listed"
    );
    assert_eq!(
        listing(1),
        json!({"state": "missing", "provider": "openai"}),
        "a trustworthy list without the model marks the member missing"
    );
    assert_eq!(
        listing(2),
        json!({"state": "custom_only", "provider": "openai"}),
        "only a custom row carries the member"
    );
    assert_eq!(
        listing(3),
        json!({"state": "unknown", "provider": "anthropic"}),
        "a provider with no list marker cannot be trusted"
    );
    assert_eq!(
        listing(4),
        json!({"state": "unknown", "provider": null}),
        "a bare member names no provider"
    );
    assert_eq!(members[0]["ref"], "oai/known");
    assert_eq!(members[0]["state"], "exact");
    assert_eq!(combo["models"].as_array().expect("models").len(), 5);
}
#[tokio::test]
async fn unresolved_member_keeps_legacy_fields_omitted_but_lists_the_member() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;
    h.state
        .store
        .upsert_model(&combo_row(
            "openai",
            "known",
            1_048_576,
            393_216,
            Some((1.0, 2.0)),
        ))
        .await
        .expect("row");
    h.state
        .store
        .upsert_combo("partial-meta", &["oai/known".into(), "missing/zzz".into()])
        .await
        .expect("combo");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let combo = find_model(&body, "partial-meta");
    assert!(combo.get("context_length").is_none(), "{combo}");
    assert!(combo.get("max_completion_tokens").is_none(), "{combo}");
    assert!(combo.get("capabilities").is_none(), "{combo}");
    assert!(combo["aggregate"]["context"].is_null(), "{combo}");
    assert!(combo["aggregate"]["guaranteed_capabilities"].is_null());
    assert_eq!(combo["aggregate"]["pricing"]["known"], 1);
    assert_eq!(combo["aggregate"]["pricing"]["total"], 1);
    let members = combo["members"].as_array().expect("members");
    assert_eq!(members.len(), 2);
    assert_eq!(members[0]["state"], "exact");
    assert_eq!(members[1]["state"], "unknown");
    assert_eq!(members[1]["ref"], "missing/zzz");
    assert_eq!(members[1]["targets"].as_array().expect("targets").len(), 0);
}
#[tokio::test]
async fn combo_named_like_a_model_is_advertised_as_the_combo() {
    let h = harness();
    h.connect("openai", "http://127.0.0.1:9").await;
    h.state
        .store
        .upsert_model(&combo_row("openai", "shadowed", 1_048_576, 393_216, None))
        .await
        .expect("row");
    h.state
        .store
        .upsert_combo("shadowed", &["oai/shadowed".into()])
        .await
        .expect("combo");

    let (status, body) = h.get("/v1/models").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let entries: Vec<&Value> = body["data"]
        .as_array()
        .expect("data")
        .iter()
        .filter(|model| model["id"] == "shadowed")
        .collect();
    assert_eq!(entries.len(), 1, "one entry for the routable name: {body}");
    assert_eq!(entries[0]["owned_by"], "rrouter");
    assert_eq!(entries[0]["aggregate"]["context"]["max"], 1_048_576);

    let (status, body) = h.get("/v1/models/shadowed").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["owned_by"], "rrouter");
    assert_eq!(body["members"][0]["ref"], "oai/shadowed");
}
