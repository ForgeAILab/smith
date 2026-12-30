//! Frozen provider model metadata shared by inventory and runtime.
//!
//! The host owns loading and refreshing this data. Configuration and picker
//! code receive only an immutable value, which keeps enumeration pure and
//! prevents a model choice from changing underneath runtime preflight.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use url::Url;

use crate::model::{
    ANTHROPIC_DEFAULT_ENDPOINT, KIND_ANTHROPIC_MESSAGES, KIND_CHATGPT_RESPONSES,
    KIND_GEMINI_INTERACTIONS, KIND_OPENAI_COMPATIBLE, KIND_OPENAI_RESPONSES, KIND_XAI_RESPONSES,
};

/// The only public origin Smith accepts provider model metadata from.
pub const MODELS_DEV_SOURCE_URL: &str = "https://models.dev/api.json";

/// The normalized cache/seed schema revision.
///
/// Bumped from `1` to `2` when `CatalogModel::cost` was added: a cached
/// snapshot written before prices existed carries no `cost` field, and
/// letting it load unchanged would silently under-report every model as
/// unpriced. The existing revision check rejects it as stale, so it falls
/// back to the embedded seed and schedules a refresh, exactly as it does for
/// any other stale revision.
pub const CATALOG_SCHEMA_REVISION: u32 = 2;

/// Models.dev's OpenAI provider identity.
pub const OPENAI_CATALOG_PROVIDER: &str = "openai";

/// Models.dev's OpenRouter provider identity.
pub const OPENROUTER_CATALOG_PROVIDER: &str = "openrouter";

/// Models.dev's Z.AI Coding Plan provider identity.
pub const ZAI_CODING_PLAN_CATALOG_PROVIDER: &str = "zai-coding-plan";

/// Models.dev's xAI provider identity.
pub const XAI_CATALOG_PROVIDER: &str = "xai";

/// Models.dev's Google provider identity.
pub const GOOGLE_CATALOG_PROVIDER: &str = "google";

/// Models.dev's Anthropic provider identity.
pub const ANTHROPIC_CATALOG_PROVIDER: &str = "anthropic";

/// The exact normalized Anthropic Messages endpoint Smith binds to its catalog.
pub const ANTHROPIC_CATALOG_ENDPOINT: &str = ANTHROPIC_DEFAULT_ENDPOINT;

/// The exact normalized OpenAI endpoint Smith binds to its catalog.
pub const OPENAI_ENDPOINT: &str = "https://api.openai.com/v1";

/// The exact normalized OpenRouter endpoint Smith binds to its catalog.
pub const OPENROUTER_ENDPOINT: &str = "https://openrouter.ai/api/v1";

/// The exact normalized xAI endpoint Smith binds to its catalog.
pub const XAI_CATALOG_ENDPOINT: &str = "https://api.x.ai/v1";

/// The fixed API-version base URL for native Gemini Interactions.
pub const GEMINI_ENDPOINT: &str = "https://generativelanguage.googleapis.com/v1beta";

/// The exact normalized Z.AI Coding Plan endpoint Smith binds to its catalog.
pub const ZAI_CODING_PLAN_ENDPOINT: &str = "https://api.z.ai/api/coding/paas/v4";

/// Z.ai's plan clock is China Standard Time, including on the international API.
/// Never apply this interpretation to a compatible proxy's local time.
pub fn zai_reset_ms(endpoint: &str, message: &str, now: u64) -> Option<u64> {
    let url = Url::parse(endpoint).ok()?;
    let host = url.domain()?.trim_end_matches('.');
    if !(matches!(host, "z.ai" | "bigmodel.cn")
        || host.ends_with(".z.ai")
        || host.ends_with(".bigmodel.cn"))
    {
        return None;
    }
    let (_, date) = message.split_once("Your limit will reset at ")?;
    let date = date.trim().trim_end_matches('.');
    let (day, clock) = date.split_once(' ')?;
    if day.len() != 10 || clock.len() != 8 {
        return None;
    }
    let timestamp = time::OffsetDateTime::parse(
        &format!("{day}T{clock}+08:00"),
        &time::format_description::well_known::Rfc3339,
    )
    .ok()?;
    let ms = u64::try_from(timestamp.unix_timestamp()).ok()? * 1000;
    (ms > now && ms - now <= 8 * 86_400_000).then_some(ms)
}

/// One trusted alternative on an endpoint-bound model's context-window ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectableContextWindow {
    /// Stable user-facing name.
    pub name: &'static str,
    /// Explicit context size for an alternative. `None` uses the catalog's
    /// existing model limit.
    pub context_tokens: Option<u32>,
    /// Whether the existing catalog limit remains the default.
    pub default: bool,
}

const OPENAI_GPT_CONTEXT_WINDOWS: &[SelectableContextWindow] = &[
    SelectableContextWindow {
        name: "1m",
        context_tokens: None,
        default: true,
    },
    SelectableContextWindow {
        name: "272k",
        context_tokens: Some(272_000),
        default: false,
    },
];

/// Selectable OpenAI Platform window alternatives for the exact reviewed
/// GPT-5.6/GPT-6 bindings. The `1m` entry preserves the Models.dev ceiling.
pub fn endpoint_context_windows(
    kind: &str,
    base_url: Option<&str>,
    model: &str,
) -> Option<&'static [SelectableContextWindow]> {
    if catalog_provider_for(kind, base_url)? != OPENAI_CATALOG_PROVIDER
        || !matches!(
            model,
            "gpt-5.6-sol"
                | "gpt-5.6-terra"
                | "gpt-5.6-luna"
                | "gpt-6.3-astra"
                | "gpt-6.2-astra"
                | "gpt-6.2-sol"
                | "gpt-6-astra"
                | "gpt-6.1-sol"
                | "gpt-6.1-terra"
                | "gpt-6-sol"
                | "gpt-6-luna"
        )
    {
        return None;
    }
    Some(OPENAI_GPT_CONTEXT_WINDOWS)
}

/// An immutable, normalized Models.dev snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogSnapshot {
    /// Smith's normalized snapshot schema.
    pub schema_revision: u32,
    /// Exact public origin used to produce the snapshot.
    pub source_url: String,
    /// SHA-256 digest of the source response.
    pub source_digest: String,
    /// SHA-256 digest of the canonical normalized provider payload.
    pub content_digest: String,
    /// Origin revision such as an ETag, or the source digest when absent.
    pub source_revision: String,
    /// Retrieval time in Unix milliseconds.
    pub retrieved_at_ms: u64,
    /// Only the provider catalogs Smith explicitly supports.
    pub providers: BTreeMap<String, CatalogProvider>,
    /// Separately validated endpoint snapshots, keyed by configured provider.
    ///
    /// The host verifies account scope before composing these in memory. They
    /// never enter the public Models.dev cache or its deserialization path.
    #[serde(skip)]
    pub endpoint_catalogs: BTreeMap<String, EndpointCatalog>,
}

/// Metadata from one authorized configured endpoint after host validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointCatalog {
    /// Non-secret digest of the exact provider/adapter/endpoint/account binding.
    pub binding_digest: String,
    /// Exact adapter kind used to discover the metadata.
    pub kind: String,
    /// Configured API base URL, matched after normalization.
    pub base_url: String,
    /// Secret-free source identity used in provenance.
    pub source: String,
    /// Frozen content revision.
    pub revision: String,
    /// Last successful validation time in Unix milliseconds.
    pub retrieved_at_ms: u64,
    /// Normalized provider-owned model metadata.
    pub catalog: CatalogProvider,
    /// Individually valid advertised limits, including incomplete model rows.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub partial_limits: BTreeMap<String, PartialCatalogLimits>,
    /// Models with missing tool/text evidence and no explicit denial.
    ///
    /// Existing explicit models may retain their adapter behavior; newly
    /// advertised IDs still need complete capability evidence to be selectable.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub unadvertised_capabilities: BTreeSet<String>,
}

/// Individually validated endpoint limits before a complete profile exists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartialCatalogLimits {
    /// Total context ceiling when published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u32>,
    /// Separate input ceiling when published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_input_tokens: Option<u32>,
    /// Output ceiling when published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
}

/// One eligible catalog and its own immutable provenance.
#[derive(Debug, Clone, Copy)]
pub struct CatalogBinding<'a> {
    /// Metadata eligible for the configured provider binding.
    pub provider: &'a CatalogProvider,
    /// Endpoint limit fields retained even when the complete profile is absent.
    pub partial_limits: Option<&'a BTreeMap<String, PartialCatalogLimits>>,
    /// Endpoint models with unknown tool/text advertisements, absent publicly.
    pub unadvertised_capabilities: Option<&'a BTreeSet<String>>,
    /// Secret-free source identity.
    pub source: &'a str,
    /// Frozen source revision.
    pub revision: &'a str,
    /// Last successful validation time in Unix milliseconds.
    pub retrieved_at_ms: u64,
}

impl CatalogSnapshot {
    /// Resolves metadata for one configured provider, adapter, and endpoint.
    ///
    /// Endpoint entries were already checked against account scope by the
    /// host. Recheck the local provider, kind, and normalized endpoint here so
    /// an unrelated provider never inherits custom metadata by model name.
    pub fn bound_provider(
        &self,
        local_provider: &str,
        kind: &str,
        base_url: Option<&str>,
    ) -> Option<CatalogBinding<'_>> {
        // Reviewed deployment bindings retain the richer public catalog's
        // precedence. ID-only endpoint listings cannot erase known prices,
        // limits, or capabilities for these exact deployments.
        if let Some(provider) =
            catalog_provider_for(kind, base_url).and_then(|provider| self.provider(provider))
        {
            return Some(CatalogBinding {
                provider,
                partial_limits: None,
                unadvertised_capabilities: None,
                source: "models.dev",
                revision: self.revision(),
                retrieved_at_ms: self.retrieved_at_ms,
            });
        }
        if let Some(entry) = self.endpoint_catalogs.get(local_provider)
            && entry.kind == kind
            && base_url
                .and_then(normalized_endpoint)
                .zip(normalized_endpoint(&entry.base_url))
                .is_some_and(|(configured, cached)| configured == cached)
        {
            return Some(CatalogBinding {
                provider: &entry.catalog,
                partial_limits: Some(&entry.partial_limits),
                unadvertised_capabilities: Some(&entry.unadvertised_capabilities),
                source: &entry.source,
                revision: &entry.revision,
                retrieved_at_ms: entry.retrieved_at_ms,
            });
        }
        None
    }

    /// Returns one supported provider catalog.
    pub fn provider(&self, id: &str) -> Option<&CatalogProvider> {
        self.providers.get(id)
    }

    /// Returns one model from a supported provider catalog.
    pub fn model(&self, provider: &str, model: &str) -> Option<&CatalogModel> {
        self.provider(provider)?.models.get(model)
    }

    /// Stable source revision displayed in provenance.
    pub fn revision(&self) -> &str {
        &self.source_revision
    }

    /// Finds one catalog model for a locally typed model ID by name alone.
    ///
    /// Used only to prefill setup values for review: the catalog entry
    /// describes one deployment's model, so a same-name match at a different
    /// endpoint is a proposal, never silent resolution. Tiers are tried in
    /// order — exact ID, case-folded ID, case-folded final path segment
    /// (gateway IDs such as `Qwen/Qwen2.5-Coder-32B-Instruct`), then a final
    /// segment whose `.`, `_`, and `-` separators are folded together. The
    /// last tier covers gateway aliases such as `claude-fable-5-1` for the
    /// catalog ID `anthropic/claude-fable-5.1` without dropping any version
    /// component. Within a tier providers are visited in stable map order, so
    /// the match is deterministic. Entries without complete limits never
    /// match.
    pub fn resolve_model_by_id(&self, model: &str) -> Option<(&str, &CatalogModel)> {
        let matches_tier = |tier: usize, id: &str| match tier {
            0 => id == model,
            1 => id.eq_ignore_ascii_case(model),
            2 => final_segment(id).eq_ignore_ascii_case(final_segment(model)),
            _ => folded_model_alias(id) == folded_model_alias(model),
        };
        (0..4).find_map(|tier| {
            self.providers.iter().find_map(|(provider, catalog)| {
                catalog
                    .models
                    .values()
                    .find(|entry| entry.limits.is_some() && matches_tier(tier, &entry.id))
                    .map(|entry| (provider.as_str(), entry))
            })
        })
    }
}

/// The part of a model ID after the last `/`, or the whole ID.
fn final_segment(value: &str) -> &str {
    value.rsplit('/').next().unwrap_or(value)
}

/// Case-folds one final model-ID segment and treats separators commonly
/// rewritten by gateways as equivalent. Version components remain present,
/// so `model-5-1` can match `model-5.1` but cannot match `model-5`.
fn folded_model_alias(value: &str) -> String {
    final_segment(value)
        .chars()
        .map(|character| match character {
            '.' | '_' | '-' => '-',
            character => character.to_ascii_lowercase(),
        })
        .collect()
}

/// One provider catalog after Smith-owned normalization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogProvider {
    /// Models.dev provider identity.
    pub id: String,
    /// Human-readable provider name.
    pub name: String,
    /// Provider model IDs in deterministic order.
    pub models: BTreeMap<String, CatalogModel>,
}

/// One advertised model after schema and numeric validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogModel {
    /// Provider-owned model ID, which may contain nested slashes.
    pub id: String,
    /// Human-readable model name.
    pub name: String,
    /// Enforceable limits, absent when the source entry's limits were invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<CatalogLimits>,
    /// Accepted input modalities Smith understands.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_modalities: Vec<CatalogModality>,
    /// Produced output modalities Smith understands.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_modalities: Vec<CatalogModality>,
    /// Whether the source advertises tool/function calling.
    pub tool_call: bool,
    /// Whether the source advertises model reasoning.
    pub reasoning: bool,
    /// Source-advertised reasoning controls, absent when only presence is
    /// known. Never present when `reasoning` is `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_controls: Option<CatalogReasoningControls>,
    /// Whether the source advertises schema-constrained output.
    pub structured_output: bool,
    /// Per-counter Models.dev price, absent when the source published no
    /// individually valid counter. A price is purely additive: its absence,
    /// or the absence of any one counter within it, is never a reason this
    /// model is disabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<CatalogModelCost>,
    /// A bounded validation reason that keeps an advertised entry visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_reason: Option<String>,
}

/// Normalized reasoning controls one catalog source advertises for one model.
///
/// Only control shapes Smith can express survive normalization: an on/off
/// switch and an ordered effort ladder. Token-budget options are dropped
/// until a budget control exists end to end.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogReasoningControls {
    /// Whether the source advertises an explicit on/off switch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub toggle: bool,
    /// Source-advertised effort names in advertised order, lowercased.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
}

impl CatalogModel {
    /// Whether the model produces text.
    pub fn has_text_output(&self) -> bool {
        self.output_modalities.contains(&CatalogModality::Text)
    }
}

/// A catalog model's per-counter price, in USD per million tokens.
///
/// Stored as micro-USD (1e-6 USD) per million tokens, in a fixed-point `u64`,
/// rather than as `f64`. `CatalogModel` and `CatalogSnapshot` both derive
/// `Eq` so a snapshot can be compared and content-digested exactly; `f64` has
/// no total equality under IEEE 754 (`NaN != NaN`, and `-0.0 == 0.0` despite
/// differing bit patterns), so an `f64` field would force `CatalogModel` to
/// drop `Eq` or to hand-roll a comparison that quietly disagrees with what
/// gets serialized. A micro-USD integer keeps `Eq` for free, round-trips
/// through serde byte-for-byte with no float re-parsing drift feeding into
/// `content_digest`, and losslessly represents the up-to-six-decimal-place
/// granularity Models.dev actually publishes (for example `0.083333`
/// USD/million tokens for a cache write).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogModelCost {
    /// Input token price, in micro-USD per million tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<u64>,
    /// Output token price, in micro-USD per million tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
    /// Cache-read token price, in micro-USD per million tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<u64>,
    /// Cache-write token price, in micro-USD per million tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<u64>,
}

/// The three limits Agent Runtime requires before provider I/O.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogLimits {
    /// Total input-plus-output context window.
    pub context_tokens: u32,
    /// Provider-published input ceiling, or the context window when absent.
    pub max_input_tokens: u32,
    /// Provider-published output ceiling.
    pub max_output_tokens: u32,
}

/// A content modality Smith can safely pass into Agent Runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogModality {
    /// Plain text.
    Text,
    /// Raster images.
    Image,
    /// Audio.
    Audio,
    /// Video.
    Video,
    /// Documents such as PDF files.
    Document,
}

/// Which deployments speak the bearer-authenticated OpenAI `/models` protocol.
/// Responses discovery is for custom endpoints, not built-in deployments or logins.
pub fn supports_model_listing(kind: &str, base_url: Option<&str>) -> bool {
    kind == KIND_OPENAI_COMPATIBLE
        || kind == KIND_OPENAI_RESPONSES
            && base_url.and_then(normalized_endpoint).is_some_and(|url| {
                !matches!(
                    url.as_str(),
                    OPENAI_ENDPOINT | XAI_CATALOG_ENDPOINT | crate::setup::CHATGPT_ENDPOINT
                )
            })
}

/// Returns the supported Models.dev provider for an exact normalized binding.
///
/// The local provider name is deliberately absent: aliases remain local, and
/// a provider with a familiar name but a different endpoint inherits nothing.
pub fn catalog_provider_for(kind: &str, base_url: Option<&str>) -> Option<&'static str> {
    // Native Gemini owns one fixed endpoint and intentionally omits
    // `base_url` from ordinary user configuration.
    if kind == KIND_GEMINI_INTERACTIONS && base_url.is_none() {
        return Some(GOOGLE_CATALOG_PROVIDER);
    }
    // An Anthropic Messages provider without a URL talks to the official
    // endpoint, which is exactly the deployment the catalog describes.
    if kind == KIND_ANTHROPIC_MESSAGES && base_url.is_none() {
        return Some(ANTHROPIC_CATALOG_PROVIDER);
    }
    let endpoint = normalized_endpoint(base_url?)?;
    // The pairing is exact on both sides. A catalog entry describes a model as
    // one deployment serves it, so inheriting limits from a matching name at a
    // different endpoint, or over a different protocol, would be a guess.
    match (kind, endpoint.as_str()) {
        (KIND_OPENAI_COMPATIBLE, OPENAI_ENDPOINT) => Some(OPENAI_CATALOG_PROVIDER),
        (KIND_OPENAI_COMPATIBLE, OPENROUTER_ENDPOINT) => Some(OPENROUTER_CATALOG_PROVIDER),
        (KIND_OPENAI_COMPATIBLE, ZAI_CODING_PLAN_ENDPOINT) => {
            Some(ZAI_CODING_PLAN_CATALOG_PROVIDER)
        }
        // Same deployment either way; the kinds differ only in how the
        // request is authenticated, which the catalog has no opinion about.
        (KIND_OPENAI_RESPONSES | KIND_XAI_RESPONSES, XAI_CATALOG_ENDPOINT) => {
            Some(XAI_CATALOG_PROVIDER)
        }
        (KIND_GEMINI_INTERACTIONS, GEMINI_ENDPOINT) => Some(GOOGLE_CATALOG_PROVIDER),
        (KIND_ANTHROPIC_MESSAGES, ANTHROPIC_CATALOG_ENDPOINT) => Some(ANTHROPIC_CATALOG_PROVIDER),
        _ => None,
    }
}

/// Returns catalog metadata for input modalities at an exact binding.
///
/// ChatGPT and OpenAI Responses share OpenAI input modalities, without
/// inheriting API prices, limits, inventory, or provider capabilities.
pub fn modality_catalog_provider_for(kind: &str, base_url: Option<&str>) -> Option<&'static str> {
    catalog_provider_for(kind, base_url).or_else(|| {
        let endpoint = normalized_endpoint(base_url?)?;
        match (kind, endpoint.as_str()) {
            (KIND_CHATGPT_RESPONSES, crate::setup::CHATGPT_ENDPOINT)
            | (KIND_OPENAI_RESPONSES, OPENAI_ENDPOINT) => Some(OPENAI_CATALOG_PROVIDER),
            _ => None,
        }
    })
}

pub(crate) fn normalized_endpoint(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    let mut endpoint = format!("{}://{host}", url.scheme());
    if let Some(port) = url.port() {
        endpoint.push(':');
        endpoint.push_str(&port.to_string());
    }
    endpoint.push_str(url.path().trim_end_matches('/'));
    Some(endpoint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zai_plan_reset_is_a_bounded_utc_plus_eight_instant() {
        const AT: u64 = 1_798_546_433_000; // 2026-12-29 12:13:53 UTC
        const WINDOW: u64 = 8 * 86_400_000;
        let message =
            "1308: Usage limit reached for 5 hour. Your limit will reset at 2026-12-29 20:13:53";
        for endpoint in [
            ZAI_CODING_PLAN_ENDPOINT,
            "https://open.bigmodel.cn/api/paas/v4",
        ] {
            assert_eq!(zai_reset_ms(endpoint, message, AT - WINDOW), Some(AT));
            for now in [AT - WINDOW - 1, AT, AT + 1] {
                assert_eq!(zai_reset_ms(endpoint, message, now), None);
            }
            assert_eq!(
                zai_reset_ms(endpoint, &message.replace("12-29", "02-29"), AT - 1),
                None
            );
        }
        for endpoint in [
            "https://notz.ai",
            "https://api.z.ai.example/",
            "https://example/bigmodel.cn",
        ] {
            assert_eq!(zai_reset_ms(endpoint, message, AT - 1), None);
        }
    }

    fn priced_model() -> CatalogModel {
        CatalogModel {
            id: "priced-model".to_owned(),
            name: "Priced Model".to_owned(),
            limits: None,
            input_modalities: Vec::new(),
            output_modalities: Vec::new(),
            tool_call: true,
            reasoning: false,
            reasoning_controls: None,
            structured_output: false,
            cost: Some(CatalogModelCost {
                input: Some(5_000_000),
                output: Some(30_000_000),
                cache_read: Some(1_250_000),
                cache_write: Some(83_333),
            }),
            disabled_reason: None,
        }
    }

    #[test]
    fn priced_model_round_trips_and_serializes_byte_stably() {
        let model = priced_model();
        let first = serde_json::to_string(&model).expect("serialize");
        let second = serde_json::to_string(&model).expect("serialize again");
        assert_eq!(first, second, "serialization must be byte-stable");

        let decoded: CatalogModel = serde_json::from_str(&first).expect("deserialize");
        assert_eq!(decoded, model, "round trip must be exact under Eq");

        let cost_json = serde_json::to_value(model.cost.unwrap()).unwrap();
        assert_eq!(
            cost_json,
            serde_json::json!({
                "input": 5_000_000,
                "output": 30_000_000,
                "cache_read": 1_250_000,
                "cache_write": 83_333,
            }),
            "each counter round-trips as a plain JSON integer, not a float"
        );
    }

    #[test]
    fn absent_cost_is_not_serialized() {
        let model = CatalogModel {
            cost: None,
            ..priced_model()
        };
        let value = serde_json::to_value(&model).unwrap();
        assert!(
            value.as_object().unwrap().get("cost").is_none(),
            "an absent price must not appear in the serialized model at all"
        );
    }

    #[test]
    fn anthropic_binds_only_at_the_official_endpoint() {
        for base_url in [
            None,
            Some("https://api.anthropic.com/v1"),
            Some("https://API.anthropic.com/v1/"),
        ] {
            assert_eq!(
                catalog_provider_for(KIND_ANTHROPIC_MESSAGES, base_url),
                Some(ANTHROPIC_CATALOG_PROVIDER),
                "{base_url:?}"
            );
        }
        for base_url in [
            "https://api.anthropic.com/v1/messages",
            "https://api.anthropic.com",
            "https://gateway.example/v1",
        ] {
            assert_eq!(
                catalog_provider_for(KIND_ANTHROPIC_MESSAGES, Some(base_url)),
                None,
                "{base_url}"
            );
        }
        assert_eq!(
            catalog_provider_for(KIND_OPENAI_COMPATIBLE, Some(ANTHROPIC_CATALOG_ENDPOINT)),
            None
        );
        assert_eq!(
            modality_catalog_provider_for(KIND_ANTHROPIC_MESSAGES, None),
            Some(ANTHROPIC_CATALOG_PROVIDER)
        );
    }

    #[test]
    fn binding_uses_adapter_and_exact_normalized_endpoint() {
        assert_eq!(
            catalog_provider_for(
                KIND_OPENAI_COMPATIBLE,
                Some("https://OPENROUTER.ai/api/v1/")
            ),
            Some(OPENROUTER_CATALOG_PROVIDER)
        );
        assert_eq!(
            catalog_provider_for(
                KIND_OPENAI_COMPATIBLE,
                Some("https://api.z.ai/api/coding/paas/v4")
            ),
            Some(ZAI_CODING_PLAN_CATALOG_PROVIDER)
        );
        assert_eq!(
            catalog_provider_for(KIND_OPENAI_COMPATIBLE, Some("https://api.openai.com/v1/")),
            Some(OPENAI_CATALOG_PROVIDER)
        );
        assert_eq!(
            catalog_provider_for(KIND_GEMINI_INTERACTIONS, None),
            Some(GOOGLE_CATALOG_PROVIDER)
        );
        assert_eq!(
            catalog_provider_for(KIND_GEMINI_INTERACTIONS, Some(GEMINI_ENDPOINT)),
            Some(GOOGLE_CATALOG_PROVIDER)
        );
        assert_eq!(
            catalog_provider_for(
                KIND_OPENAI_COMPATIBLE,
                Some("https://openrouter.ai/api/v1/other")
            ),
            None
        );
        assert_eq!(
            catalog_provider_for("fake", Some(OPENROUTER_ENDPOINT)),
            None
        );
        assert_eq!(
            catalog_provider_for(KIND_OPENAI_COMPATIBLE, Some(GEMINI_ENDPOINT)),
            None
        );
    }

    #[test]
    fn chatgpt_binding_requires_its_own_adapter_and_exact_endpoint() {
        assert_eq!(
            modality_catalog_provider_for(
                KIND_CHATGPT_RESPONSES,
                Some("https://CHATGPT.com/backend-api/codex/")
            ),
            Some(OPENAI_CATALOG_PROVIDER)
        );
        for kind in [KIND_CHATGPT_RESPONSES, KIND_OPENAI_RESPONSES] {
            let endpoint = if kind == KIND_CHATGPT_RESPONSES {
                crate::setup::CHATGPT_ENDPOINT
            } else {
                OPENAI_ENDPOINT
            };
            assert_eq!(catalog_provider_for(kind, Some(endpoint)), None);
        }
        assert!(
            endpoint_context_windows(
                KIND_CHATGPT_RESPONSES,
                Some(crate::setup::CHATGPT_ENDPOINT),
                "gpt-5.6-luna",
            )
            .is_none(),
            "ChatGPT must retain its trusted context-window choices"
        );
        for (kind, endpoint) in [
            (KIND_CHATGPT_RESPONSES, "https://custom.example.test/v1"),
            (KIND_CHATGPT_RESPONSES, OPENAI_ENDPOINT),
            (KIND_OPENAI_RESPONSES, crate::setup::CHATGPT_ENDPOINT),
            (
                KIND_CHATGPT_RESPONSES,
                "https://chatgpt.com/backend-api/codex/other",
            ),
            (
                KIND_CHATGPT_RESPONSES,
                "https://chatgpt.com/backend-api/codex?key=secret",
            ),
        ] {
            assert_eq!(modality_catalog_provider_for(kind, Some(endpoint)), None);
        }
    }

    #[test]
    fn binding_refuses_url_credentials_and_options() {
        assert_eq!(
            catalog_provider_for(
                KIND_OPENAI_COMPATIBLE,
                Some("https://key@openrouter.ai/api/v1")
            ),
            None
        );
        assert_eq!(
            catalog_provider_for(
                KIND_OPENAI_COMPATIBLE,
                Some("https://openrouter.ai/api/v1?key=secret")
            ),
            None
        );
    }

    #[test]
    fn endpoint_binding_requires_local_identity_adapter_and_normalized_url() {
        let mut snapshot = snapshot_with("openrouter", &[("public-model", limits())]);
        snapshot.endpoint_catalogs.insert(
            "xiaoge".to_owned(),
            EndpointCatalog {
                binding_digest: String::new(),
                unadvertised_capabilities: Default::default(),
                kind: KIND_OPENAI_COMPATIBLE.to_owned(),
                base_url: "https://gateway.example/v1".to_owned(),
                source: "https://gateway.example/v1/models".to_owned(),
                revision: "endpoint-r2".to_owned(),
                retrieved_at_ms: 2_000,
                partial_limits: BTreeMap::new(),
                catalog: snapshot.provider("openrouter").unwrap().clone(),
            },
        );
        let binding = snapshot
            .bound_provider(
                "xiaoge",
                KIND_OPENAI_COMPATIBLE,
                Some("https://GATEWAY.example/v1/"),
            )
            .expect("same normalized binding");
        assert_eq!(binding.source, "https://gateway.example/v1/models");
        assert_eq!(binding.revision, "endpoint-r2");
        assert_eq!(binding.retrieved_at_ms, 2_000);
        for (provider, kind, endpoint) in [
            (
                "another-local-name",
                KIND_OPENAI_COMPATIBLE,
                "https://gateway.example/v1",
            ),
            (
                "xiaoge",
                KIND_OPENAI_RESPONSES,
                "https://gateway.example/v1",
            ),
            (
                "xiaoge",
                KIND_OPENAI_COMPATIBLE,
                "https://another.example/v1",
            ),
            (
                "xiaoge",
                KIND_OPENAI_COMPATIBLE,
                "https://gateway.example/v1?key=secret",
            ),
            (
                "xiaoge",
                KIND_OPENAI_COMPATIBLE,
                "https://key@gateway.example/v1",
            ),
        ] {
            assert!(
                snapshot
                    .bound_provider(provider, kind, Some(endpoint))
                    .is_none()
            );
        }
        let public = snapshot
            .bound_provider("router", KIND_OPENAI_COMPATIBLE, Some(OPENROUTER_ENDPOINT))
            .expect("public fallback");
        assert_eq!(public.source, "models.dev");
        assert_eq!(public.revision, snapshot.revision());
    }

    #[test]
    fn public_snapshot_never_serializes_or_accepts_endpoint_catalogs() {
        let mut snapshot = snapshot_with("openrouter", &[]);
        snapshot.endpoint_catalogs.insert(
            "private".to_owned(),
            EndpointCatalog {
                binding_digest: String::new(),
                unadvertised_capabilities: Default::default(),
                kind: KIND_OPENAI_COMPATIBLE.to_owned(),
                base_url: "https://private.example/v1".to_owned(),
                source: "private-endpoint".to_owned(),
                revision: "private-revision".to_owned(),
                retrieved_at_ms: 1_000,
                partial_limits: BTreeMap::new(),
                catalog: snapshot.provider("openrouter").unwrap().clone(),
            },
        );
        let mut json = serde_json::to_value(&snapshot).expect("serialize public snapshot");
        assert!(json.get("endpoint_catalogs").is_none());
        let decoded: CatalogSnapshot = serde_json::from_value(json.clone()).expect("public cache");
        assert!(decoded.endpoint_catalogs.is_empty());
        json["endpoint_catalogs"] = serde_json::to_value(&snapshot.endpoint_catalogs).unwrap();
        assert!(serde_json::from_value::<CatalogSnapshot>(json).is_err());
    }

    #[test]
    fn reviewed_public_binding_keeps_richer_metadata_over_endpoint_listing() {
        let mut snapshot = snapshot_with("openrouter", &[("rich-model", limits())]);
        let mut public_model = priced_model();
        public_model.id = "rich-model".to_owned();
        public_model.limits = limits();
        snapshot
            .providers
            .get_mut("openrouter")
            .unwrap()
            .models
            .insert("rich-model".to_owned(), public_model);
        snapshot.endpoint_catalogs.insert(
            "router".to_owned(),
            EndpointCatalog {
                binding_digest: String::new(),
                unadvertised_capabilities: Default::default(),
                kind: KIND_OPENAI_COMPATIBLE.to_owned(),
                base_url: OPENROUTER_ENDPOINT.to_owned(),
                source: "endpoint/router".to_owned(),
                revision: "newer-but-incomplete".to_owned(),
                retrieved_at_ms: 5_000,
                partial_limits: BTreeMap::new(),
                catalog: CatalogProvider {
                    id: "router".to_owned(),
                    name: "Router".to_owned(),
                    models: BTreeMap::new(),
                },
            },
        );
        let binding = snapshot
            .bound_provider("router", KIND_OPENAI_COMPATIBLE, Some(OPENROUTER_ENDPOINT))
            .unwrap();
        assert_eq!(binding.source, "models.dev");
        assert_eq!(binding.revision, "revision");
        let model = &binding.provider.models["rich-model"];
        assert!(model.cost.is_some());
        assert!(model.limits.is_some());
        assert!(model.tool_call);
        snapshot.providers.clear();
        assert_eq!(
            snapshot
                .bound_provider("router", KIND_OPENAI_COMPATIBLE, Some(OPENROUTER_ENDPOINT))
                .unwrap()
                .source,
            "endpoint/router"
        );
    }

    fn snapshot_with(provider: &str, models: &[(&str, Option<CatalogLimits>)]) -> CatalogSnapshot {
        CatalogSnapshot {
            schema_revision: 1,
            source_url: "https://example.test".to_owned(),
            source_digest: "digest".to_owned(),
            content_digest: "content".to_owned(),
            source_revision: "revision".to_owned(),
            retrieved_at_ms: 0,
            endpoint_catalogs: BTreeMap::new(),
            providers: BTreeMap::from([(
                provider.to_owned(),
                CatalogProvider {
                    id: provider.to_owned(),
                    name: provider.to_owned(),
                    models: BTreeMap::from_iter(
                        models
                            .iter()
                            .map(|(id, limits)| {
                                (
                                    (*id).to_owned(),
                                    CatalogModel {
                                        id: (*id).to_owned(),
                                        name: (*id).to_owned(),
                                        limits: *limits,
                                        input_modalities: Vec::new(),
                                        output_modalities: vec![CatalogModality::Text],
                                        tool_call: true,
                                        reasoning: false,
                                        reasoning_controls: None,
                                        structured_output: false,
                                        cost: None,
                                        disabled_reason: None,
                                    },
                                )
                            })
                            .collect::<Vec<_>>(),
                    ),
                },
            )]),
        }
    }

    fn limits() -> Option<CatalogLimits> {
        Some(CatalogLimits {
            context_tokens: 32_768,
            max_input_tokens: 30_000,
            max_output_tokens: 4_096,
        })
    }

    #[test]
    fn same_name_resolution_walks_exact_folded_and_segment_tiers_in_order() {
        let snapshot = snapshot_with(
            "qwen",
            &[
                ("qwen2.5-coder-32b-instruct", limits()),
                ("Qwen3-Coder", limits()),
            ],
        );
        assert_eq!(
            snapshot
                .resolve_model_by_id("qwen2.5-coder-32b-instruct")
                .map(|(provider, _)| provider),
            Some("qwen")
        );
        // Gateway-style IDs keep their vendor prefix; only the final segment
        // has to agree, case-insensitively.
        assert_eq!(
            snapshot
                .resolve_model_by_id("Qwen/Qwen2.5-Coder-32B-Instruct")
                .map(|(_, model)| model.id.as_str()),
            Some("qwen2.5-coder-32b-instruct")
        );
        // A folded whole-ID match must win over a segment match elsewhere.
        assert_eq!(
            snapshot
                .resolve_model_by_id("QWEN3-CODER")
                .map(|(_, model)| model.id.as_str()),
            Some("Qwen3-Coder")
        );
    }

    #[test]
    fn same_name_resolution_folds_gateway_version_separators_without_dropping_them() {
        let snapshot = snapshot_with("anthropic", &[("anthropic/claude-fable-5.1", limits())]);
        assert_eq!(
            snapshot
                .resolve_model_by_id("claude-fable-5-1")
                .map(|(_, model)| model.id.as_str()),
            Some("anthropic/claude-fable-5.1")
        );
        assert_eq!(snapshot.resolve_model_by_id("claude-fable-5"), None);
    }

    #[test]
    fn same_name_resolution_ignores_entries_without_complete_limits() {
        let no_limits = snapshot_with("bare", &[("lonely-model", None)]);
        assert_eq!(no_limits.resolve_model_by_id("lonely-model"), None);
        assert_eq!(no_limits.resolve_model_by_id("nothing"), None);
    }

    #[test]
    fn current_gpt_6_models_share_the_reviewed_openai_windows() {
        for model in [
            "gpt-6.3-astra",
            "gpt-6.2-astra",
            "gpt-6.2-sol",
            "gpt-6-astra",
            "gpt-6.1-sol",
            "gpt-6.1-terra",
            "gpt-6-sol",
            "gpt-6-luna",
        ] {
            let windows =
                endpoint_context_windows(KIND_OPENAI_COMPATIBLE, Some(OPENAI_ENDPOINT), model)
                    .unwrap_or_else(|| panic!("{model} should expose reviewed windows"));
            assert_eq!(
                windows
                    .iter()
                    .map(|window| (window.name, window.context_tokens, window.default))
                    .collect::<Vec<_>>(),
                vec![("1m", None, true), ("272k", Some(272_000), false)]
            );
        }
    }
}
