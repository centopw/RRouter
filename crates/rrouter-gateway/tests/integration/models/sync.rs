use rrouter_gateway::models_registry::parse_models_dev;
use rrouter_gateway::provider_catalog::MAX_FETCHED_IDS;
use serde_json::json;

#[test]
fn sync_parser_maps_models_dev_into_rows() {
    let document = json!({
        "openai": {
            "models": {
                "gpt-4.1": {
                    "name": "GPT-4.1",
                    "reasoning": false,
                    "tool_call": true,
                    "modalities": {"input": ["text", "image"], "output": ["text"]},
                    "limit": {"context": 1_047_576, "output": 32_768}
                }
            }
        },
        "google": {
            "models": {
                "gemini-2.5-pro": {
                    "name": "Gemini 2.5 Pro",
                    "reasoning": true,
                    "tool_call": true,
                    "modalities": {"input": ["text", "image", "pdf"], "output": ["text"]},
                    "limit": {"context": 1_048_576, "output": 65_536}
                }
            }
        },
        "some-new-vendor": {
            "models": {
                "x1": {
                    "name": "X1",
                    "tool_call": false,
                    "modalities": {"input": ["text"], "output": ["text"]},
                    "limit": {"context": 1_000, "output": 100}
                }
            }
        }
    });
    let rows = parse_models_dev(&document);
    assert!(!rows.is_empty());
    assert!(
        rows.len() <= 3 * 4,
        "at most one row per mirrored provider id"
    );

    let find = |provider: &str, model: &str| {
        rows.iter()
            .find(|row| row.provider == provider && row.model == model)
            .unwrap_or_else(|| panic!("{provider}/{model} missing"))
    };

    let openai = find("openai", "gpt-4.1");
    assert_eq!(openai.source, "synced");
    assert_eq!(openai.display.as_deref(), Some("GPT-4.1"));
    assert_eq!(openai.context, Some(1_047_576));
    assert_eq!(openai.max_output, Some(32_768));
    assert_eq!(openai.caps["tools"], true);
    assert_eq!(openai.caps["reasoning"], false);
    assert_eq!(openai.caps["vision"], true);
    assert_eq!(openai.caps["pdf"], false);
    assert_eq!(openai.caps["audio_output"], false);
    assert!(
        openai.caps.get("search").is_none(),
        "search is never derived"
    );

    assert!(
        !rows.iter().any(|row| row.provider == "codex"),
        "codex must not inherit the vendor catalog"
    );
    assert_eq!(find("gemini", "gemini-2.5-pro").context, Some(1_048_576));
    assert_eq!(find("gemini", "gemini-2.5-pro").caps["pdf"], true);
    assert_eq!(find("gemini", "gemini-2.5-pro").caps["reasoning"], true);

    assert!(
        !rows.iter().any(|row| row.provider == "some-new-vendor"),
        "unroutable provider kept: {:?}",
        rows.iter().map(|r| &r.provider).collect::<Vec<_>>()
    );
}
#[test]
fn sync_parser_ignores_a_non_object_document() {
    assert!(parse_models_dev(&json!([])).is_empty());
    assert!(parse_models_dev(&json!({"p": {"no_models": 1}})).is_empty());
    assert_eq!(MAX_FETCHED_IDS, 5000);
}
