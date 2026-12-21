use rrouter_gateway::model_shapes::FetchedModel;
use rrouter_gateway::models_registry::parse_models_dev;
use rrouter_gateway::provider_catalog::parse_models;
use serde_json::{json, Value};

fn response(name: &str) -> Value {
    let path = format!(
        "{}/tests/fixtures/model-lists/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let document: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("json");
    document["response"].clone()
}

fn models(name: &str) -> Vec<FetchedModel> {
    parse_models(&response(name))
}

fn models_in(name: &str, key: &str) -> Vec<FetchedModel> {
    parse_models(&response(name)[key])
}

fn find<'a>(models: &'a [FetchedModel], id: &str) -> &'a FetchedModel {
    models
        .iter()
        .find(|model| model.id == id)
        .unwrap_or_else(|| {
            panic!(
                "{id} in {:?}",
                models.iter().map(|m| &m.id).collect::<Vec<_>>()
            )
        })
}

fn price(model: &FetchedModel, key: &str) -> f64 {
    model.cost.as_ref().expect("cost")[key]
        .as_f64()
        .unwrap_or_else(|| panic!("{key} in {:?}", model.cost))
}

fn near(left: f64, right: f64) {
    assert!((left - right).abs() < 1e-9, "{left} != {right}");
}

fn flag(model: &FetchedModel, key: &str) -> Option<bool> {
    model.caps.get(key).and_then(Value::as_bool)
}

fn levels(model: &FetchedModel) -> Vec<String> {
    model.caps["effort"]["supported_levels"]
        .as_array()
        .expect("levels")
        .iter()
        .map(|level| level.as_str().expect("level").to_string())
        .collect()
}

#[test]
fn openai_ids_only_stay_unenriched() {
    let list = models("openai");
    assert!(list.iter().all(|m| m.context.is_none() && m.cost.is_none()));
    assert!(list.iter().all(|m| flag(m, "vision").is_none()));
}

#[test]
fn anthropic_capability_tree_gives_limits_vision_pdf_and_efforts() {
    let list = models("anthropic");
    let opus = find(&list, "claude-opus-5-5");
    assert_eq!(
        (opus.context, opus.max_output),
        (Some(1_000_000), Some(128_000))
    );
    assert_eq!(flag(opus, "vision"), Some(true));
    assert_eq!(flag(opus, "pdf"), Some(true));
    assert_eq!(flag(opus, "structured_output"), Some(true));
    assert_eq!(flag(opus, "reasoning"), Some(true));
    assert_eq!(levels(opus), ["max", "xhigh", "high", "medium", "low"]);
    assert_eq!(flag(opus, "tools"), None);
    assert!(opus.cost.is_none());
}

#[test]
fn gemini_wrapper_reads_token_limits_and_thinking_only() {
    let list = models("google_gemini");
    let pro = find(&list, "gemini-2.5-pro");
    assert_eq!(
        (pro.context, pro.max_output),
        (Some(1_048_576), Some(65_536))
    );
    assert_eq!(flag(pro, "reasoning"), Some(true));
    assert_eq!(flag(pro, "vision"), None);
    assert_eq!(flag(pro, "tools"), None);
}

#[test]
fn openrouter_reads_modalities_parameters_efforts_and_per_token_strings() {
    let list = models("openrouter");
    let astra = find(&list, "openai/gpt-6.2-astra-pro");
    assert_eq!(
        (astra.context, astra.max_output),
        (Some(1_050_000), Some(128_000))
    );
    assert_eq!(flag(astra, "vision"), Some(true));
    assert_eq!(flag(astra, "pdf"), Some(true));
    assert_eq!(flag(astra, "tools"), Some(true));
    assert_eq!(flag(astra, "structured_output"), Some(true));
    assert_eq!(levels(astra), ["max", "xhigh", "high", "medium", "low"]);
    assert_eq!(astra.caps["effort"]["default_level"], "medium");
    assert_eq!(astra.caps["native"]["thinkingCanDisable"], false);
    near(price(astra, "input"), 8.0);
    near(price(astra, "output"), 40.0);
    near(price(astra, "cache_read"), 0.4);
    near(price(astra, "cache_write"), 10.0);
    let nano = find(&list, "google/gemini-nano-banana-3");
    assert_eq!(flag(nano, "image_output"), Some(true));
}

#[test]
fn together_bare_array_prices_are_per_million() {
    let list = models("together");
    let model = find(&list, "Qwen/Qwen3.5-9B");
    assert_eq!(model.context, Some(262_144));
    near(price(model, "input"), 0.17);
    near(price(model, "output"), 0.25);
    assert!(model.chat_usable);
}

#[test]
fn fireworks_control_plane_flags_and_context() {
    let list = models("fireworks");
    let model = find(&list, "accounts/fireworks/models/llama-v3p1-8b-instruct");
    assert_eq!(model.context, Some(131_072));
    assert_eq!(flag(model, "tools"), Some(true));
    assert_eq!(flag(model, "vision"), Some(false));
    assert!(model.cost.is_none());
}

#[test]
fn groq_reads_only_the_context_window() {
    let list = models("groq");
    let model = find(&list, "llama-3.1-8b-instant");
    assert_eq!((model.context, model.max_output), (Some(131_072), None));
    assert!(model.caps.as_object().expect("caps").is_empty());
}

#[test]
fn mistral_capability_booleans_and_base_type_stay_chat_usable() {
    let list = models("mistral");
    let model = find(&list, "mistral-large-latest");
    assert_eq!(model.context, Some(262_144));
    assert_eq!(flag(model, "vision"), Some(true));
    assert_eq!(flag(model, "tools"), Some(true));
    assert_eq!(flag(model, "reasoning"), Some(false));
    assert!(model.chat_usable);
}

#[test]
fn deepseek_effort_levels_modalities_and_limits() {
    let list = models("deepseek");
    let flash = find(&list, "deepseek-flash");
    assert_eq!(
        (flash.context, flash.max_output),
        (Some(1_048_576), Some(393_216))
    );
    assert_eq!(flag(flash, "vision"), Some(true));
    assert_eq!(levels(flash), ["low", "high", "max"]);
    assert_eq!(flash.caps["effort"]["default_level"], "high");
    assert_eq!(flag(find(&list, "deepseek-v4-pro"), "vision"), Some(false));
}

#[test]
fn xai_integer_cents_per_100m_tokens_become_usd_per_million() {
    let list = models("xai");
    let latest = find(&list, "latest");
    near(price(latest, "input"), 1.25);
    near(price(latest, "output"), 2.5);
    near(price(latest, "cache_read"), 0.2);
    assert_eq!(flag(latest, "vision"), Some(true));
    let reasoning = find(&list, "grok-420-reasoning");
    assert_eq!(levels(reasoning), ["low", "medium", "high", "xhigh"]);
    assert_eq!(reasoning.caps["effort"]["default_level"], "high");
}

#[test]
fn cohere_features_list_tools_and_structured_output() {
    let list = models("cohere");
    let model = find(&list, "command-a-03-2025");
    assert_eq!(model.context, Some(256_000));
    assert_eq!(flag(model, "tools"), Some(true));
    assert_eq!(flag(model, "structured_output"), Some(true));
    assert_eq!(flag(model, "vision"), None);
}

#[test]
fn deepinfra_openai_route_prices_are_per_million_and_tags_are_unknown() {
    let list = models_in("deepinfra", "openai_route_response");
    let model = find(&list, "thinkingmachines/Inkling-Small");
    assert_eq!(
        (model.context, model.max_output),
        (Some(524_288), Some(524_288))
    );
    near(price(model, "input"), 0.45);
    near(price(model, "output"), 1.2);
    near(price(model, "cache_read"), 0.099999999);
}

#[test]
fn deepinfra_native_list_converts_cents_per_token_and_reads_tags() {
    let native = response("deepinfra")["native_models_list_response"].clone();
    let list = parse_models(&native);
    let model = find(&list, "nvidia/NVIDIA-Nemotron-3-Super-120B-A12B");
    near(price(model, "input"), 0.075);
    near(price(model, "output"), 0.4);
    assert_eq!(model.context, Some(262_144));
    assert_eq!(model.max_output, None);
    assert_eq!(flag(model, "tools"), Some(true));
    assert_eq!(flag(model, "reasoning"), Some(true));
    assert_eq!(flag(model, "structured_output"), Some(true));
    assert!(model.chat_usable);
}

#[test]
fn novita_decimal_prices_features_and_modalities() {
    let list = models("novita");
    let flash = find(&list, "deepseek/deepseek-v4.1-flash-1017");
    assert_eq!(
        (flash.context, flash.max_output),
        (Some(1_048_576), Some(393_216))
    );
    near(price(flash, "input"), 0.3);
    near(price(flash, "output"), 1.2);
    near(price(flash, "cache_read"), 0.006);
    assert_eq!(flag(flash, "tools"), Some(true));
    assert_eq!(flag(flash, "reasoning"), Some(true));
    assert_eq!(flag(flash, "structured_output"), Some(true));
    assert_eq!(flag(flash, "vision"), Some(true));
}

#[test]
fn siliconflow_cerebras_perplexity_azure_stay_unenriched() {
    for name in ["siliconflow", "cerebras", "perplexity", "azure_openai"] {
        let list = models(name);
        assert!(!list.is_empty(), "{name}");
        assert!(
            list.iter()
                .all(|m| m.context.is_none() && m.cost.is_none() && flag(m, "tools").is_none()),
            "{name}"
        );
    }
}

#[test]
fn huggingface_router_reads_the_first_provider_and_model_level_reasoning() {
    let list = models("huggingface_router");
    let model = find(&list, "Qwen/Qwen4-35B-A3B");
    assert_eq!(model.context, Some(1_048_576));
    assert_eq!(model.max_output, Some(262_144));
    assert_eq!(flag(model, "tools"), Some(true));
    assert_eq!(flag(model, "vision"), Some(true));
    assert_eq!(levels(model), ["xhigh", "high", "low", "none"]);
    assert_eq!(model.caps["native"]["reasoningDefaultEnabled"], true);
    near(price(model, "input"), 0.06);
    near(price(model, "output"), 0.36);
    near(price(model, "cache_read"), 0.003);
}

#[test]
fn litellm_model_info_prices_are_per_single_token() {
    let list = models_in("litellm", "model_info_response");
    let model = find(&list, "claude-haiku-4-5");
    assert_eq!(
        (model.context, model.max_output),
        (Some(200_000), Some(64_000))
    );
    near(price(model, "input"), 1.0);
    near(price(model, "output"), 5.0);
    near(price(model, "cache_read"), 0.1);
    near(price(model, "cache_write"), 1.25);
    assert_eq!(flag(model, "vision"), Some(true));
    assert_eq!(flag(model, "tools"), Some(true));
    assert_eq!(flag(model, "pdf"), Some(true));
    assert_eq!(flag(model, "reasoning"), Some(true));
    assert_eq!(flag(model, "structured_output"), Some(true));
    let plain = models_in("litellm", "v1_models_response");
    assert!(plain[0].context.is_none() && plain[0].cost.is_none());
}

#[test]
fn llamacpp_reads_trained_context_and_image_modality() {
    let list = models_in("llamacpp", "v1_models");
    let model = find(&list, "gemma-3-4b-it-Q4_K_M.gguf");
    assert_eq!(model.context, Some(131_072));
    assert_eq!(flag(model, "vision"), Some(true));
    assert_eq!(flag(model, "audio_input"), Some(false));
}

#[test]
fn lmstudio_v0_type_vlm_and_v1_capabilities() {
    let v0 = models_in("lmstudio", "v0_response");
    let vlm = find(&v0, "qwen2-vl-7b-instruct");
    assert_eq!(vlm.context, Some(32_768));
    assert_eq!(flag(vlm, "vision"), Some(true));
    assert!(vlm.chat_usable);
    let v1 = models_in("lmstudio", "v1_response");
    let qwen = find(&v1, "qwen/qwen3-4b");
    assert_eq!(qwen.context, Some(262_144));
    assert_eq!(flag(qwen, "tools"), Some(true));
    assert_eq!(flag(qwen, "vision"), Some(false));
}

#[test]
fn vllm_reports_the_configured_context_only() {
    let list = models("vllm");
    let model = find(&list, "meta-llama/Llama-3.1-8B-Instruct");
    assert_eq!((model.context, model.max_output), (Some(131_072), None));
    assert!(model.caps.as_object().expect("caps").is_empty());
    assert!(model.cost.is_none());
}

#[test]
fn ollama_show_reads_the_arch_prefixed_context_and_capability_list() {
    let mut show = response("ollama")["api_show_response"].clone();
    show["id"] = json!("llama3.2");
    let list = parse_models(&json!({ "data": [show] }));
    let model = find(&list, "llama3.2");
    assert_eq!(model.context, Some(131_072));
    assert_eq!(flag(model, "tools"), Some(true));
    assert_eq!(flag(model, "vision"), Some(false));
    assert_eq!(flag(model, "reasoning"), Some(false));
    let tags = models_in("ollama", "api_tags_response");
    assert_eq!(find(&tags, "llama3.2:latest").context, None);
}

#[test]
fn models_dev_limits_modalities_efforts_and_per_million_cost() {
    let document = response("models_dev");
    let rows = parse_models_dev(&document);
    let row = rows
        .iter()
        .find(|row| row.model == "deepseek-v4-flash")
        .expect("deepseek row");
    assert_eq!(
        (row.context, row.max_output),
        (Some(1_048_576), Some(393_216))
    );
    assert_eq!(row.caps["vision"], true);
    assert_eq!(row.caps["tools"], true);
    assert_eq!(row.caps["structured_output"], true);
    assert_eq!(
        row.caps["effort"]["supported_levels"],
        json!(["low", "high", "max"])
    );
    near(
        row.cost.as_ref().expect("cost")["input"]
            .as_f64()
            .expect("input"),
        0.15,
    );

    let grok = document["xai-example-with-tiers"]["models"]["grok-4.6"].clone();
    let mut entry = grok;
    entry["id"] = json!("grok-4.6");
    let fetched = parse_models(&json!({ "data": [entry] }));
    let model = find(&fetched, "grok-4.6");
    assert_eq!(
        (model.context, model.max_output),
        (Some(500_000), Some(500_000))
    );
    near(price(model, "input"), 2.0);
    near(price(model, "output"), 6.0);
    near(price(model, "cache_read"), 0.5);
}

#[test]
fn unknown_fields_never_fabricate_a_fact() {
    let list = parse_models(&json!({"data": [
        {"id": "mystery", "foo": {"bar": 1}, "pricing": {"weird": "yes"}, "capabilities": []}
    ]}));
    let model = find(&list, "mystery");
    assert_eq!((model.context, model.max_output), (None, None));
    assert!(model.cost.is_none());
    assert!(model.caps.as_object().expect("caps").is_empty());
}
