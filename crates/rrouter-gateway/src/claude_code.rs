use rrouter_auth::{AuthStyle, ProviderKind, ProviderSpec};
use serde_json::{json, Value};

pub const IDENTITY: &str = "You are Claude Code, Anthropic's official CLI for Claude.";

pub fn is_subscription(spec: &ProviderSpec) -> bool {
    spec.id == "claude" && spec.kind == ProviderKind::OAuth && spec.auth == AuthStyle::Bearer
}

pub fn inject_identity(spec: &ProviderSpec, body: &mut Value) {
    if !is_subscription(spec) {
        return;
    }
    let carries = |text: &str| text.starts_with(IDENTITY);
    match body.get_mut("system") {
        Some(Value::String(text)) if carries(text) => {}
        Some(Value::String(text)) => {
            let existing = std::mem::take(text);
            body["system"] = json!([
                { "type": "text", "text": IDENTITY },
                { "type": "text", "text": existing }
            ]);
        }
        Some(Value::Array(blocks)) => {
            let present = blocks.iter().any(|block| {
                block
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(carries)
            });
            if !present {
                blocks.insert(0, json!({ "type": "text", "text": IDENTITY }));
            }
        }
        _ => {
            body["system"] = json!([{ "type": "text", "text": IDENTITY }]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rrouter_auth::registry;

    fn claude() -> &'static ProviderSpec {
        registry::get("claude").expect("claude spec")
    }

    #[test]
    fn a_string_system_is_widened_and_gains_the_identity_first() {
        let mut body = json!({ "system": "you are terse", "messages": [] });
        inject_identity(claude(), &mut body);
        let blocks = body["system"].as_array().expect("blocks");
        assert_eq!(blocks[0]["text"], IDENTITY);
        assert_eq!(blocks[1]["text"], "you are terse");
    }

    #[test]
    fn an_absent_system_becomes_the_identity_alone() {
        let mut body = json!({ "messages": [] });
        inject_identity(claude(), &mut body);
        assert_eq!(
            body["system"],
            json!([{ "type": "text", "text": IDENTITY }])
        );
    }

    #[test]
    fn a_body_that_already_carries_the_line_is_untouched() {
        let original = json!({
            "system": [{ "type": "text", "text": IDENTITY }, { "type": "text", "text": "rest" }]
        });
        let mut body = original.clone();
        inject_identity(claude(), &mut body);
        assert_eq!(body, original);
    }

    #[test]
    fn an_api_key_connection_takes_no_fingerprint() {
        let spec = registry::get("anthropic").expect("anthropic spec");
        let mut body = json!({ "messages": [] });
        inject_identity(spec, &mut body);
        assert!(body.get("system").is_none());
    }
}
