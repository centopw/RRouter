use super::catalog::SOURCE_SYNCED;
use crate::state::AppState;
use rrouter_core::{Error, Result};
use rrouter_router::catalog::ingest_providers;
use rrouter_store::ModelRow;
use serde_json::Value;

pub const MODELS_DEV_URL: &str = "https://models.dev/api.json";

pub const MODELS_DEV_URL_ENV: &str = "RROUTER_MODELS_DEV_URL";

pub fn validate_models_dev(document: &Value) -> Result<(), String> {
    let Some(providers) = document.as_object() else {
        return Err("document is not a JSON object".to_string());
    };
    if providers.is_empty() {
        return Err("document lists no providers".to_string());
    }
    let mut models = 0usize;
    for (provider_id, provider) in providers {
        if provider_id.is_empty() {
            return Err("a provider has an empty id".to_string());
        }
        let Some(list) = provider.get("models").and_then(Value::as_object) else {
            return Err(format!("provider `{provider_id}` has no models object"));
        };
        for (model_id, entry) in list {
            if model_id.is_empty() {
                return Err(format!("provider `{provider_id}` has an empty model id"));
            }
            if !entry.is_object() {
                return Err(format!(
                    "provider `{provider_id}` model `{model_id}` is not an object"
                ));
            }
        }
        models += list.len();
    }
    if models == 0 {
        return Err("document lists no models".to_string());
    }
    Ok(())
}

pub fn models_dev_url() -> String {
    std::env::var(MODELS_DEV_URL_ENV)
        .ok()
        .map(|raw| raw.trim().to_string())
        .filter(|raw| !raw.is_empty())
        .unwrap_or_else(|| MODELS_DEV_URL.to_string())
}

pub async fn download_models_dev(state: &AppState) -> Result<Vec<ModelRow>> {
    let response = state
        .http
        .get(models_dev_url())
        .timeout(std::time::Duration::from_secs(60))
        .send()
        .await
        .map_err(|e| Error::Transport(format!("models.dev: {e}")))?;
    let status = response.status();
    if !status.is_success() {
        return Err(Error::Transport(format!("models.dev answered {status}")));
    }
    let value: Value = response
        .json()
        .await
        .map_err(|e| Error::Transport(format!("models.dev body: {e}")))?;
    validate_models_dev(&value).map_err(|e| Error::Transport(format!("models.dev: {e}")))?;
    let rows = parse_models_dev(&value);
    if rows.is_empty() {
        return Err(Error::Transport(
            "models.dev: document has no model rows this build can route".to_string(),
        ));
    }
    Ok(rows)
}

pub fn parse_models_dev(document: &Value) -> Vec<ModelRow> {
    let Some(providers) = document.as_object() else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for (models_dev_id, provider) in providers {
        let Some(models) = provider.get("models").and_then(Value::as_object) else {
            continue;
        };
        let mut targets: Vec<&str> = ingest_providers(models_dev_id)
            .into_iter()
            .filter(|id| rrouter_auth::get(id).is_some())
            .collect();
        if rrouter_auth::get(models_dev_id).is_some() && !targets.contains(&models_dev_id.as_str())
        {
            targets.push(models_dev_id.as_str());
        }
        if targets.is_empty() {
            continue;
        }
        for (model_id, entry) in models {
            if model_id.is_empty() || !entry.is_object() {
                continue;
            }
            let object = entry.as_object().cloned().unwrap_or_default();
            for target in &targets {
                let facts = crate::model_shapes::normalize(&object);
                let (context, max_output) = (facts.context, facts.max_output);
                rows.push(ModelRow {
                    provider: (*target).to_string(),
                    model: model_id.clone(),
                    display: entry
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .filter(|name| !name.is_empty()),
                    context,
                    max_output,
                    caps: caps_from_models_dev(entry, facts),
                    cost: entry.get("cost").cloned().filter(|c| c.is_object()),
                    source: SOURCE_SYNCED.to_string(),
                    updated_at: 0,
                });
            }
        }
    }
    rows
}

fn caps_from_models_dev(entry: &Value, facts: crate::model_shapes::Facts) -> Value {
    let mut caps = facts.caps;
    if let Some(flag) = entry.get("deprecated").and_then(Value::as_bool) {
        caps.insert("deprecated".into(), Value::Bool(flag));
    }
    Value::Object(caps)
}

#[cfg(test)]
mod tests {
    use super::validate_models_dev;
    use serde_json::json;

    #[test]
    fn models_dev_document_must_carry_models() {
        let empty = json!({});
        assert!(validate_models_dev(&empty)
            .expect_err("no providers")
            .contains("no providers"));

        let without_models = json!({"openai": {"id": "openai", "name": "OpenAI"}});
        assert!(validate_models_dev(&without_models)
            .expect_err("provider without models")
            .contains("no models object"));

        let all_empty_ids = json!({"openai": {"models": {"": {"name": "ghost"}}}});
        assert!(validate_models_dev(&all_empty_ids)
            .expect_err("empty model id")
            .contains("empty model id"));

        let not_an_object = json!({"openai": {"models": {"gpt-5": "gpt-5"}}});
        assert!(validate_models_dev(&not_an_object)
            .expect_err("model entry is a string")
            .contains("is not an object"));

        let not_a_document = json!([{"models": {}}]);
        assert!(validate_models_dev(&not_a_document).is_err());
    }

    #[test]
    fn models_dev_document_with_providers_and_models_validates() {
        let document = json!({
            "openai": {"id": "openai", "models": {"gpt-5": {"name": "GPT-5"}}},
            "unrouted-vendor": {"id": "unrouted-vendor", "models": {"m": {}}}
        });
        assert_eq!(validate_models_dev(&document), Ok(()));
    }
}
