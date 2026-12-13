use rrouter_core::{Dialect, Error, Reasoning, Result};
use serde_json::{json, Value};

pub(crate) const EFFORTS: &[&str] = &["max", "xhigh", "high", "medium", "low", "minimal", "none"];

fn parse_err(dialect: Dialect, msg: &str) -> Error {
    Error::Translation(format!("{dialect}: {msg}"))
}

fn off(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|raw| matches!(raw.trim().to_ascii_lowercase().as_str(), "disabled" | "off"))
}

fn none(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|raw| raw.trim().eq_ignore_ascii_case("none"))
}

fn custom_tool(value: &Value) -> bool {
    match value {
        Value::Object(object) => {
            object.get("type").and_then(Value::as_str) == Some("custom")
                || object.values().any(custom_tool)
        }
        Value::Array(items) => items.iter().any(custom_tool),
        _ => false,
    }
}

pub fn normalize_off_effort(body: &mut Value) {
    let custom = custom_tool(body);
    let Some(object) = body.as_object_mut() else {
        return;
    };
    if object
        .get("reasoning_effort")
        .is_some_and(|slot| off(slot) || (custom && none(slot)))
    {
        if custom {
            object.remove("reasoning_effort");
        } else if let Some(slot) = object.get_mut("reasoning_effort") {
            *slot = Value::String("none".to_string());
        }
    }
    let Some(reasoning) = object.get_mut("reasoning").and_then(Value::as_object_mut) else {
        return;
    };
    if reasoning
        .get("effort")
        .is_some_and(|slot| off(slot) || (custom && none(slot)))
    {
        if custom {
            reasoning.remove("effort");
        } else if let Some(slot) = reasoning.get_mut("effort") {
            *slot = Value::String("none".to_string());
        }
    }
    if reasoning.is_empty() {
        object.remove("reasoning");
    }
}

fn effort(value: &Value, dialect: Dialect) -> Result<Option<String>> {
    let Some(raw) = value.as_str() else {
        return Err(parse_err(dialect, "reasoning effort must be a string"));
    };
    let effort = raw.trim().to_lowercase();
    if !EFFORTS.contains(&effort.as_str()) {
        return Err(parse_err(
            dialect,
            &format!("unknown reasoning effort `{raw}`; use {EFFORTS:?}"),
        ));
    }
    Ok(Some(effort))
}

fn positive(value: &Value, dialect: Dialect, field: &str) -> Result<Option<u32>> {
    match value {
        Value::Null => Ok(None),
        other => other
            .as_u64()
            .filter(|value| *value > 0)
            .and_then(|value| u32::try_from(value).ok())
            .map(Some)
            .ok_or_else(|| parse_err(dialect, &format!("{field} must be a positive integer"))),
    }
}

pub(crate) fn parse_object(value: &Value, dialect: Dialect) -> Result<Option<Reasoning>> {
    if value.is_null() {
        return Ok(None);
    }
    let Some(object) = value.as_object() else {
        return Err(parse_err(dialect, "`reasoning` must be an object"));
    };
    let effort = match object.get("effort") {
        None | Some(Value::Null) => None,
        Some(raw) if off(raw) => return Ok(None),
        Some(raw) => effort(raw, dialect)?,
    };
    let max_tokens = match object.get("max_tokens") {
        None => None,
        Some(raw) => positive(raw, dialect, "reasoning.max_tokens")?,
    };
    let enabled = match object.get("enabled") {
        None => None,
        Some(raw) => Some(
            raw.as_bool()
                .ok_or_else(|| parse_err(dialect, "reasoning.enabled must be a boolean"))?,
        ),
    };
    let exclude = match object.get("exclude") {
        None => None,
        Some(raw) => Some(
            raw.as_bool()
                .ok_or_else(|| parse_err(dialect, "reasoning.exclude must be a boolean"))?,
        ),
    };
    if effort.is_none() && max_tokens.is_none() && enabled.is_none() && exclude.is_none() {
        return Ok(None);
    }
    Ok(Some(Reasoning {
        effort,
        max_tokens,
        enabled,
        exclude,
    }))
}

pub(crate) fn parse_effort_field(value: &Value, dialect: Dialect) -> Result<Option<Reasoning>> {
    if value.is_null() || off(value) {
        return Ok(None);
    }
    Ok(effort(value, dialect)?.map(|effort| Reasoning {
        effort: Some(effort),
        max_tokens: None,
        enabled: None,
        exclude: None,
    }))
}

pub(crate) fn parse_anthropic(body: &Value) -> Result<Option<Reasoning>> {
    let thinking = body.get("thinking").and_then(Value::as_object);
    let native_effort = body
        .get("output_config")
        .and_then(|config| config.get("effort"));
    if thinking.is_none() && native_effort.is_none() {
        return Ok(None);
    }
    let kind = thinking
        .and_then(|thinking| thinking.get("type"))
        .and_then(Value::as_str);
    let enabled = match kind {
        Some("enabled") | Some("adaptive") => Some(true),
        Some("disabled") => Some(false),
        _ => None,
    };
    let max_tokens = thinking
        .and_then(|thinking| thinking.get("budget_tokens"))
        .filter(|value| !value.is_null())
        .map(|value| positive(value, Dialect::AnthropicMessages, "thinking.budget_tokens"))
        .transpose()?
        .flatten();
    let effort = match native_effort {
        None | Some(Value::Null) => None,
        Some(raw) => effort(raw, Dialect::AnthropicMessages)?,
    };
    let effort = effort.or_else(|| match (max_tokens, enabled) {
        (Some(budget), _) => Some(effort_for_budget(budget).to_string()),
        (None, Some(true)) => Some("high".to_string()),
        _ => None,
    });
    if enabled.is_none() && max_tokens.is_none() && effort.is_none() {
        return Ok(None);
    }
    Ok(Some(Reasoning {
        effort,
        max_tokens,
        enabled,
        exclude: None,
    }))
}

fn effort_for_budget(budget: u32) -> &'static str {
    match budget {
        0..=2_047 => "low",
        2_048..=12_287 => "medium",
        _ => "high",
    }
}

pub(crate) fn is_enabled(reasoning: &Reasoning) -> bool {
    reasoning
        .enabled
        .unwrap_or_else(|| reasoning.effort.as_deref() != Some("none"))
}

pub(crate) fn openai_effort(reasoning: &Reasoning) -> Option<String> {
    if !is_enabled(reasoning) {
        return Some("none".to_string());
    }
    reasoning.effort.as_deref().map(|effort| {
        match effort {
            "minimal" => "low",
            "xhigh" | "max" => "high",
            other => other,
        }
        .to_string()
    })
}

const EFFORT_ORDER: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

fn effort_rank(effort: &str) -> Option<usize> {
    EFFORT_ORDER.iter().position(|known| *known == effort)
}

pub fn published_effort(
    reasoning: &Reasoning,
    supported: &[String],
    mandatory: bool,
) -> Option<String> {
    let wanted = if is_enabled(reasoning) {
        reasoning.effort.as_deref()?
    } else {
        "none"
    };
    let wanted_rank = effort_rank(wanted)?;
    if wanted == "none" && !mandatory && supported.iter().any(|level| level == "none") {
        return Some("none".to_string());
    }
    supported
        .iter()
        .filter(|level| level.as_str() != "none")
        .filter_map(|level| Some((effort_rank(level)?, level)))
        .min_by_key(|(rank, _)| (rank.abs_diff(wanted_rank), usize::MAX - rank))
        .map(|(_, level)| level.clone())
}

pub(crate) fn anthropic_budget(
    reasoning: &Reasoning,
    configured: Option<u32>,
) -> Option<(u32, u32)> {
    if !is_enabled(reasoning) {
        return None;
    }
    let configured = configured.unwrap_or(8_192).max(2_048);
    let share = match reasoning.effort.as_deref() {
        Some("minimal") => 0.10,
        Some("low") => 0.20,
        Some("medium") => 0.50,
        Some("high") => 0.80,
        Some("xhigh") | Some("max") => 0.95,
        _ => 0.50,
    };
    let wanted = reasoning
        .max_tokens
        .unwrap_or(((configured as f64) * share) as u32)
        .max(1_024);
    let max_tokens = configured.max(wanted + 1_024);
    let budget = wanted.min(max_tokens - 1_024).max(1_024);
    Some((budget, max_tokens))
}

pub(crate) fn google_thinking(reasoning: &Reasoning, model: &str) -> Value {
    if !is_enabled(reasoning) {
        return if model.contains("gemini-3") {
            json!({"thinkingLevel": "low", "includeThoughts": false})
        } else {
            json!({"thinkingBudget": 0, "includeThoughts": false})
        };
    }
    if model.contains("gemini-3") {
        let level = match reasoning.effort.as_deref() {
            Some("minimal") | Some("low") => "low",
            _ => "high",
        };
        return json!({"thinkingLevel": level, "includeThoughts": true});
    }
    let budget = reasoning.max_tokens.unwrap_or_else(|| {
        ((8_192.0
            * match reasoning.effort.as_deref() {
                Some("minimal") => 0.10,
                Some("low") => 0.20,
                Some("medium") => 0.50,
                Some("high") => 0.80,
                Some("xhigh") | Some("max") => 0.95,
                _ => 0.50,
            }) as u32)
            .max(1_024)
    });
    json!({"thinkingBudget": budget, "includeThoughts": true})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_efforts_become_none_on_the_wire_and_others_are_kept() {
        let mut responses = json!({"reasoning":{"effort":" Disabled ","context":"all_turns"}});
        normalize_off_effort(&mut responses);
        assert_eq!(responses["reasoning"]["effort"], "none");
        assert_eq!(responses["reasoning"]["context"], "all_turns");
        let mut chat = json!({"reasoning_effort":"off"});
        normalize_off_effort(&mut chat);
        assert_eq!(chat["reasoning_effort"], "none");
        let mut kept = json!({"reasoning":{"effort":"high"},"reasoning_effort":"low"});
        normalize_off_effort(&mut kept);
        assert_eq!(kept["reasoning"]["effort"], "high");
        assert_eq!(kept["reasoning_effort"], "low");
    }

    #[test]
    fn a_custom_tool_drops_an_off_effort_instead_of_sending_none() {
        let mut nested = json!({
            "reasoning": {"effort": "disabled", "context": "all_turns"},
            "input": [{
                "type": "additional_tools",
                "role": "developer",
                "tools": [{
                    "type": "namespace",
                    "name": "functions",
                    "tools": [{"type": "custom", "name": "exec"}],
                }],
            }],
        });
        normalize_off_effort(&mut nested);
        assert!(nested.pointer("/reasoning/effort").is_none(), "{nested}");
        assert_eq!(nested["reasoning"]["context"], "all_turns");

        let mut explicit = json!({
            "reasoning": {"effort": " none "},
            "tools": [{"type": "custom", "name": "exec"}],
        });
        normalize_off_effort(&mut explicit);
        assert!(explicit.get("reasoning").is_none(), "{explicit}");

        let mut chat = json!({
            "reasoning_effort": "off",
            "tools": [{"type": "custom", "name": "exec"}],
        });
        normalize_off_effort(&mut chat);
        assert!(chat.get("reasoning_effort").is_none(), "{chat}");

        let mut kept = json!({
            "reasoning": {"effort": "high"},
            "tools": [{"type": "custom", "name": "exec"}],
        });
        normalize_off_effort(&mut kept);
        assert_eq!(kept["reasoning"]["effort"], "high");

        let mut plain = json!({"reasoning": {"effort": "disabled"}});
        normalize_off_effort(&mut plain);
        assert_eq!(plain["reasoning"]["effort"], "none");
    }

    #[test]
    fn object_parses_all_four_controls_and_rejects_unknown_effort() {
        let parsed = parse_object(
            &json!({"effort":"HIGH","max_tokens":2048,"enabled":true,"exclude":true}),
            Dialect::OpenAiChat,
        )
        .expect("parse")
        .expect("some");
        assert_eq!(parsed.effort.as_deref(), Some("high"));
        assert_eq!(parsed.max_tokens, Some(2048));
        assert_eq!(parsed.enabled, Some(true));
        assert_eq!(parsed.exclude, Some(true));

        assert!(parse_object(&json!({"effort":"turbo"}), Dialect::OpenAiChat).is_err());
        assert!(parse_object(&json!({"max_tokens":0}), Dialect::OpenAiChat).is_err());
    }

    #[test]
    fn anthropic_thinking_and_effort_parse() {
        let thinking =
            parse_anthropic(&json!({"thinking":{"type":"enabled","budget_tokens":4096}}))
                .expect("parse")
                .expect("some");
        assert_eq!(thinking.max_tokens, Some(4096));
        assert_eq!(thinking.enabled, Some(true));

        let adaptive = parse_anthropic(&json!({"thinking":{"type":"adaptive"}}))
            .expect("parse")
            .expect("some");
        assert_eq!(adaptive.enabled, Some(true));

        let effort = parse_anthropic(&json!({"output_config":{"effort":"low"}}))
            .expect("parse")
            .expect("some");
        assert_eq!(effort.effort.as_deref(), Some("low"));
    }

    fn anthropic_effort(body: Value) -> Option<String> {
        parse_anthropic(&body)
            .expect("parse")
            .and_then(|reasoning| reasoning.effort)
    }

    #[test]
    fn anthropic_effort_follows_the_absolute_budget() {
        for (budget, max_tokens, want) in [
            (1_024, 4_096, "low"),
            (2_047, 4_096, "low"),
            (2_048, 8_192, "medium"),
            (8_192, 32_768, "medium"),
            (12_287, 32_768, "medium"),
            (12_288, 32_768, "high"),
            (16_384, 49_152, "high"),
            (31_999, 32_000, "high"),
        ] {
            assert_eq!(
                anthropic_effort(json!({
                    "max_tokens": max_tokens,
                    "thinking": {"type": "enabled", "budget_tokens": budget}
                }))
                .as_deref(),
                Some(want),
                "budget {budget} / max_tokens {max_tokens}"
            );
        }
        assert_eq!(
            anthropic_effort(json!({
                "thinking": {"type": "enabled", "budget_tokens": 16_384}
            }))
            .as_deref(),
            Some("high"),
            "no max_tokens needed"
        );
    }

    #[test]
    fn anthropic_explicit_effort_beats_the_budget() {
        assert_eq!(
            anthropic_effort(json!({
                "thinking": {"type": "enabled", "budget_tokens": 31_999},
                "output_config": {"effort": "low"}
            }))
            .as_deref(),
            Some("low")
        );
    }

    #[test]
    fn anthropic_thinking_without_a_budget_defaults_to_high() {
        for kind in ["adaptive", "enabled"] {
            assert_eq!(
                anthropic_effort(json!({"thinking": {"type": kind}})).as_deref(),
                Some("high"),
                "{kind}"
            );
        }
        assert_eq!(
            anthropic_effort(json!({"thinking": {"type": "disabled"}})),
            None
        );
    }

    #[test]
    fn openai_wire_clamps_effort_to_low_medium_high_none() {
        for (effort, want) in [
            ("minimal", "low"),
            ("low", "low"),
            ("medium", "medium"),
            ("high", "high"),
            ("xhigh", "high"),
            ("max", "high"),
        ] {
            let reasoning = Reasoning {
                effort: Some(effort.into()),
                max_tokens: None,
                enabled: Some(true),
                exclude: None,
            };
            assert_eq!(openai_effort(&reasoning).as_deref(), Some(want), "{effort}");
        }
        let off = Reasoning {
            effort: Some("high".into()),
            max_tokens: None,
            enabled: Some(false),
            exclude: None,
        };
        assert_eq!(openai_effort(&off).as_deref(), Some("none"));
    }

    #[test]
    fn clamping_the_openai_wire_leaves_anthropic_and_google_uncapped() {
        let reasoning = Reasoning {
            effort: Some("max".into()),
            max_tokens: None,
            enabled: Some(true),
            exclude: None,
        };
        assert_eq!(openai_effort(&reasoning).as_deref(), Some("high"));
        assert_eq!(reasoning.effort.as_deref(), Some("max"));
        let (budget, _) = anthropic_budget(&reasoning, Some(8_192)).expect("budget");
        assert_eq!(budget, 7_782);
    }

    #[test]
    fn anthropic_budget_stays_below_max_tokens() {
        let reasoning = Reasoning {
            effort: Some("high".into()),
            max_tokens: None,
            enabled: Some(true),
            exclude: None,
        };
        let (budget, max_tokens) = anthropic_budget(&reasoning, Some(8_000)).expect("budget");
        assert!(budget >= 1_024);
        assert!(max_tokens > budget);
    }

    #[test]
    fn gemini_3_uses_a_level_and_older_models_use_a_budget() {
        let reasoning = Reasoning {
            effort: Some("high".into()),
            max_tokens: None,
            enabled: Some(true),
            exclude: None,
        };
        assert_eq!(
            google_thinking(&reasoning, "gemini-3.5-flash")["thinkingLevel"],
            "high"
        );
        assert_eq!(
            google_thinking(&reasoning, "gemini-2.5-pro")["thinkingBudget"],
            6_553
        );
    }

    fn asked(effort: &str) -> Reasoning {
        Reasoning {
            effort: Some(effort.to_string()),
            ..Default::default()
        }
    }

    fn levels(list: &[&str]) -> Vec<String> {
        list.iter().map(|level| (*level).to_string()).collect()
    }

    #[test]
    fn published_efforts_pick_the_nearest_supported_level() {
        let deepseek = levels(&["xhigh", "high", "low", "none"]);
        assert_eq!(
            published_effort(&asked("xhigh"), &deepseek, false).as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            published_effort(&asked("max"), &deepseek, false).as_deref(),
            Some("xhigh")
        );
        assert_eq!(
            published_effort(&asked("medium"), &deepseek, false).as_deref(),
            Some("high")
        );
        assert_eq!(
            published_effort(&asked("minimal"), &deepseek, false).as_deref(),
            Some("low")
        );
        assert_eq!(
            published_effort(&asked("none"), &deepseek, false).as_deref(),
            Some("none")
        );
    }

    #[test]
    fn mandatory_reasoning_never_sends_none() {
        let glm = levels(&["max", "high", "low"]);
        assert_eq!(
            published_effort(&asked("none"), &glm, true).as_deref(),
            Some("low")
        );
        let disabled = Reasoning {
            enabled: Some(false),
            ..Default::default()
        };
        assert_eq!(
            published_effort(&disabled, &glm, true).as_deref(),
            Some("low")
        );
        let withnone = levels(&["high", "none"]);
        assert_eq!(
            published_effort(&asked("none"), &withnone, true).as_deref(),
            Some("high")
        );
        assert_eq!(
            published_effort(&asked("low"), &withnone, false).as_deref(),
            Some("high")
        );
    }

    #[test]
    fn unknown_or_absent_effort_is_left_alone() {
        assert_eq!(
            published_effort(&Reasoning::default(), &levels(&["high"]), false),
            None
        );
        assert_eq!(
            published_effort(&asked("turbo"), &levels(&["high"]), false),
            None
        );
        assert_eq!(published_effort(&asked("high"), &[], false), None);
    }
}
