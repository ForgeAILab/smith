//! Smith-owned data used by guided provider and model setup.
//!
//! Descriptors are deliberately static and local. Building this catalog opens
//! no credential service and performs no provider or network I/O. The caller
//! supplies the adapter kinds compiled into its pinned runtime, so a preset can
//! never be offered by silently substituting another wire protocol.

use std::collections::BTreeSet;

use crate::catalog::CatalogModality;
use crate::model::{
    KIND_ANTHROPIC_MESSAGES, KIND_CHATGPT_RESPONSES, KIND_GEMINI_INTERACTIONS,
    KIND_OPENAI_COMPATIBLE, KIND_OPENAI_RESPONSES, ReasoningOnlyBehavior,
};

/// Revision of the trusted model data shipped with this Smith build.
pub const TRUSTED_MODEL_CATALOG_REVISION: u32 = 8;

/// Stable name recorded for Smith's built-in setup model data.
pub const TRUSTED_MODEL_CATALOG_NAME: &str = "smith-trusted-models";
/// Provider name used by the GLM quick start.
pub const GLM_PROVIDER: &str = "zai";
/// Default profile created by the GLM quick start.
pub const GLM_PROFILE: &str = "glm";
/// Z.AI Coding Plan OpenAI-compatible endpoint.
pub use crate::catalog::ZAI_CODING_PLAN_ENDPOINT as GLM_ENDPOINT;
/// Provider name used by the built-in OpenRouter connection descriptor.
pub const OPENROUTER_PROVIDER: &str = "openrouter";
/// Fixed OpenRouter OpenAI-compatible API endpoint.
pub const OPENROUTER_ENDPOINT: &str = crate::catalog::OPENROUTER_ENDPOINT;
/// Provider name used by Smith's experimental ChatGPT integration.
pub const CHATGPT_PROVIDER: &str = "chatgpt";
/// Fixed base URL for the experimental direct ChatGPT Codex Responses API.
pub const CHATGPT_ENDPOINT: &str = "https://chatgpt.com/backend-api/codex";
/// Fixed owner-only plaintext auth-file reference for Smith's renewable ChatGPT bundle.
pub const CHATGPT_CREDENTIAL: &str = "authfile:chatgpt";

/// Whether an owner-only auth-file entry names a Smith ChatGPT login.
///
/// Accept the original `chatgpt` and `chatgpt-<label>` slots as well as safe
/// named entries. Other providers' reserved login slots are not ChatGPT logins.
pub fn is_chatgpt_auth_entry(entry: &str) -> bool {
    if let Some(label) = entry.strip_prefix("chatgpt-") {
        return !label.is_empty()
            && entry.len() <= 64
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    }
    crate::model::valid_account_id(entry)
        && !matches!(entry, "codex" | "xai")
        && !entry.starts_with("xai-")
        && !entry.starts_with("codex-")
}

/// Provider name for an xAI subscription reached by browser login.
pub const XAI_PROVIDER: &str = "xai";
/// Profile name the xAI setup choice writes.
pub const XAI_PROFILE: &str = "grok";
/// xAI's Responses API base URL.
pub const XAI_ENDPOINT: &str = crate::catalog::XAI_CATALOG_ENDPOINT;
/// Owner-only auth-file reference for Smith's renewable xAI bundle.
pub const XAI_CREDENTIAL: &str = "authfile:xai";
/// The model `/connect xai` declares so the connection is usable when it ends.
///
/// A provider with no model is configured and unusable at the same time: the
/// pickers list models, and a model becomes a candidate only by appearing in
/// `[models]` or by being named in a profile. No limits are written with it —
/// the endpoint binds this provider to the Models.dev catalog entry, which is
/// where its context window and capabilities come from.
///
/// This is Smith's reviewed connection default, not a workaround for catalog
/// limit shapes. Models whose published output ceiling approaches their whole
/// context window remain selectable because Smith derives a bounded automatic
/// request budget without changing the advertised ceiling.
pub const XAI_DEFAULT_MODEL: &str = "grok-4.3";

/// Provider name used by the native Gemini connection.
pub const GOOGLE_PROVIDER: &str = "google";
/// Default profile created by the native Gemini connection.
pub const GOOGLE_PROFILE: &str = "gemini";
/// Native Gemini Interactions API-version base URL.
pub const GOOGLE_ENDPOINT: &str = crate::catalog::GEMINI_ENDPOINT;

/// Provider name used by the native Anthropic connection.
pub const ANTHROPIC_PROVIDER: &str = "anthropic";
/// Default profile created by the native Anthropic connection.
pub const ANTHROPIC_PROFILE: &str = "claude";
/// Official Anthropic Messages API base URL the connection binds.
pub const ANTHROPIC_ENDPOINT: &str = crate::catalog::ANTHROPIC_CATALOG_ENDPOINT;
/// The model the Anthropic connection recommends. Its limits and effort
/// levels come from the Models.dev catalog, never from this constant.
pub const ANTHROPIC_DEFAULT_MODEL: &str = "claude-opus-5-5";

/// The credential enrollment paths a setup descriptor permits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialSetupMethod {
    /// Store an entered value in the operating-system credential service.
    Keychain,
    /// Record an environment-variable reference without reading its value.
    Environment,
}

/// Complete, versioned enforcement metadata for one known model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustedModelRecord {
    /// Provider identity the record is scoped to.
    pub provider: &'static str,
    /// Provider model identifier.
    pub model: &'static str,
    /// Human-facing model label.
    pub label: &'static str,
    /// Stable source name.
    pub catalog: &'static str,
    /// Source revision.
    pub revision: u32,
    /// Reviewed input modalities, empty when left to catalog discovery.
    pub input_modalities: &'static [CatalogModality],
    /// Smith modes offered alongside the provider's reasoning efforts.
    pub reasoning_modes: &'static [&'static str],
    /// Total model context window.
    pub context_tokens: u32,
    /// Maximum enforceable model input.
    pub max_input_tokens: u32,
    /// Maximum model output.
    pub max_output_tokens: u32,
    /// Default request-time generation cap.
    pub request_output_tokens: u32,
    /// Default output reserve used by context planning.
    pub output_reserve: u32,
    /// Trusted selectable windows, when the model has a known alternative.
    pub context_windows: Option<&'static [TrustedContextWindow]>,
    /// Name selected when no higher-precedence layer chooses one.
    pub default_context_window: Option<&'static str>,
}

impl TrustedModelRecord {
    /// The ChatGPT ladder used both at login and for implicit model settings.
    pub fn chatgpt_efforts(&self) -> Vec<String> {
        ["low", "medium", "high", "xhigh", "max"]
            .into_iter()
            .chain(self.reasoning_modes.iter().copied())
            .map(str::to_owned)
            .collect()
    }
}

/// One trusted named context limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustedContextWindow {
    /// Stable selectable name.
    pub name: &'static str,
    /// Total context window, in tokens.
    pub context_tokens: u32,
    /// Maximum input, in tokens. `None` derives it from the model output cap.
    pub max_input_tokens: Option<u32>,
}

/// The guided flow every provider descriptor must supply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderSetupFlow {
    /// Enter a key for a reviewed built-in provider.
    QuickKey(QuickKeySetup),
    /// Collect a provider and model through the shared endpoint wizard.
    CustomEndpoint,
    /// Hand off to the existing browser sign-in ceremony.
    OAuth {
        /// Progress wording during the sign-in handoff.
        busy_note: &'static str,
    },
}

/// Reviewed key-based setup plans supported by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickKeySetup {
    /// Trusted GLM model and limits.
    Glm,
    /// xAI catalog model.
    Xai,
    /// Native Google catalog model.
    Google,
    /// Native Anthropic catalog model.
    Anthropic,
}

/// Review wording that accompanies provider setup data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderSetupReview {
    /// Action name shown in the review.
    pub action: &'static str,
    /// Adapter label shown beside the provider identity.
    pub adapter: &'static str,
    /// Fixed endpoint explanation, or the endpoint value itself when absent.
    pub endpoint: Option<&'static str>,
    /// Additional reasoning explanation, when applicable.
    pub reasoning: Option<&'static str>,
}

/// Connection ceremonies supported by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderConnectFlow {
    /// Use the descriptor's guided setup flow.
    Setup,
    /// Renewable ChatGPT login.
    ChatGptOAuth,
    /// Browser login or API-key enrollment for xAI.
    XaiLogin,
}

/// Picker text and ordering for a built-in connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderConnectionDescriptor {
    /// Stable position after configured providers.
    pub order: u8,
    /// Human-facing connection label.
    pub label: &'static str,
    /// Short connection explanation.
    pub description: &'static str,
    /// Host ceremony to dispatch.
    pub flow: ProviderConnectFlow,
    /// Frozen catalog used by the direct connection wizard.
    pub catalog_provider: Option<&'static str>,
}

/// Help shown by the shared provider-name field.
pub const SETUP_PROVIDER_NAME_HELP: &str = "A stable local name, for example openrouter";
/// Help shown by the shared endpoint field, using its reviewed example endpoint.
pub fn setup_endpoint_help() -> String {
    format!("OpenAI-compatible base, for example {OPENROUTER_ENDPOINT}")
}
/// Error shown for an invalid environment-variable name.
pub const SETUP_ENVIRONMENT_VARIABLE_ERROR: &str =
    "Use an environment variable such as ZAI_API_KEY (letters, digits, underscore).";

/// One provider path shown by setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderSetupDescriptor {
    /// Stable setup choice identifier.
    pub id: &'static str,
    /// Entry identifier offered by guided setup.
    pub setup_id: &'static str,
    /// Required guided flow; a descriptor cannot offer an inert entry.
    pub flow: ProviderSetupFlow,
    /// Whether the descriptor is also offered by `/connect`.
    pub connectable: bool,
    /// Connection presentation and ceremony, when connectable.
    pub connection: Option<ProviderConnectionDescriptor>,
    /// Provider-specific review wording.
    pub review: ProviderSetupReview,
    /// Human-facing name.
    pub label: &'static str,
    /// Short explanation shown beside the choice.
    pub description: &'static str,
    /// Provider name proposed in user configuration, if the path has one.
    pub provider: Option<&'static str>,
    /// Profile name proposed for a quick start, if the path has one.
    pub profile: Option<&'static str>,
    /// Shared runtime adapter kind.
    pub adapter: &'static str,
    /// Proposed endpoint; custom paths collect one instead.
    pub endpoint: Option<&'static str>,
    /// Credential enrollment methods this path supports.
    pub credentials: &'static [CredentialSetupMethod],
    /// Trusted models offered by this descriptor.
    pub models: &'static [TrustedModelRecord],
    /// Opt-in reasoning-only response behavior.
    pub reasoning_only: Option<ReasoningOnlyBehavior>,
}

const CREDENTIAL_METHODS: &[CredentialSetupMethod] = &[
    CredentialSetupMethod::Keychain,
    CredentialSetupMethod::Environment,
];

/// GLM-4.7 metadata verified for the Z.AI Coding endpoint.
pub const GLM_4_7: TrustedModelRecord = TrustedModelRecord {
    provider: GLM_PROVIDER,
    model: "glm-4.7",
    label: "GLM-4.7",
    catalog: TRUSTED_MODEL_CATALOG_NAME,
    revision: TRUSTED_MODEL_CATALOG_REVISION,
    input_modalities: &[],
    reasoning_modes: &[],
    context_tokens: 200_000,
    max_input_tokens: 196_000,
    max_output_tokens: 131_072,
    request_output_tokens: 8_192,
    output_reserve: 8_192,
    context_windows: None,
    default_context_window: None,
};

/// GLM-5.2 metadata verified for the Z.AI Coding Plan endpoint.
pub const GLM_5_2: TrustedModelRecord = TrustedModelRecord {
    provider: GLM_PROVIDER,
    model: "glm-5.2",
    label: "GLM-5.2",
    catalog: TRUSTED_MODEL_CATALOG_NAME,
    revision: TRUSTED_MODEL_CATALOG_REVISION,
    input_modalities: &[],
    reasoning_modes: &[],
    context_tokens: 1_000_000,
    max_input_tokens: 1_000_000,
    max_output_tokens: 131_072,
    request_output_tokens: 32_768,
    output_reserve: 32_768,
    context_windows: None,
    default_context_window: None,
};

/// GLM-5.3 limits retained separately so the new quick start does not
/// change how existing GLM-5.2 configurations resolve.
pub const GLM_5_3: TrustedModelRecord = TrustedModelRecord {
    provider: GLM_PROVIDER,
    model: "glm-5.3",
    label: "GLM-5.3",
    catalog: TRUSTED_MODEL_CATALOG_NAME,
    revision: TRUSTED_MODEL_CATALOG_REVISION,
    input_modalities: &[],
    reasoning_modes: &[],
    context_tokens: 1_000_000,
    max_input_tokens: 1_000_000,
    max_output_tokens: 131_072,
    request_output_tokens: 32_768,
    output_reserve: 32_768,
    context_windows: None,
    default_context_window: None,
};

const CHATGPT_CONTEXT_WINDOWS: &[TrustedContextWindow] = &[
    TrustedContextWindow {
        name: "272k",
        context_tokens: 272_000,
        max_input_tokens: Some(255_616),
    },
    TrustedContextWindow {
        name: "872k",
        context_tokens: 872_000,
        max_input_tokens: Some(855_616),
    },
];

/// First reviewed model binding for Smith's experimental direct ChatGPT path.
///
/// The public Codex catalog publishes the 272k context window. Its output
/// ceiling is not part of that public record, so Smith deliberately enforces a
/// conservative 16k product cap instead of treating the remainder as output.
pub const CHATGPT_TERRA: TrustedModelRecord = TrustedModelRecord {
    provider: CHATGPT_PROVIDER,
    model: "gpt-5.6-terra",
    label: "GPT-5.6 Terra (experimental ChatGPT)",
    catalog: TRUSTED_MODEL_CATALOG_NAME,
    revision: TRUSTED_MODEL_CATALOG_REVISION,
    input_modalities: &[],
    reasoning_modes: &["ultra"],
    context_tokens: 272_000,
    max_input_tokens: 255_616,
    max_output_tokens: 16_384,
    request_output_tokens: 16_384,
    output_reserve: 16_384,
    context_windows: Some(CHATGPT_CONTEXT_WINDOWS),
    default_context_window: Some("272k"),
};

/// Trusted metadata for the ChatGPT GPT-5.6 Sol binding.
pub const CHATGPT_SOL: TrustedModelRecord = TrustedModelRecord {
    provider: CHATGPT_PROVIDER,
    model: "gpt-5.6-sol",
    label: "GPT-5.6 Sol (experimental ChatGPT)",
    catalog: TRUSTED_MODEL_CATALOG_NAME,
    revision: TRUSTED_MODEL_CATALOG_REVISION,
    input_modalities: &[],
    reasoning_modes: &["ultra"],
    context_tokens: 272_000,
    max_input_tokens: 255_616,
    max_output_tokens: 16_384,
    request_output_tokens: 16_384,
    output_reserve: 16_384,
    context_windows: Some(CHATGPT_CONTEXT_WINDOWS),
    default_context_window: Some("272k"),
};

/// Trusted metadata for the ChatGPT GPT-5.6 Luna binding.
pub const CHATGPT_LUNA: TrustedModelRecord = TrustedModelRecord {
    provider: CHATGPT_PROVIDER,
    model: "gpt-5.6-luna",
    label: "GPT-5.6 Luna (experimental ChatGPT)",
    catalog: TRUSTED_MODEL_CATALOG_NAME,
    revision: TRUSTED_MODEL_CATALOG_REVISION,
    input_modalities: &[],
    reasoning_modes: &[],
    context_tokens: 272_000,
    max_input_tokens: 255_616,
    max_output_tokens: 16_384,
    request_output_tokens: 16_384,
    output_reserve: 16_384,
    context_windows: Some(CHATGPT_CONTEXT_WINDOWS),
    default_context_window: Some("272k"),
};

/// Trusted metadata for the ChatGPT GPT-6.3 Astra binding.
pub const CHATGPT_GPT_6_3_ASTRA: TrustedModelRecord = TrustedModelRecord {
    provider: CHATGPT_PROVIDER,
    model: "gpt-6.3-astra",
    label: "GPT-6.3 Astra (experimental ChatGPT)",
    catalog: TRUSTED_MODEL_CATALOG_NAME,
    revision: TRUSTED_MODEL_CATALOG_REVISION,
    input_modalities: &[
        CatalogModality::Text,
        CatalogModality::Image,
        CatalogModality::Audio,
    ],
    reasoning_modes: &["ultra", "persistent"],
    context_tokens: 272_000,
    max_input_tokens: 255_616,
    max_output_tokens: 16_384,
    request_output_tokens: 16_384,
    output_reserve: 16_384,
    context_windows: Some(CHATGPT_CONTEXT_WINDOWS),
    default_context_window: Some("272k"),
};

/// Trusted metadata for the ChatGPT GPT-6.2 Astra binding.
pub const CHATGPT_GPT_6_2_ASTRA: TrustedModelRecord = TrustedModelRecord {
    provider: CHATGPT_PROVIDER,
    model: "gpt-6.2-astra",
    label: "GPT-6.2 Astra (experimental ChatGPT)",
    catalog: TRUSTED_MODEL_CATALOG_NAME,
    revision: TRUSTED_MODEL_CATALOG_REVISION,
    input_modalities: &[],
    reasoning_modes: &["ultra"],
    context_tokens: 272_000,
    max_input_tokens: 255_616,
    max_output_tokens: 16_384,
    request_output_tokens: 16_384,
    output_reserve: 16_384,
    context_windows: Some(CHATGPT_CONTEXT_WINDOWS),
    default_context_window: Some("272k"),
};

/// Trusted metadata for the ChatGPT GPT-6.2 Sol binding.
pub const CHATGPT_GPT_6_2_SOL: TrustedModelRecord = TrustedModelRecord {
    provider: CHATGPT_PROVIDER,
    model: "gpt-6.2-sol",
    label: "GPT-6.2 Sol (experimental ChatGPT)",
    catalog: TRUSTED_MODEL_CATALOG_NAME,
    revision: TRUSTED_MODEL_CATALOG_REVISION,
    input_modalities: &[],
    reasoning_modes: &["ultra"],
    context_tokens: 272_000,
    max_input_tokens: 255_616,
    max_output_tokens: 16_384,
    request_output_tokens: 16_384,
    output_reserve: 16_384,
    context_windows: Some(CHATGPT_CONTEXT_WINDOWS),
    default_context_window: Some("272k"),
};

/// Trusted metadata for the ChatGPT GPT-6.1 Terra binding.
pub const CHATGPT_GPT_6_1_TERRA: TrustedModelRecord = TrustedModelRecord {
    provider: CHATGPT_PROVIDER,
    model: "gpt-6.1-terra",
    label: "GPT-6.1 Terra (experimental ChatGPT)",
    catalog: TRUSTED_MODEL_CATALOG_NAME,
    revision: TRUSTED_MODEL_CATALOG_REVISION,
    input_modalities: &[],
    reasoning_modes: &["ultra"],
    context_tokens: 272_000,
    max_input_tokens: 255_616,
    max_output_tokens: 16_384,
    request_output_tokens: 16_384,
    output_reserve: 16_384,
    context_windows: Some(CHATGPT_CONTEXT_WINDOWS),
    default_context_window: Some("272k"),
};

/// Trusted metadata for the ChatGPT GPT-6 Astra binding.
pub const CHATGPT_ASTRA: TrustedModelRecord = TrustedModelRecord {
    provider: CHATGPT_PROVIDER,
    model: "gpt-6-astra",
    label: "GPT-6 Astra (experimental ChatGPT)",
    catalog: TRUSTED_MODEL_CATALOG_NAME,
    revision: TRUSTED_MODEL_CATALOG_REVISION,
    input_modalities: &[],
    reasoning_modes: &["ultra"],
    context_tokens: 272_000,
    max_input_tokens: 255_616,
    max_output_tokens: 16_384,
    request_output_tokens: 16_384,
    output_reserve: 16_384,
    context_windows: Some(CHATGPT_CONTEXT_WINDOWS),
    default_context_window: Some("272k"),
};

/// Trusted metadata for the ChatGPT GPT-6 Sol binding.
pub const CHATGPT_GPT_6_SOL: TrustedModelRecord = TrustedModelRecord {
    provider: CHATGPT_PROVIDER,
    model: "gpt-6-sol",
    label: "GPT-6 Sol (experimental ChatGPT)",
    catalog: TRUSTED_MODEL_CATALOG_NAME,
    revision: TRUSTED_MODEL_CATALOG_REVISION,
    input_modalities: &[],
    reasoning_modes: &["ultra"],
    context_tokens: 272_000,
    max_input_tokens: 255_616,
    max_output_tokens: 16_384,
    request_output_tokens: 16_384,
    output_reserve: 16_384,
    context_windows: Some(CHATGPT_CONTEXT_WINDOWS),
    default_context_window: Some("272k"),
};

/// Trusted metadata for the ChatGPT GPT-6.1 Sol binding.
pub const CHATGPT_GPT_6_1_SOL: TrustedModelRecord = TrustedModelRecord {
    provider: CHATGPT_PROVIDER,
    model: "gpt-6.1-sol",
    label: "GPT-6.1 Sol (experimental ChatGPT)",
    catalog: TRUSTED_MODEL_CATALOG_NAME,
    revision: TRUSTED_MODEL_CATALOG_REVISION,
    input_modalities: &[],
    reasoning_modes: &["ultra"],
    context_tokens: 272_000,
    max_input_tokens: 255_616,
    max_output_tokens: 16_384,
    request_output_tokens: 16_384,
    output_reserve: 16_384,
    context_windows: Some(CHATGPT_CONTEXT_WINDOWS),
    default_context_window: Some("272k"),
};

/// Trusted metadata for the ChatGPT GPT-6 Luna binding.
pub const CHATGPT_GPT_6_LUNA: TrustedModelRecord = TrustedModelRecord {
    provider: CHATGPT_PROVIDER,
    model: "gpt-6-luna",
    label: "GPT-6 Luna (experimental ChatGPT)",
    catalog: TRUSTED_MODEL_CATALOG_NAME,
    revision: TRUSTED_MODEL_CATALOG_REVISION,
    input_modalities: &[],
    reasoning_modes: &[],
    context_tokens: 272_000,
    max_input_tokens: 255_616,
    max_output_tokens: 16_384,
    request_output_tokens: 16_384,
    output_reserve: 16_384,
    context_windows: Some(CHATGPT_CONTEXT_WINDOWS),
    default_context_window: Some("272k"),
};

const GLM_MODELS: &[TrustedModelRecord] = &[GLM_5_3, GLM_5_2, GLM_4_7];
const CHATGPT_MODELS: &[TrustedModelRecord] = &[
    CHATGPT_GPT_6_3_ASTRA,
    CHATGPT_GPT_6_2_ASTRA,
    CHATGPT_GPT_6_2_SOL,
    CHATGPT_ASTRA,
    CHATGPT_GPT_6_1_SOL,
    CHATGPT_GPT_6_1_TERRA,
    CHATGPT_GPT_6_SOL,
    CHATGPT_GPT_6_LUNA,
    CHATGPT_SOL,
    CHATGPT_TERRA,
    CHATGPT_LUNA,
];

const DESCRIPTORS: &[ProviderSetupDescriptor] = &[
    ProviderSetupDescriptor {
        id: "glm",
        setup_id: "glm",
        flow: ProviderSetupFlow::QuickKey(QuickKeySetup::Glm),
        connectable: false,
        connection: None,
        review: ProviderSetupReview {
            action: "Quick start with GLM",
            adapter: KIND_OPENAI_COMPATIBLE,
            endpoint: None,
            reasoning: None,
        },
        label: "Quick start with GLM",
        description: "Z.AI Coding Plan endpoint with trusted GLM-5.3 limits",
        provider: Some(GLM_PROVIDER),
        profile: Some(GLM_PROFILE),
        adapter: KIND_OPENAI_COMPATIBLE,
        endpoint: Some(GLM_ENDPOINT),
        credentials: CREDENTIAL_METHODS,
        models: GLM_MODELS,
        reasoning_only: Some(ReasoningOnlyBehavior::Text),
    },
    ProviderSetupDescriptor {
        id: "openrouter",
        setup_id: "openrouter",
        flow: ProviderSetupFlow::CustomEndpoint,
        connectable: true,
        connection: Some(ProviderConnectionDescriptor {
            order: 0,
            label: "OpenRouter",
            description: "API key · fixed OpenRouter endpoint · adds a reviewed model",
            flow: ProviderConnectFlow::Setup,
            catalog_provider: Some(crate::catalog::OPENROUTER_CATALOG_PROVIDER),
        }),
        review: ProviderSetupReview {
            action: "Add OpenAI-compatible provider",
            adapter: KIND_OPENAI_COMPATIBLE,
            endpoint: None,
            reasoning: None,
        },
        label: "Connect OpenRouter",
        description: "OpenRouter API key with a fixed endpoint and reviewed model limits",
        provider: Some(OPENROUTER_PROVIDER),
        profile: None,
        adapter: KIND_OPENAI_COMPATIBLE,
        endpoint: Some(OPENROUTER_ENDPOINT),
        credentials: CREDENTIAL_METHODS,
        models: &[],
        reasoning_only: None,
    },
    ProviderSetupDescriptor {
        id: "openai-compatible",
        setup_id: "add-provider",
        flow: ProviderSetupFlow::CustomEndpoint,
        connectable: true,
        connection: Some(ProviderConnectionDescriptor {
            order: 5,
            label: "OpenAI-compatible endpoint",
            description: "API key · any OpenAI-compatible base URL · adds a first reviewed model",
            flow: ProviderConnectFlow::Setup,
            catalog_provider: None,
        }),
        review: ProviderSetupReview {
            action: "Add OpenAI-compatible provider",
            adapter: KIND_OPENAI_COMPATIBLE,
            endpoint: None,
            reasoning: None,
        },
        label: "Custom OpenAI-compatible provider",
        description: "Enter an endpoint, model ID, and enforceable model limits",
        provider: None,
        profile: None,
        adapter: KIND_OPENAI_COMPATIBLE,
        endpoint: None,
        credentials: CREDENTIAL_METHODS,
        models: &[],
        reasoning_only: None,
    },
    ProviderSetupDescriptor {
        // The official endpoint is the catalog-backed `anthropic` connection;
        // this path is for gateways that speak the same protocol elsewhere.
        id: "anthropic-messages",
        setup_id: "anthropic-messages",
        flow: ProviderSetupFlow::CustomEndpoint,
        connectable: false,
        connection: None,
        review: ProviderSetupReview {
            action: "Add Anthropic-compatible gateway",
            adapter: KIND_ANTHROPIC_MESSAGES,
            endpoint: None,
            reasoning: None,
        },
        label: "Anthropic-compatible endpoint",
        description: "A gateway that speaks the Anthropic Messages API; enter its endpoint, a model ID, and limits",
        provider: None,
        profile: None,
        adapter: KIND_ANTHROPIC_MESSAGES,
        endpoint: None,
        credentials: CREDENTIAL_METHODS,
        models: &[],
        reasoning_only: None,
    },
    ProviderSetupDescriptor {
        id: "chatgpt",
        setup_id: "chatgpt",
        flow: ProviderSetupFlow::OAuth {
            busy_note: "Opening ChatGPT sign-in…",
        },
        connectable: true,
        connection: Some(ProviderConnectionDescriptor {
            order: 1,
            label: "ChatGPT (experimental)",
            description: "Sign in with your ChatGPT account · experimental",
            flow: ProviderConnectFlow::ChatGptOAuth,
            catalog_provider: None,
        }),
        review: ProviderSetupReview {
            action: "Connect ChatGPT (experimental)",
            adapter: KIND_CHATGPT_RESPONSES,
            endpoint: None,
            reasoning: None,
        },
        label: "Connect ChatGPT (experimental)",
        description: "Sign in with your ChatGPT account · experimental",
        provider: Some(CHATGPT_PROVIDER),
        profile: None,
        adapter: KIND_CHATGPT_RESPONSES,
        endpoint: Some(CHATGPT_ENDPOINT),
        credentials: &[],
        models: CHATGPT_MODELS,
        reasoning_only: None,
    },
    ProviderSetupDescriptor {
        id: "xai",
        setup_id: "xai",
        flow: ProviderSetupFlow::QuickKey(QuickKeySetup::Xai),
        connectable: true,
        connection: Some(ProviderConnectionDescriptor {
            order: 2,
            label: "xAI Grok",
            description: "browser login or API key · fixed xAI Responses endpoint · catalog-backed model",
            flow: ProviderConnectFlow::XaiLogin,
            catalog_provider: None,
        }),
        review: ProviderSetupReview {
            action: "Connect xAI Grok",
            adapter: KIND_OPENAI_RESPONSES,
            endpoint: Some("fixed xAI Responses endpoint"),
            reasoning: None,
        },
        label: "Connect xAI Grok",
        description: "xAI sign-in or API key · catalog-backed Grok limits",
        provider: Some(XAI_PROVIDER),
        profile: Some(XAI_PROFILE),
        adapter: KIND_OPENAI_RESPONSES,
        endpoint: Some(XAI_ENDPOINT),
        // An API key is offered here because setup is a one-shot
        // configuration path. The browser login is the other route and lives
        // in `/connect xai`, which needs an interactive ceremony setup does
        // not run.
        credentials: CREDENTIAL_METHODS,
        models: &[],
        reasoning_only: None,
    },
    ProviderSetupDescriptor {
        id: "google",
        setup_id: "google",
        flow: ProviderSetupFlow::QuickKey(QuickKeySetup::Google),
        connectable: true,
        connection: Some(ProviderConnectionDescriptor {
            order: 3,
            label: "Google Gemini",
            description: "AI Studio API key · fixed native Gemini endpoint · catalog-backed model",
            flow: ProviderConnectFlow::Setup,
            catalog_provider: Some(crate::catalog::GOOGLE_CATALOG_PROVIDER),
        }),
        review: ProviderSetupReview {
            action: "Connect Google Gemini",
            adapter: "native gemini-interactions",
            endpoint: Some("fixed Google Gemini Interactions endpoint"),
            reasoning: Some("native Gemini thinking levels from the selected catalog model"),
        },
        label: "Connect Google Gemini",
        description: "AI Studio API key with a fixed native Gemini Interactions endpoint",
        provider: Some(GOOGLE_PROVIDER),
        profile: Some(GOOGLE_PROFILE),
        adapter: KIND_GEMINI_INTERACTIONS,
        endpoint: Some(GOOGLE_ENDPOINT),
        credentials: CREDENTIAL_METHODS,
        models: &[],
        reasoning_only: None,
    },
    ProviderSetupDescriptor {
        id: ANTHROPIC_PROVIDER,
        setup_id: ANTHROPIC_PROVIDER,
        flow: ProviderSetupFlow::QuickKey(QuickKeySetup::Anthropic),
        connectable: true,
        connection: Some(ProviderConnectionDescriptor {
            order: 4,
            label: "Anthropic Claude",
            description: "Claude API key · fixed Anthropic endpoint · catalog-backed model",
            flow: ProviderConnectFlow::Setup,
            catalog_provider: Some(crate::catalog::ANTHROPIC_CATALOG_PROVIDER),
        }),
        review: ProviderSetupReview {
            action: "Connect Anthropic Claude",
            adapter: KIND_ANTHROPIC_MESSAGES,
            endpoint: Some("fixed Anthropic Messages endpoint"),
            reasoning: Some(
                "adaptive thinking at the selected catalog model's effort levels, high by default",
            ),
        },
        label: "Connect Anthropic Claude",
        description: "Claude API key with the fixed Anthropic Messages endpoint",
        provider: Some(ANTHROPIC_PROVIDER),
        profile: Some(ANTHROPIC_PROFILE),
        adapter: KIND_ANTHROPIC_MESSAGES,
        endpoint: Some(ANTHROPIC_ENDPOINT),
        credentials: CREDENTIAL_METHODS,
        models: &[],
        reasoning_only: None,
    },
];

/// The model a catalog-backed connection lists first, when Smith recommends one.
pub fn recommended_catalog_model(catalog_provider: &str) -> Option<&'static str> {
    (catalog_provider == crate::catalog::ANTHROPIC_CATALOG_PROVIDER)
        .then_some(ANTHROPIC_DEFAULT_MODEL)
}

/// Returns setup choices whose adapter is present in the pinned runtime.
///
/// Ordering is stable and owned by Smith rather than by the caller's set.
pub fn provider_descriptors(available_adapter_kinds: &[&str]) -> Vec<ProviderSetupDescriptor> {
    let available: BTreeSet<&str> = available_adapter_kinds.iter().copied().collect();
    DESCRIPTORS
        .iter()
        .copied()
        .filter(|descriptor| available.contains(descriptor.adapter))
        .collect()
}

/// Connectable built-ins in the existing picker order.
pub fn connectable_provider_descriptors(
    available_adapter_kinds: &[&str],
) -> Vec<ProviderSetupDescriptor> {
    let mut descriptors = provider_descriptors(available_adapter_kinds)
        .into_iter()
        .filter(|descriptor| descriptor.connectable)
        .collect::<Vec<_>>();
    descriptors.sort_by_key(|descriptor| {
        descriptor
            .connection
            .expect("a connectable descriptor has a ceremony")
            .order
    });
    descriptors
}

/// Finds trusted model metadata for one provider-qualified identity.
pub fn trusted_model(provider: &str, model: &str) -> Option<&'static TrustedModelRecord> {
    DESCRIPTORS
        .iter()
        .flat_map(|descriptor| descriptor.models)
        .find(|record| record.provider == provider && record.model == model)
}

/// Every trusted model record in this build, in stable descriptor order.
pub fn trusted_models() -> impl Iterator<Item = &'static TrustedModelRecord> {
    DESCRIPTORS
        .iter()
        .flat_map(|descriptor| descriptor.models.iter())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chatgpt_slots_accept_names_but_not_foreign_or_malformed_entries() {
        for entry in ["chatgpt", "chatgpt-2", "chatgpt-work", "backup", "office_2"] {
            assert!(is_chatgpt_auth_entry(entry));
        }
        for entry in [
            "",
            "chatgpt-",
            "chatgpt-../x",
            "xai",
            "xai-2",
            "codex",
            "my login",
            "../backup",
        ] {
            assert!(!is_chatgpt_auth_entry(entry));
        }
    }

    #[test]
    fn provider_descriptions_use_plain_account_and_key_wording() {
        for descriptor in DESCRIPTORS {
            for description in std::iter::once(descriptor.description).chain(
                descriptor
                    .connection
                    .map(|connection| connection.description),
            ) {
                for internal in [
                    "/connect",
                    "OAuth",
                    "public API boundary",
                    "direct Responses",
                ] {
                    assert!(
                        !description.contains(internal),
                        "{}: {description}",
                        descriptor.id
                    );
                }
            }
        }
    }

    #[test]
    fn connectable_descriptors_have_a_ceremony_and_stable_order() {
        let mut setup_ids = BTreeSet::new();
        for descriptor in DESCRIPTORS {
            assert!(
                setup_ids.insert(descriptor.setup_id),
                "setup IDs must be unique"
            );
            assert_eq!(descriptor.connectable, descriptor.connection.is_some());
        }
        let descriptors = connectable_provider_descriptors(&[
            KIND_OPENAI_COMPATIBLE,
            KIND_CHATGPT_RESPONSES,
            KIND_OPENAI_RESPONSES,
            KIND_GEMINI_INTERACTIONS,
            KIND_ANTHROPIC_MESSAGES,
        ]);
        assert_eq!(
            descriptors
                .iter()
                .map(|descriptor| descriptor.id)
                .collect::<Vec<_>>(),
            [
                "openrouter",
                "chatgpt",
                "xai",
                "google",
                "anthropic",
                "openai-compatible"
            ]
        );
        assert_eq!(GLM_ENDPOINT, crate::catalog::ZAI_CODING_PLAN_ENDPOINT);
    }

    #[test]
    fn descriptors_are_filtered_without_adapter_substitution() {
        assert!(provider_descriptors(&[]).is_empty());
        let choices = provider_descriptors(&[KIND_OPENAI_COMPATIBLE]);
        assert_eq!(
            choices.iter().map(|choice| choice.id).collect::<Vec<_>>(),
            ["glm", "openrouter", "openai-compatible"]
        );
        assert!(
            choices
                .iter()
                .all(|choice| choice.adapter == KIND_OPENAI_COMPATIBLE)
        );
    }

    #[test]
    fn the_xai_choice_is_offered_and_points_at_the_responses_adapter() {
        // The kind, endpoint, and profile together are what make the written
        // provider block usable without a hand-authored `[models]` table: the
        // catalog binds xAI's limits to exactly this pair.
        let xai = provider_descriptors(&[KIND_OPENAI_RESPONSES])
            .into_iter()
            .find(|choice| choice.id == "xai")
            .expect("xAI is offered when the Responses adapter ships");

        assert_eq!(xai.adapter, KIND_OPENAI_RESPONSES);
        assert_eq!(xai.endpoint, Some(XAI_ENDPOINT));
        assert_eq!(xai.provider, Some(XAI_PROVIDER));
        assert_eq!(xai.profile, Some(XAI_PROFILE));
        assert_eq!(xai.endpoint, Some(crate::catalog::XAI_CATALOG_ENDPOINT));
        assert!(
            !xai.credentials.is_empty(),
            "setup must offer a credential path; the browser login lives in /connect"
        );
    }

    #[test]
    fn an_absent_adapter_hides_its_choice() {
        // A build without the Responses adapter must not advertise xAI, or
        // setup would write a provider block the runtime then refuses.
        assert!(
            provider_descriptors(&[KIND_OPENAI_COMPATIBLE])
                .iter()
                .all(|choice| choice.id != "xai")
        );
    }

    #[test]
    fn glm_quick_start_is_complete_and_versioned() {
        let glm = provider_descriptors(&[KIND_OPENAI_COMPATIBLE])
            .into_iter()
            .find(|choice| choice.id == "glm")
            .expect("the GLM descriptor");
        assert_eq!(glm.provider, Some("zai"));
        assert_eq!(glm.profile, Some("glm"));
        assert_eq!(glm.endpoint, Some("https://api.z.ai/api/coding/paas/v4"));
        assert_eq!(glm.reasoning_only, Some(ReasoningOnlyBehavior::Text));
        assert_eq!(glm.models, &[GLM_5_3, GLM_5_2, GLM_4_7]);
        assert_eq!(GLM_4_7.catalog, TRUSTED_MODEL_CATALOG_NAME);
        assert_eq!(GLM_4_7.revision, TRUSTED_MODEL_CATALOG_REVISION);
        assert_eq!(
            (
                GLM_4_7.context_tokens,
                GLM_4_7.max_input_tokens,
                GLM_4_7.max_output_tokens,
                GLM_4_7.request_output_tokens,
                GLM_4_7.output_reserve,
            ),
            (200_000, 196_000, 131_072, 8_192, 8_192)
        );
        assert_eq!(TRUSTED_MODEL_CATALOG_REVISION, 8);
        assert_eq!(GLM_5_3.model, "glm-5.3");
        assert_eq!(GLM_5_3.label, "GLM-5.3");
        assert_eq!(
            GLM_5_3,
            TrustedModelRecord {
                model: "glm-5.3",
                label: "GLM-5.3",
                ..GLM_5_2
            }
        );
        assert_eq!(trusted_model("zai", "glm-5.3"), Some(&GLM_5_3));
        assert_eq!(GLM_5_2.catalog, TRUSTED_MODEL_CATALOG_NAME);
        assert_eq!(GLM_5_2.revision, TRUSTED_MODEL_CATALOG_REVISION);
        assert_eq!(
            (
                GLM_5_2.context_tokens,
                GLM_5_2.max_input_tokens,
                GLM_5_2.max_output_tokens,
                GLM_5_2.request_output_tokens,
                GLM_5_2.output_reserve,
            ),
            (1_000_000, 1_000_000, 131_072, 32_768, 32_768)
        );
    }

    #[test]
    fn openrouter_descriptor_fixes_the_reviewed_endpoint() {
        let descriptor = provider_descriptors(&[KIND_OPENAI_COMPATIBLE])
            .into_iter()
            .find(|choice| choice.id == "openrouter")
            .expect("OpenRouter descriptor");
        assert_eq!(descriptor.provider, Some(OPENROUTER_PROVIDER));
        assert_eq!(descriptor.endpoint, Some(OPENROUTER_ENDPOINT));
        assert_eq!(descriptor.adapter, KIND_OPENAI_COMPATIBLE);
        assert!(descriptor.models.is_empty());
    }

    #[test]
    fn chatgpt_descriptor_is_fixed_experimental_and_versioned() {
        let descriptor = provider_descriptors(&[KIND_CHATGPT_RESPONSES])
            .into_iter()
            .find(|choice| choice.id == CHATGPT_PROVIDER)
            .expect("ChatGPT descriptor");
        assert_eq!(descriptor.provider, Some(CHATGPT_PROVIDER));
        assert_eq!(descriptor.endpoint, Some(CHATGPT_ENDPOINT));
        assert_eq!(descriptor.adapter, KIND_CHATGPT_RESPONSES);
        assert!(descriptor.credentials.is_empty());
        assert_eq!(
            descriptor.description,
            "Sign in with your ChatGPT account · experimental"
        );
        assert_eq!(
            descriptor.models,
            &[
                CHATGPT_GPT_6_3_ASTRA,
                CHATGPT_GPT_6_2_ASTRA,
                CHATGPT_GPT_6_2_SOL,
                CHATGPT_ASTRA,
                CHATGPT_GPT_6_1_SOL,
                CHATGPT_GPT_6_1_TERRA,
                CHATGPT_GPT_6_SOL,
                CHATGPT_GPT_6_LUNA,
                CHATGPT_SOL,
                CHATGPT_TERRA,
                CHATGPT_LUNA,
            ]
        );
        assert_eq!(
            (
                CHATGPT_TERRA.context_tokens,
                CHATGPT_TERRA.max_input_tokens,
                CHATGPT_TERRA.max_output_tokens,
                CHATGPT_TERRA.request_output_tokens,
            ),
            (272_000, 255_616, 16_384, 16_384)
        );
        for record in descriptor.models {
            assert_eq!(record.default_context_window, Some("272k"));
            assert_eq!(record.context_windows, Some(CHATGPT_CONTEXT_WINDOWS));
            assert_eq!(
                record
                    .context_windows
                    .expect("the selectable window records")
                    .iter()
                    .map(|window| (window.name, window.context_tokens))
                    .collect::<Vec<_>>(),
                vec![("272k", 272_000), ("872k", 872_000)]
            );
            assert_eq!(record.max_output_tokens, 16_384);
        }
    }

    #[test]
    fn anthropic_descriptor_uses_the_official_catalog_backed_endpoint() {
        let descriptors = provider_descriptors(&[KIND_ANTHROPIC_MESSAGES]);
        let anthropic = descriptors
            .iter()
            .find(|choice| choice.id == ANTHROPIC_PROVIDER)
            .expect("Anthropic descriptor");
        assert_eq!(
            anthropic.flow,
            ProviderSetupFlow::QuickKey(QuickKeySetup::Anthropic)
        );
        assert_eq!(anthropic.provider, Some(ANTHROPIC_PROVIDER));
        assert_eq!(anthropic.profile, Some(ANTHROPIC_PROFILE));
        assert_eq!(anthropic.endpoint, Some(ANTHROPIC_ENDPOINT));
        assert_eq!(
            anthropic.connection.and_then(|c| c.catalog_provider),
            Some(crate::catalog::ANTHROPIC_CATALOG_PROVIDER)
        );
        assert_eq!(
            recommended_catalog_model(crate::catalog::ANTHROPIC_CATALOG_PROVIDER),
            Some(ANTHROPIC_DEFAULT_MODEL)
        );
        assert_eq!(recommended_catalog_model("google"), None);

        // The gateway path collects its own identity and endpoint, so the
        // official endpoint has exactly one setup route.
        let gateway = descriptors
            .iter()
            .find(|choice| choice.id == "anthropic-messages")
            .expect("gateway descriptor");
        assert_eq!(gateway.flow, ProviderSetupFlow::CustomEndpoint);
        assert_eq!(gateway.provider, None);
        assert_eq!(gateway.endpoint, None);
        assert!(!gateway.connectable);
        assert_eq!(
            descriptors
                .iter()
                .filter(|choice| choice.endpoint == Some(ANTHROPIC_ENDPOINT))
                .count(),
            1
        );
    }

    #[test]
    fn google_descriptor_uses_native_catalog_backed_setup() {
        let descriptor = provider_descriptors(&[KIND_GEMINI_INTERACTIONS])
            .into_iter()
            .find(|choice| choice.id == GOOGLE_PROVIDER)
            .expect("Google descriptor");
        assert_eq!(descriptor.provider, Some(GOOGLE_PROVIDER));
        assert_eq!(descriptor.profile, Some(GOOGLE_PROFILE));
        assert_eq!(descriptor.endpoint, Some(GOOGLE_ENDPOINT));
        assert_eq!(descriptor.adapter, KIND_GEMINI_INTERACTIONS);
        assert!(descriptor.models.is_empty());
    }

    #[test]
    fn trusted_records_are_provider_scoped() {
        assert_eq!(trusted_model("zai", "glm-4.7"), Some(&GLM_4_7));
        assert_eq!(trusted_model("zai", "glm-5.2"), Some(&GLM_5_2));
        assert_eq!(
            trusted_model(CHATGPT_PROVIDER, CHATGPT_TERRA.model),
            Some(&CHATGPT_TERRA)
        );
        assert_eq!(
            trusted_model(CHATGPT_PROVIDER, CHATGPT_GPT_6_SOL.model),
            Some(&CHATGPT_GPT_6_SOL)
        );
        assert_eq!(
            trusted_model(CHATGPT_PROVIDER, CHATGPT_GPT_6_1_SOL.model),
            Some(&CHATGPT_GPT_6_1_SOL)
        );
        assert_eq!(
            trusted_model(CHATGPT_PROVIDER, CHATGPT_GPT_6_LUNA.model),
            Some(&CHATGPT_GPT_6_LUNA)
        );
        for record in CHATGPT_MODELS {
            assert_eq!(trusted_model(CHATGPT_PROVIDER, record.model), Some(record));
        }
        assert_eq!(trusted_model("other", "glm-4.7"), None);
    }
}
