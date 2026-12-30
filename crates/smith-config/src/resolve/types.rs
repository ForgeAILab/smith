//! Configuration resolution types, provenance, and shared internal state.
//!
//! Resolution answers two questions at once: *what is the value* and *why is it
//! that value*. The second question is not decoration — a user staring at an
//! unexpected model name needs to know which of eight layers supplied it, and a
//! wrong answer there costs more debugging time than the wrong value did.
//!
//! Every layer therefore contributes the same thing: a flat list of
//! `(key, value, source)` triples. The layers are appended in precedence order,
//! lowest first:
//!
//! ```text
//! built-in defaults
//! → ~/.smith/config.toml
//! → <project>/.smith/config.toml
//! → <project>/.smith/config.local.toml
//! → selected profile
//! → SMITH_* environment variables
//! → CLI flags
//! → explicit per-session overrides
//! ```
//!
//! The last contribution for a key wins and the earlier ones are kept as the
//! entries it overrode, which is exactly what `smith config explain <key>`
//! shows. Precedence is one rule applied to one list rather than a merge
//! routine per section, so a new setting cannot accidentally layer differently
//! from its neighbours.
//!
//! Two inputs are injected rather than read from the process: the user root
//! (`~`) and the environment map. Tests then never depend on a real home
//! directory and never mutate process-wide state, and `smith-cli` keeps
//! ownership of real argument parsing.
//!
//! Nothing here executes anything. Declarative project settings may be read
//! before the project is trusted, so this module reads and validates files and
//! stops there: a `credential` is checked for *shape* only, and resolving that
//! reference into a secret happens later, behind the trust boundary.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use agent_runtime_core::store::Secret;

use crate::model::{
    AgentPosture, ApprovalMode, AutoApprovalMount, AutoApprovalOperation, AutoApprovalPermission,
    AutoApprovalRisk, BackgroundExit, CacheMaintenanceMode, ProfileUse, ReasoningDialect,
    ReasoningOnlyBehavior,
};

use super::provenance::*;

/// Host-supplied module metadata, independent of runtime contracts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownModule {
    /// Stable id used in `modules.<id>.enabled`.
    pub id: String,
    /// Selection when no layer supplies either spelling of the switch.
    pub default_enabled: bool,
    /// Whether the running binary contains this module's implementation.
    pub compiled_in: bool,
    /// Existing switch kept as an alias, such as `tools.image_generation.enabled`.
    pub legacy_enabled_key: Option<String>,
}

/// Host-supplied installed plugin metadata, independent of plugin contracts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownPlugin {
    /// Installed name used in `plugins.<name>.enabled`.
    pub name: String,
    /// Manifest selection, or true when the manifest omits `defaultEnabled`.
    pub default_enabled: bool,
}

/// Everything resolution needs that comes from outside this crate.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolveRequest {
    /// Host-owned candidate user configuration for read-only edit preflight.
    pub user_config_override: Option<Box<crate::model::ConfigFile>>,
    /// Frozen endpoint-bound catalog metadata, supplied before credential lookup.
    pub catalog: Option<std::sync::Arc<crate::catalog::CatalogSnapshot>>,
    /// Catalog of module ids accepted by this binary, including modules not built.
    pub known_modules: Vec<KnownModule>,
    /// Installed plugins whose switches can affect this run.
    pub known_plugins: Vec<KnownPlugin>,
    /// The working directory for discovery, or the exact root when pinned.
    pub start_dir: PathBuf,
    /// Whether the caller already selected the root (including `--project .`).
    pub project_mode: ProjectMode,
    /// The user root that holds `.smith`. Injected so tests never read or
    /// write a real home directory; `None` asks the operating system.
    pub home_dir: Option<PathBuf>,
    /// The process environment, injected rather than read, so that tests never
    /// mutate process-wide state.
    pub env: BTreeMap<String, String>,
    /// Permit the configured alternatives for a remembered spent model selection.
    pub exhausted_selection: bool,
    /// Values from parsed command-line flags.
    pub cli: Overrides,
    /// Values set explicitly for this session.
    pub session: Overrides,
    /// Placement the selected agent profile must support.
    pub profile_use: ProfileUse,
    /// Resolves the tool-free advisor binding for this target instead of a
    /// configured profile selection; `profile_use` is not checked.
    pub advisor_route: Option<Sourced<AdvisorTarget>>,
    /// Session choice replacing the active main profile's configured advisor.
    pub advisor_override: Option<AdvisorOverride>,
    /// Explicit host authority for synthetic cache spend.  This value is
    /// intentionally injected by the host rather than read from any project
    /// or repository file: untrusted configuration may narrow authority but
    /// can never grant it.
    pub synthetic_cache_spend: SyntheticCacheSpendAuthority,
}

/// How to interpret the start directory of a configuration request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProjectMode {
    /// Search from the working directory through the nearest git root.
    #[default]
    Discover,
    /// Use only the given directory, even without a project configuration.
    Exact,
}

impl ResolveRequest {
    /// Uses a named or already resolved project without searching its parents.
    pub fn for_project(root: impl Into<PathBuf>) -> Self {
        Self {
            project_mode: ProjectMode::Exact,
            ..Self::new(root)
        }
    }

    /// Supplies a frozen catalog for image-input resolution and vision validation.
    pub fn with_catalog(
        mut self,
        catalog: std::sync::Arc<crate::catalog::CatalogSnapshot>,
    ) -> Self {
        self.catalog = Some(catalog);
        self
    }

    /// A request that walks up from `start_dir` with no environment or
    /// overrides.
    pub fn new(start_dir: impl Into<PathBuf>) -> Self {
        Self {
            start_dir: start_dir.into(),
            ..Self::default()
        }
    }

    /// Uses `home` as the user root instead of the operating system's.
    pub fn with_home_dir(mut self, home: impl Into<PathBuf>) -> Self {
        self.home_dir = Some(home.into());
        self
    }

    /// Supplies the host's module catalog without depending on runtime types.
    pub fn with_known_modules(mut self, modules: Vec<KnownModule>) -> Self {
        self.known_modules = modules;
        self
    }

    /// Supplies installed plugins without depending on plugin implementation types.
    pub fn with_known_plugins(mut self, plugins: Vec<KnownPlugin>) -> Self {
        self.known_plugins = plugins;
        self
    }

    /// Supplies the environment to read `SMITH_*` variables from.
    pub fn with_env<K, V>(mut self, env: impl IntoIterator<Item = (K, V)>) -> Self
    where
        K: Into<String>,
        V: Into<String>,
    {
        self.env = env
            .into_iter()
            .map(|(key, value)| (key.into(), value.into()))
            .collect();
        self
    }

    /// Supplies values parsed from command-line flags.
    pub fn with_cli(mut self, cli: Overrides) -> Self {
        self.cli = cli;
        self
    }

    /// Supplies values set explicitly for this session.
    pub fn with_session(mut self, session: Overrides) -> Self {
        self.session = session;
        self
    }

    /// Requires the selected profile to support `placement`.
    pub fn with_profile_use(mut self, placement: ProfileUse) -> Self {
        self.profile_use = placement;
        self
    }

    /// Resolves the advisor binding `target` names: a profile selects that
    /// profile in any placement, and a model resolves with no profile layer.
    pub fn with_advisor_route(mut self, target: Sourced<AdvisorTarget>) -> Self {
        self.advisor_route = Some(target);
        self
    }

    /// Replaces the active main profile's advisor for this session only.
    #[must_use]
    pub fn with_advisor_override(mut self, choice: AdvisorOverride) -> Self {
        self.advisor_override = Some(choice);
        self
    }

    /// Supplies the host's explicit synthetic-cache-spend authority.
    #[must_use]
    pub fn with_synthetic_cache_spend(mut self, authority: SyntheticCacheSpendAuthority) -> Self {
        self.synthetic_cache_spend = authority;
        self
    }
}

/// Host-only authority for bounded synthetic cache requests.
///
/// There is deliberately no TOML/JSON deserializer for this type.  A project
/// setting may request adaptive maintenance, but only the trusted host can
/// inject `Allow` into a resolve request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SyntheticCacheSpendAuthority {
    /// Synthetic provider spend is denied (the fail-closed default).
    #[default]
    Deny,
    /// The host explicitly permits bounded synthetic provider spend.
    Allow,
}

impl SyntheticCacheSpendAuthority {
    /// Stable diagnostic spelling without exposing any secret authority token.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deny => "deny",
            Self::Allow => "allow",
        }
    }
}

/// One configuration file that was found and read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedFile {
    /// The layer it occupies.
    pub layer: Layer,
    /// Where it is.
    pub path: PathBuf,
}

/// What discovery found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// Starting folder, canonicalized when it exists.
    pub start_dir: PathBuf,
    /// Named root or discovered `.smith` ancestor; absent on cwd fallback.
    pub project_root: Option<PathBuf>,
    /// Existing `<project_root>/.smith`, never the user's state directory.
    pub project_dir: Option<PathBuf>,
    /// `<home>/.smith`, where user state lives.
    pub user_dir: PathBuf,
    /// The configuration files that existed, lowest layer first.
    pub files: Vec<LoadedFile>,
}

impl Layout {
    /// Root shared by tools, sessions, trust decisions, and project files.
    pub fn workspace(&self) -> &Path {
        self.project_root.as_deref().unwrap_or(&self.start_dir)
    }
}

/// A fully resolved run configuration: one typed value per setting, each
/// carrying the source that supplied it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedConfig {
    /// Owner-configured inline keys, including providers outside the active route.
    pub inline_keys: BTreeMap<String, Secret>,
    /// Public identifiers and endpoints, including inactive routes. These
    /// must not become secret merely by sharing a credential substring.
    pub public_route_text: std::collections::BTreeSet<String>,
    /// Recognize high-confidence unknown token formats in model content.
    pub secret_patterns: bool,
    /// User-local state directory, `<home>/.smith`.
    pub user_dir: PathBuf,
    /// The selected profile, if any layer selected one.
    pub profile: Option<Sourced<String>>,
    /// Selected unified agent profile plus transition-release legacy adapters.
    pub agent: ResolvedAgent,
    /// The selected provider and its options.
    pub provider: ResolvedProvider,
    /// The installed coding agent this profile runs its turns on, when it
    /// selects one. Absent means Smith's own provider/tool loop runs the turn.
    pub harness: Option<ResolvedHarness>,
    /// The selected model.
    pub model: Sourced<String>,
    /// Ordered model alternatives and their source-explainable startup budgets.
    pub fallback: ResolvedModelFallback,
    /// Image-input support before runtime layering supplies text-only defaults.
    pub model_image_input: Sourced<ImageInput>,
    /// Accepted input modalities before runtime layering, absent without metadata.
    pub model_input_modalities: Option<Sourced<Vec<crate::catalog::CatalogModality>>>,
    /// The generation cap asked of the provider.
    pub max_output_tokens: Option<Sourced<u32>>,
    /// Configured limits for the selected `"<provider>/<model>"` pair.
    pub model_limits: ResolvedModelLimits,
    /// Selected context window, when a profile, flag, or session chose one.
    pub context_window: Option<Sourced<String>>,
    /// Layered reasoning defaults. Omitted values preserve provider behavior.
    pub reasoning: ResolvedReasoning,
    /// Exact control metadata for the selected configured model.
    pub model_reasoning: ResolvedModelReasoning,
    /// Context reserves, budgets, and watermarks.
    pub context: ResolvedContext,
    /// Trusted host authority for bounded synthetic provider spend.
    ///
    /// This is carried separately from the requested cache policy so a
    /// repository cannot smuggle an `allow` value through ordinary layered
    /// configuration.  Resolution defaults to [`SyntheticCacheSpendAuthority::Deny`]
    /// and only a host-created [`ResolveRequest`] can supply `Allow`.
    pub synthetic_cache_spend: SyntheticCacheSpendAuthority,
    /// Bounded parent wait policy for child completion.
    pub child_agents: ResolvedChildAgents,
    /// Loop limits.
    pub limits: ResolvedLimits,
    /// Session persistence policy.
    pub persistence: ResolvedPersistence,
    /// Approval policy.
    pub approval: ResolvedApproval,
    /// Background-work policy.
    pub background: ResolvedBackground,
    /// User-owned automatic model-catalog refresh policy.
    pub model_sync: ResolvedModelSync,
    /// Declared Model Context Protocol servers.
    pub mcp: ResolvedMcp,
    /// Every known module, with selection provenance and build availability.
    pub modules: BTreeMap<String, ResolvedModule>,
    /// Every installed plugin, with selection provenance.
    pub plugins: BTreeMap<String, ResolvedPlugin>,
    /// Settings naming uninstalled plugins, retained for listing diagnostics.
    pub unknown_plugins: Vec<UnknownPlugin>,
    /// Provenance-carrying configuration for the image-generation tool.
    pub image_generation: ResolvedImageGeneration,
    /// Provenance-carrying configuration for web fetch and search.
    pub web: ResolvedWeb,
}

/// Effective routing policy for the selected profile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedModelFallback {
    /// Validated alternative configurations in declaration order.
    pub models: Vec<ResolvedFallbackModel>,
    /// Startup budget for the primary and entries without an override.
    pub first_response_timeout_ms: Option<Sourced<u64>>,
    /// An optional shared profile could not be resolved; report at startup.
    pub warning: Option<String>,
    /// Why a declared chain is inactive for an exact selection.
    pub inactive_reason: Option<String>,
}

/// One resolved alternative, retaining the profile's policy and authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedFallbackModel {
    /// Display name of a shared fallback, without adopting its authority.
    pub profile: Option<String>,
    /// Complete model-bound configuration; nested fallback is disabled.
    pub config: Box<ResolvedConfig>,
    /// Effective candidate startup budget.
    pub first_response_timeout_ms: Option<Sourced<u64>>,
    /// Original ordered-list entry location.
    pub source: Source,
}

/// One resolved installed plugin selection. Trust remains a host decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPlugin {
    /// Effective switch with ordinary layered provenance.
    pub enabled: Sourced<bool>,
    /// User-file restrictions only; project declarations never enter this map.
    pub modules: crate::model::PluginModuleRestrictions,
    /// Ignored project/profile capability settings, with their source.
    pub ignored_module_settings: Vec<String>,
}

/// A plugin setting that cannot affect a run because the plugin is not installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownPlugin {
    /// Uninstalled plugin named by the setting.
    pub name: String,
    /// Where the setting was supplied, including an optional profile prefix.
    pub source: Source,
}

/// One resolved module selection. Mounting remains a runtime decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedModule {
    /// Effective switch, retaining the key actually written by the user.
    pub enabled: Sourced<bool>,
    /// Whether this module's implementation is in the running binary.
    pub compiled_in: bool,
}

impl ResolvedModule {
    /// Selected but unavailable in this build; report it without mounting it.
    pub fn on_but_not_built(&self) -> bool {
        self.enabled.value && !self.compiled_in
    }
}

/// Resolved web-tool settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWeb {
    /// Web-fetch destination policy.
    pub fetch: ResolvedWebFetch,
    /// Web-search route and backend settings.
    pub search: ResolvedWebSearch,
}

/// Resolved web-fetch destination policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWebFetch {
    /// Whether fetch may reach private destinations.
    pub allow_private_networks: Sourced<bool>,
}

/// Resolved web-search settings. Secret lookup remains a runtime responsibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWebSearch {
    /// Route preference, re-evaluated for each runtime composition.
    pub mode: Sourced<crate::model::WebSearchMode>,
    /// Backend used outside the provider.
    pub backend: Sourced<crate::model::WebSearchBackend>,
    /// Credential locator, retained without retrieving its secret.
    pub api_key: Option<Sourced<crate::credential::CredentialRef>>,
    /// Absolute HTTP(S) URL of a SearXNG instance.
    pub searxng_url: Option<Sourced<String>>,
}

impl ResolvedWebSearch {
    /// Missing backend configuration, as a setting key and a safe explanation.
    ///
    /// This checks declarations only. A runtime must also handle a credential
    /// reference whose secret cannot be retrieved without failing the session.
    pub fn diagnostic(&self) -> Option<(&'static str, &'static str)> {
        use crate::model::WebSearchBackend;

        match self.backend.value {
            WebSearchBackend::Brave | WebSearchBackend::Tavily if self.api_key.is_none() => Some((
                "tools.web_search.api_key",
                "missing credential reference; configured backend search is unavailable",
            )),
            WebSearchBackend::Searxng if self.searxng_url.is_none() => Some((
                "tools.web_search.searxng_url",
                "missing SearXNG URL; configured backend search is unavailable",
            )),
            _ => None,
        }
    }
}

/// Resolved image-generation tool settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedImageGeneration {
    /// Whether the tool is enabled when its provider supports it.
    pub enabled: Sourced<bool>,
    /// Images API model.
    pub model: Sourced<String>,
    /// Images API quality.
    pub quality: Sourced<String>,
    /// Images API size.
    pub size: Sourced<String>,
}

/// Every declared MCP server, resolved but not contacted.
///
/// Resolution reads declarations and stops there. Whether a server may be
/// *spawned* is an executable-trust decision over the resolved invocation, and
/// whether it answers is a runtime question; neither belongs to configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedMcp {
    /// Declared servers, by name.
    pub servers: BTreeMap<String, ResolvedMcpServer>,
}

impl ResolvedMcp {
    /// The servers a run would use, in name order.
    ///
    /// A server switched off by `enabled = false` is kept in [`Self::servers`]
    /// so a surface can say it exists and why it is inert, and is excluded
    /// here so nothing else has to remember the check.
    pub fn enabled(&self) -> impl Iterator<Item = &ResolvedMcpServer> {
        self.servers.values().filter(|server| server.enabled.value)
    }
}

/// One resolved MCP server declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedMcpServer {
    /// The declared name, which namespaces the server's tools.
    pub name: String,
    /// Where the winning declaration of this server was written.
    pub source: Source,
    /// How Smith would reach it.
    pub transport: ResolvedMcpTransport,
    /// Environment for a spawned server, by variable name.
    pub env: BTreeMap<String, Sourced<McpValue>>,
    /// Whether this run uses it.
    pub enabled: Sourced<bool>,
}

/// How a resolved server is reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedMcpTransport {
    /// A local command Smith would spawn and speak to over its stdio.
    Stdio {
        /// The program.
        command: Sourced<String>,
        /// Its arguments, when a layer supplied any.
        args: Option<Sourced<Vec<String>>>,
    },
    /// A remote endpoint reached over streamable HTTP.
    StreamableHttp {
        /// The endpoint.
        url: Sourced<String>,
        /// A credential sent as a bearer token, when one is declared.
        credential: Option<Sourced<String>>,
        /// Extra headers, by name.
        headers: BTreeMap<String, Sourced<McpValue>>,
    },
}

impl ResolvedMcpTransport {
    /// The transport's stable name, as diagnostics and surfaces spell it.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Stdio { .. } => "stdio",
            Self::StreamableHttp { .. } => "http",
        }
    }

    /// The command's arguments, empty when none were declared.
    pub fn args(&self) -> &[String] {
        match self {
            Self::Stdio { args, .. } => args.as_ref().map_or(&[], |args| args.value.as_slice()),
            Self::StreamableHttp { .. } => &[],
        }
    }

    /// Every header name this transport would send, in order.
    ///
    /// A declared `credential` contributes the `Authorization` name it will be
    /// sent under, because gaining an authorization header changes what the
    /// endpoint receives — and that has to be part of what the user approved.
    pub fn header_names(&self) -> Vec<String> {
        match self {
            Self::Stdio { .. } => Vec::new(),
            Self::StreamableHttp {
                credential,
                headers,
                ..
            } => credential
                .iter()
                .map(|_| AUTHORIZATION_HEADER.to_owned())
                .chain(headers.keys().cloned())
                .collect(),
        }
    }
}

/// The header a declared `credential` is sent under.
pub const AUTHORIZATION_HEADER: &str = "Authorization";

/// One configured value a declared server would be given — an environment
/// variable for a local server, a header for a remote one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpValue {
    /// A reference resolved through the existing secret path, never read here.
    Credential(String),
    /// A value written literally.
    ///
    /// Kept redaction-safe rather than as text: a server defines its own
    /// variables, so Smith cannot tell which of them carry secrets and must
    /// assume any of them might.
    Literal(Secret),
}

impl McpValue {
    /// The credential reference this value names, if it names one.
    pub fn credential(&self) -> Option<&str> {
        match self {
            Self::Credential(reference) => Some(reference),
            Self::Literal(_) => None,
        }
    }
}

/// A resolved installed coding agent this run executes its turns on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedHarness {
    /// Which installed agent, from the built-in catalog.
    pub kind: Sourced<String>,
    /// Program name looked up on `PATH` when no executable is configured.
    pub program: String,
    /// Model the CLI itself is told to run.
    pub model: Sourced<String>,
    /// An explicit executable path, when the owner configured one.
    pub executable: Option<Sourced<String>>,
    /// Fixed, non-secret arguments appended to the built invocation.
    pub args: Vec<String>,
    /// Whether the CLI may run its own tools. On unless the owner disables it.
    pub allow_own_tools: Sourced<bool>,
    /// Environment overlaid on the inherited ambient environment.
    pub env: std::collections::BTreeMap<String, String>,
}

/// The selected provider, validated against the options its kind supports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProvider {
    /// The provider name, as declared in `[providers.<name>]`.
    pub name: Sourced<String>,
    /// The shared adapter kind it maps to.
    pub kind: Sourced<String>,
    /// The endpoint, for kinds that have one.
    pub base_url: Option<Sourced<String>>,
    /// The ordered pool of validated credential *references*. Never secret
    /// values: this crate checks the shape and hands the references on.
    ///
    /// A declaration naming one `credential` resolves to a pool of one, so
    /// nothing downstream needs a separate single-credential path. Empty when
    /// the provider declares no reference at all (an inline `api_key`, or a
    /// kind that needs no credential).
    pub credentials: Vec<Sourced<String>>,
    /// Display id and reserve percentage in credential order.
    pub accounts: Vec<(String, u8)>,
    /// Run/profile selection, never a stored preference.
    pub account: Option<String>,
    /// Automatic, confirmation-only, or no rotation.
    pub rotate: Option<Sourced<String>>,
    /// The usage percentage at which rotation is offered before exhaustion.
    pub rotate_at_percent: Option<Sourced<u8>>,
    /// A plaintext user-config key, kept redaction-safe in memory.
    pub api_key: Option<Sourced<Secret>>,
    /// Extra request headers.
    pub headers: BTreeMap<String, Sourced<String>>,
    /// Provider-specific response normalization.
    pub response: ResolvedProviderResponse,
    /// Trusted local process declaration for a command-backed provider.
    pub command: Option<ResolvedCommandProvider>,
}

impl ResolvedProvider {
    /// The default active pool member: the first declared reference.
    ///
    /// Which member is *currently* active is runtime state, not configuration;
    /// this is only where a session with no persisted choice starts.
    pub fn credential(&self) -> Option<&Sourced<String>> {
        self.credentials.first()
    }

    /// Whether more than one account is declared, which is what makes rotation
    /// possible at all.
    pub fn has_pool(&self) -> bool {
        self.credentials.len() > 1
    }
}

/// Fully typed, provenance-bearing command-provider process settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCommandProvider {
    /// Absolute executable path; existence and executable permission are
    /// checked by the process framework before credential resolution.
    pub executable: Sourced<PathBuf>,
    /// Fixed, non-secret argument prefix.
    pub args: Option<Sourced<Vec<String>>>,
    /// Omitted means the active Smith workspace. An explicit value preserves
    /// its source for configuration explanation.
    pub cwd: Option<Sourced<CommandWorkingDirectory>>,
    /// Explicit child environment, kept as literal secrets or credential
    /// references until the runtime factory crosses the credential boundary.
    pub env: BTreeMap<String, Sourced<McpValue>>,
}

/// Working-directory selection accepted by a command provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandWorkingDirectory {
    /// Use the active Smith workspace root.
    Workspace,
    /// Use this exact absolute directory.
    Absolute(PathBuf),
}

/// Resolved response compatibility for one provider.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedProviderResponse {
    /// How a successful attempt containing only reasoning is classified.
    pub reasoning_only: Option<Sourced<ReasoningOnlyBehavior>>,
}

/// Configured limits for the selected model.
///
/// Every field is optional and none is ever defaulted: Smith does not guess a
/// real model's limits. A missing limit is the composition step's problem to
/// solve from a catalog, or to refuse.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedModelLimits {
    /// Total context window, in tokens.
    pub context_tokens: Option<Sourced<u32>>,
    /// The largest input Smith may plan for, in tokens.
    pub max_input_tokens: Option<Sourced<u32>>,
    /// The largest output the model can produce, in tokens.
    pub max_output_tokens: Option<Sourced<u32>>,
    /// Named context windows declared by layered configuration.
    pub context_windows: BTreeMap<String, ResolvedContextWindow>,
    /// Default named window declared by layered configuration.
    pub default_context_window: Option<Sourced<String>>,
    /// Flat configured limit that pins this model to its single configured
    /// context shape, when present.
    pub flat_context_source: Option<Source>,
}

/// Layered source-explainable limits for one named context window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedContextWindow {
    /// Total context window, in tokens.
    pub context_tokens: Sourced<u32>,
    /// Largest input, when written explicitly.
    pub max_input_tokens: Option<Sourced<u32>>,
}

/// Layered, source-explainable reasoning defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedReasoning {
    /// Requested enabled state.
    pub enabled: Option<Sourced<bool>>,
    /// Requested effort name.
    pub effort: Option<Sourced<String>>,
}

/// Exact source-explainable controls for the selected model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedModelReasoning {
    /// Whether explicit on/off is supported.
    pub toggle: Option<Sourced<bool>>,
    /// Whether reasoning is mandatory-on.
    pub mandatory: Option<Sourced<bool>>,
    /// Ordered supported effort names.
    pub efforts: Option<Sourced<Vec<String>>>,
    /// Provider/model default state.
    pub default_enabled: Option<Sourced<bool>>,
    /// Provider/model default effort.
    pub default_effort: Option<Sourced<String>>,
    /// Exact provider request dialect.
    pub dialect: Option<Sourced<ReasoningDialect>>,
}

/// Resolved context policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedContext {
    /// Token threshold for proactive fallback summaries (zero disables).
    pub fallback_compact_above: Sourced<u64>,
    /// Notify the user that turn-based settings no longer apply.
    pub obsolete_compaction_turns: bool,
    /// Optional profile or provider/model used for summaries.
    pub compaction_model: Option<Sourced<String>>,
    /// Optional default summary instructions.
    pub compaction_instructions: Option<Sourced<String>>,
    /// Number of recent images retained by the request image window.
    pub inline_images: Sourced<u32>,
    /// Serialized tool-outcome offload threshold, independent of capture limits.
    pub tool_output_inline_bytes: Sourced<u32>,
    /// Model-dependent response reserve; no built-in default.
    pub output_reserve: Option<Sourced<u32>>,
    /// Tokens held back for reasoning and continuation input.
    pub reasoning_reserve: Sourced<u32>,
    /// Cap on tool-schema and ability tokens.
    pub capability_budget: Option<Sourced<u32>>,
    /// Estimated-plan rejection margin.
    pub max_estimated_slack: Option<Sourced<u32>>,
    /// Share of the input budget at which compaction becomes due.
    pub compaction_high_watermark_percent: Sourced<u8>,
    /// Share of the input budget compaction aims to leave behind.
    pub compaction_low_watermark_percent: Sourced<u8>,
    /// Idle time before one automatic compaction, in milliseconds.
    pub idle_compaction_ms: Sourced<u64>,
    /// Layered adaptive provider-cache policy.
    pub cache: ResolvedCachePolicy,
}

/// Resolved adaptive cache lifecycle policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCachePolicy {
    /// Requested mode before host authority/capability narrowing.
    pub requested_maintenance: Sourced<CacheMaintenanceMode>,
    /// Effective mode after fail-closed host narrowing.
    pub effective_maintenance: Sourced<CacheMaintenanceMode>,
    /// Why effective policy was narrowed, if it was.
    pub narrowing_reason: Option<String>,
    /// One meaningful-inactivity clock shared by maintenance and compaction.
    pub inactivity_limit_ms: Sourced<u64>,
    /// Bounded child hold; zero disables child holding.
    pub max_hold_while_child_ms: Sourced<u64>,
    /// Synthetic requests allowed per parked interval.
    pub max_maintenance_calls: Sourced<u8>,
    /// Exact input budget; zero means the resolved plan/model budget.
    pub max_maintenance_input_tokens: Sourced<u32>,
    /// Bounded generated output budget.
    pub max_maintenance_output_tokens: Sourced<u32>,
    /// Bounded synthetic request deadline.
    pub maintenance_deadline_ms: Sourced<u64>,
    /// Early scheduling margin.
    pub keepalive_margin_ms: Sourced<u64>,
    /// Scheduling jitter percentage.
    pub keepalive_jitter_percent: Sourced<u8>,
    /// Whether same-model handoff checkpointing is enabled.
    pub handoff_checkpoint: Sourced<bool>,
    /// Whether idle compaction is enabled.
    pub idle_compaction: Sourced<bool>,
    /// Whether resume-capsule projections are enabled.
    pub resume_capsule: Sourced<bool>,
}

/// Resolved single-use parent wake timer policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedChildAgents {
    /// Default `agent.wait` timer; zero checks status without arming a timer.
    pub wait_default_timeout_ms: Sourced<u64>,
    /// Maximum `agent.wait` timer duration; larger tool requests are clamped.
    pub wait_max_timeout_ms: Sourced<u64>,
}

/// Compatibility name for hosts that call the section a policy.
pub type ResolvedChildAgentPolicy = ResolvedChildAgents;

/// Resolved loop limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedLimits {
    /// Retries per provider attempt.
    pub max_retries: Sourced<u32>,
    /// How long to keep trying an unreachable endpoint, in milliseconds.
    pub offline_wait_ms: Sourced<u64>,
    /// Tool calls allowed in one turn.
    pub max_tool_steps: Sourced<u32>,
    /// Wall-clock ceiling for one turn, in milliseconds.
    pub turn_time_limit_ms: Sourced<u64>,
    /// Bytes of tool output kept inline.
    pub tool_output_limit_bytes: Sourced<u64>,
}

/// Resolved persistence policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPersistence {
    /// Whether sessions are saved.
    pub enabled: Sourced<bool>,
    /// Where they are saved.
    pub sessions_dir: Sourced<PathBuf>,
    /// Whether canonical runtime events are journaled.
    pub journal_events: Sourced<bool>,
    /// Explicit no-prompt checkpoint key, when configured.
    pub checkpoint_key: Option<Sourced<Secret>>,
    /// Protected credential reference for a checkpoint key, when configured.
    pub checkpoint_key_credential: Option<Sourced<String>>,
}

/// Resolved agent profiles plus one-release legacy mode/preset adapters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAgent {
    /// Reviewed network modules read-only postures may keep, subject to approval.
    pub read_only_network_modules: Sourced<Vec<String>>,
    /// Deprecated selected root mode retained by the compatibility adapter.
    pub active: Sourced<String>,
    /// Deprecated root-mode order retained by the compatibility adapter.
    pub order: Sourced<Vec<String>>,
    /// Deprecated root-mode declarations retained for one transition release.
    pub modes: BTreeMap<String, ResolvedAgentMode>,
    /// Deprecated child-preset declarations retained for one transition release.
    pub child_presets: BTreeMap<String, ResolvedChildAgent>,
    /// The effective agent profile applied to this run.
    pub profile: ResolvedAgentProfile,
    /// Every declared or compatibility-adapted agent profile.
    pub profiles: BTreeMap<String, ResolvedAgentProfile>,
    /// Stable user-facing order of main-enabled profiles.
    pub profile_order: Sourced<Vec<String>>,
    /// Main-enabled image-input profiles in profile order, excluding the active profile.
    pub image_capable_profiles: Vec<String>,
    /// The active profile's advisor as configuration resolves it, kept beside
    /// the effective one so a session override can be shown and undone.
    pub configured_advisor: Option<Sourced<AdvisorTarget>>,
    /// Whether a session override decided the active profile's advisor.
    pub advisor_overridden: bool,
}

impl ResolvedAgent {
    /// The active profile's authority-narrowing posture.
    pub fn active_posture(&self) -> AgentPosture {
        self.profile.posture.value
    }

    /// Returns the named profile when it is enabled for direct children.
    pub fn child_profile(&self, name: &str) -> Option<&ResolvedAgentProfile> {
        self.profiles
            .get(name)
            .filter(|profile| profile.supports(ProfileUse::Child))
    }
}

/// A session's choice of advisor in place of what configuration resolves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdvisorOverride {
    /// Consult no advisor.
    Off,
    /// Consult this profile or model.
    Target(AdvisorTarget),
}

/// Image-input support before runtime defaults fill missing metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageInput {
    /// Metadata explicitly advertises image input.
    Accepts,
    /// Metadata excludes image input, or the provider requires text only.
    TextOnly,
    /// No source supplied input-modality metadata.
    Unknown,
}

/// What a `vision` setting names, sharing advisor target parsing.
pub type VisionTarget = AdvisorTarget;

/// Effective vision selection, preserving an explicit opt-out and its source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedVision {
    /// No applicable layer selected a vision model.
    Unset,
    /// An explicit `false` disabled vision.
    Disabled(Source),
    /// A validated profile or provider/model selection.
    Selected(Sourced<VisionTarget>),
}

impl ResolvedVision {
    /// The selected model, if vision is neither unset nor disabled.
    pub fn selected(&self) -> Option<&Sourced<VisionTarget>> {
        match self {
            Self::Selected(target) => Some(target),
            Self::Unset | Self::Disabled(_) => None,
        }
    }
}

/// What an `advisor` setting names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum AdvisorTarget {
    /// A configured profile, consulted with its own provider, model, and settings.
    Profile(String),
    /// An installed agent, using the main provider only for identity and limits.
    InstalledAgent {
        /// Catalog kind used to select the harness.
        kind: String,
        /// Model passed to the installed agent.
        model: String,
    },
    /// A provider-qualified model, consulted with no profile's settings.
    Model {
        /// The declared provider name.
        provider: String,
        /// The model identifier, which may itself contain `/`.
        model: String,
    },
}

impl AdvisorTarget {
    /// Catalog agent ids take precedence over a provider literally named `cli`.
    /// Otherwise profile names never contain `/`, so the first `/` separates
    /// a provider from its model, as in `[models."<provider>/<model>"]`.
    pub fn parse(value: &str) -> Option<Self> {
        if let Some((entry, model)) = crate::cli_agents::parse_cli_model_id(value) {
            return Some(Self::InstalledAgent {
                kind: entry.kind.to_owned(),
                model,
            });
        }
        match value.split_once('/') {
            Some((provider, model)) if !provider.is_empty() && !model.is_empty() => {
                Some(Self::Model {
                    provider: provider.to_owned(),
                    model: model.to_owned(),
                })
            }
            Some(_) => None,
            None if value.is_empty() => None,
            None => Some(Self::Profile(value.to_owned())),
        }
    }
}

impl fmt::Display for AdvisorTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Profile(name) => formatter.write_str(name),
            Self::Model { provider, model } => write!(formatter, "{provider}/{model}"),
            Self::InstalledAgent { kind, model } => {
                formatter.write_str(&crate::cli_agents::cli_model_id(kind, model))
            }
        }
    }
}

/// A profile's capability limits as validated `<domain>:<name>` patterns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedCapabilityLimits {
    /// When present, only capabilities matching one of these are usable.
    pub allow: Option<Sourced<Vec<String>>>,
    /// Capabilities matching any of these are never usable.
    pub deny: Option<Sourced<Vec<String>>>,
}

impl ResolvedCapabilityLimits {
    /// Whether the profile leaves every capability available.
    pub fn is_empty(&self) -> bool {
        self.allow.is_none() && self.deny.is_none()
    }
}

/// The registry domains a capability pattern may name, besides `*`.
pub const CAPABILITY_PATTERN_DOMAINS: &[&str] = &["tool", "skill", "mcp", "agent"];

/// Checks one `<domain>:<name>` capability pattern, returning why it is not one.
pub fn validate_capability_pattern(pattern: &str) -> Result<(), String> {
    let Some((domain, name)) = pattern.split_once(':') else {
        return Err(format!(
            "`{pattern}` is not `<domain>:<name>`; for example `tool:shell` or `skill:*`"
        ));
    };
    if domain != "*" && !CAPABILITY_PATTERN_DOMAINS.contains(&domain) {
        return Err(format!(
            "`{domain}` is not a capability domain; use `*`, {}",
            CAPABILITY_PATTERN_DOMAINS
                .iter()
                .map(|domain| format!("`{domain}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    // The runtime's own parser accepts one separator; anything it would
    // reject must be refused here, before a session is rebuilt around it.
    if name.is_empty()
        || name.contains(':')
        || name.chars().any(|character| character.is_whitespace())
    {
        return Err(format!(
            "`{pattern}` needs a capability name or `*` after the `:`"
        ));
    }
    Ok(())
}

/// One resolved reusable agent profile.
#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedAgentProfile {
    /// Stable profile name.
    pub name: String,
    /// Authority-narrowing posture.
    pub posture: Sourced<AgentPosture>,
    /// Bounded display description.
    pub description: Option<Sourced<String>>,
    /// Bounded additive developer instructions.
    pub instructions: Option<Sourced<String>>,
    /// Whether a main-agent runtime may expose direct-child delegation.
    pub delegation: Sourced<bool>,
    /// Effective advisor; unset and explicit `false` resolve to none.
    /// The provenance ledger retains an explicit `false` and its source.
    pub advisor: Option<Sourced<AdvisorTarget>>,
    /// Effective vision model, explicit opt-out, or unset selection.
    pub vision: ResolvedVision,
    /// Placements where the profile is selectable.
    pub uses: Sourced<Vec<ProfileUse>>,
    /// Effective provider preference, when declared or inherited.
    pub provider: Option<Sourced<String>>,
    /// Effective model preference, when declared or inherited.
    pub model: Option<Sourced<String>>,
    /// Which capabilities a session on this profile may use at all.
    pub capabilities: ResolvedCapabilityLimits,
    /// Deterministic behavior/source revision safe for status and persistence.
    pub revision: String,
    /// Whether this entry came from the transition adapter.
    pub legacy: bool,
}

impl fmt::Debug for ResolvedAgentProfile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ResolvedAgentProfile")
            .field("name", &self.name)
            .field("posture", &self.posture)
            .field("description", &self.description)
            .field("has_instructions", &self.instructions.is_some())
            .field("delegation", &self.delegation)
            .field("advisor", &self.advisor)
            .field("vision", &self.vision)
            .field("uses", &self.uses)
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("revision", &self.revision)
            .field("legacy", &self.legacy)
            .finish()
    }
}

impl ResolvedAgentProfile {
    /// Whether this profile is available at `placement`.
    pub fn supports(&self, placement: ProfileUse) -> bool {
        self.uses.value.contains(&placement)
    }
}

/// One resolved root-agent mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAgentMode {
    /// Authority-narrowing posture.
    pub posture: Sourced<AgentPosture>,
    /// Bounded display description.
    pub description: Option<Sourced<String>>,
}

/// One resolved direct-child preset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedChildAgent {
    /// Read-only posture.
    pub posture: Sourced<AgentPosture>,
    /// Bounded display description.
    pub description: Option<Sourced<String>>,
}

/// Resolved approval policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedApproval {
    /// How a call that needs a decision is answered.
    pub mode: Sourced<ApprovalMode>,
    /// Tools that never prompt.
    pub auto_approve: Option<Sourced<Vec<String>>>,
    /// Prepared-call-scoped automatic approval grants.
    pub auto: Vec<Sourced<AutoApprovalRule>>,
}

/// One validated revision-1 prepared-call automatic approval rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoApprovalRule {
    /// Schema revision, currently exactly one.
    pub revision: u32,
    /// Module-qualified tool identity.
    pub tool: String,
    /// Optional exact web-fetch resource identity.
    pub resource: Option<String>,
    /// Exact operations covered by this rule.
    pub operations: Vec<AutoApprovalOperation>,
    /// Maximum permission set the prepared call may request.
    pub permissions: Vec<AutoApprovalPermission>,
    /// Maximum derived risk.
    pub max_risk: AutoApprovalRisk,
    /// Resource mount class.
    pub mount: AutoApprovalMount,
    /// Validated project-relative glob patterns.
    pub paths: Vec<String>,
    /// Optional inclusive expiry as a Unix timestamp in milliseconds.
    pub expires_at_unix_ms: Option<i128>,
    /// Optional number of matching calls this policy instance may approve.
    pub max_uses: Option<u32>,
}

/// Resolved background-work policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedBackground {
    /// What to do about active work at exit.
    pub exit_policy: Sourced<BackgroundExit>,
    /// Child agents allowed at once.
    pub max_children: Sourced<u32>,
    /// Monitors allowed at once.
    pub max_monitors: Sourced<u32>,
}

/// User-owned model metadata refresh policy for the running host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedModelSync {
    /// Whether automatic refresh is enabled.
    pub enabled: Sourced<bool>,
    /// Refresh interval in hours, from 1 through 168.
    pub interval_hours: Sourced<u32>,
}

/// The result of resolving one run's configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    /// What discovery found.
    pub layout: Layout,
    /// The typed configuration.
    pub config: ResolvedConfig,
    /// Why each key has the value it has.
    pub provenance: Provenance,
    /// Whether significant local cache-miss notices are enabled, with the
    /// winning layer retained for `config explain` consumers.
    pub cache_miss_notices: Sourced<bool>,
    /// Whether `.agents/skills` folders are read.
    pub shared_skills: Sourced<bool>,
}

/// The result of inspecting configuration before deciding whether setup is
/// appropriate.
///
/// [`ConfigReadiness::Ready`] is exactly the ordinary [`resolve`] result.
/// `Unconfigured` is deliberately narrower than "resolution failed": it is
/// returned only when no layer expresses provider/model setup intent and the
/// missing run selection is the only reason resolution cannot finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigReadiness {
    /// Every required run setting resolved and validated.
    Ready(Box<Resolution>),
    /// No layer contains provider/model setup intent.
    Unconfigured(SetupContext),
    /// Configuration contains intent but cannot be used as written.
    Invalid(ConfigError),
}

/// Locations discovered for a genuinely unconfigured setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupContext {
    /// The same user/project layout ordinary resolution discovered.
    pub layout: Layout,
}

/// Where in a file something is, counted from one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    /// The line.
    pub line: u32,
    /// The column.
    pub column: u32,
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}, column {}", self.line, self.column)
    }
}

/// What an unusable reference was pointing at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceKind {
    /// A root agent mode selected by configuration or the TUI.
    AgentMode,
    /// A direct-child preset selected by an explicit user invocation.
    ChildAgent,
    /// A profile named by `default_profile`, a flag, or an override.
    Profile,
    /// A provider named by a profile or a higher layer.
    Provider,
}

impl ReferenceKind {
    /// The word used in diagnostics.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AgentMode => "agent mode",
            Self::ChildAgent => "child agent",
            Self::Profile => "profile",
            Self::Provider => "provider",
        }
    }
}

/// A configuration problem, always naming what the user has to change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// No user root could be determined and none was supplied.
    NoHomeDirectory,
    /// The named project cannot be used as a workspace.
    InvalidProject {
        /// Argument supplied to `--project`.
        path: PathBuf,
        /// Why the folder cannot be used.
        message: String,
    },
    /// A file exists but could not be read.
    Unreadable {
        /// The file.
        path: PathBuf,
        /// The operating system's reason.
        message: String,
    },
    /// A file could not be parsed, or held a value of the wrong type.
    Malformed {
        /// The file.
        path: PathBuf,
        /// Where in the file, when the parser reported a position.
        location: Option<Position>,
        /// The parser's explanation.
        message: String,
    },
    /// A key nothing knows about.
    UnknownKey {
        /// The key as written.
        key: String,
        /// Where it was written, when it came from a layer rather than from a
        /// direct lookup.
        source: Option<Source>,
        /// Where in the file, when the parser reported a position.
        location: Option<Position>,
        /// Known keys close enough to be worth suggesting.
        suggestions: Vec<String>,
    },
    /// A module id absent from the host's catalog.
    UnknownModule {
        /// The id as written.
        id: String,
        /// Where the id was written.
        source: Source,
        /// All accepted ids, in deterministic order.
        known_ids: Vec<String>,
    },
    /// A key whose value cannot be used as written.
    InvalidValue {
        /// Where the value was written.
        source: Source,
        /// What is wrong with it.
        message: String,
    },
    /// One layer supplied the same setting twice.
    Ambiguous {
        /// The setting they disagree about.
        key: String,
        /// Every source in that layer that set it.
        sources: Vec<Source>,
    },
    /// A secret was written where a reference belongs.
    PlaintextSecret {
        /// Where it was written.
        source: Source,
        /// What to write instead.
        message: String,
    },
    /// A provider option its adapter kind cannot use.
    IncompatibleOption {
        /// Where the option was written.
        source: Source,
        /// The adapter kind it was written for.
        kind: String,
        /// Why the two do not fit.
        message: String,
    },
    /// A reference to a profile or provider that is not defined.
    UnusableReference {
        /// Where the reference was written.
        source: Source,
        /// What kind of thing was referenced.
        what: ReferenceKind,
        /// The name that was referenced.
        name: String,
        /// Names that are defined and close enough to suggest.
        suggestions: Vec<String>,
    },
    /// A setting a run cannot start without.
    MissingSetting {
        /// The setting.
        key: String,
        /// Where a value for it could come from.
        message: String,
    },
    /// A configured value could not be represented as a setting. Reaching this
    /// means the file model and the flattener have drifted apart.
    Unrepresentable {
        /// What could not be represented.
        message: String,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoHomeDirectory => write!(
                f,
                "no home directory is available; pass an explicit user root"
            ),
            Self::InvalidProject { path, message } => {
                write!(f, "invalid --project path `{}`: {message}", path.display())
            }
            Self::Unreadable { path, message } => {
                write!(f, "`{}` could not be read: {message}", path.display())
            }
            Self::Malformed {
                path,
                location,
                message,
            } => {
                write!(f, "`{}`", path.display())?;
                if let Some(location) = location {
                    write!(f, " {location}")?;
                }
                write!(f, ": {message}")
            }
            Self::UnknownKey {
                key,
                source,
                location,
                suggestions,
            } => {
                match source {
                    Some(source) => write!(f, "{source}")?,
                    None => write!(f, "`{key}`")?,
                }
                if let Some(location) = location {
                    write!(f, " ({location})")?;
                }
                write!(f, " is not a known setting")?;
                write_suggestions(f, suggestions)
            }
            Self::UnknownModule {
                id,
                source,
                known_ids,
            } => write!(
                f,
                "{source} names unknown module `{id}`; known module ids: {}",
                if known_ids.is_empty() {
                    "(none)".to_owned()
                } else {
                    known_ids.join(", ")
                }
            ),
            Self::InvalidValue { source, message } => write!(f, "{source}: {message}"),
            Self::Ambiguous { key, sources } => {
                write!(f, "`{key}` is set more than once in the same layer: ")?;
                for (index, source) in sources.iter().enumerate() {
                    if index > 0 {
                        write!(f, " and ")?;
                    }
                    write!(f, "{source}")?;
                }
                Ok(())
            }
            Self::PlaintextSecret { source, message } => write!(
                f,
                "{source} looks like a secret written in plain text: {message}"
            ),
            Self::IncompatibleOption {
                source,
                kind,
                message,
            } => write!(
                f,
                "{source} cannot be used by a `{kind}` provider: {message}"
            ),
            Self::UnusableReference {
                source,
                what,
                name,
                suggestions,
            } => {
                write!(
                    f,
                    "{source} names {} `{name}`, which is not defined",
                    what.as_str()
                )?;
                write_suggestions(f, suggestions)
            }
            Self::MissingSetting { key, message } => {
                write!(f, "`{key}` is not set: {message}")
            }
            Self::Unrepresentable { message } => {
                write!(f, "configuration could not be normalized: {message}")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

fn write_suggestions(f: &mut fmt::Formatter<'_>, suggestions: &[String]) -> fmt::Result {
    match suggestions {
        [] => Ok(()),
        [only] => write!(f, "; did you mean `{only}`?"),
        many => {
            write!(f, "; did you mean ")?;
            for (index, suggestion) in many.iter().enumerate() {
                if index > 0 {
                    write!(f, " or ")?;
                }
                write!(f, "`{suggestion}`")?;
            }
            write!(f, "?")
        }
    }
}

include!("tests/mod.rs");
