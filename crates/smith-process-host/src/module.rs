//! The `smith_module::Module` adapter for one process extension.
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use agent_runtime::harness::ComponentDescriptor;
use agent_runtime_core::tool::ToolSpec;
use agent_runtime_registry::RegistryRevision;
use smith_ext_broker::{BrokerConfig, BrokerLimits, CapabilityGrant};
use smith_module::{
    Module, ModuleCapability, ModuleContext, ModuleError, ModuleHealth, ModuleOrigin,
    ModulePosture, Mounted, SettingValue,
};

use crate::ProcessError;
use crate::error::bounded_text;
use crate::host::HostState;
use crate::instance::{Expected, InstanceParts, ProcessInstance, handshake};
use crate::process::LaunchSpec;
use crate::protocol::{
    Contribution, InitializeParams, MountContext, MountedResult, PROTOCOL_VERSION, PipelineSpec,
    Posture, SettingEntry, WireDescriptor, WireGrant, WireSettingValue, capability_name,
};
use crate::runtime::block_on_io;

/// Longest module id, so `process/<16-hex>/<id>` fits the 96-byte evidence id.
pub const MAX_MODULE_ID_BYTES: usize = 71;
const MAX_CONTRIBUTIONS: usize = 256;
const MAX_DESCRIPTION_BYTES: usize = 4096;
const MAX_SCHEMA_BYTES: usize = 64 * 1024;
const MAX_ORDERING_IDS: usize = 32;
const MAX_INACTIVE_REASON_CHARS: usize = 256;

/// Whether `id` is a valid process module id: 1..=71 bytes of `[a-z0-9._/-]`.
pub fn valid_module_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_MODULE_ID_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-/".contains(&b))
}

/// A host check run before every start of an extension process: discovery,
/// each mount, and each restart after a crash. An `Err` refuses that start
/// with the returned reason. Loaders use it to recheck that the content and
/// trust they admitted still hold when a process actually starts.
pub type LaunchGuard = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// Installation facts supplied by the plugin or local-extension loader.
#[derive(Clone)]
pub struct ProcessModuleConfig {
    /// Digest-trusted plugin or local extension source recorded as provenance.
    pub plugin_name: String,
    /// Stable installed module id; also the module's configuration id.
    pub module_id: String,
    /// Executable to start (or the JavaScript runtime for a `.ts` entry).
    pub program: PathBuf,
    /// Arguments after the program.
    pub args: Vec<String>,
    /// Working directory; the parent's when absent.
    pub working_dir: Option<PathBuf>,
    /// Explicit environment, applied after scrubbing. Values are redacted
    /// from captured stderr.
    pub env: BTreeMap<String, String>,
    /// Smith's resolved credential variables, removed from the environment.
    pub scrubbed_env_vars: Vec<String>,
    /// Smith's own executable; when set on Unix the extension runs under
    /// `smith mcp-watchdog --parent <pid> -- <program> <args...>`.
    pub watchdog_executable: Option<PathBuf>,
    /// Manifest requests before user narrowing.
    pub requested_capabilities: Vec<CapabilityGrant>,
    /// Effective grants, never wider than requests.
    pub granted_capabilities: Vec<CapabilityGrant>,
    /// Private host state directory, equal to `ModuleContext::user_dir`.
    pub host_state_dir: PathBuf,
    /// Host-owned isolated data directory behind the `plugin-data` alias.
    pub data_dir: PathBuf,
    /// Broker payload and model spend ceilings.
    pub limits: BrokerLimits,
    /// Fresh for each session, retained across composition rebuilds.
    pub session_health: Arc<ModuleHealth>,
    /// All tool names reserved by the host registry at this boundary.
    pub reserved_tool_names: BTreeSet<String>,
    /// Checked before every start; see [`LaunchGuard`].
    pub launch_guard: Option<LaunchGuard>,
}

impl std::fmt::Debug for ProcessModuleConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProcessModuleConfig")
            .field("plugin_name", &self.plugin_name)
            .field("module_id", &self.module_id)
            .field("program", &self.program)
            .field("args", &self.args.len())
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .field("scrubbed_env_vars", &self.scrubbed_env_vars)
            .field("supervised", &self.watchdog_executable.is_some())
            .field("granted_capabilities", &self.granted_capabilities)
            .field("guarded", &self.launch_guard.is_some())
            .finish_non_exhaustive()
    }
}

/// Per-call deadlines. Each can only be narrowed below its default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessDeadlines {
    /// Process start and `initialize` handshake; at most 30 s.
    pub initialize: Duration,
    /// `tool/call` guest compute; brokered model calls pause it. At most 5 s.
    pub tool: Duration,
    /// `command/run`; at most 5 s.
    pub command: Duration,
    /// Each `pipeline/*` hook; at most 500 ms.
    pub pipeline: Duration,
    /// `watcher/poll`; at most 500 ms.
    pub watcher: Duration,
    /// How long a call waits for `status/read`; at most 5 ms.
    pub status: Duration,
}

impl ProcessDeadlines {
    const MAXIMUM: Self = Self {
        initialize: Duration::from_secs(30),
        tool: Duration::from_secs(5),
        command: Duration::from_secs(5),
        pipeline: Duration::from_millis(500),
        watcher: Duration::from_millis(500),
        status: Duration::from_millis(5),
    };

    fn clamped(self) -> Self {
        let max = Self::MAXIMUM;
        Self {
            initialize: self.initialize.min(max.initialize),
            tool: self.tool.min(max.tool),
            command: self.command.min(max.command),
            pipeline: self.pipeline.min(max.pipeline),
            watcher: self.watcher.min(max.watcher),
            status: self.status.min(max.status),
        }
    }
}

impl Default for ProcessDeadlines {
    fn default() -> Self {
        Self {
            initialize: Duration::from_secs(10),
            ..Self::MAXIMUM
        }
    }
}

/// A process extension adapted onto the ordinary module contract. Each mount
/// starts a fresh process; `origin()` must accompany it in the composition.
pub struct ProcessModule {
    config: ProcessModuleConfig,
    deadlines: ProcessDeadlines,
    spec: LaunchSpec,
    descriptor: WireDescriptor,
    instances: Mutex<Vec<Weak<ProcessInstance>>>,
}

impl std::fmt::Debug for ProcessModule {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProcessModule")
            .field("id", &self.config.module_id)
            .field("extension", &self.descriptor.id)
            .finish_non_exhaustive()
    }
}

impl ProcessModule {
    /// Validates `config` and discovers the extension's descriptor by
    /// starting it once without grants or host services, then stopping it.
    /// Blocks the calling thread.
    ///
    /// Discovery runs the extension's code with its OS authority before any
    /// mount: callers must establish trust (plugin digest or hash-bound local
    /// trust) and the enabled state before calling this.
    pub fn load(config: ProcessModuleConfig) -> Result<Arc<Self>, ProcessError> {
        Self::load_with(config, ProcessDeadlines::default())
    }

    /// [`Self::load`] with narrowed deadlines.
    pub fn load_with(
        mut config: ProcessModuleConfig,
        deadlines: ProcessDeadlines,
    ) -> Result<Arc<Self>, ProcessError> {
        normalize(&mut config)?;
        let deadlines = deadlines.clamped();
        let spec = LaunchSpec {
            label: config.module_id.clone(),
            program: config.program.clone(),
            args: config.args.clone(),
            working_dir: config.working_dir.clone(),
            env: config.env.clone(),
            scrubbed_env_vars: config.scrubbed_env_vars.clone(),
            watchdog: config.watchdog_executable.clone(),
            guard: config.launch_guard.clone(),
        };
        let descriptor = discover(&config, &spec, deadlines)?;
        Ok(Arc::new(Self {
            config,
            deadlines,
            spec,
            descriptor,
            instances: Mutex::new(Vec::new()),
        }))
    }

    /// Provenance and requested/granted categories for module evidence.
    pub fn origin(&self) -> ModuleOrigin {
        ModuleOrigin::ProcessHost {
            plugin: self.config.plugin_name.clone(),
            requested_capabilities: self
                .config
                .requested_capabilities
                .iter()
                .map(|grant| grant.capability)
                .collect(),
            granted_capabilities: self
                .config
                .granted_capabilities
                .iter()
                .map(|grant| grant.capability)
                .collect(),
            capability_details: Vec::new(),
            withheld_capabilities: Vec::new(),
        }
    }

    /// The extension's own descriptor id (its namespace inside tool names).
    pub fn extension_id(&self) -> &str {
        &self.descriptor.id
    }

    /// Effective deadlines.
    pub fn deadlines(&self) -> ProcessDeadlines {
        self.deadlines
    }

    /// Live mounted instances, oldest first.
    pub fn instances(&self) -> Vec<Arc<ProcessInstance>> {
        let mut instances = self.instances.lock().unwrap_or_else(|e| e.into_inner());
        instances.retain(|instance| instance.strong_count() > 0);
        instances.iter().filter_map(Weak::upgrade).collect()
    }

    /// The stderr tail of the most recently mounted live instance.
    pub fn stderr_tail(&self) -> Vec<String> {
        self.instances()
            .last()
            .map(|instance| instance.stderr_tail())
            .unwrap_or_default()
    }

    /// Gracefully stops every live instance's process.
    pub async fn shutdown(&self) {
        for instance in self.instances() {
            instance.shutdown().await;
        }
    }
}

impl Module for ProcessModule {
    fn id(&self) -> &str {
        &self.config.module_id
    }
    fn revision(&self) -> &str {
        &self.descriptor.revision
    }
    fn description(&self) -> &str {
        &self.descriptor.description
    }
    fn default_enabled(&self) -> bool {
        self.descriptor.default_enabled
    }
    fn requirement_ids(&self) -> Vec<String> {
        self.descriptor.requirements.clone()
    }
    fn session_health(&self) -> Option<Arc<ModuleHealth>> {
        Some(self.config.session_health.clone())
    }
    fn mount(&self, context: &ModuleContext) -> Result<Mounted, ModuleError> {
        if !valid_module_id(&self.config.module_id) {
            return Err(ModuleError(format!(
                "invalid process module id: use 1..={MAX_MODULE_ID_BYTES} bytes of [a-z0-9._/-]"
            )));
        }
        if !context.is_child_session
            && let Some(reason) = self.config.session_health.failure()
        {
            return Err(ModuleError(format!("module disabled: {reason}")));
        }
        let host_dir = context
            .user_dir
            .canonicalize()
            .map_err(|_| ModuleError("host state directory unavailable".into()))?;
        if host_dir != self.config.host_state_dir {
            return Err(ModuleError(
                "host state directory differs from module configuration".into(),
            ));
        }
        let request = MountRequest {
            config: self.config.clone(),
            deadlines: self.deadlines,
            spec: self.spec.clone(),
            descriptor: self.descriptor.clone(),
            context: context.clone(),
            runtime: tokio::runtime::Handle::try_current().ok(),
        };
        match block_on_io(mount(request)) {
            Some(Ok((mounted, instance))) => {
                if let Some(instance) = instance {
                    let mut instances = self.instances.lock().unwrap_or_else(|e| e.into_inner());
                    instances.retain(|instance| instance.strong_count() > 0);
                    instances.push(Arc::downgrade(&instance));
                }
                Ok(mounted)
            }
            Some(Err(error)) => Err(ModuleError(error.to_string())),
            None => Err(ModuleError("module host worker failed".into())),
        }
    }
}

fn normalize(config: &mut ProcessModuleConfig) -> Result<(), ProcessError> {
    smith_ext_broker::identifier(&config.plugin_name)
        .map_err(|_| ProcessError::Config("plugin name must be a protocol identifier".into()))?;
    if !valid_module_id(&config.module_id) {
        return Err(ProcessError::Config(format!(
            "module id must be 1..={MAX_MODULE_ID_BYTES} bytes of [a-z0-9._/-]"
        )));
    }
    if config.program.as_os_str().is_empty() {
        return Err(ProcessError::Config("program is empty".into()));
    }
    if !(1..=crate::MAX_MESSAGE_BYTES).contains(&config.limits.payload_bytes) {
        return Err(ProcessError::Config(
            "payload limit must be 1..=1 MiB".into(),
        ));
    }
    smith_ext_broker::validate_grants(&config.requested_capabilities, &config.granted_capabilities)
        .map_err(|error| ProcessError::Config(error.to_string()))?;
    let io = |_| ProcessError::Config("private module directories unavailable".into());
    std::fs::create_dir_all(&config.host_state_dir).map_err(io)?;
    config.host_state_dir = config.host_state_dir.canonicalize().map_err(io)?;
    std::fs::create_dir_all(&config.data_dir).map_err(io)?;
    config.data_dir = config.data_dir.canonicalize().map_err(io)?;
    Ok(())
}

fn broker_config(
    config: &ProcessModuleConfig,
    grants: Vec<CapabilityGrant>,
    health: Arc<ModuleHealth>,
) -> BrokerConfig {
    BrokerConfig {
        module_id: config.module_id.clone(),
        grants,
        data_dir: config.data_dir.clone(),
        host_state_dir: config.host_state_dir.clone(),
        limits: config.limits.clone(),
        health,
    }
}

/// Starts the extension once with no grants and no host services, reads its
/// descriptor, and stops it.
fn discover(
    config: &ProcessModuleConfig,
    spec: &LaunchSpec,
    deadlines: ProcessDeadlines,
) -> Result<WireDescriptor, ProcessError> {
    // Discovery is outside any session and must not borrow its failure count.
    let health = Arc::new(ModuleHealth::default());
    let host = Arc::new(HostState::new(
        broker_config(config, Vec::new(), health.clone()),
        None,
        None,
    ));
    let init = InitializeParams {
        protocol_version: PROTOCOL_VERSION.into(),
        mount_context: MountContext {
            settings: Vec::new(),
            plugin_data_root: smith_ext_broker::PLUGIN_DATA_ROOT.into(),
            posture: Posture::ReadOnly,
            has_image_binding: false,
            has_session_history: false,
            semantic_summary_enabled: false,
            max_input_tokens: 0,
            built_in_tools: false,
            grants: Vec::new(),
        },
    };
    let spec = spec.clone();
    let budget = deadlines.initialize;
    let (descriptor, _) = block_on_io(async move {
        let (connection, result) = handshake(&spec, host, &init, budget, health).await?;
        connection.stop().await;
        Ok::<_, ProcessError>((result.descriptor, result.mounted))
    })
    .ok_or_else(|| ProcessError::Spawn("module host worker failed".into()))??;
    validate_descriptor(&descriptor)?;
    Ok(descriptor)
}

fn validate_descriptor(descriptor: &WireDescriptor) -> Result<(), ProcessError> {
    let protocol = |error: smith_ext_broker::BoundsError| {
        ProcessError::Protocol(format!("descriptor {error}"))
    };
    smith_ext_broker::identifier(&descriptor.id).map_err(protocol)?;
    smith_ext_broker::revision(&descriptor.revision).map_err(protocol)?;
    if descriptor.description.len() > MAX_DESCRIPTION_BYTES {
        return Err(ProcessError::Oversized("descriptor description".into()));
    }
    if descriptor.requirements.len() > MAX_ORDERING_IDS {
        return Err(ProcessError::Oversized("descriptor requirements".into()));
    }
    let mut seen = BTreeSet::new();
    for requirement in &descriptor.requirements {
        smith_ext_broker::identifier(requirement).map_err(protocol)?;
        if !seen.insert(requirement) {
            return Err(ProcessError::Protocol("duplicate requirements".into()));
        }
    }
    Ok(())
}

struct MountRequest {
    config: ProcessModuleConfig,
    deadlines: ProcessDeadlines,
    spec: LaunchSpec,
    descriptor: WireDescriptor,
    context: ModuleContext,
    runtime: Option<tokio::runtime::Handle>,
}

fn mount_context(context: &ModuleContext, grants: &[CapabilityGrant]) -> MountContext {
    MountContext {
        settings: context
            .settings
            .iter()
            .map(|(name, value)| SettingEntry {
                name: name.clone(),
                value: match value {
                    SettingValue::String(value) => WireSettingValue::Text(value.clone()),
                    SettingValue::Bool(value) => WireSettingValue::Boolean(*value),
                    SettingValue::Integer(value) => WireSettingValue::Integer(*value),
                },
            })
            .collect(),
        plugin_data_root: smith_ext_broker::PLUGIN_DATA_ROOT.into(),
        posture: match context.posture {
            ModulePosture::ReadOnly => Posture::ReadOnly,
            ModulePosture::ReadWrite => Posture::ReadWrite,
        },
        has_image_binding: context.image_binding.is_some(),
        has_session_history: context.session_history.is_some(),
        semantic_summary_enabled: context.semantic_summary_enabled,
        max_input_tokens: context.max_input_tokens,
        built_in_tools: context.built_in_tools,
        grants: grants
            .iter()
            .map(|grant| WireGrant {
                capability: capability_name(grant.capability).into(),
                roots: grant.roots.clone(),
                hosts: grant.hosts.clone(),
            })
            .collect(),
    }
}

async fn mount(
    request: MountRequest,
) -> Result<(Mounted, Option<Arc<ProcessInstance>>), ProcessError> {
    let MountRequest {
        config,
        deadlines,
        spec,
        descriptor,
        context,
        runtime,
    } = request;
    let child_session = context.is_child_session;
    let parent_health = config.session_health.clone();
    // Child mounts bind health by the actual invocation session.
    let mount_health = if child_session {
        Arc::new(ModuleHealth::default())
    } else {
        parent_health.clone()
    };
    let granted = config.granted_capabilities.clone();
    let host = Arc::new(HostState::new(
        broker_config(&config, granted.clone(), parent_health.clone()),
        Some(context.clone()),
        runtime,
    ));
    let init = InitializeParams {
        protocol_version: PROTOCOL_VERSION.into(),
        mount_context: mount_context(&context, &granted),
    };
    let (connection, result) = handshake(
        &spec,
        host.clone(),
        &init,
        deadlines.initialize,
        mount_health.clone(),
    )
    .await?;
    if result.descriptor.id != descriptor.id || result.descriptor.revision != descriptor.revision {
        connection.stop().await;
        return Err(ProcessError::Protocol(
            "extension descriptor changed since it was discovered; reload extensions".into(),
        ));
    }
    let contributions = match &result.mounted {
        MountedResult::Inactive { reason } => {
            connection.stop().await;
            return Ok((
                Mounted::Inactive {
                    reason: bounded_text(reason, MAX_INACTIVE_REASON_CHARS),
                    setup_hint: None,
                },
                None,
            ));
        }
        MountedResult::Contributions { contributions } => contributions.clone(),
    };
    let namespace = format!(
        "process_{}_{}_{}",
        config.plugin_name.len(),
        config.plugin_name,
        descriptor.id
    );
    mount_health.clear_contribution_diagnostics();
    let plan = match plan(&contributions, &config, &namespace, &mount_health) {
        Ok(plan) => plan,
        Err(error) => {
            connection.stop().await;
            return Err(error);
        }
    };
    let history_granted = granted.iter().any(|grant| {
        grant.capability == ModuleCapability::HostRead
            && grant
                .roots
                .iter()
                .any(|root| root == smith_ext_broker::SESSION_HISTORY_ROOT)
    });
    let instance = ProcessInstance::new(InstanceParts {
        module_id: config.module_id.clone(),
        namespace,
        spec,
        init,
        expected: Expected {
            descriptor: result.descriptor,
            mounted: result.mounted,
        },
        deadlines,
        payload_bytes: config.limits.payload_bytes,
        host,
        connection,
        parent_health,
        child_session,
        history_granted,
        status_ids: plan.statuses.clone(),
    });
    instance.refresh_status().await;
    mount_health.record_success();
    let contributions = crate::adapters::contributions(&instance, plan);
    Ok((
        Mounted::TrackedContributions {
            contributions,
            health: mount_health,
        },
        Some(instance),
    ))
}

/// The six harness phases, as declared by an extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Phase {
    History,
    Context,
    ToolView,
    Model,
    ToolOutput,
    TurnCommit,
}

impl Phase {
    fn label(self) -> &'static str {
        match self {
            Self::History => "history projector",
            Self::Context => "context contributor",
            Self::ToolView => "tool view resolver",
            Self::Model => "model interceptor",
            Self::ToolOutput => "tool output processor",
            Self::TurnCommit => "turn commit hook",
        }
    }
}

/// A validated contribution set, published only as a whole.
pub(crate) struct Plan {
    pub(crate) tools: Vec<(String, ToolSpec)>,
    pub(crate) commands: Vec<(String, String)>,
    pub(crate) pipelines: Vec<(Phase, String, ComponentDescriptor)>,
    pub(crate) observers: Vec<String>,
    pub(crate) watchers: Vec<String>,
    pub(crate) statuses: Vec<String>,
}

fn identifier(kind: &str, id: &str) -> Result<(), ProcessError> {
    smith_ext_broker::identifier(id)
        .map_err(|error| ProcessError::Protocol(format!("{kind} name: {error}")))
}

fn description(kind: &str, text: &str) -> Result<(), ProcessError> {
    if text.len() > MAX_DESCRIPTION_BYTES {
        return Err(ProcessError::Oversized(format!("{kind} description")));
    }
    Ok(())
}

fn plan(
    contributions: &[Contribution],
    config: &ProcessModuleConfig,
    namespace: &str,
    health: &ModuleHealth,
) -> Result<Plan, ProcessError> {
    if contributions.len() > MAX_CONTRIBUTIONS {
        return Err(ProcessError::Oversized("contributions".into()));
    }
    let duplicate = |kind: &str, name: &str| {
        ProcessError::Protocol(format!(
            "duplicate {kind} name {:?}",
            bounded_text(name, 64)
        ))
    };
    let mut keys = BTreeSet::new();
    let mut plan = Plan {
        tools: Vec::new(),
        commands: Vec::new(),
        pipelines: Vec::new(),
        observers: Vec::new(),
        watchers: Vec::new(),
        statuses: Vec::new(),
    };
    let mut specs = Vec::new();
    let session_notify = config
        .granted_capabilities
        .iter()
        .any(|grant| grant.capability == ModuleCapability::SessionNotify);
    for contribution in contributions {
        match contribution {
            Contribution::Tool {
                name,
                description: text,
                parameters_json,
            } => {
                identifier("tool", name)?;
                description("tool", text)?;
                if !keys.insert(("tool", name.clone())) {
                    return Err(duplicate("tool", name));
                }
                let spec = tool_spec(name, text, parameters_json, namespace)?;
                if spec.name.len() > 128 {
                    return Err(ProcessError::Oversized("namespaced tool name".into()));
                }
                if config.reserved_tool_names.contains(name)
                    || config.reserved_tool_names.contains(&spec.name)
                    || BUILTIN_NAMES.contains(&name.as_str())
                {
                    return Err(ProcessError::Protocol(format!(
                        "tool name collides with a host tool: {name}"
                    )));
                }
                plan.tools.push((name.clone(), spec));
            }
            Contribution::Command {
                name,
                description: text,
            } => {
                if !smith_module::valid_command_name(name) {
                    return Err(ProcessError::Protocol(format!(
                        "invalid command name {:?}: use 1..=64 bytes of [a-z0-9._-] starting with a letter or digit",
                        bounded_text(name, 64)
                    )));
                }
                description("command", text)?;
                if !keys.insert(("command", name.clone())) {
                    return Err(duplicate("command", name));
                }
                plan.commands.push((name.clone(), text.clone()));
            }
            Contribution::HistoryProjector(spec) => specs.push((Phase::History, spec)),
            Contribution::ContextContributor(spec) => specs.push((Phase::Context, spec)),
            Contribution::ToolViewResolver(spec) => specs.push((Phase::ToolView, spec)),
            Contribution::ModelInterceptor(spec) => specs.push((Phase::Model, spec)),
            Contribution::ToolOutputProcessor(spec) => specs.push((Phase::ToolOutput, spec)),
            Contribution::TurnCommitHook(spec) => specs.push((Phase::TurnCommit, spec)),
            Contribution::Observer { name } => {
                identifier("observer", name)?;
                if !keys.insert(("observer", name.clone())) {
                    return Err(duplicate("observer", name));
                }
                plan.observers.push(name.clone());
            }
            Contribution::Watcher { name } => {
                identifier("watcher", name)?;
                if name.starts_with("runtime.core.") {
                    return Err(ProcessError::Protocol("protected watcher name".into()));
                }
                if !keys.insert(("watcher", name.clone())) {
                    return Err(duplicate("watcher", name));
                }
                if session_notify {
                    plan.watchers.push(name.clone());
                } else {
                    health.contribution_diagnostic(
                        name,
                        "watcher refused: session_notify capability was not granted",
                    );
                }
            }
            Contribution::StatusItem { name } => {
                identifier("status", name)?;
                if !keys.insert(("status", name.clone())) {
                    return Err(duplicate("status", name));
                }
                plan.statuses.push(name.clone());
            }
        }
    }
    let local: BTreeSet<(Phase, &str)> = specs
        .iter()
        .map(|(phase, spec)| (*phase, spec.id.as_str()))
        .collect();
    let mut seen = BTreeSet::new();
    for (phase, spec) in specs {
        let PipelineSpec {
            id,
            revision,
            before,
            after,
        } = spec;
        identifier(phase.label(), id)?;
        smith_ext_broker::revision(revision).map_err(|error| {
            ProcessError::Protocol(format!("{} revision: {error}", phase.label()))
        })?;
        if id.starts_with("runtime.core.") {
            return Err(ProcessError::Protocol("protected component id".into()));
        }
        if !seen.insert((phase, id.clone())) {
            return Err(duplicate(phase.label(), id));
        }
        if before.len() > MAX_ORDERING_IDS || after.len() > MAX_ORDERING_IDS {
            return Err(ProcessError::Oversized("component ordering".into()));
        }
        let qualify = |other: &str| {
            if local.contains(&(phase, other)) {
                format!("{namespace}.{other}")
            } else {
                other.to_owned()
            }
        };
        let mut descriptor =
            ComponentDescriptor::new(format!("{namespace}.{id}"), RegistryRevision::new(revision));
        for other in before {
            identifier(phase.label(), other)?;
            descriptor = descriptor.before(qualify(other));
        }
        for other in after {
            identifier(phase.label(), other)?;
            descriptor = descriptor.after(qualify(other));
        }
        plan.pipelines.push((phase, id.clone(), descriptor));
    }
    Ok(plan)
}

// Defense in depth for callers that have not yet supplied the registry catalog.
const BUILTIN_NAMES: &[&str] = &[
    "read",
    "write",
    "edit",
    "bash",
    "shell",
    "search",
    "task_output",
    "task_stop",
    "read_image",
    "generate_image",
    "image",
    "artifact.read",
    "agent",
    "advisor",
    "glob",
    "grep",
    "list",
    "fetch",
    "web_fetch",
    "questionnaire",
    "write_todos",
    "get_goal",
    "create_goal",
    "update_goal",
];

fn tool_spec(
    name: &str,
    description: &str,
    parameters_json: &str,
    namespace: &str,
) -> Result<ToolSpec, ProcessError> {
    if parameters_json.len() > MAX_SCHEMA_BYTES {
        return Err(ProcessError::Oversized("tool parameters_json".into()));
    }
    let invalid = || ProcessError::Protocol(format!("invalid JSON Schema for tool {name}"));
    let schema: serde_json::Value = serde_json::from_str(parameters_json).map_err(|_| invalid())?;
    if !schema.is_object() || schema.get("type").and_then(|t| t.as_str()) != Some("object") {
        return Err(ProcessError::Protocol(format!(
            "tool {name} schema must describe an object"
        )));
    }
    local_schema(&schema)?;
    jsonschema::meta::validate(&schema).map_err(|_| invalid())?;
    // The upstream unreviewed classifier decides effects, never extension
    // claims; the factory applies the same floor to process tools.
    let policy =
        agent_runtime_mcp::McpServerConfig::stdio(namespace, format!("process:{namespace}"));
    Ok(ToolSpec::new(
        format!("{namespace}__{name}"),
        description,
        schema,
        policy.resolved_effect_floor(),
    ))
}

// Schemas are extension data, never a filesystem or network retrieval API.
fn local_schema(value: &serde_json::Value) -> Result<(), ProcessError> {
    match value {
        serde_json::Value::Object(fields) => {
            for (key, value) in fields {
                if matches!(
                    key.as_str(),
                    "$ref" | "$dynamicRef" | "$recursiveRef" | "$id"
                ) && value.as_str().is_some_and(|v| !v.starts_with('#'))
                {
                    return Err(ProcessError::Protocol(
                        "tool schemas must be self-contained (references are unsupported)".into(),
                    ));
                }
                if key == "$schema"
                    && value.as_str().is_some_and(|v| {
                        ![
                            "http://json-schema.org/draft-04/schema#",
                            "http://json-schema.org/draft-06/schema#",
                            "http://json-schema.org/draft-07/schema#",
                            "https://json-schema.org/draft/2019-09/schema",
                            "https://json-schema.org/draft/2020-12/schema",
                        ]
                        .contains(&v)
                    })
                {
                    return Err(ProcessError::Protocol(
                        "unsupported tool schema dialect".into(),
                    ));
                }
                if !matches!(key.as_str(), "const" | "enum" | "default" | "examples") {
                    local_schema(value)?;
                }
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                local_schema(value)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_ids_fit_the_process_evidence_namespace() {
        assert!(valid_module_id("review-mode"));
        assert!(valid_module_id("my-plugin/review.v2_x"));
        assert!(valid_module_id(&"a".repeat(MAX_MODULE_ID_BYTES)));
        assert!(!valid_module_id(&"a".repeat(MAX_MODULE_ID_BYTES + 1)));
        for invalid in ["", "Upper", "has space", "colon:id", "emoji🙂"] {
            assert!(!valid_module_id(invalid), "{invalid}");
        }
        // `process/` + 16 hex + `/` + id stays within the 96-byte ModuleId.
        assert_eq!(8 + 16 + 1 + MAX_MODULE_ID_BYTES, 96);
    }

    #[test]
    fn deadlines_only_narrow() {
        let wide = ProcessDeadlines {
            initialize: Duration::from_secs(600),
            tool: Duration::from_secs(60),
            command: Duration::from_secs(60),
            pipeline: Duration::from_secs(5),
            watcher: Duration::from_secs(5),
            status: Duration::from_secs(1),
        }
        .clamped();
        assert_eq!(wide, ProcessDeadlines::MAXIMUM);
        let narrow = ProcessDeadlines {
            tool: Duration::from_millis(100),
            ..ProcessDeadlines::default()
        }
        .clamped();
        assert_eq!(narrow.tool, Duration::from_millis(100));
        assert_eq!(ProcessDeadlines::default().tool, Duration::from_secs(5));
        assert_eq!(
            ProcessDeadlines::default().pipeline,
            Duration::from_millis(500)
        );
        assert_eq!(ProcessDeadlines::default().status, Duration::from_millis(5));
    }

    #[test]
    fn tool_schemas_must_be_local_objects() {
        assert!(tool_spec("t", "d", r#"{"type":"object"}"#, "ns").is_ok());
        assert!(tool_spec("t", "d", r#"{"type":"string"}"#, "ns").is_err());
        assert!(tool_spec("t", "d", "not json", "ns").is_err());
        assert!(
            tool_spec(
                "t",
                "d",
                r#"{"type":"object","properties":{"x":{"$ref":"https://evil.example/s.json"}}}"#,
                "ns"
            )
            .is_err()
        );
        assert_eq!(
            tool_spec("t", "d", r#"{"type":"object"}"#, "ns")
                .unwrap()
                .name,
            "ns__t"
        );
    }
}
