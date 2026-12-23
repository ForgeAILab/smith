//! Immutable Smith harness resolution and extension trust classification.
//!
//! This module separates declarations, grants, and executable adapters before
//! the single runtime factory performs provider I/O. In-process Rust remains a
//! trusted embedding interface. User-installed executable extensions run
//! either as sandboxed WASM or as capability-brokered subprocesses; both need
//! user-manifest provenance, and subprocess declarations need a running broker.
#![allow(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use agent_runtime::harness::ComponentPhase;
use agent_runtime::registry::Permission;
use agent_runtime_core::tool::Tool;
use sha2::{Digest, Sha256};
use smith_config::output_budget::OutputBudget;
use smith_config::resolve::Source;

use crate::factory::RuntimeRequest;

/// Smith client-visible identity of one immutable harness composition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessIdentity {
    /// Stable digest of policy-bearing resolved inputs.
    pub revision: String,
}

impl HarnessIdentity {
    /// Finalizes the declaration identity with model-dependent output policy.
    pub(crate) fn with_output_budget(&self, budget: &OutputBudget) -> Self {
        let request_tokens = budget.request_tokens.to_string();
        let output_reserve = budget.output_reserve.to_string();
        Self {
            revision: digest([
                "harness-output-budget-v1",
                self.revision.as_str(),
                request_tokens.as_str(),
                budget.request_origin.label(),
                output_reserve.as_str(),
                budget.reserve_origin.label(),
            ]),
        }
    }
}

/// Stable module identity within one harness.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ModuleId(String);

impl ModuleId {
    /// Parses a bounded lowercase module identifier.
    pub fn parse(value: impl Into<String>) -> Result<Self, HarnessResolutionError> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 96
            || !value.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_./".contains(&byte)
            })
        {
            return Err(HarnessResolutionError::InvalidModuleId(value));
        }
        Ok(Self(value))
    }

    /// String form used in evidence and protocol records.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Exact implementation revision of a module declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleRevision(String);

impl ModuleRevision {
    /// Parses a nonempty bounded revision.
    pub fn parse(value: impl Into<String>) -> Result<Self, HarnessResolutionError> {
        let value = value.into();
        if value.trim().is_empty() || value.len() > 128 {
            return Err(HarnessResolutionError::InvalidModuleRevision);
        }
        Ok(Self(value))
    }

    /// Revision text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Who supplied a module declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleProvenance {
    /// Smith's compiled product.
    BuiltIn,
    /// A third-party crate explicitly compiled into the product.
    CompiledThirdParty(String),
    /// A host that already executes inside Smith's process.
    TrustedHost(String),
    /// A user-installed manifest, which can never select native execution.
    UserManifest(String),
    /// An explicitly trusted MCP server declaration.
    McpServer(String),
}

/// Execution and trust tier of a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleTrust {
    /// In-process Rust with ordinary ambient same-user authority.
    TrustedNative,
    /// In-process WASM with no ambient authority.
    Sandboxed,
    /// Capability-brokered subprocess with ambient OS visibility; never sandboxed.
    BrokeredProcess,
    /// Parsed bounded content with no executable handle.
    ContentOnly,
    /// Declarative client data with no renderer or runtime handle.
    Declarative,
    /// Explicitly trusted external MCP execution.
    TrustedMcp,
}

/// Authority categories shared with sandbox module contracts.
pub use smith_module::ModuleCapability as Capability;

/// Deterministic capability set.
pub type CapabilitySet = BTreeSet<Capability>;

/// A module declaration independent from its requested or granted authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Contribution {
    /// One tool schema; `required` is validated against both request and grant.
    Tool {
        name: String,
        required: CapabilitySet,
    },
    /// Bounded instruction content. It receives no executable handle.
    Skill { name: String },
    /// A host command declaration.
    Command { name: String },
    /// A redaction-safe event observer declaration.
    Observer { name: String },
    /// A shared harness component; collisions are scoped to its phase.
    Pipeline {
        phase: ComponentPhase,
        component: String,
    },
    /// Recorded watcher declaration; scheduling is not part of composition.
    Watcher { name: String },
    /// Bounded declarative status data.
    StatusItem { name: String },
    /// Bounded declarative panel data.
    Panel { name: String },
    /// Reserved subprocess tool contribution.
    ProcessTool {
        name: String,
        required: CapabilitySet,
    },
    /// Unsupported native dynamic-library request.
    NativeLibrary { path: String },
}

impl Contribution {
    fn key(&self) -> (&'static str, &str) {
        match self {
            Self::Tool { name, .. } => ("tool", name),
            Self::Skill { name } => ("skill", name),
            Self::Command { name } => ("command", name),
            Self::Observer { name } => ("observer", name),
            Self::Panel { name } => ("panel", name),
            Self::StatusItem { name } => ("status_item", name),
            Self::Watcher { name } => ("watcher", name),
            Self::Pipeline { phase, component } => (
                match phase {
                    ComponentPhase::History => "pipeline/history",
                    ComponentPhase::Context => "pipeline/context",
                    ComponentPhase::ToolView => "pipeline/tool_view",
                    ComponentPhase::Model => "pipeline/model",
                    ComponentPhase::ToolOutput => "pipeline/tool_output",
                    ComponentPhase::TurnCommit => "pipeline/turn_commit",
                },
                component,
            ),
            Self::ProcessTool { name, .. } => ("tool", name),
            Self::NativeLibrary { path } => ("native_library", path),
        }
    }

    fn required(&self) -> CapabilitySet {
        match self {
            Self::Tool { required, .. } | Self::ProcessTool { required, .. } => required.clone(),
            Self::Skill { .. }
            | Self::Command { .. }
            | Self::Observer { .. }
            | Self::Panel { .. }
            | Self::Pipeline { .. }
            | Self::Watcher { .. }
            | Self::StatusItem { .. }
            | Self::NativeLibrary { .. } => CapabilitySet::new(),
        }
    }
}

/// One declaration before trust and grants are validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSpec {
    pub id: ModuleId,
    pub revision: ModuleRevision,
    pub provenance: ModuleProvenance,
    pub trust: ModuleTrust,
    pub contributions: Vec<Contribution>,
    pub requested_capabilities: CapabilitySet,
    pub granted_capabilities: CapabilitySet,
}

/// A validated module record retained as composition evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedModule {
    pub id: ModuleId,
    pub revision: ModuleRevision,
    pub provenance: ModuleProvenance,
    pub trust: ModuleTrust,
    pub contributions: Vec<Contribution>,
    pub requested_capabilities: CapabilitySet,
    pub granted_capabilities: CapabilitySet,
}

/// Provider/model selection evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProviderRecord {
    pub name: String,
    pub model: String,
    pub revision: String,
    pub provenance: Source,
}

/// One revisioned policy-domain record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPolicyRecord {
    pub revision: String,
    pub provenance: Source,
}

/// Bounded, non-secret resolution evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessResolutionReport {
    pub entries: Vec<String>,
}

impl HarnessResolutionReport {
    /// Replaces the provisional identity and records the effective output policy.
    pub(crate) fn finalize_output_budget(
        &mut self,
        identity: &HarnessIdentity,
        budget: &OutputBudget,
    ) {
        if let Some(entry) = self.entries.first_mut() {
            *entry = format!("harness={}", identity.revision);
        }
        self.entries.insert(
            self.entries.len().min(2),
            format!(
                "output=request:{}:{} reserve:{}:{}",
                budget.request_tokens,
                budget.request_origin.label(),
                budget.output_reserve,
                budget.reserve_origin.label()
            ),
        );
    }
}

/// Declarative input to harness resolution.
#[derive(Debug)]
pub struct HarnessSpec {
    request: RuntimeRequest,
    modules: Vec<ModuleSpec>,
    broker_running: bool,
}

impl HarnessSpec {
    /// Starts from a trusted host's typed runtime declaration.
    ///
    /// Smith ships the capability-brokered process tier, so brokered process
    /// declarations resolve. A declaration still grants no authority: only a
    /// module the factory mounts gets a subprocess and broker grants.
    pub fn trusted(request: RuntimeRequest) -> Self {
        Self {
            request,
            modules: Vec::new(),
            broker_running: true,
        }
    }

    /// Adds a declaration; it grants no authority by being present.
    pub fn with_module(mut self, module: ModuleSpec) -> Self {
        self.modules.push(module);
        self
    }
}

/// Immutable input accepted by the single runtime composition root.
#[derive(Debug)]
pub struct ResolvedHarness {
    pub identity: HarnessIdentity,
    pub provider: ResolvedProviderRecord,
    pub authority: ResolvedPolicyRecord,
    pub persistence: ResolvedPolicyRecord,
    pub context: ResolvedPolicyRecord,
    pub delegation: ResolvedPolicyRecord,
    pub modules: Vec<ResolvedModule>,
    pub report: HarnessResolutionReport,
    request: RuntimeRequest,
}

impl ResolvedHarness {
    pub(crate) fn into_request(self) -> RuntimeRequest {
        self.request
    }
}

/// Compatibility conversion into the immutable harness boundary.
///
/// Standard hosts resolve explicitly; this trait keeps existing trusted test
/// embedders source-compatible during the documented protocol-v1 migration.
pub trait IntoResolvedHarness {
    /// Resolves or returns an already-resolved harness.
    fn into_resolved_harness(self) -> Result<ResolvedHarness, HarnessResolutionError>;
}

impl IntoResolvedHarness for ResolvedHarness {
    fn into_resolved_harness(self) -> Result<ResolvedHarness, HarnessResolutionError> {
        Ok(self)
    }
}

impl IntoResolvedHarness for RuntimeRequest {
    fn into_resolved_harness(self) -> Result<ResolvedHarness, HarnessResolutionError> {
        resolve(HarnessSpec::trusted(self))
    }
}

/// A trusted in-process extension contribution.
///
/// This is not a plugin sandbox. Code installed here can make ambient syscalls
/// with Smith's full process authority.
#[derive(Default, Clone)]
pub struct TrustedNativeModule {
    tools: Vec<Arc<dyn Tool>>,
}

impl TrustedNativeModule {
    /// Adds a trusted in-process tool.
    pub fn add_tool(&mut self, tool: Arc<dyn Tool>) {
        self.tools.push(tool);
    }

    /// Trusted tools contributed by the embedding host.
    pub fn tools(&self) -> &[Arc<dyn Tool>] {
        &self.tools
    }
}

impl fmt::Debug for TrustedNativeModule {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TrustedNativeModule")
            .field(
                "tools",
                &self
                    .tools
                    .iter()
                    .map(|tool| tool.spec().name)
                    .collect::<Vec<_>>(),
            )
            .field("trust", &ModuleTrust::TrustedNative)
            .finish()
    }
}

/// Harness resolution failure, always before provider I/O.
#[derive(Debug, thiserror::Error)]
pub enum HarnessResolutionError {
    #[error("invalid module id `{0}`")]
    InvalidModuleId(String),
    #[error("module revision must be nonempty and at most 128 bytes")]
    InvalidModuleRevision,
    #[error("module `{0}` uses trusted-native execution from an untrusted provenance")]
    InvalidNativeTrust(String),
    #[error("module `{0}` uses MCP execution without MCP-server provenance")]
    InvalidMcpTrust(String),
    #[error("module `{0}` uses sandboxed execution without user-manifest provenance")]
    InvalidSandboxTrust(String),
    #[error("module `{0}` uses brokered process execution without user-manifest provenance")]
    InvalidProcessTrust(String),
    #[error("native dynamic library loading is unsupported for module `{0}`")]
    NativeLibraryUnsupported(String),
    #[error("the subprocess capability broker is not running for module `{0}`")]
    BrokerUnavailable(String),
    #[error("contribution `{kind}/{name}` collides between modules")]
    ContributionCollision { kind: String, name: String },
    #[error("module `{module}` contribution `{contribution}` exceeds its requested capabilities")]
    UndeclaredCapability {
        module: String,
        contribution: String,
    },
    #[error("module `{module}` contribution `{contribution}` exceeds its host grant")]
    UngrantedCapability {
        module: String,
        contribution: String,
    },
}

/// Resolves and validates all module declarations before the factory performs
/// provider I/O.
pub fn resolve(spec: HarnessSpec) -> Result<ResolvedHarness, HarnessResolutionError> {
    let HarnessSpec {
        request,
        mut modules,
        broker_running,
    } = spec;

    let trusted = trusted_native_spec(&request)?;
    if !trusted.contributions.is_empty() {
        modules.push(trusted);
    }
    modules.extend(mcp_specs(&request)?);
    if let Some(plugins) = request
        .plugin_profiles
        .get(&request.config.agent.profile.name)
    {
        modules.extend(plugins.modules.clone());
    }

    let resolved = resolve_module_specs(modules, broker_running)?;

    let provider_revision_inputs = [
        format!("{:?}", request.config.provider),
        format!("{:?}", request.config.model),
        format!("{:?}", request.config.model_limits),
        format!("{:?}", request.config.model_reasoning),
        format!("{:?}", request.config.reasoning),
        format!("{:?}", request.config.max_output_tokens),
    ];
    let provider = ResolvedProviderRecord {
        name: request.config.provider.name.value.clone(),
        model: request.config.model.value.clone(),
        revision: digest(provider_revision_inputs.iter().map(String::as_str)),
        provenance: request.config.provider.name.source.clone(),
    };
    let authority_inputs = [
        format!("{:?}", request.config.approval),
        format!("{:?}", request.config.agent.profile),
        format!("{:?}", request.config.synthetic_cache_spend),
        format!("built_in_tools={}", request.built_in_tools),
        format!(
            "workspace={}",
            request
                .workspace
                .as_ref()
                .map_or("<unresolved>", |workspace| workspace.root())
        ),
    ];
    let authority = policy_record(
        "authority-v2",
        authority_inputs.iter().map(String::as_str),
        request.config.approval.mode.source.clone(),
    );
    let persistence_inputs = [format!("{:?}", request.config.persistence)];
    let persistence = policy_record(
        "persistence-v2",
        persistence_inputs.iter().map(String::as_str),
        request.config.persistence.enabled.source.clone(),
    );
    let context_inputs = [format!("{:?}", request.config.context)];
    let context = policy_record(
        "context-v2",
        context_inputs.iter().map(String::as_str),
        request.config.context.reasoning_reserve.source.clone(),
    );
    let mut delegation_inputs = vec![format!("{:?}", request.config.child_agents)];
    delegation_inputs.extend(request.child_profiles.iter().map(|profile| {
        format!(
            "profile={:?};provider={:?};model={:?};agent={:?}",
            profile.config.profile,
            profile.config.provider,
            profile.config.model,
            profile.config.agent.profile
        )
    }));
    if let Some(advisor) = &request.advisor_profile {
        delegation_inputs.push(format!(
            "advisor={:?};provider={:?};model={:?};agent={:?}",
            advisor.config.profile,
            advisor.config.provider,
            advisor.config.model,
            advisor.config.agent.profile
        ));
    }
    if let Some(vision) = &request.vision_profile {
        delegation_inputs.push(format!(
            "vision={:?};provider={:?};model={:?};agent={:?}",
            vision.config.profile,
            vision.config.provider,
            vision.config.model,
            vision.config.agent.profile
        ));
    }
    let delegation = policy_record(
        "delegation-v2",
        delegation_inputs.iter().map(String::as_str),
        request
            .config
            .child_agents
            .wait_default_timeout_ms
            .source
            .clone(),
    );
    let policy_revisions = [
        authority.revision.as_str(),
        persistence.revision.as_str(),
        context.revision.as_str(),
        delegation.revision.as_str(),
    ];
    let module_records = resolved
        .iter()
        .map(|module| format!("{module:?}"))
        .collect::<Vec<_>>();
    let identity = HarnessIdentity {
        revision: digest(
            std::iter::once(provider.revision.as_str())
                .chain(policy_revisions)
                .chain(module_records.iter().map(String::as_str)),
        ),
    };
    let mut entries = vec![
        format!("harness={}", identity.revision),
        format!("provider={}/{}", provider.name, provider.model),
    ];
    entries.extend(resolved.iter().take(62).map(|module| {
        format!(
            "module={} revision={} trust={:?} contributions={}",
            module.id.as_str(),
            module.revision.as_str(),
            module.trust,
            module.contributions.len()
        )
    }));

    Ok(ResolvedHarness {
        identity,
        provider,
        authority,
        persistence,
        context,
        delegation,
        modules: resolved,
        report: HarnessResolutionReport { entries },
        request,
    })
}

/// Validates one combined declaration set, including factory-mounted values.
pub(crate) fn resolve_module_specs(
    modules: Vec<ModuleSpec>,
    broker_running: bool,
) -> Result<Vec<ResolvedModule>, HarnessResolutionError> {
    let mut contribution_owners = BTreeMap::<(String, String), ModuleId>::new();
    let mut resolved = Vec::with_capacity(modules.len());
    for module in modules {
        validate_module(&module, broker_running)?;
        for contribution in &module.contributions {
            let (kind, name) = contribution.key();
            let key = (kind.to_owned(), name.to_owned());
            if contribution_owners.insert(key, module.id.clone()).is_some() {
                return Err(HarnessResolutionError::ContributionCollision {
                    kind: kind.to_owned(),
                    name: name.to_owned(),
                });
            }
        }
        resolved.push(ResolvedModule {
            id: module.id,
            revision: module.revision,
            provenance: module.provenance,
            trust: module.trust,
            contributions: module.contributions,
            requested_capabilities: module.requested_capabilities,
            granted_capabilities: module.granted_capabilities,
        });
    }
    resolved.sort_by(|left, right| left.id.cmp(&right.id));

    Ok(resolved)
}

/// Extends identity only when native modules actually mounted, preserving the
/// legacy digest and evidence bytes for the empty composition path.
pub(crate) fn record_mounted_modules(
    identity: &mut HarnessIdentity,
    modules: &mut Arc<[ResolvedModule]>,
    report: &mut HarnessResolutionReport,
    mounted: Vec<ModuleSpec>,
) -> Result<(), HarnessResolutionError> {
    if mounted.is_empty() {
        return Ok(());
    }
    let mut declarations = modules
        .iter()
        .map(|module| ModuleSpec {
            id: module.id.clone(),
            revision: module.revision.clone(),
            provenance: module.provenance.clone(),
            trust: module.trust,
            contributions: module.contributions.clone(),
            requested_capabilities: module.requested_capabilities.clone(),
            granted_capabilities: module.granted_capabilities.clone(),
        })
        .collect::<Vec<_>>();
    declarations.extend(mounted);
    // Every brokered process record here came from a module the factory
    // mounted, so its subprocess host and capability broker are running.
    let resolved = resolve_module_specs(declarations, true)?;
    let records = resolved
        .iter()
        .map(|module| format!("{module:?}"))
        .collect::<Vec<_>>();
    identity.revision = digest(
        std::iter::once("compiled-modules-v1")
            .chain(std::iter::once(identity.revision.as_str()))
            .chain(records.iter().map(String::as_str)),
    );
    report.entries.truncate(3);
    report.entries[0] = format!("harness={}", identity.revision);
    report
        .entries
        .extend(resolved.iter().take(62).map(|module| {
            format!(
                "module={} revision={} trust={:?} contributions={}",
                module.id.as_str(),
                module.revision.as_str(),
                module.trust,
                module.contributions.len()
            )
        }));
    *modules = Arc::from(resolved);
    Ok(())
}

fn trusted_native_spec(request: &RuntimeRequest) -> Result<ModuleSpec, HarnessResolutionError> {
    let mut required = CapabilitySet::new();
    let revision = tool_specs_revision(
        "trusted-native-v2",
        request
            .trusted_native
            .tools()
            .iter()
            .map(|tool| tool.spec()),
    );
    let contributions = request
        .trusted_native
        .tools()
        .iter()
        .map(|tool| {
            let capabilities = tool_capabilities(tool.as_ref());
            required.extend(capabilities.iter().copied());
            Contribution::Tool {
                name: tool.spec().name,
                required: capabilities,
            }
        })
        .collect();
    Ok(ModuleSpec {
        id: ModuleId::parse("smith/trusted-native")?,
        revision: ModuleRevision::parse(revision)?,
        provenance: ModuleProvenance::TrustedHost("runtime-request".into()),
        trust: ModuleTrust::TrustedNative,
        contributions,
        requested_capabilities: required.clone(),
        granted_capabilities: required,
    })
}

fn mcp_specs(request: &RuntimeRequest) -> Result<Vec<ModuleSpec>, HarnessResolutionError> {
    let Some(supervisor) = request.mcp.as_ref() else {
        return Ok(Vec::new());
    };
    let tools = supervisor.tools();
    supervisor
        .reports()
        .into_iter()
        .map(|report| {
            let prefix = format!(
                "mcp__{}__",
                smith_config::mcp::registry_server_name(&report.name)
            );
            let mut required = CapabilitySet::new();
            let server_tools = tools
                .iter()
                .filter(|tool| tool.spec().name.starts_with(&prefix))
                .collect::<Vec<_>>();
            let contributions = server_tools
                .iter()
                .map(|tool| {
                    let capabilities = tool_capabilities(tool.as_ref());
                    required.extend(capabilities.iter().copied());
                    Contribution::Tool {
                        name: tool.spec().name,
                        required: capabilities,
                    }
                })
                .collect::<Vec<_>>();
            let revision = tool_specs_revision(
                &format!("mcp-v2:{}", report.transport),
                server_tools.iter().map(|tool| tool.spec()),
            );
            Ok(ModuleSpec {
                id: ModuleId::parse(format!(
                    "mcp/{}",
                    smith_config::mcp::registry_server_name(&report.name)
                ))?,
                revision: ModuleRevision::parse(revision)?,
                provenance: match report.name.split_once(':') {
                    Some((plugin, _)) => ModuleProvenance::UserManifest(plugin.into()),
                    None => ModuleProvenance::McpServer(report.name),
                },
                trust: ModuleTrust::TrustedMcp,
                contributions,
                requested_capabilities: required.clone(),
                granted_capabilities: required,
            })
        })
        .collect()
}

fn validate_module(
    module: &ModuleSpec,
    broker_running: bool,
) -> Result<(), HarnessResolutionError> {
    if module.trust == ModuleTrust::TrustedNative
        && !matches!(
            module.provenance,
            ModuleProvenance::BuiltIn
                | ModuleProvenance::CompiledThirdParty(_)
                | ModuleProvenance::TrustedHost(_)
        )
    {
        return Err(HarnessResolutionError::InvalidNativeTrust(
            module.id.as_str().to_owned(),
        ));
    }
    if module.trust == ModuleTrust::TrustedMcp
        && !matches!(
            module.provenance,
            ModuleProvenance::McpServer(_) | ModuleProvenance::UserManifest(_)
        )
    {
        return Err(HarnessResolutionError::InvalidMcpTrust(
            module.id.as_str().to_owned(),
        ));
    }
    if module.trust == ModuleTrust::Sandboxed
        && !matches!(module.provenance, ModuleProvenance::UserManifest(_))
    {
        return Err(HarnessResolutionError::InvalidSandboxTrust(
            module.id.as_str().to_owned(),
        ));
    }
    if module.trust == ModuleTrust::BrokeredProcess {
        if !matches!(module.provenance, ModuleProvenance::UserManifest(_)) {
            return Err(HarnessResolutionError::InvalidProcessTrust(
                module.id.as_str().to_owned(),
            ));
        }
        if !broker_running {
            return Err(HarnessResolutionError::BrokerUnavailable(
                module.id.as_str().to_owned(),
            ));
        }
    }
    for contribution in &module.contributions {
        if matches!(contribution, Contribution::NativeLibrary { .. }) {
            return Err(HarnessResolutionError::NativeLibraryUnsupported(
                module.id.as_str().to_owned(),
            ));
        }
        if matches!(contribution, Contribution::ProcessTool { .. }) && !broker_running {
            return Err(HarnessResolutionError::BrokerUnavailable(
                module.id.as_str().to_owned(),
            ));
        }
        let required = contribution.required();
        // Approval effects are conservative declarations, not broker grants.
        // External tools carry the unreviewed effect floor without authority
        // to use it; their broker grants are checked on every service call.
        if matches!(
            module.trust,
            ModuleTrust::Sandboxed | ModuleTrust::BrokeredProcess
        ) && matches!(
            contribution,
            Contribution::Tool { .. } | Contribution::ProcessTool { .. }
        ) {
            continue;
        }
        if !required.is_subset(&module.requested_capabilities) {
            return Err(HarnessResolutionError::UndeclaredCapability {
                module: module.id.as_str().to_owned(),
                contribution: contribution.key().1.to_owned(),
            });
        }
        if !required.is_subset(&module.granted_capabilities) {
            return Err(HarnessResolutionError::UngrantedCapability {
                module: module.id.as_str().to_owned(),
                contribution: contribution.key().1.to_owned(),
            });
        }
    }
    Ok(())
}

pub(crate) fn tool_capabilities(tool: &dyn Tool) -> CapabilitySet {
    tool.spec()
        .permission_upper_bound
        .iter()
        .map(|permission| match permission {
            Permission::FsRead => Capability::WorkspaceRead,
            Permission::FsWrite | Permission::FsCreate | Permission::FsDelete => {
                Capability::WorkspaceWrite
            }
            Permission::HostFsRead => Capability::HostRead,
            Permission::HostFsWrite => Capability::HostWrite,
            Permission::ProcessSpawn => Capability::Process,
            Permission::NetHttp => Capability::Network,
            Permission::CredentialUse => Capability::Credential,
            Permission::DataEgress => Capability::DataEgress,
            Permission::ClockRead => Capability::WorkspaceRead,
            Permission::ExternalRead => Capability::ExternalRead,
            Permission::ExternalWrite => Capability::ExternalWrite,
            Permission::StdioRead | Permission::RandomRead => Capability::HostRead,
            Permission::StdioWrite | Permission::Other(_) => Capability::HostWrite,
        })
        .collect()
}

fn policy_record<'a>(
    schema: &str,
    values: impl IntoIterator<Item = &'a str>,
    provenance: Source,
) -> ResolvedPolicyRecord {
    let source = format!("{provenance:?}");
    let mut revision_values = vec![schema.to_owned()];
    revision_values.extend(values.into_iter().map(str::to_owned));
    revision_values.push(source);
    ResolvedPolicyRecord {
        revision: digest(revision_values.iter().map(String::as_str)),
        provenance,
    }
}

fn tool_specs_revision(
    schema: &str,
    specs: impl IntoIterator<Item = agent_runtime_core::tool::ToolSpec>,
) -> String {
    let mut encoded = specs
        .into_iter()
        .map(|spec| serde_json::to_string(&spec).expect("ToolSpec is JSON serializable"))
        .collect::<Vec<_>>();
    encoded.sort_unstable();
    digest(std::iter::once(schema).chain(encoded.iter().map(String::as_str)))
}

fn digest<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    format!("sha256:{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use smith_config::output_budget::OutputBudgetOrigin;

    fn module(
        trust: ModuleTrust,
        provenance: ModuleProvenance,
        contribution: Contribution,
        requested: CapabilitySet,
        granted: CapabilitySet,
    ) -> ModuleSpec {
        ModuleSpec {
            id: ModuleId::parse("example/module").unwrap(),
            revision: ModuleRevision::parse("v1").unwrap(),
            provenance,
            trust,
            contributions: vec![contribution],
            requested_capabilities: requested,
            granted_capabilities: granted,
        }
    }

    #[test]
    fn declarations_do_not_widen_requests_or_grants() {
        let required = CapabilitySet::from([Capability::Network]);
        let spec = module(
            ModuleTrust::TrustedNative,
            ModuleProvenance::TrustedHost("test".into()),
            Contribution::Tool {
                name: "remote".into(),
                required,
            },
            CapabilitySet::new(),
            CapabilitySet::new(),
        );
        let error = validate_module(&spec, false).unwrap_err();
        assert!(matches!(
            error,
            HarnessResolutionError::UndeclaredCapability { .. }
        ));
    }

    #[test]
    fn effective_output_budget_finalizes_identity_and_report() {
        let provisional = HarnessIdentity {
            revision: "sha256:provisional".to_owned(),
        };
        let automatic = OutputBudget {
            request_tokens: 32_768,
            request_origin: OutputBudgetOrigin::Automatic,
            output_reserve: 32_768,
            reserve_origin: OutputBudgetOrigin::Automatic,
        };
        let configured = OutputBudget {
            request_origin: OutputBudgetOrigin::Configured,
            reserve_origin: OutputBudgetOrigin::Configured,
            ..automatic
        };

        let identity = provisional.with_output_budget(&automatic);
        assert_ne!(identity, provisional);
        assert_ne!(
            identity,
            provisional.with_output_budget(&configured),
            "policy provenance is part of the immutable identity"
        );

        let mut report = HarnessResolutionReport {
            entries: vec![
                format!("harness={}", provisional.revision),
                "provider=xai/grok-4.6".to_owned(),
            ],
        };
        report.finalize_output_budget(&identity, &automatic);
        assert_eq!(report.entries[0], format!("harness={}", identity.revision));
        assert_eq!(
            report.entries[2],
            "output=request:32768:automatic reserve:32768:automatic"
        );
    }

    #[test]
    fn user_manifests_cannot_select_native_or_dynamic_library_execution() {
        let native = module(
            ModuleTrust::TrustedNative,
            ModuleProvenance::UserManifest("plugin.toml".into()),
            Contribution::Skill {
                name: "instructions".into(),
            },
            CapabilitySet::new(),
            CapabilitySet::new(),
        );
        assert!(matches!(
            validate_module(&native, false),
            Err(HarnessResolutionError::InvalidNativeTrust(_))
        ));

        let library = module(
            ModuleTrust::BrokeredProcess,
            ModuleProvenance::UserManifest("plugin.toml".into()),
            Contribution::NativeLibrary {
                path: "plugin.dylib".into(),
            },
            CapabilitySet::new(),
            CapabilitySet::new(),
        );
        assert!(matches!(
            validate_module(&library, true),
            Err(HarnessResolutionError::NativeLibraryUnsupported(_))
        ));
    }

    #[test]
    fn executable_process_contributions_are_gated_on_the_broker() {
        let required = CapabilitySet::from([Capability::Process]);
        let process = module(
            ModuleTrust::BrokeredProcess,
            ModuleProvenance::UserManifest("plugin.toml".into()),
            Contribution::ProcessTool {
                name: "worker".into(),
                required: required.clone(),
            },
            required.clone(),
            required,
        );
        assert!(matches!(
            validate_module(&process, false),
            Err(HarnessResolutionError::BrokerUnavailable(_))
        ));
        validate_module(&process, true).unwrap();
    }

    #[test]
    fn brokered_process_modules_need_user_manifests_and_a_running_broker() {
        let floor = CapabilitySet::from([Capability::Network, Capability::ExternalWrite]);
        let tool = Contribution::ProcessTool {
            name: "my-ext__probe".into(),
            required: floor,
        };
        let process = module(
            ModuleTrust::BrokeredProcess,
            ModuleProvenance::UserManifest("my-ext".into()),
            tool.clone(),
            CapabilitySet::new(),
            CapabilitySet::new(),
        );
        // The unreviewed effect floor is an approval declaration, not a
        // broker grant, so an extension with no grants still resolves.
        validate_module(&process, true).unwrap();
        assert!(matches!(
            validate_module(&process, false),
            Err(HarnessResolutionError::BrokerUnavailable(_))
        ));
        let mut command_only = process.clone();
        command_only.contributions = vec![Contribution::Command {
            name: "my-ext:summary".into(),
        }];
        assert!(matches!(
            validate_module(&command_only, false),
            Err(HarnessResolutionError::BrokerUnavailable(_))
        ));
        for provenance in [
            ModuleProvenance::BuiltIn,
            ModuleProvenance::CompiledThirdParty("crate".into()),
            ModuleProvenance::TrustedHost("host".into()),
            ModuleProvenance::McpServer("server".into()),
        ] {
            let mut spec = process.clone();
            spec.provenance = provenance;
            assert!(matches!(
                validate_module(&spec, true),
                Err(HarnessResolutionError::InvalidProcessTrust(_))
            ));
        }
        // Native trust still validates tool authority against grants.
        let mut native = process;
        native.trust = ModuleTrust::TrustedNative;
        native.provenance = ModuleProvenance::BuiltIn;
        native.contributions = vec![Contribution::Tool {
            name: "native".into(),
            required: CapabilitySet::from([Capability::Network]),
        }];
        assert!(matches!(
            validate_module(&native, true),
            Err(HarnessResolutionError::UndeclaredCapability { .. })
        ));
    }

    #[test]
    fn mounted_process_records_are_accepted_as_broker_backed() {
        let mut identity = HarnessIdentity {
            revision: "original".into(),
        };
        let mut modules: Arc<[ResolvedModule]> = Arc::from([]);
        let mut report = HarnessResolutionReport {
            entries: vec![
                "harness=original".into(),
                "provider=fake/model".into(),
                "output=request".into(),
            ],
        };
        let process = module(
            ModuleTrust::BrokeredProcess,
            ModuleProvenance::UserManifest("my-ext".into()),
            Contribution::ProcessTool {
                name: "my-ext__probe".into(),
                required: CapabilitySet::from([Capability::Network]),
            },
            CapabilitySet::new(),
            CapabilitySet::new(),
        );
        record_mounted_modules(&mut identity, &mut modules, &mut report, vec![process]).unwrap();
        assert_ne!(identity.revision, "original");
        assert_eq!(modules[0].trust, ModuleTrust::BrokeredProcess);
        assert!(
            report
                .entries
                .iter()
                .any(|entry| entry.contains("trust=BrokeredProcess"))
        );
    }

    #[test]
    fn tool_descriptor_changes_receive_distinct_module_revisions() {
        let first = agent_runtime_core::tool::ToolSpec::new(
            "example",
            "first reviewed contract",
            serde_json::json!({"type": "object"}),
            agent_runtime_core::tool::ToolEffects::read_only(),
        );
        let second = agent_runtime_core::tool::ToolSpec::new(
            "example",
            "second reviewed contract",
            serde_json::json!({
                "type": "object",
                "properties": {"value": {"type": "string"}}
            }),
            agent_runtime_core::tool::ToolEffects::read_only(),
        );

        assert_ne!(
            tool_specs_revision("module-v1", [first]),
            tool_specs_revision("module-v1", [second])
        );
    }

    #[test]
    fn compiled_third_party_and_new_contributions_resolve_without_authority() {
        let mut spec = module(
            ModuleTrust::TrustedNative,
            ModuleProvenance::CompiledThirdParty("example-crate".into()),
            Contribution::Pipeline {
                phase: ComponentPhase::Context,
                component: "example.context".into(),
            },
            CapabilitySet::new(),
            CapabilitySet::new(),
        );
        spec.contributions.push(Contribution::StatusItem {
            name: "pressure".into(),
        });
        let resolved = resolve_module_specs(vec![spec.clone()], false).unwrap();
        assert_eq!(resolved[0].provenance, spec.provenance);
        assert_eq!(resolved[0].trust, ModuleTrust::TrustedNative);
        assert_eq!(resolved[0].contributions, spec.contributions);
        assert!(resolved[0].granted_capabilities.is_empty());
    }

    #[test]
    fn pipeline_collisions_are_phase_scoped_and_status_names_are_unique() {
        let context = module(
            ModuleTrust::TrustedNative,
            ModuleProvenance::BuiltIn,
            Contribution::Pipeline {
                phase: ComponentPhase::Context,
                component: "shared".into(),
            },
            CapabilitySet::new(),
            CapabilitySet::new(),
        );
        let mut commit = context.clone();
        commit.id = ModuleId::parse("example/commit").unwrap();
        commit.contributions = vec![Contribution::Pipeline {
            phase: ComponentPhase::TurnCommit,
            component: "shared".into(),
        }];
        resolve_module_specs(vec![context.clone(), commit], false).unwrap();
        assert!(matches!(
            resolve_module_specs(vec![context.clone(), context], false),
            Err(HarnessResolutionError::ContributionCollision { .. })
        ));

        let status = module(
            ModuleTrust::Declarative,
            ModuleProvenance::BuiltIn,
            Contribution::StatusItem {
                name: "pressure".into(),
            },
            CapabilitySet::new(),
            CapabilitySet::new(),
        );
        assert!(matches!(
            resolve_module_specs(vec![status.clone(), status], false),
            Err(HarnessResolutionError::ContributionCollision { .. })
        ));
    }

    #[test]
    fn empty_mounted_set_keeps_identity_evidence_and_report_unchanged() {
        let mut identity = HarnessIdentity {
            revision: "original".into(),
        };
        let mut modules: Arc<[ResolvedModule]> = Arc::from([]);
        let mut report = HarnessResolutionReport {
            entries: vec!["original report".into()],
        };
        record_mounted_modules(&mut identity, &mut modules, &mut report, vec![]).unwrap();
        assert_eq!(identity.revision, "original");
        assert!(modules.is_empty());
        assert_eq!(report.entries, ["original report"]);
    }
}
