use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    pub vision: bool,
    pub pdf: bool,
    pub audio_input: bool,
    pub video_input: bool,
    pub image_output: bool,
    pub audio_output: bool,
    pub tools: bool,
    pub reasoning: bool,
    pub search: bool,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            vision: false,
            pdf: false,
            audio_input: false,
            video_input: false,
            image_output: false,
            audio_output: false,
            tools: true,
            reasoning: false,
            search: false,
        }
    }
}

impl Capabilities {
    pub fn overlay(&mut self, caps: &Value) {
        let Some(object) = caps.as_object() else {
            return;
        };
        for (key, flag) in object {
            let Some(flag) = flag.as_bool() else { continue };
            match key.as_str() {
                "vision" => self.vision = flag,
                "pdf" => self.pdf = flag,
                "audio_input" => self.audio_input = flag,
                "audioInput" => self.audio_input = flag,
                "video_input" => self.video_input = flag,
                "videoInput" => self.video_input = flag,
                "image_output" => self.image_output = flag,
                "imageOutput" => self.image_output = flag,
                "audio_output" => self.audio_output = flag,
                "audioOutput" => self.audio_output = flag,
                "tools" => self.tools = flag,
                "reasoning" => self.reasoning = flag,
                "search" => self.search = flag,
                _ => {}
            }
        }
    }
    pub fn union(self, other: Self) -> Self {
        Self {
            vision: self.vision || other.vision,
            pdf: self.pdf || other.pdf,
            audio_input: self.audio_input || other.audio_input,
            video_input: self.video_input || other.video_input,
            image_output: self.image_output || other.image_output,
            audio_output: self.audio_output || other.audio_output,
            tools: self.tools || other.tools,
            reasoning: self.reasoning || other.reasoning,
            search: self.search || other.search,
        }
    }

    pub fn intersect(self, other: Self) -> Self {
        Self {
            vision: self.vision && other.vision,
            pdf: self.pdf && other.pdf,
            audio_input: self.audio_input && other.audio_input,
            video_input: self.video_input && other.video_input,
            image_output: self.image_output && other.image_output,
            audio_output: self.audio_output && other.audio_output,
            tools: self.tools && other.tools,
            reasoning: self.reasoning && other.reasoning,
            search: self.search && other.search,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct TierRates {
    pub input: f64,
    pub output: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Cost {
    pub input: f64,
    pub output: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_request: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiers: Option<BTreeMap<String, TierRates>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReasoningSupport {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supported_efforts: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    pub default_enabled: bool,
    pub supports_max_tokens: bool,
    pub mandatory: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelItem {
    #[serde(rename = "ref")]
    pub reference: String,
    pub provider: String,
    pub code: String,
    pub id: String,
    pub display: Option<String>,
    pub context: Option<u32>,
    pub max_output: Option<u32>,
    pub capabilities: Capabilities,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities_extra: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_capabilities: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ReasoningSupport>,
    pub cost: Option<Cost>,
    pub source: String,
    pub enabled: bool,
    pub available: bool,
    pub deprecated: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FetchedModel {
    pub id: String,
    pub display: Option<String>,
    pub context: Option<u32>,
    pub max_output: Option<u32>,
    pub caps: Value,
    pub cost: Option<Value>,
    pub model_type: Option<String>,
    pub recommended_api: Option<String>,
    pub apis: Vec<String>,
    pub chat_usable: bool,
}

impl Cost {
    pub fn token_rates(&self) -> (f64, Option<f64>) {
        let picked = self.tiers.as_ref().and_then(|tiers| {
            self.default_tier
                .as_deref()
                .and_then(|name| tiers.get(name))
        });
        match picked {
            Some(tier) => (tier.input, tier.cache_read),
            None => (self.input, self.cache_read),
        }
    }

    pub fn micros(&self, usage: rrouter_core::Usage, tier: Option<&str>) -> u64 {
        let billable = usage.input_tokens
            | usage.output_tokens
            | usage.cache_read_tokens
            | usage.cache_write_tokens
            != 0;
        if !billable {
            return 0;
        }
        let picked = self.tiers.as_ref().and_then(|tiers| {
            tier.and_then(|name| tiers.get(name)).or_else(|| {
                self.default_tier
                    .as_deref()
                    .and_then(|name| tiers.get(name))
            })
        });
        let (input, output, cache_read, cache_write) = match picked {
            Some(t) => (t.input, t.output, t.cache_read, t.cache_write),
            None => (self.input, self.output, self.cache_read, self.cache_write),
        };
        let tokens = f64::from(usage.input_tokens) * input
            + f64::from(usage.output_tokens) * output
            + f64::from(usage.cache_read_tokens) * cache_read.unwrap_or(0.0)
            + f64::from(usage.cache_write_tokens) * cache_write.unwrap_or(0.0);
        let flat = self.request.unwrap_or(0.0) * 1_000_000.0;
        let floor = self.min_request.unwrap_or(0.0) * 1_000_000.0;
        let total = (tokens + flat).max(floor);
        if !total.is_finite() || total <= 0.0 {
            return 0;
        }
        total.round().min(u64::MAX as f64) as u64
    }
}

pub struct Facts {
    pub context: Option<u32>,
    pub max_output: Option<u32>,
    pub caps: Map<String, Value>,
    pub cost: Option<Value>,
}

pub fn normalize(entry: &Map<String, Value>) -> Facts {
    let root = Value::Object(entry.clone());
    let mut caps = Map::new();
    read_caps(&root, &mut caps);
    read_efforts(&root, &mut caps);
    let mut context = limit(&root, CONTEXT);
    let mut max_output = limit(&root, MAX_OUTPUT);
    let ambiguous = limit(&root, &[AMBIGUOUS_LIMIT]);
    match (context, max_output) {
        (Some(_), None) => max_output = ambiguous,
        (None, _) => context = ambiguous,
        _ => {}
    }
    Facts {
        context,
        max_output,
        caps,
        cost: read_cost(&root),
    }
}

const CONTEXT: &[&str] = &[
    "context_window",
    "context_length",
    "max_context",
    "context",
    "contextLength",
    "context_size",
    "max_context_length",
    "max_model_len",
    "max_input_tokens",
    "inputTokenLimit",
    "limit.context",
    "top_provider.context_length",
    "metadata.context_length",
    "capabilities.contextWindow",
    "model_info.max_input_tokens",
    "model_info.*context_length",
    "meta.n_ctx_train",
    "providers[].context_length",
];

const AMBIGUOUS_LIMIT: &str = "max_tokens";

const MAX_OUTPUT: &[&str] = &[
    "max_output_tokens",
    "max_completion_tokens",
    "max_output",
    "maxOutput",
    "outputTokenLimit",
    "limit.output",
    "top_provider.max_completion_tokens",
    "capabilities.maxOutput",
    "model_info.max_output_tokens",
    "metadata.max_tokens",
    "providers[].max_completion_tokens",
];

enum Rule {
    Flag(&'static str),
    Has(&'static str, &'static [&'static str], bool),
    Is(&'static str, &'static str),
}
use Rule::{Flag, Has, Is};

const CAPS: &[(&str, &[Rule])] = &[
    (
        "vision",
        &[
            Has("input_modalities", &["image"], true),
            Has("architecture.input_modalities", &["image"], true),
            Has("modalities.input", &["image"], true),
            Has("supported_modalities", &["image"], true),
            Has("modality", &["image"], true),
            Flag("supports_vision"),
            Flag("model_options.supports_vision"),
            Flag("model_info.supports_vision"),
            Flag("capabilities.vision"),
            Flag("capabilities.image_input.supported"),
            Flag("supportsImageInput"),
            Flag("providers[].supports_vision"),
            Has("capabilities", &["vision"], true),
            Has("tags", &["vlm", "vision"], false),
            Is("type", "vlm"),
        ],
    ),
    (
        "pdf",
        &[
            Has("input_modalities", &["pdf", "file"], true),
            Has("architecture.input_modalities", &["pdf", "file"], true),
            Has("modalities.input", &["pdf", "file"], true),
            Flag("supports_pdf"),
            Flag("supports_pdf_input"),
            Flag("model_info.supports_pdf_input"),
            Flag("capabilities.pdf"),
            Flag("capabilities.pdf_input.supported"),
        ],
    ),
    (
        "audio_input",
        &[
            Has("input_modalities", &["audio"], true),
            Has("architecture.input_modalities", &["audio"], true),
            Has("modalities.input", &["audio"], true),
            Flag("supports_audio_input"),
            Flag("capabilities.audioInput"),
            Flag("capabilities.audio_input"),
        ],
    ),
    (
        "video_input",
        &[
            Has("input_modalities", &["video"], true),
            Has("architecture.input_modalities", &["video"], true),
            Has("modalities.input", &["video"], true),
            Flag("supports_video_input"),
            Flag("capabilities.videoInput"),
            Flag("capabilities.video_input"),
        ],
    ),
    (
        "image_output",
        &[
            Has("output_modalities", &["image"], true),
            Has("architecture.output_modalities", &["image"], true),
            Has("modalities.output", &["image"], true),
            Flag("supports_image_output"),
            Flag("capabilities.imageOutput"),
            Flag("capabilities.image_output"),
        ],
    ),
    (
        "audio_output",
        &[
            Has("output_modalities", &["audio"], true),
            Has("architecture.output_modalities", &["audio"], true),
            Has("modalities.output", &["audio"], true),
            Flag("supports_audio_output"),
            Flag("capabilities.audioOutput"),
            Flag("capabilities.audio_output"),
        ],
    ),
    (
        "tools",
        &[
            Flag("supports_tools"),
            Flag("model_options.supports_tools"),
            Flag("supports_function_calling"),
            Flag("model_info.supports_function_calling"),
            Flag("capabilities.tools"),
            Flag("capabilities.function_calling"),
            Flag("capabilities.trained_for_tool_use"),
            Flag("supportsTools"),
            Flag("tool_call"),
            Flag("providers[].supports_tools"),
            Has("supported_parameters", &["tools"], true),
            Has("capabilities", &["tools"], true),
            Has(
                "features",
                &["tools", "function-calling", "function_calling"],
                false,
            ),
            Has("tags", &["tools"], false),
        ],
    ),
    (
        "reasoning",
        &[
            Flag("supports_reasoning"),
            Flag("model_options.supports_reasoning"),
            Flag("model_info.supports_reasoning"),
            Flag("capabilities.reasoning"),
            Flag("capabilities.thinking.supported"),
            Flag("reasoning"),
            Flag("thinking"),
            Has(
                "supported_parameters",
                &["reasoning", "reasoning_effort", "include_reasoning"],
                true,
            ),
            Has("capabilities", &["thinking", "reasoning"], true),
            Has("features", &["reasoning"], false),
            Has("tags", &["reasoning"], false),
        ],
    ),
    (
        "search",
        &[
            Flag("supports_search"),
            Flag("supports_web_search"),
            Flag("capabilities.search"),
        ],
    ),
    (
        "structured_output",
        &[
            Flag("supports_structured_output"),
            Flag("supports_response_schema"),
            Flag("model_info.supports_response_schema"),
            Flag("structured_output"),
            Flag("capabilities.structured_outputs.supported"),
            Flag("providers[].supports_structured_output"),
            Has(
                "supported_parameters",
                &["structured_outputs", "response_format"],
                true,
            ),
            Has(
                "features",
                &["structured-outputs", "json_schema", "json_mode"],
                false,
            ),
            Has("tags", &["structured-output", "json"], false),
        ],
    ),
];

const EFFORT_LISTS: &[&str] = &[
    "reasoning.supported_efforts",
    "effort.supported_levels",
    "capabilities.reasoning_effort",
    "capabilities.supported_efforts",
];
const EFFORT_OPTIONS: &str = "reasoning_options[]";
const EFFORT_MAPS: &str = "capabilities.effort";
const EFFORT_DEFAULTS: &[&str] = &[
    "reasoning.default_effort",
    "effort.default_level",
    "capabilities.default_reasoning_effort",
];
const EFFORT_MANDATORY: &str = "reasoning.mandatory";
const EFFORT_DEFAULT_ENABLED: &str = "reasoning.default_enabled";
const EFFORT_ORDER: &[&str] = &["max", "xhigh", "high", "medium", "low", "minimal", "none"];

fn segments<'a>(root: &'a Value, path: &str) -> Vec<&'a Value> {
    let mut current = vec![root];
    for segment in path.split('.') {
        let mut next = Vec::new();
        for value in current {
            let Some(object) = value.as_object() else {
                continue;
            };
            if let Some(suffix) = segment.strip_prefix('*') {
                next.extend(
                    object
                        .iter()
                        .filter(|(key, _)| key.ends_with(suffix))
                        .map(|(_, inner)| inner),
                );
            } else if let Some(name) = segment.strip_suffix("[]") {
                if let Some(items) = object.get(name).and_then(Value::as_array) {
                    next.extend(items.iter());
                }
            } else if let Some(inner) = object.get(segment) {
                next.push(inner);
            }
        }
        current = next;
    }
    current
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|v| v.is_finite())
}

fn limit(root: &Value, paths: &[&str]) -> Option<u32> {
    paths.iter().find_map(|path| {
        segments(root, path)
            .into_iter()
            .filter_map(number)
            .filter(|n| *n >= 1.0 && n.fract() == 0.0)
            .filter_map(|n| u32::try_from(n as u64).ok())
            .max()
    })
}

fn words(value: &Value) -> Option<Vec<String>> {
    match value {
        Value::Array(items) => Some(
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|item| item.trim().to_lowercase())
                .collect(),
        ),
        Value::String(text) => Some(
            text.split("->")
                .next()
                .unwrap_or("")
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                .filter(|word| !word.is_empty())
                .map(str::to_lowercase)
                .collect(),
        ),
        _ => None,
    }
}

fn judge(root: &Value, rule: &Rule) -> Option<bool> {
    match rule {
        Flag(path) => {
            let flags: Vec<bool> = segments(root, path)
                .into_iter()
                .filter_map(Value::as_bool)
                .collect();
            if flags.is_empty() {
                None
            } else {
                Some(flags.iter().any(|flag| *flag))
            }
        }
        Has(path, needles, closed) => {
            let lists: Vec<Vec<String>> = segments(root, path)
                .into_iter()
                .filter_map(words)
                .filter(|list| !list.is_empty())
                .collect();
            if lists.is_empty() {
                return None;
            }
            let found = lists
                .iter()
                .flatten()
                .any(|word| needles.contains(&word.as_str()));
            (found || *closed).then_some(found)
        }
        Is(path, wanted) => {
            let found = segments(root, path)
                .into_iter()
                .filter_map(Value::as_str)
                .any(|text| text.trim().eq_ignore_ascii_case(wanted));
            found.then_some(true)
        }
    }
}

fn read_caps(root: &Value, caps: &mut Map<String, Value>) {
    for (name, rules) in CAPS {
        if let Some(flag) = rules.iter().find_map(|rule| judge(root, rule)) {
            caps.insert((*name).to_string(), Value::Bool(flag));
        }
    }
}

fn level_names(root: &Value) -> Vec<String> {
    let mut levels: Vec<String> = EFFORT_LISTS
        .iter()
        .flat_map(|path| segments(root, path))
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_str)
        .map(|level| level.trim().to_lowercase())
        .filter(|level| !level.is_empty())
        .collect();
    if levels.is_empty() {
        levels = segments(root, EFFORT_OPTIONS)
            .into_iter()
            .filter(|option| option.get("type").and_then(Value::as_str) == Some("effort"))
            .filter_map(|option| option.get("values").and_then(Value::as_array))
            .flatten()
            .filter_map(Value::as_str)
            .map(|level| level.trim().to_lowercase())
            .collect();
    }
    if levels.is_empty() {
        levels = segments(root, EFFORT_MAPS)
            .into_iter()
            .filter_map(Value::as_object)
            .flat_map(|map| {
                map.iter().filter(|(name, value)| {
                    EFFORT_ORDER.contains(&name.as_str())
                        && value.get("supported").and_then(Value::as_bool) == Some(true)
                })
            })
            .map(|(name, _)| name.clone())
            .collect();
        levels.sort_by_key(|level| EFFORT_ORDER.iter().position(|known| known == level));
    }
    let mut seen = Vec::new();
    levels.retain(|level| {
        let fresh = !seen.contains(level);
        seen.push(level.clone());
        fresh
    });
    levels
}

fn read_efforts(root: &Value, caps: &mut Map<String, Value>) {
    let levels = level_names(root);
    if levels.is_empty() {
        return;
    }
    caps.insert(
        "reasoning".to_string(),
        Value::Bool(levels.iter().any(|level| level != "none")),
    );
    let mut effort = Map::new();
    effort.insert(
        "supported_levels".to_string(),
        Value::Array(levels.into_iter().map(Value::String).collect()),
    );
    let default = EFFORT_DEFAULTS
        .iter()
        .flat_map(|path| segments(root, path))
        .find_map(Value::as_str)
        .map(|level| level.trim().to_lowercase())
        .filter(|level| !level.is_empty());
    if let Some(default) = default {
        effort.insert("default_level".to_string(), Value::String(default));
    }
    caps.insert("effort".to_string(), Value::Object(effort));
    let flag = |path: &str| segments(root, path).into_iter().find_map(Value::as_bool);
    let mut native = Map::new();
    if flag(EFFORT_MANDATORY) == Some(true) {
        native.insert("thinkingCanDisable".to_string(), Value::Bool(false));
    }
    if let Some(on) = flag(EFFORT_DEFAULT_ENABLED) {
        native.insert("reasoningDefaultEnabled".to_string(), Value::Bool(on));
    }
    if !native.is_empty() {
        caps.insert("native".to_string(), Value::Object(native));
    }
}

#[derive(Clone, Copy)]
enum Unit {
    PerMillion,
    PerToken,
    CentsPerToken,
    CentsPer100M,
    TenThousandthPerMillion,
}
use Unit::{CentsPer100M, CentsPerToken, PerMillion, PerToken, TenThousandthPerMillion};

const LEAVES: &[(&str, Unit)] = &[
    ("price_per_m_decimal", PerMillion),
    ("price_per_m", TenThousandthPerMillion),
    ("price", PerMillion),
];

type Aliases = &'static [&'static str];

struct Schema {
    block: &'static str,
    unit: Unit,
    input: Aliases,
    output: Aliases,
    cache_read: Aliases,
    cache_write: Aliases,
}

const SCHEMAS: &[Schema] = &[
    Schema {
        block: "",
        unit: PerMillion,
        input: &["price_per_input_token"],
        output: &["price_per_output_token"],
        cache_read: &["cached_input_price"],
        cache_write: &["cache_creation_price"],
    },
    Schema {
        block: "cost.text",
        unit: PerMillion,
        input: &["input"],
        output: &["output"],
        cache_read: &["cache_read", "cached_input"],
        cache_write: &["cache_write"],
    },
    Schema {
        block: "cost",
        unit: PerMillion,
        input: &["input"],
        output: &["output"],
        cache_read: &["cache_read"],
        cache_write: &["cache_write"],
    },
    Schema {
        block: "pricing",
        unit: PerToken,
        input: &["prompt"],
        output: &["completion"],
        cache_read: &["input_cache_read"],
        cache_write: &["input_cache_write"],
    },
    Schema {
        block: "pricing",
        unit: PerMillion,
        input: &["input", "input_tokens"],
        output: &["output", "output_tokens"],
        cache_read: &[
            "input_cache_read",
            "cache_read",
            "cached_input",
            "cache_read_tokens",
        ],
        cache_write: &["input_cache_write", "cache_write"],
    },
    Schema {
        block: "providers[].pricing",
        unit: PerMillion,
        input: &["input"],
        output: &["output"],
        cache_read: &["input_cache_read", "cache_read"],
        cache_write: &["input_cache_write", "cache_write"],
    },
    Schema {
        block: "metadata.pricing",
        unit: PerMillion,
        input: &["input_tokens"],
        output: &["output_tokens"],
        cache_read: &["cache_read_tokens"],
        cache_write: &[],
    },
    Schema {
        block: "pricing",
        unit: CentsPerToken,
        input: &["cents_per_input_token"],
        output: &["cents_per_output_token"],
        cache_read: &[],
        cache_write: &[],
    },
    Schema {
        block: "",
        unit: CentsPer100M,
        input: &["prompt_text_token_price"],
        output: &["completion_text_token_price"],
        cache_read: &["cached_prompt_text_token_price"],
        cache_write: &[],
    },
    Schema {
        block: "model_info",
        unit: PerToken,
        input: &["input_cost_per_token"],
        output: &["output_cost_per_token"],
        cache_read: &["cache_read_input_token_cost"],
        cache_write: &["cache_creation_input_token_cost"],
    },
    Schema {
        block: "",
        unit: PerToken,
        input: &["input_cost_per_token"],
        output: &["output_cost_per_token"],
        cache_read: &["cache_read_input_token_cost"],
        cache_write: &["cache_creation_input_token_cost"],
    },
];

const TIER_BLOCKS: &[&str] = &["pricing_usd_per_million_tokens"];
const TIER_ORDER: &str = "service_tiers";
const MODE_PATH: &str = "pricing_mode";
const REQUEST_PRICES: &[&str] = &["price_per_request", "pricing.request"];
const MIN_REQUEST_PRICES: &[&str] = &["min_price_per_request"];

fn per_million(value: f64, unit: Unit) -> f64 {
    let scaled = match unit {
        PerMillion => return value,
        PerToken => value * 1e6,
        CentsPerToken => value * 1e4,
        CentsPer100M | TenThousandthPerMillion => value * 1e-4,
    };
    if scaled == 0.0 {
        0.0
    } else {
        (scaled * 1e6).round() / 1e6
    }
}

fn price_at(root: &Value, aliases: Aliases, unit: Unit) -> Option<f64> {
    aliases.iter().find_map(|alias| {
        segments(root, alias).into_iter().find_map(|value| {
            let (raw, unit) = match value {
                Value::Object(_) => LEAVES.iter().find_map(|(leaf, leaf_unit)| {
                    value
                        .get(*leaf)
                        .and_then(number)
                        .map(|raw| (raw, *leaf_unit))
                })?,
                other => (number(other)?, unit),
            };
            (raw >= 0.0).then(|| per_million(raw, unit))
        })
    })
}

fn rates(
    input: f64,
    output: f64,
    cache_read: Option<f64>,
    cache_write: Option<f64>,
) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("input".into(), Value::from(input));
    map.insert("output".into(), Value::from(output));
    if let Some(value) = cache_read {
        map.insert("cache_read".into(), Value::from(value));
    }
    if let Some(value) = cache_write {
        map.insert("cache_write".into(), Value::from(value));
    }
    map
}

fn token_rates(root: &Value) -> Option<Map<String, Value>> {
    SCHEMAS.iter().find_map(|schema| {
        let blocks = if schema.block.is_empty() {
            vec![root]
        } else {
            segments(root, schema.block)
        };
        blocks.into_iter().find_map(|block| {
            Some(rates(
                price_at(block, schema.input, schema.unit)?,
                price_at(block, schema.output, schema.unit)?,
                price_at(block, schema.cache_read, schema.unit),
                price_at(block, schema.cache_write, schema.unit),
            ))
        })
    })
}

fn tiered_rates(root: &Value) -> Option<Map<String, Value>> {
    let block = TIER_BLOCKS
        .iter()
        .find_map(|path| segments(root, path).into_iter().find_map(Value::as_object))?;
    let mut tiers = Map::new();
    for (name, tier) in block {
        if let (Some(input), Some(output)) = (
            price_at(tier, &["input"], PerMillion),
            price_at(tier, &["output"], PerMillion),
        ) {
            let cache_read = price_at(tier, &["cached_input", "cache_read"], PerMillion);
            tiers.insert(
                name.clone(),
                Value::Object(rates(input, output, cache_read, None)),
            );
        }
    }
    let listed = segments(root, TIER_ORDER)
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_str);
    let default = listed
        .filter(|name| tiers.contains_key(*name))
        .map(str::to_string)
        .next()
        .or_else(|| tiers.keys().next().cloned())?;
    let mut cost = tiers.get(&default)?.as_object()?.clone();
    cost.insert("default_tier".into(), Value::String(default));
    cost.insert("tiers".into(), Value::Object(tiers));
    Some(cost)
}

fn request_price(root: &Value, paths: Aliases) -> Option<f64> {
    price_at(root, paths, PerMillion).filter(|price| *price > 0.0)
}

fn read_cost(root: &Value) -> Option<Value> {
    let request_mode = segments(root, MODE_PATH)
        .into_iter()
        .any(|mode| mode.as_str() == Some("request"));
    let request = request_price(root, REQUEST_PRICES);
    let mut cost = if request_mode {
        request?;
        rates(0.0, 0.0, None, None)
    } else {
        tiered_rates(root)
            .or_else(|| token_rates(root))
            .or_else(|| request.map(|_| rates(0.0, 0.0, None, None)))?
    };
    if let Some(request) = request {
        cost.insert("request".into(), Value::from(request));
    }
    if !request_mode {
        if let Some(min) = request_price(root, MIN_REQUEST_PRICES) {
            cost.insert("min_request".into(), Value::from(min));
        }
    }
    Some(Value::Object(cost))
}
