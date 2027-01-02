//! Configuration layers, sourced values, overrides, and explanation ledger.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use agent_runtime_core::store::Secret;

use crate::model::{ApprovalMode, BackgroundExit, CacheMaintenanceMode};

use super::provider::nearest;
use super::types::ConfigError;

/// The directory Smith keeps its per-user and per-project state in.
pub const SMITH_DIR: &str = ".smith";

/// The file every layered configuration file is named.
pub const CONFIG_FILE: &str = "config.toml";

/// The project file that is not meant to be committed.
pub const LOCAL_CONFIG_FILE: &str = "config.local.toml";

/// The prefix every Smith environment variable carries.
pub const ENV_PREFIX: &str = "SMITH_";

/// The schemes a `credential` value may use.
///
/// Each names a place a secret can be *fetched from*. A value with no scheme
/// is treated as an inline key and refused.
pub const CREDENTIAL_SCHEMES: &[&str] = &["keychain", "authfile", "env", "file"];

/// Header names that carry authorization and must never be written inline.
pub(super) const AUTH_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "api-key",
];

/// Fragments that mark an environment variable as credential-bearing.
///
/// The same reasoning as [`AUTH_HEADERS`], applied to a surface Smith knows
/// less about. An MCP server defines its own variables, so their *values* say
/// nothing Smith can classify; the name is written by whoever declared the
/// server and states the intent plainly. Matching a fragment rather than a
/// whole name catches `GITHUB_TOKEN` and `AWS_SECRET_ACCESS_KEY` alike.
pub(super) const CREDENTIAL_ENV_MARKERS: &[&str] = &[
    "TOKEN",
    "SECRET",
    "KEY",
    "PASSWORD",
    "PASSWD",
    "CREDENTIAL",
    "AUTH",
];

/// What kind of value a setting holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ValueKind {
    Text,
    Secret,
    Integer,
    Flag,
    List,
}

/// Every active setting: the keys a profile, environment variable, flag, or
/// session override may address.
///
/// Declarations — `providers.*`, `profiles.*`, `models.*` — are deliberately
/// absent. Those are named tables the user defines in a file; the layers above
/// a file *select* among them rather than redefine them.
pub(super) const SETTINGS: &[(&str, ValueKind)] = &[
    ("account", ValueKind::Text),
    ("agent", ValueKind::Text),
    ("agent_order", ValueKind::List),
    ("agent.read_only_network_modules", ValueKind::List),
    ("profile_order", ValueKind::List),
    ("fallback_profile", ValueKind::Text),
    ("fallback.models", ValueKind::Text),
    ("fallback.first_response_timeout_ms", ValueKind::Integer),
    ("approval.auto_approve", ValueKind::List),
    ("approval.auto", ValueKind::Text),
    ("approval.mode", ValueKind::Text),
    ("background.exit_policy", ValueKind::Text),
    ("background.max_children", ValueKind::Integer),
    ("background.max_monitors", ValueKind::Integer),
    ("cache.miss_notices", ValueKind::Flag),
    ("skills.shared", ValueKind::Flag),
    ("model_sync.enabled", ValueKind::Flag),
    ("model_sync.interval_hours", ValueKind::Integer),
    ("context.cache.maintenance", ValueKind::Text),
    (
        "context.compaction.fallback_compact_above",
        ValueKind::Integer,
    ),
    ("context.compaction.compact_above", ValueKind::Integer),
    ("context.compaction.min_turns", ValueKind::Integer),
    ("context.compaction.retain_turns", ValueKind::Integer),
    ("context.compaction.model", ValueKind::Text),
    ("context.compaction.instructions", ValueKind::Text),
    ("context.cache.inactivity_limit_ms", ValueKind::Integer),
    ("context.cache.max_hold_while_child_ms", ValueKind::Integer),
    ("context.cache.max_maintenance_calls", ValueKind::Integer),
    (
        "context.cache.max_maintenance_input_tokens",
        ValueKind::Integer,
    ),
    (
        "context.cache.max_maintenance_output_tokens",
        ValueKind::Integer,
    ),
    ("context.cache.maintenance_deadline_ms", ValueKind::Integer),
    ("context.cache.keepalive_margin_ms", ValueKind::Integer),
    ("context.cache.keepalive_jitter_percent", ValueKind::Integer),
    ("context.cache.handoff_checkpoint", ValueKind::Flag),
    ("context.cache.idle_compaction", ValueKind::Flag),
    ("context.cache.resume_capsule", ValueKind::Flag),
    ("context.capability_budget", ValueKind::Integer),
    (
        "context.compaction_high_watermark_percent",
        ValueKind::Integer,
    ),
    (
        "context.compaction_low_watermark_percent",
        ValueKind::Integer,
    ),
    ("context.idle_compaction_ms", ValueKind::Integer),
    ("child_agents.wait_default_timeout_ms", ValueKind::Integer),
    ("child_agents.wait_max_timeout_ms", ValueKind::Integer),
    ("context.max_estimated_slack", ValueKind::Integer),
    ("context.output_reserve", ValueKind::Integer),
    ("context.reasoning_reserve", ValueKind::Integer),
    ("context_window", ValueKind::Text),
    ("context.tool_output_inline_bytes", ValueKind::Integer),
    ("context.inline_images", ValueKind::Integer),
    ("limits.max_retries", ValueKind::Integer),
    ("limits.max_tool_steps", ValueKind::Integer),
    ("limits.offline_wait_ms", ValueKind::Integer),
    ("limits.tool_output_limit_bytes", ValueKind::Integer),
    ("limits.turn_time_limit_ms", ValueKind::Integer),
    ("max_output_tokens", ValueKind::Integer),
    ("model", ValueKind::Text),
    ("persistence.enabled", ValueKind::Flag),
    ("persistence.journal_events", ValueKind::Flag),
    ("persistence.checkpoint_key", ValueKind::Secret),
    ("persistence.checkpoint_key_credential", ValueKind::Text),
    ("persistence.sessions_dir", ValueKind::Text),
    ("profile", ValueKind::Text),
    ("provider", ValueKind::Text),
    ("reasoning.effort", ValueKind::Text),
    ("reasoning.enabled", ValueKind::Flag),
    ("tools.web_fetch.allow_private_networks", ValueKind::Flag),
    ("tools.web_search.mode", ValueKind::Text),
    ("tools.web_search.backend", ValueKind::Text),
    ("tools.web_search.api_key", ValueKind::Text),
    ("tools.web_search.searxng_url", ValueKind::Text),
    ("tools.image_generation.enabled", ValueKind::Flag),
    ("tools.image_generation.model", ValueKind::Text),
    ("tools.image_generation.quality", ValueKind::Text),
    ("tools.image_generation.size", ValueKind::Text),
];

/// One layer of the precedence order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    /// Smith's own defaults. Never model limits.
    BuiltIn,
    /// `~/.smith/config.toml`.
    UserFile,
    /// `<project>/.smith/config.toml`.
    ProjectFile,
    /// `<project>/.smith/config.local.toml`.
    ProjectLocalFile,
    /// The selected profile's own settings.
    Profile,
    /// `SMITH_*` environment variables.
    Environment,
    /// Command-line flags.
    CommandLine,
    /// Explicit per-session overrides, e.g. switching model mid-session.
    SessionOverride,
}

impl Layer {
    /// A short name for diagnostics and status lines.
    pub fn label(self) -> &'static str {
        match self {
            Self::BuiltIn => "built-in default",
            Self::UserFile => "user config",
            Self::ProjectFile => "project config",
            Self::ProjectLocalFile => "project-local config",
            Self::Profile => "profile",
            Self::Environment => "environment",
            Self::CommandLine => "command line",
            Self::SessionOverride => "session override",
        }
    }

    /// The layer's rank, lowest precedence first.
    pub fn precedence(self) -> u8 {
        match self {
            Self::BuiltIn => 0,
            Self::UserFile => 1,
            Self::ProjectFile => 2,
            Self::ProjectLocalFile => 3,
            Self::Profile => 4,
            Self::Environment => 5,
            Self::CommandLine => 6,
            Self::SessionOverride => 7,
        }
    }

    /// Every layer, lowest precedence first.
    pub fn all() -> &'static [Layer] {
        &[
            Self::BuiltIn,
            Self::UserFile,
            Self::ProjectFile,
            Self::ProjectLocalFile,
            Self::Profile,
            Self::Environment,
            Self::CommandLine,
            Self::SessionOverride,
        ]
    }
}

/// Where one value came from: which layer, which file, and which key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// The layer that supplied the value.
    pub layer: Layer,
    /// The file it was written in, for the file-backed layers.
    pub file: Option<PathBuf>,
    /// The key as addressed in that layer: a dotted config key, an environment
    /// variable name, or a setting key for flags and session overrides.
    pub key: String,
}

impl Source {
    /// A value Smith supplied itself.
    pub fn built_in(key: impl Into<String>) -> Self {
        Self {
            layer: Layer::BuiltIn,
            file: None,
            key: key.into(),
        }
    }

    /// A value written in a file.
    pub fn file(layer: Layer, path: impl Into<PathBuf>, key: impl Into<String>) -> Self {
        Self {
            layer,
            file: Some(path.into()),
            key: key.into(),
        }
    }

    /// A value taken from an environment variable.
    pub fn environment(name: impl Into<String>) -> Self {
        Self {
            layer: Layer::Environment,
            file: None,
            key: name.into(),
        }
    }

    /// A value supplied by a command-line flag.
    pub fn flag(key: impl Into<String>) -> Self {
        Self {
            layer: Layer::CommandLine,
            file: None,
            key: key.into(),
        }
    }

    /// A value supplied as an explicit session override.
    pub fn session(key: impl Into<String>) -> Self {
        Self {
            layer: Layer::SessionOverride,
            file: None,
            key: key.into(),
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.layer, &self.file) {
            (Layer::BuiltIn, _) => write!(f, "built-in default `{}`", self.key),
            (Layer::Environment, _) => write!(f, "environment variable `{}`", self.key),
            (Layer::CommandLine, _) => {
                write!(f, "command-line flag `--{}`", flag_spelling(&self.key))
            }
            (Layer::SessionOverride, _) => write!(f, "session override `{}`", self.key),
            (Layer::Profile, Some(path)) => write!(
                f,
                "`{}` key `{}` (selected profile)",
                path.display(),
                self.key
            ),
            (_, Some(path)) => write!(f, "`{}` key `{}`", path.display(), self.key),
            (layer, None) => write!(f, "{} `{}`", layer.label(), self.key),
        }
    }
}

/// Settings whose command-line flag is not the mechanical spelling of the key.
///
/// Smith's flag vocabulary names the *control*, not the key path, so a
/// diagnostic that derived the flag from the key alone would name an option
/// nobody can type. Only the flags that actually exist are listed.
const FLAG_SPELLINGS: &[(&str, &str)] = &[
    ("reasoning.effort", "effort"),
    ("context_window", "context-window"),
];

/// The flag spelling of a setting key, for diagnostics.
fn flag_spelling(key: &str) -> String {
    FLAG_SPELLINGS
        .iter()
        .find(|(setting, _)| *setting == key)
        .map_or_else(
            || key.replace(['.', '_'], "-"),
            |(_, flag)| (*flag).to_owned(),
        )
}

/// A value together with the source that supplied it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sourced<T> {
    /// The resolved value.
    pub value: T,
    /// Where it came from.
    pub source: Source,
}

impl<T> Sourced<T> {
    /// Pairs a value with its source.
    pub fn new(value: T, source: Source) -> Self {
        Self { value, source }
    }
}

/// A configured value in the untyped form the layers agree on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingValue {
    /// A string.
    Text(String),
    /// A secret-bearing string from owner-only user configuration.
    Secret(Secret),
    /// An integer. TOML integers are 64-bit; range checks happen when the
    /// value is read into its typed field.
    Integer(i64),
    /// A boolean.
    Flag(bool),
    /// A list of strings.
    List(Vec<String>),
}

impl SettingValue {
    /// The kind of value this holds.
    pub(super) fn kind(&self) -> ValueKind {
        match self {
            Self::Text(_) => ValueKind::Text,
            Self::Secret(_) => ValueKind::Secret,
            Self::Integer(_) => ValueKind::Integer,
            Self::Flag(_) => ValueKind::Flag,
            Self::List(_) => ValueKind::List,
        }
    }
}

impl fmt::Display for SettingValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => write!(f, "{text}"),
            Self::Secret(secret) => write!(f, "{secret}"),
            Self::Integer(number) => write!(f, "{number}"),
            Self::Flag(flag) => write!(f, "{flag}"),
            Self::List(items) => write!(f, "{}", items.join(", ")),
        }
    }
}

/// One layer's answer for one key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The value that layer supplied.
    pub value: SettingValue,
    /// Where it came from.
    pub source: Source,
}

/// Why a key has the value it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Explanation {
    /// The key that was explained.
    pub key: String,
    /// The winning value.
    pub value: SettingValue,
    /// The source that supplied it.
    pub source: Source,
    /// What it overrode, highest precedence first.
    pub overridden: Vec<Entry>,
}

/// Every key that was configured, with the layers that spoke for it.
///
/// This is what powers `smith config explain <key>`: the data, not its
/// rendering, because the CLI owns presentation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Provenance {
    entries: BTreeMap<String, Vec<Entry>>,
}

impl Provenance {
    pub(super) fn remove(&mut self, key: &str) {
        self.entries.remove(key);
    }

    /// Restore the file/profile value shadowed by this run, if any.
    pub(super) fn remove_invocation(&mut self, key: &str) {
        if let Some(entries) = self.entries.get_mut(key) {
            entries.retain(|entry| entry.source.layer < Layer::Environment);
            if entries.is_empty() {
                self.remove(key);
            }
        }
    }

    /// Every configured key, in deterministic order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// The source that supplied `key`'s winning value.
    pub fn source(&self, key: &str) -> Option<&Source> {
        self.winner(key).map(|entry| &entry.source)
    }

    /// The winning value for `key`, its source, and the entries it overrode.
    ///
    /// A key with no value is an error rather than an empty answer, and the two
    /// reasons for that are told apart: a setting nobody configured reads as
    /// unset, while a key Smith has never heard of reads as the typo it is.
    pub fn explain(&self, key: &str) -> Result<Explanation, ConfigError> {
        let absent = || {
            if matches!(key, "advisor" | "vision" | "input_modalities")
                || SETTINGS.iter().any(|(setting, _)| *setting == key)
            {
                ConfigError::MissingSetting {
                    key: key.to_owned(),
                    message: "no layer supplied a value".to_owned(),
                }
            } else {
                ConfigError::UnknownKey {
                    key: key.to_owned(),
                    source: None,
                    location: None,
                    suggestions: nearest(key, self.keys()),
                }
            }
        };
        let entries = self.entries.get(key).ok_or_else(absent)?;
        let winner = entries.last().ok_or_else(absent)?;
        let mut overridden: Vec<Entry> = entries[..entries.len() - 1].to_vec();
        overridden.reverse();
        Ok(Explanation {
            key: key.to_owned(),
            value: winner.value.clone(),
            source: winner.source.clone(),
            overridden,
        })
    }

    pub(super) fn winner(&self, key: &str) -> Option<&Entry> {
        self.entries.get(key).and_then(|entries| entries.last())
    }

    pub(super) fn keys_with_prefix(&self, prefix: &str) -> impl Iterator<Item = &str> {
        self.entries
            .keys()
            .filter(move |key| key.starts_with(prefix))
            .map(String::as_str)
    }

    pub(super) fn extend(&mut self, contributions: Vec<Contribution>) {
        for contribution in contributions {
            self.entries
                .entry(contribution.key)
                .or_default()
                .push(Entry {
                    value: contribution.value,
                    source: contribution.source,
                });
        }
    }

    /// Gives an alias the same complete explanation as its canonical key.
    pub(super) fn mirror(&mut self, canonical: &str, alias: &str) {
        if let Some(entries) = self.entries.get(canonical).cloned() {
            self.entries.insert(alias.to_owned(), entries);
        }
    }

    pub(super) fn prepend(&mut self, contribution: Contribution) {
        self.entries.entry(contribution.key).or_default().insert(
            0,
            Entry {
                value: contribution.value,
                source: contribution.source,
            },
        );
    }
}

/// One layer's answer for one key, before it enters the ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Contribution {
    pub(super) key: String,
    pub(super) value: SettingValue,
    pub(super) source: Source,
}

/// Values a host supplies directly, as already-parsed types.
///
/// The same shape serves command-line flags and per-session overrides: they
/// differ in precedence, not in what they can say. `smith-cli` owns real
/// argument parsing and fills this in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overrides {
    /// Per-run login override, never saved to session state.
    pub account: Option<String>,
    /// Module switches supplied by the host, keyed by module id.
    pub modules: BTreeMap<String, bool>,
    /// Plugin switches supplied by the host, keyed by installed plugin name.
    pub plugins: BTreeMap<String, bool>,
    /// Web-search route preference for this invocation or session.
    pub web_search_mode: Option<crate::model::WebSearchMode>,
    /// Legacy image-tool switch, sharing selection with its declared module alias.
    pub image_generation_enabled: Option<bool>,
    /// Select a root agent mode by name.
    pub agent: Option<String>,
    /// Select a profile by name.
    pub profile: Option<String>,
    /// Select a declared provider by name.
    pub provider: Option<String>,
    /// Select a model.
    pub model: Option<String>,
    /// Named context window selection.
    pub context_window: Option<String>,
    /// The generation cap asked of the provider.
    pub max_output_tokens: Option<u32>,
    /// Explicit thinking state for subsequent turns.
    pub reasoning_enabled: Option<bool>,
    /// Provider-advertised effort name.
    pub reasoning_effort: Option<String>,
    /// Tokens held back for the response.
    pub output_reserve: Option<u32>,
    /// Tokens held back for reasoning and continuation input.
    pub reasoning_reserve: Option<u32>,
    /// Cap on tool-schema and ability tokens.
    pub capability_budget: Option<u32>,
    /// Estimated-plan rejection margin.
    pub max_estimated_slack: Option<u32>,
    /// Compaction's high watermark, in percent of the input budget.
    pub compaction_high_watermark_percent: Option<u8>,
    /// Compaction's low watermark, in percent of the input budget.
    pub compaction_low_watermark_percent: Option<u8>,
    /// Idle time before one automatic compaction, in milliseconds.
    pub idle_compaction_ms: Option<u64>,
    /// Replacement inactivity limit for the cache lifecycle policy.
    pub inactivity_limit_ms: Option<u64>,
    /// Requested cache lifecycle maintenance mode.
    pub cache_maintenance: Option<CacheMaintenanceMode>,
    /// Maximum bounded child hold, in milliseconds.
    pub max_hold_while_child_ms: Option<u64>,
    /// Synthetic requests permitted per parked interval.
    pub max_maintenance_calls: Option<u8>,
    /// Exact synthetic input-token budget; zero means the resolved plan.
    pub max_maintenance_input_tokens: Option<u32>,
    /// Synthetic generated output-token budget.
    pub max_maintenance_output_tokens: Option<u32>,
    /// Synthetic request deadline, in milliseconds.
    pub maintenance_deadline_ms: Option<u64>,
    /// Early cache-boundary scheduling margin, in milliseconds.
    pub keepalive_margin_ms: Option<u64>,
    /// Cache-boundary scheduling jitter percentage.
    pub keepalive_jitter_percent: Option<u8>,
    /// Whether the same-model handoff checkpoint is enabled.
    pub handoff_checkpoint: Option<bool>,
    /// Whether idle compaction is enabled.
    pub idle_compaction: Option<bool>,
    /// Whether resume-capsule projection is enabled.
    pub resume_capsule: Option<bool>,
    /// Default child wait timeout, in milliseconds.
    pub wait_default_timeout_ms: Option<u64>,
    /// Maximum child wait timeout, in milliseconds.
    pub wait_max_timeout_ms: Option<u64>,
    /// Retries per provider attempt.
    pub max_retries: Option<u32>,
    /// How long to keep trying an unreachable endpoint, in milliseconds.
    pub offline_wait_ms: Option<u64>,
    /// Tool calls allowed in one turn.
    pub max_tool_steps: Option<u32>,
    /// Wall-clock ceiling for one turn, in milliseconds.
    pub turn_time_limit_ms: Option<u64>,
    /// Bytes of tool output kept inline.
    pub tool_output_limit_bytes: Option<u64>,
    /// Whether sessions are saved.
    pub persistence_enabled: Option<bool>,
    /// Where sessions are saved.
    pub sessions_dir: Option<String>,
    /// Whether canonical events are journaled.
    pub journal_events: Option<bool>,
    /// How approval is answered.
    pub approval_mode: Option<ApprovalMode>,
    /// Tools that never prompt.
    pub auto_approve: Option<Vec<String>>,
    /// What to do about active background work at exit.
    pub background_exit: Option<BackgroundExit>,
    /// Child agents allowed at once.
    pub max_children: Option<u32>,
    /// Monitors allowed at once.
    pub max_monitors: Option<u32>,
    /// Whether significant local cache-miss notices are shown.
    pub cache_miss_notices: Option<bool>,
}

impl Overrides {
    /// Turns the set fields into contributions for `layer`.
    pub(super) fn contributions(&self, layer: Layer) -> Vec<Contribution> {
        let mut out = Vec::new();
        let mut push = |key: &str, value: SettingValue| {
            let source = match layer {
                Layer::SessionOverride => Source::session(key.to_owned()),
                _ => Source::flag(key.to_owned()),
            };
            out.push(Contribution {
                key: key.to_owned(),
                value,
                source,
            });
        };

        for (id, value) in &self.modules {
            push(&super::modules::enabled_key(id), SettingValue::Flag(*value));
        }
        for (name, value) in &self.plugins {
            push(
                &super::plugins::enabled_key(name),
                SettingValue::Flag(*value),
            );
        }
        if let Some(value) = self.web_search_mode {
            push(
                "tools.web_search.mode",
                SettingValue::Text(value.as_str().to_owned()),
            );
        }
        if let Some(value) = self.image_generation_enabled {
            push("tools.image_generation.enabled", SettingValue::Flag(value));
        }
        if let Some(value) = &self.account {
            push("account", SettingValue::Text(value.clone()));
        }
        if let Some(value) = &self.profile {
            push("profile", SettingValue::Text(value.clone()));
        }
        if let Some(value) = &self.agent {
            push("agent", SettingValue::Text(value.clone()));
        }
        if let Some(value) = &self.provider {
            push("provider", SettingValue::Text(value.clone()));
        }
        if let Some(value) = &self.model {
            push("model", SettingValue::Text(value.clone()));
        }
        if let Some(value) = &self.context_window {
            push("context_window", SettingValue::Text(value.clone()));
        }
        if let Some(value) = self.max_output_tokens {
            push("max_output_tokens", SettingValue::Integer(value.into()));
        }
        if let Some(value) = self.reasoning_enabled {
            push("reasoning.enabled", SettingValue::Flag(value));
        }
        if let Some(value) = &self.reasoning_effort {
            push("reasoning.effort", SettingValue::Text(value.clone()));
        }
        if let Some(value) = self.output_reserve {
            push(
                "context.output_reserve",
                SettingValue::Integer(value.into()),
            );
        }
        if let Some(value) = self.reasoning_reserve {
            push(
                "context.reasoning_reserve",
                SettingValue::Integer(value.into()),
            );
        }
        if let Some(value) = self.capability_budget {
            push(
                "context.capability_budget",
                SettingValue::Integer(value.into()),
            );
        }
        if let Some(value) = self.max_estimated_slack {
            push(
                "context.max_estimated_slack",
                SettingValue::Integer(value.into()),
            );
        }
        if let Some(value) = self.compaction_high_watermark_percent {
            push(
                "context.compaction_high_watermark_percent",
                SettingValue::Integer(value.into()),
            );
        }
        if let Some(value) = self.compaction_low_watermark_percent {
            push(
                "context.compaction_low_watermark_percent",
                SettingValue::Integer(value.into()),
            );
        }
        if let Some(value) = self.idle_compaction_ms {
            push(
                "context.idle_compaction_ms",
                SettingValue::Integer(clamp_to_i64(value)),
            );
        }
        if let Some(value) = self.inactivity_limit_ms {
            push(
                "context.cache.inactivity_limit_ms",
                SettingValue::Integer(clamp_to_i64(value)),
            );
        }
        if let Some(value) = self.cache_maintenance {
            push(
                "context.cache.maintenance",
                SettingValue::Text(value.as_str().to_owned()),
            );
        }
        if let Some(value) = self.max_hold_while_child_ms {
            push(
                "context.cache.max_hold_while_child_ms",
                SettingValue::Integer(clamp_to_i64(value)),
            );
        }
        if let Some(value) = self.max_maintenance_calls {
            push(
                "context.cache.max_maintenance_calls",
                SettingValue::Integer(value.into()),
            );
        }
        if let Some(value) = self.max_maintenance_input_tokens {
            push(
                "context.cache.max_maintenance_input_tokens",
                SettingValue::Integer(value.into()),
            );
        }
        if let Some(value) = self.max_maintenance_output_tokens {
            push(
                "context.cache.max_maintenance_output_tokens",
                SettingValue::Integer(value.into()),
            );
        }
        if let Some(value) = self.maintenance_deadline_ms {
            push(
                "context.cache.maintenance_deadline_ms",
                SettingValue::Integer(clamp_to_i64(value)),
            );
        }
        if let Some(value) = self.keepalive_margin_ms {
            push(
                "context.cache.keepalive_margin_ms",
                SettingValue::Integer(clamp_to_i64(value)),
            );
        }
        if let Some(value) = self.keepalive_jitter_percent {
            push(
                "context.cache.keepalive_jitter_percent",
                SettingValue::Integer(value.into()),
            );
        }
        if let Some(value) = self.handoff_checkpoint {
            push(
                "context.cache.handoff_checkpoint",
                SettingValue::Flag(value),
            );
        }
        if let Some(value) = self.idle_compaction {
            push("context.cache.idle_compaction", SettingValue::Flag(value));
        }
        if let Some(value) = self.resume_capsule {
            push("context.cache.resume_capsule", SettingValue::Flag(value));
        }
        if let Some(value) = self.wait_default_timeout_ms {
            push(
                "child_agents.wait_default_timeout_ms",
                SettingValue::Integer(clamp_to_i64(value)),
            );
        }
        if let Some(value) = self.wait_max_timeout_ms {
            push(
                "child_agents.wait_max_timeout_ms",
                SettingValue::Integer(clamp_to_i64(value)),
            );
        }
        if let Some(value) = self.max_retries {
            push("limits.max_retries", SettingValue::Integer(value.into()));
        }
        if let Some(value) = self.offline_wait_ms {
            push(
                "limits.offline_wait_ms",
                SettingValue::Integer(clamp_to_i64(value)),
            );
        }
        if let Some(value) = self.max_tool_steps {
            push("limits.max_tool_steps", SettingValue::Integer(value.into()));
        }
        if let Some(value) = self.turn_time_limit_ms {
            push(
                "limits.turn_time_limit_ms",
                SettingValue::Integer(clamp_to_i64(value)),
            );
        }
        if let Some(value) = self.tool_output_limit_bytes {
            push(
                "limits.tool_output_limit_bytes",
                SettingValue::Integer(clamp_to_i64(value)),
            );
        }
        if let Some(value) = self.persistence_enabled {
            push("persistence.enabled", SettingValue::Flag(value));
        }
        if let Some(value) = &self.sessions_dir {
            push(
                "persistence.sessions_dir",
                SettingValue::Text(value.clone()),
            );
        }
        if let Some(value) = self.journal_events {
            push("persistence.journal_events", SettingValue::Flag(value));
        }
        if let Some(value) = self.approval_mode {
            push(
                "approval.mode",
                SettingValue::Text(value.as_str().to_owned()),
            );
        }
        if let Some(value) = &self.auto_approve {
            push("approval.auto_approve", SettingValue::List(value.clone()));
        }
        if let Some(value) = self.background_exit {
            push(
                "background.exit_policy",
                SettingValue::Text(value.as_str().to_owned()),
            );
        }
        if let Some(value) = self.max_children {
            push(
                "background.max_children",
                SettingValue::Integer(value.into()),
            );
        }
        if let Some(value) = self.max_monitors {
            push(
                "background.max_monitors",
                SettingValue::Integer(value.into()),
            );
        }
        if let Some(value) = self.cache_miss_notices {
            push("cache.miss_notices", SettingValue::Flag(value));
        }
        out
    }
}

/// A `u64` setting as a TOML integer. Values above `i64::MAX` are millisecond
/// or byte counts no run will reach, so saturating is honest here.
fn clamp_to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}
