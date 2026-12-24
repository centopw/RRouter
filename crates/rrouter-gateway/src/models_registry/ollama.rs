use crate::model_shapes::FetchedModel;
use crate::provider_catalog;
use rrouter_core::Result;
use serde_json::{Map, Value};

pub fn ollama_root(base: &str) -> String {
    let trimmed = base.trim_end_matches('/');
    let root = [
        "/v1/chat/completions",
        "/chat/completions",
        "/v1",
        "/api/chat",
        "/api",
    ]
    .iter()
    .find_map(|suffix| trimmed.strip_suffix(suffix))
    .unwrap_or(trimmed);
    root.trim_end_matches('/').to_string()
}

pub fn parse_ollama_tags(body: &Value) -> Vec<FetchedModel> {
    parse_ollama_tags_checked(body).0
}

pub fn parse_ollama_tags_checked(body: &Value) -> (Vec<FetchedModel>, bool) {
    let Some(entries) = body.get("models").and_then(Value::as_array) else {
        return (Vec::new(), false);
    };
    let mut out: Vec<FetchedModel> = Vec::with_capacity(entries.len());
    let mut readable = true;
    for entry in entries {
        let Some(object) = entry.as_object() else {
            readable = false;
            continue;
        };
        let text = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        let Some(id) = text("name").or_else(|| text("model")) else {
            readable = false;
            continue;
        };
        if out.iter().any(|seen| seen.id == id) {
            continue;
        }
        let details = object.get("details").and_then(Value::as_object);
        let mut caps = Map::new();
        caps.insert("tools".to_string(), Value::Bool(true));
        caps.insert("local".to_string(), Value::Bool(true));
        if let Some(family) = details
            .and_then(|details| details.get("family"))
            .and_then(Value::as_str)
            .filter(|family| !family.is_empty())
        {
            caps.insert("family".to_string(), Value::String(family.to_string()));
        }
        if let Some(size) = details
            .and_then(|details| details.get("parameter_size"))
            .and_then(Value::as_str)
            .filter(|size| !size.is_empty())
        {
            caps.insert("parameters".to_string(), Value::String(size.to_string()));
        }
        out.push(FetchedModel {
            id,
            display: None,
            context: None,
            max_output: None,
            caps: Value::Object(caps),
            cost: None,
            model_type: None,
            recommended_api: None,
            apis: Vec::new(),
            chat_usable: true,
        });
    }
    (out, readable)
}

pub fn parse_ollama_show(body: &Value) -> (Option<u32>, Option<u32>) {
    let Some(info) = body.get("model_info").and_then(Value::as_object) else {
        return (None, None);
    };
    let number = |value: &Value| {
        value
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
    };
    let mut context = None;
    let mut output = None;
    for (key, value) in info {
        if context.is_none() && key.ends_with(".context_length") {
            context = number(value);
        }
        if output.is_none() && key.ends_with(".max_output_tokens") {
            output = number(value);
        }
    }
    (context, output)
}

pub async fn fetch_ollama(http: &reqwest::Client, base: &str) -> Result<(Vec<FetchedModel>, bool)> {
    let root = ollama_root(base);
    let timeout = std::time::Duration::from_secs(15);
    let tags = http
        .get(format!("{root}/api/tags"))
        .timeout(timeout)
        .send()
        .await;
    let (mut models, mut complete) = match tags {
        Ok(response) if response.status().is_success() => match response.json::<Value>().await {
            Ok(body) => parse_ollama_tags_checked(&body),
            Err(_) => (Vec::new(), false),
        },
        _ => (Vec::new(), false),
    };
    if models.is_empty() {
        let listed = http
            .get(provider_catalog::models_url(base))
            .timeout(timeout)
            .send()
            .await;
        if let Ok(response) = listed {
            if response.status().is_success() {
                if let Ok(body) = response.json::<Value>().await {
                    let (items, readable) = provider_catalog::parse_models_checked(&body);
                    models = items;
                    complete = readable && !provider_catalog::has_more_pages(&body);
                }
            }
        }
    }
    let truncated = models.len() > provider_catalog::MAX_FETCHED_IDS;
    models.truncate(provider_catalog::MAX_FETCHED_IDS);
    for model in &mut models {
        let probe = http
            .post(format!("{root}/api/show"))
            .timeout(timeout)
            .json(&serde_json::json!({ "model": model.id }))
            .send()
            .await;
        let Ok(response) = probe else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(body) = response.json::<Value>().await else {
            continue;
        };
        let (context, output) = parse_ollama_show(&body);
        if context.is_some() {
            model.context = context;
        }
        if output.is_some() {
            model.max_output = output;
        }
        if let Some(details) = body.get("details").and_then(Value::as_object) {
            if let (Some(caps), Some(parameters)) = (
                model.caps.as_object_mut(),
                details.get("parameter_size").and_then(Value::as_str),
            ) {
                if !parameters.is_empty() {
                    caps.insert(
                        "parameters".to_string(),
                        Value::String(parameters.to_string()),
                    );
                }
            }
        }
    }
    Ok((models, complete && !truncated))
}

#[cfg(test)]
mod tests {
    use super::parse_ollama_tags_checked;
    use serde_json::json;

    #[test]
    fn an_unreadable_tag_makes_the_list_incomplete_but_a_duplicate_does_not() {
        let readable = json!({"models": [{"name": "a"}, {"name": "a"}, {"model": "b"}]});
        let (models, complete) = parse_ollama_tags_checked(&readable);
        assert!(complete, "duplicates are readable");
        assert_eq!(models.len(), 2);
        let broken = json!({"models": [{"name": "a"}, {"size": 1}]});
        let (models, complete) = parse_ollama_tags_checked(&broken);
        assert!(!complete, "an entry without a name is unreadable");
        assert_eq!(models.len(), 1);
    }
}
