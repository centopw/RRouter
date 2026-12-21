use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct CatalogSource {
    pub provider: &'static str,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredCatalogModel {
    pub provider: String,
    pub model: String,
    pub display: Option<String>,
    pub endpoint: String,
    pub dialect: String,
    pub usable: bool,
    pub unusable_reason: Option<String>,
    pub auth_mode: String,
    pub chat_only: bool,
    pub price: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    pub endpoint: String,
    pub dialect: String,
    pub usable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unusable_reason: Option<String>,
    pub auth_mode: String,
    #[serde(default)]
    pub chat_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProbeResult {
    pub ok: bool,
    pub status: u16,
    pub latency_ms: u32,
    pub message: Option<String>,
    pub needs_key: bool,
    pub at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CatalogStatus {
    pub provider: String,
    pub url: String,
    pub discovered_at: i64,
    pub models: usize,
    pub usable: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub struct FreeModeSummary {
    pub total: usize,
    pub usable: usize,
    pub enabled: usize,
    pub working: usize,
    pub unusable: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct FreeModelView {
    pub provider: String,
    pub provider_display: String,
    pub model: String,
    pub display: Option<String>,
    #[serde(rename = "ref")]
    pub reference: String,
    pub endpoint: String,
    pub dialect: String,
    pub free: bool,
    pub enabled: bool,
    pub usable: bool,
    pub unusable_reason: Option<String>,
    pub auth_mode: String,
    pub has_account: bool,
    pub needs_key: bool,
    pub price: Option<f64>,
    pub source: String,
    pub discovered_at: i64,
    pub probe: Option<ProbeResult>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FreeModeStateView {
    pub enabled: bool,
    pub fallback_on_quota: bool,
    pub fallback_triggers: [&'static str; 3],
    #[serde(rename = "ref")]
    pub reference: &'static str,
    pub last_checked_at: Option<i64>,
    pub discovered_at: Option<i64>,
    pub summary: FreeModeSummary,
    pub next_fallback_model: Option<String>,
    pub models: Vec<FreeModelView>,
    pub catalogs: Vec<CatalogStatus>,
    pub document: Option<Value>,
    pub routing: Value,
    pub updated_at: Option<i64>,
    pub accounts: Vec<Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchSettingsRequest {
    pub enabled: Option<bool>,
    pub fallback_on_quota: Option<bool>,
    pub probe_on_enable: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchModelRequest {
    pub provider: String,
    pub model: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PatchModelResponse {
    pub ok: bool,
    pub provider: String,
    pub model: String,
    pub enabled: bool,
    pub summary: FreeModeSummary,
    pub next_fallback_model: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeRequest {
    pub provider: Option<String>,
    pub model: Option<String>,
    #[serde(default)]
    pub all: bool,
    #[serde(default)]
    pub refresh_catalogs: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SingleProbeResponse {
    pub provider: String,
    pub model: String,
    pub endpoint: String,
    pub probe: ProbeResult,
}

#[derive(Debug, Clone, Serialize)]
pub struct BatchProbeResponse {
    pub ok: bool,
    pub checked_at: i64,
    pub results: Vec<SingleProbeResponse>,
}
