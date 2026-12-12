use std::collections::HashMap;

const RETIRED: &[(&str, &str)] = &[
    ("claude", "claude-3-7-sonnet"),
    ("anthropic", "claude-3-7-sonnet"),
    ("claude", "claude-3-5-"),
    ("anthropic", "claude-3-5-"),
    ("claude", "claude-3-opus"),
    ("anthropic", "claude-3-opus"),
    ("claude", "claude-3-haiku"),
    ("anthropic", "claude-3-haiku"),
    ("openai", "gpt-4-turbo"),
    ("openai", "gpt-4-0613"),
    ("codex", "gpt-5-codex"),
];

pub fn is_retired(provider: &str, id: &str) -> bool {
    RETIRED
        .iter()
        .any(|(p, prefix)| *p == provider && id.starts_with(prefix))
}

pub fn recency(id: &str) -> (Vec<u64>, Vec<u64>) {
    let mut version = Vec::new();
    let mut date = Vec::new();
    let mut digits = String::new();
    for ch in id.chars().chain(std::iter::once('-')) {
        if ch.is_ascii_digit() {
            digits.push(ch);
            continue;
        }
        if digits.is_empty() {
            continue;
        }
        if let Ok(number) = digits.parse::<u64>() {
            if number >= 19_000_000 {
                date.push(number);
            } else {
                version.push(number);
            }
        }
        digits.clear();
    }
    (version, date)
}

pub fn probe_class(id: &str) -> u8 {
    let id = id.to_ascii_lowercase();
    let cheap = [
        "haiku", "flash", "mini", "lite", "nano", "instant", "8b", "oss",
    ];
    let heavy = ["opus", "pro", "ultra", "max"];
    if cheap.iter().any(|needle| id.contains(needle)) {
        0
    } else if heavy.iter().any(|needle| id.contains(needle)) {
        2
    } else {
        1
    }
}

pub fn compare_newest(a: &str, b: &str) -> std::cmp::Ordering {
    let (av, ad) = recency(a);
    let (bv, bd) = recency(b);
    let width = av.len().max(bv.len());
    for index in 0..width {
        let left = av.get(index).copied().unwrap_or(0);
        let right = bv.get(index).copied().unwrap_or(0);
        match right.cmp(&left) {
            std::cmp::Ordering::Equal => {}
            other => return other,
        }
    }
    let width = ad.len().max(bd.len());
    for index in 0..width {
        let left = ad.get(index).copied().unwrap_or(0);
        let right = bd.get(index).copied().unwrap_or(0);
        match right.cmp(&left) {
            std::cmp::Ordering::Equal => {}
            other => return other,
        }
    }
    a.cmp(b)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub provider: String,
    pub max_tokens: Option<u32>,
}

type ModelRow = (&'static str, Option<u32>);
type ProviderRow = (&'static str, &'static [ModelRow]);

const BUILTIN: &[ProviderRow] = &[
    (
        "claude",
        &[
            (concat!("claude", "-opus-4-1"), Some(64_000)),
            (concat!("claude", "-sonnet-4-5"), Some(64_000)),
            (concat!("claude", "-sonnet-4"), Some(64_000)),
            (concat!("claude", "-haiku-4-5"), Some(64_000)),
        ],
    ),
    (
        "anthropic",
        &[
            (concat!("claude", "-opus-4-1"), Some(64_000)),
            (concat!("claude", "-sonnet-4-5"), Some(64_000)),
            (concat!("claude", "-sonnet-4"), Some(64_000)),
            (concat!("claude", "-haiku-4-5"), Some(64_000)),
        ],
    ),
    (
        "codex",
        &[
            ("gpt-6.3-astra", Some(128_000)),
            ("gpt-6.2-astra", Some(128_000)),
            ("gpt-6.2-sol", Some(128_000)),
            ("gpt-6.1-sol", Some(128_000)),
            ("gpt-6.1-terra", Some(128_000)),
            ("gpt-6-astra", Some(128_000)),
            ("gpt-6-luna", Some(128_000)),
            ("gpt-6-sol", Some(128_000)),
            ("gpt-5.6-luna", Some(128_000)),
            ("gpt-5.6-sol", Some(128_000)),
            ("gpt-5.6-terra", Some(128_000)),
            ("gpt-reserve", None),
        ],
    ),
    (
        "openai",
        &[
            ("gpt-5", Some(128_000)),
            ("gpt-5-mini", Some(128_000)),
            ("gpt-4.1", Some(32_768)),
            ("gpt-4.1-mini", Some(32_768)),
            ("o4-mini", Some(100_000)),
            ("text-embedding-3-large", None),
        ],
    ),
    (
        "github",
        &[
            ("gpt-4.1", Some(16_384)),
            ("gpt-4o", Some(16_384)),
            ("gpt-4o-mini", Some(16_384)),
            (concat!("claude", "-sonnet-4"), Some(64_000)),
            ("o3-mini", Some(100_000)),
            ("gemini-2.5-pro", Some(64_000)),
        ],
    ),
    (
        "deepseek",
        &[
            ("deepseek-chat", Some(8_192)),
            ("deepseek-reasoner", Some(8_192)),
            ("deepseek-coder", Some(8_192)),
            ("deepseek-v3.1", Some(8_192)),
            ("deepseek-v3.2-exp", Some(8_192)),
        ],
    ),
    (
        "gemini",
        &[
            ("gemini-2.5-pro", Some(65_536)),
            ("gemini-2.5-flash", Some(65_536)),
            ("gemini-2.5-flash-lite", Some(65_536)),
            ("gemini-2.0-flash", Some(8_192)),
            ("text-embedding-004", None),
        ],
    ),
    (
        "groq",
        &[
            ("llama-3.3-70b-versatile", Some(32_768)),
            ("llama-3.1-8b-instant", Some(8_192)),
            ("qwen/qwen3-32b", Some(32_768)),
            ("moonshotai/kimi-k2-instruct", Some(16_384)),
            ("openai/gpt-oss-120b", Some(32_768)),
        ],
    ),
    (
        "openrouter",
        &[
            (concat!("anthropic/claude", "-sonnet-4-5"), Some(64_000)),
            ("openai/gpt-5", Some(128_000)),
            ("google/gemini-2.5-pro", Some(65_536)),
            ("deepseek/deepseek-chat", Some(8_192)),
            ("meta-llama/llama-3.3-70b-instruct", Some(32_768)),
        ],
    ),
    (
        "xai",
        &[
            ("grok-4", Some(32_768)),
            ("grok-code-fast-1", Some(32_768)),
            ("grok-3", Some(32_768)),
            ("grok-3-mini", Some(32_768)),
            ("grok-2-vision-1212", Some(8_192)),
        ],
    ),
    (
        "mistral",
        &[
            ("mistral-large-latest", Some(32_768)),
            ("mistral-medium-latest", Some(32_768)),
            ("mistral-small-latest", Some(32_768)),
            ("codestral-latest", Some(32_768)),
            ("magistral-medium-latest", Some(32_768)),
        ],
    ),
    (
        "together",
        &[
            ("meta-llama/Llama-3.3-70B-Instruct-Turbo", Some(8_192)),
            ("Qwen/Qwen2.5-Coder-32B-Instruct", Some(8_192)),
            ("deepseek-ai/DeepSeek-V3", Some(8_192)),
            ("mistralai/Mixtral-8x7B-Instruct-v0.1", Some(8_192)),
            ("google/gemma-2-27b-it", Some(8_192)),
        ],
    ),
    (
        "cerebras",
        &[
            ("llama-3.3-70b", Some(32_768)),
            ("llama-4-maverick-17b-128e-instruct", Some(32_768)),
            ("qwen-3-32b", Some(32_768)),
            ("gpt-oss-120b", Some(32_768)),
            ("llama3.1-8b", Some(8_192)),
        ],
    ),
    (
        "ollama",
        &[
            ("llama3.3", Some(8_192)),
            ("qwen3", Some(8_192)),
            ("deepseek-r1", Some(8_192)),
            ("gemma3", Some(8_192)),
            ("codellama", Some(8_192)),
        ],
    ),
];

pub fn core_of(model: &str) -> &str {
    let mut end = 0usize;
    for seg in model.split('-') {
        let ascii_name = !seg.is_empty()
            && seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_');
        let dateish = seg.len() >= 4 && seg.chars().all(|c| c.is_ascii_digit());
        if !ascii_name || dateish {
            break;
        }
        end += seg.len() + 1;
    }
    match end {
        0 => model,
        n => &model[..n - 1],
    }
}

const MODELS_DEV_ALIASES: &[(&str, &str)] = &[
    ("codex", "openai"),
    ("claude", "anthropic"),
    ("gemini", "google"),
    ("github", "github-copilot"),
    ("glm", "zai"),
    ("kimi", "moonshotai"),
    ("qwen", "alibaba"),
    ("hunyuan", "tencent"),
];

pub fn models_dev_provider(id: &str) -> &str {
    MODELS_DEV_ALIASES
        .iter()
        .find(|(ours, _)| *ours == id)
        .map(|(_, dev)| *dev)
        .unwrap_or(id)
}

pub fn registry_providers(models_dev_id: &str) -> Vec<&'static str> {
    MODELS_DEV_ALIASES
        .iter()
        .filter(|(_, dev)| *dev == models_dev_id)
        .map(|(ours, _)| *ours)
        .collect()
}

pub fn ingest_providers(models_dev_id: &str) -> Vec<&'static str> {
    registry_providers(models_dev_id)
        .into_iter()
        .filter(|ours| *ours != "codex")
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    by_model: HashMap<String, Vec<ModelInfo>>,
    by_core: HashMap<String, Vec<String>>,
    by_lower: HashMap<String, String>,
}

impl Catalog {
    pub fn builtin() -> Self {
        let mut by_model: HashMap<String, Vec<ModelInfo>> = HashMap::new();
        for (provider, models) in BUILTIN {
            for (id, max_tokens) in *models {
                by_model.entry(id.to_string()).or_default().push(ModelInfo {
                    id: id.to_string(),
                    provider: (*provider).to_string(),
                    max_tokens: *max_tokens,
                });
            }
        }
        Self::from_map(by_model)
    }

    fn from_map(by_model: HashMap<String, Vec<ModelInfo>>) -> Self {
        let mut by_core: HashMap<String, Vec<String>> = HashMap::new();
        let mut by_lower: HashMap<String, String> = HashMap::with_capacity(by_model.len());
        for id in by_model.keys() {
            by_core
                .entry(core_of(id).to_string())
                .or_default()
                .push(id.clone());
            let lower = id.to_ascii_lowercase();
            if !by_lower.contains_key(&lower) || *id == lower {
                by_lower.insert(lower, id.clone());
            }
        }
        for ids in by_core.values_mut() {
            ids.sort();
        }
        Self {
            by_model,
            by_core,
            by_lower,
        }
    }

    pub fn canonical_id<'a>(&'a self, model: &'a str) -> Option<&'a str> {
        if self.by_model.contains_key(model) {
            return Some(model);
        }
        self.by_lower
            .get(&model.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn resolve(&self, model: &str) -> Vec<ModelInfo> {
        if let Some(canonical) = self.canonical_id(model) {
            if let Some(hit) = self.by_model.get(canonical) {
                return hit.clone();
            }
        }
        let want_embedding = model.contains("embedding");
        let Some(ids) = self.by_core.get(core_of(model)) else {
            return Vec::new();
        };
        let mut out: Vec<ModelInfo> = ids
            .iter()
            .filter_map(|id| self.by_model.get(id))
            .flatten()
            .filter(|m| m.id.contains("embedding") == want_embedding)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.provider.cmp(&b.provider).then_with(|| a.id.cmp(&b.id)));
        out
    }

    pub fn all(&self) -> Vec<ModelInfo> {
        let mut out: Vec<ModelInfo> = self.by_model.values().flatten().cloned().collect();
        out.sort_by(|a, b| a.provider.cmp(&b.provider).then_with(|| a.id.cmp(&b.id)));
        out
    }

    pub fn is_known(&self, model: &str) -> bool {
        self.by_model.contains_key(model) || self.by_core.contains_key(core_of(model))
    }

    pub fn with_custom(mut self, extra: Vec<ModelInfo>) -> Self {
        for info in extra {
            self.by_model.insert(info.id.clone(), vec![info]);
        }
        Self::from_map(self.by_model)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_ordering_reads_versions_and_dates() {
        let mut ids = vec![
            "claude-3-7-sonnet-latest",
            "claude-sonnet-4",
            "claude-sonnet-4-5",
            "claude-haiku-4-5",
            "gemini-2.5-pro",
            "claude-3-5-sonnet-20241022",
        ];
        ids.sort_by(|a, b| compare_newest(a, b));
        assert_eq!(
            ids,
            vec![
                "claude-haiku-4-5",
                "claude-sonnet-4-5",
                "claude-sonnet-4",
                "claude-3-7-sonnet-latest",
                "claude-3-5-sonnet-20241022",
                "gemini-2.5-pro",
            ]
        );
        assert_eq!(
            recency("claude-3-5-sonnet-20241022"),
            (vec![3, 5], vec![20_241_022])
        );
    }

    #[test]
    fn probe_classes_prefer_small_families() {
        assert_eq!(probe_class("claude-haiku-4-5"), 0);
        assert_eq!(probe_class("claude-sonnet-4-5"), 1);
        assert_eq!(probe_class("claude-opus-4-1"), 2);
        assert_eq!(probe_class("gemini-2.5-flash"), 0);
    }

    #[test]
    fn retired_families_are_recognised_per_provider() {
        assert!(is_retired("claude", "claude-3-7-sonnet-latest"));
        assert!(is_retired("anthropic", "claude-3-5-sonnet-20241022"));
        assert!(!is_retired("claude", "claude-sonnet-4-5"));
        assert!(!is_retired("openrouter", "anthropic/claude-3-7-sonnet"));
    }

    #[test]
    fn builtin_has_at_least_four_models_per_provider() {
        let catalog = Catalog::builtin();
        for (provider, models) in BUILTIN {
            assert!(models.len() >= 4, "{provider} has {}", models.len());
        }
        assert_eq!(
            catalog.all().len(),
            BUILTIN.iter().map(|(_, m)| m.len()).sum::<usize>()
        );
    }

    #[test]
    fn resolves_exact_and_suffixed_ids() {
        let catalog = Catalog::builtin();
        let hit = catalog.resolve("gpt-4.1");
        assert!(hit.iter().any(|m| m.provider == "openai"));
        assert!(hit.iter().any(|m| m.provider == "github"));

        let suffixed = catalog.resolve("gpt-4o-2024-08-06");
        assert_eq!(suffixed.len(), 1);
        assert_eq!(suffixed[0].provider, "github");
        assert_eq!(suffixed[0].id, "gpt-4o");

        assert!(catalog.resolve("no-such-model-xyz").is_empty());
        assert!(!catalog.is_known("no-such-model-xyz"));
    }

    #[test]
    fn dotted_versions_do_not_fold_into_the_family_core() {
        let catalog = Catalog::builtin();
        assert!(
            catalog.resolve("deepseek-v4.1-flash").is_empty(),
            "an unknown dotted version must not borrow another family's providers"
        );
        assert!(catalog
            .resolve("deepseek-v3.2-exp")
            .iter()
            .any(|model| model.provider == "deepseek"));
        assert!(catalog
            .resolve("gpt-4o-2024-08-06")
            .iter()
            .any(|model| model.provider == "github"));
    }

    #[test]
    fn embedding_and_chat_namespaces_do_not_cross_resolve() {
        let catalog = Catalog::builtin();
        let emb = catalog.resolve("text-embedding-3-large");
        assert_eq!(emb.len(), 1);
        assert_eq!(emb[0].provider, "openai");
        assert!(catalog
            .resolve("text-embedding-004")
            .iter()
            .all(|m| m.provider == "gemini"));
    }

    #[test]
    fn custom_entries_override_builtin() {
        let catalog = Catalog::builtin().with_custom(vec![ModelInfo {
            id: "gpt-4.1".into(),
            provider: "ollama".into(),
            max_tokens: Some(4_096),
        }]);
        let hit = catalog.resolve("gpt-4.1");
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].provider, "ollama");
    }

    #[test]
    fn models_dev_alias_is_a_bijection_on_listed_providers() {
        assert_eq!(models_dev_provider("codex"), "openai");
        assert_eq!(models_dev_provider("github"), "github-copilot");
        assert_eq!(models_dev_provider("deepseek"), "deepseek");
        assert_eq!(registry_providers("openai"), vec!["codex"]);
        assert_eq!(registry_providers("google"), vec!["gemini"]);
        assert!(registry_providers("deepseek").is_empty());
    }
}
