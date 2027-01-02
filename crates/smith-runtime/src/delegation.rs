//! Smith's direct-child delegation wiring (harness tasks 7.1–7.3).
//!
//! The shared runtime owns the delegation mechanism — lifecycle, depth-one
//! authorization, scoped child views, budgets, and attributed child events.
//! Smith owns the product policy on top of it, all of which lives here:
//!
//! - [`DelegationAuthority`]: the authoritative security check covering the
//!   `agent.delegate` permission. It answers `RequireApproval`, so delegation
//!   flows through the same approval surface as Smith's mutating tools —
//!   interactive modal in the TUI, configured policy headless.
//! - [`SmithChildFactory`]: builds child runtimes through the same policy the
//!   parent was built with — same provider, model profile, context policy,
//!   loop limits, approval surface, and clock — so a child cannot drift from
//!   the one composition path.
//! - [`AgentTool`]: the model-facing `agent` tool (spawn / list / wait /
//!   result / follow_up / stop). The tool name is product policy; the neutral
//!   runtime never registers it, and the coordinator strips it from every
//!   child view so a child can never manage children.
//! - [`wire_delegation`]: installs the coordinator once the parent session
//!   exists and lets Agent Runtime admit protected child completion batches as
//!   attributed internal turns only at an idle boundary.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use agent_runtime::ability::Ability;
use agent_runtime::ability::activation::FailClosedPolicy;
use agent_runtime::agent::config::LoopConfig;
use agent_runtime::capability::{ActivationBudget, CapabilityResolver};
use agent_runtime::context::{ContextBudget, ContextPolicy};
use agent_runtime::delegation::{
    ChildCompletionAdmission, ChildCompletionAdmissionRequest, ChildDurability,
    ChildRuntimeFactory, ChildState, ChildStatus, ChildTaskOutcome, DELEGATION_PERMISSION,
    DelegationConfig, DelegationCoordinator, DelegationLimits, DurableChildSpec,
    MAX_CHILD_DELIVERY_INLINE_BYTES, SpawnOutcome,
};
use agent_runtime::harness::{
    MemoryContributor, SemanticSummaryCoordinator, TodoComponent, WriteTodosTool,
};
use agent_runtime::hub::{ScopeIdentity, ScopeInputs};
use agent_runtime::registry::{Fingerprint, Permission, RegistryRevision, RegistrySource};
use agent_runtime::runtime::{RuntimeBuilder, SessionHandle};
use agent_runtime_core::approval::ApprovalPolicy;
use agent_runtime_core::artifact::ArtifactStore;
use agent_runtime_core::cancel::{CancelReason, Cancellation};
use agent_runtime_core::catalog::ResolvedModelProfile;
use agent_runtime_core::check_set::ActionClass;
use agent_runtime_core::checkpoint::CheckpointStore;
use agent_runtime_core::clock::Clock;
use agent_runtime_core::content::UserInput;
use agent_runtime_core::delegation::{
    ChildLimits, ChildModelSelection, ChildSpec, ToolViewScope, WorkspacePolicy,
};
use agent_runtime_core::error::{ErrorKind, RuntimeError};
use agent_runtime_core::event::{LimitKind, RuntimeEvent};
use agent_runtime_core::grant::{
    GrantConstraints, SecurityCheck, SecurityCheckId, SecurityCheckMode, SecurityCheckOutcome,
    SecurityCheckRevision,
};
use agent_runtime_core::provider::{CacheEndpointIdentity, ModelId, Provider};
use agent_runtime_core::security::{AuthorizationRequest, PermissionSet, SecurityResource};
use agent_runtime_core::store::SessionStore;
use agent_runtime_core::tool::{
    InvocationContext, PreparationContext, PreparedToolCall, Tool, ToolCallDisplay, ToolEffects,
    ToolOutcome, ToolSpec,
};
use agent_runtime_core::workspace::Workspace;
use async_trait::async_trait;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use smith_config::model::AgentPosture;
use smith_host::ProjectWorkspace;

use crate::abilities::seal_tool_abilities;
use crate::authority::SmithToolAuthority;
use crate::cli_agent::TurnExecution;
use crate::factory::CACHE_CAPABILITY_REVISION;
use crate::prompt::SmithPromptContributor;

#[path = "delegation_parking.rs"]
pub mod delegation_parking;

pub use self::delegation_parking::{
    DelegationParking, DelegationWaitPolicy, ParentParkingState, ParkingSnapshot, TerminalBatch,
    TerminalOutcomeKey,
};

/// The model-facing delegation tool's name — Smith product policy.
pub const AGENT_TOOL_NAME: &str = "agent";

/// How a limit that stopped a child's task is named to models and users.
pub fn child_limit_label(limit: LimitKind) -> &'static str {
    match limit {
        LimitKind::ProviderAttempts => "provider attempt limit",
        LimitKind::ToolSteps => "tool-step limit",
        LimitKind::Time => "time limit",
        LimitKind::Output => "output limit",
    }
}

/// The wire name of the limit that stopped a child's latest task, such as
/// `output`, when its status records one.
pub fn child_status_limit(status: &ChildStatus) -> Option<&str> {
    let error = status
        .last_error
        .as_ref()
        .filter(|error| error.kind == ErrorKind::Limit)?;
    match error.metadata.get("limit")? {
        agent_runtime_core::metadata::MetaValue::Text(limit) => Some(limit),
        _ => None,
    }
}

/// Reviewed workspace wording exposed to clients through the runtime boundary.
pub use smith_tools::display::agent_workspace_display;

/// The limits a spawned child runs under: none. Smith deliberately spawns
/// children unbounded — the coordinator's concurrency cap is the only brake.
/// `ChildLimits::max_turns` is a required count in the shared runtime, so
/// "no limit" is expressed as the counter's full range.
pub const UNLIMITED_CHILD_LIMITS: ChildLimits = ChildLimits {
    max_turns: u32::MAX,
    max_tokens: None,
    deadline_ms: None,
};

/// The default cap on concurrently alive children per root session.
pub const DEFAULT_MAX_RUNNING_CHILDREN: usize = 4;

/// Smith's authoritative coverage for the shared runtime's
/// [`DELEGATION_PERMISSION`].
///
/// Mirrors [`LegacyApprovalAuthority`](agent_runtime_core::compat::LegacyApprovalAuthority):
/// it expresses no policy of its own beyond routing delegation operations
/// through the approval surface Smith already exposes for write, process, and
/// network effects.
#[derive(Debug)]
pub struct DelegationAuthority {
    id: SecurityCheckId,
    revision: SecurityCheckRevision,
    coverage: PermissionSet,
}

impl DelegationAuthority {
    /// The authority with its fixed coverage.
    pub fn new() -> Self {
        Self {
            id: SecurityCheckId::new("smith-delegation-authority"),
            revision: SecurityCheckRevision::new("v1"),
            coverage: PermissionSet::single(Permission::other(DELEGATION_PERMISSION.to_owned())),
        }
    }

    /// The fixed coverage, for the registration call site.
    pub fn coverage(&self) -> &PermissionSet {
        &self.coverage
    }
}

impl Default for DelegationAuthority {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SecurityCheck for DelegationAuthority {
    fn id(&self) -> &SecurityCheckId {
        &self.id
    }

    fn revision(&self) -> &SecurityCheckRevision {
        &self.revision
    }

    fn declared_coverage(&self) -> Option<PermissionSet> {
        Some(self.coverage.clone())
    }

    async fn evaluate(
        &self,
        request: &AuthorizationRequest,
        _cancel: &Cancellation,
    ) -> SecurityCheckOutcome {
        let applies = request
            .requested
            .iter()
            .any(|permission| self.coverage.contains(permission));
        if applies {
            SecurityCheckOutcome::RequireApproval {
                constraints: GrantConstraints::unconstrained(),
            }
        } else {
            SecurityCheckOutcome::NotApplicable
        }
    }
}

/// Builds child runtimes through the parent's own resolved policy.
///
/// Captured at parent composition time by the factory, so a child is always a
/// narrowing of the run the user configured: same provider instance, same
/// model profile, same context policy and loop limits, same approval surface
/// and clock. The coordinator applies the spec's tool-view scope and strips
/// the [`AGENT_TOOL_NAME`] tool after this returns.
#[derive(Debug)]
pub struct SmithChildFactory {
    pub(crate) switches: Arc<ChildSwitches>,
    pub(crate) secrets: smith_host::secrets::SecretFilter,
    pub(crate) default_route: SmithChildRoute,
    pub(crate) profile_routes: BTreeMap<String, SmithChildRoute>,
    /// The parent session's limits, which every child inherits.
    pub(crate) capability_limits: crate::capability_limits::CapabilityLimits,
    pub(crate) return_questions: bool,
    pub(crate) approval: Arc<dyn ApprovalPolicy>,
    pub(crate) workspace: Arc<dyn Workspace>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) artifact_store: Option<Arc<dyn ArtifactStore>>,
    pub(crate) artifact_catalog: Option<Arc<dyn crate::artifact::ArtifactCatalog>>,
    pub(crate) session_store: Option<Arc<dyn SessionStore>>,
    pub(crate) checkpoint_store: Option<Arc<dyn CheckpointStore>>,
    pub(crate) skills: Vec<Arc<dyn Ability>>,
    pub(crate) memory: Option<MemoryContributor>,
    pub(crate) semantic_summary: Option<ChildSummaries>,
    pub(crate) scrubbed_env_vars: Arc<[String]>,
}

#[derive(Debug, Clone)]
pub(crate) struct ChildSummaries {
    pub(crate) automatic: Arc<SemanticSummaryCoordinator>,
    pub(crate) cli: Arc<SemanticSummaryCoordinator>,
}

/// One fully preflighted provider/model/profile route available to children.
#[derive(Debug, Clone)]
pub struct SmithChildRoute {
    pub(crate) hosted_tools: Vec<agent_runtime_core::provider::HostedTool>,
    pub(crate) web_diagnostic: Option<String>,
    pub(crate) read_only_network_modules: Vec<String>,
    pub(crate) web_search_session: Arc<crate::factory::WebSearchSession>,
    pub(crate) modules: smith_module::ModuleComposition,
    pub(crate) module_context: smith_module::ModuleContext,
    pub(crate) plugins: Option<crate::factory::PluginProfile>,
    pub(crate) provider: Arc<dyn Provider>,
    pub(crate) provider_name: String,
    pub(crate) provider_kind: String,
    pub(crate) cache_endpoint_identity: Option<CacheEndpointIdentity>,
    pub(crate) model: ModelId,
    pub(crate) model_profile: ResolvedModelProfile,
    pub(crate) context_policy: ContextPolicy,
    pub(crate) tool_output_context: crate::tool_output::ToolOutputContextPolicy,
    pub(crate) loop_config: LoopConfig,
    pub(crate) prompt_contributor: SmithPromptContributor,
    pub(crate) agent_profile_name: String,
    pub(crate) agent_profile_revision: String,
    pub(crate) agent_profile_posture: AgentPosture,
    /// Whether this route's agent-profile posture is read-only
    /// (`agent_profile_posture.is_read_only()`). A child can reach
    /// write-capable tools only when this is `false` *and* its spawn asked
    /// for a full tool scope and a non-read-only workspace policy — see
    /// [`SmithChildFactory::child_builder`].
    pub(crate) read_only: bool,
    /// The child profile's own capability limits, applied with the parent's.
    pub(crate) capabilities: smith_config::resolve::ResolvedCapabilityLimits,
    /// What executes this route's turns: the provider above, or the installed
    /// agent the profile's model id named.
    pub(crate) execution: TurnExecution,
    pub(crate) audio_input: Arc<smith_tools::VideoAudioInput>,
    /// The profile's ordered model alternatives for provider-executed turns.
    /// Quota reaches these only after eligible logins on this model.
    pub(crate) model_fallbacks: Vec<agent_runtime::runtime::ModelRoute>,
    /// The chain's default first-response budget.
    pub(crate) first_response_timeout_ms: Option<u64>,
    /// Retry-delay observers for the alternatives' providers.
    pub(crate) fallback_observers: Vec<Arc<dyn agent_runtime_core::observer::EventObserver>>,
}

/// Opaque Smith host route persisted in the existing child model-selection slot.
pub fn profile_route_key(name: &str, revision: &str) -> String {
    let short_revision = revision.get(..16).unwrap_or(revision);
    format!("smith-profile:{name}@{short_revision}")
}

impl SmithChildFactory {
    /// The route a recorded key names: the exact profile revision, or else the
    /// profile's current route. A child recorded under an older revision then
    /// still has a policy to compare, so its parent resumes and the child is
    /// reported as changed rather than the whole session failing.
    fn profile_route(&self, route_key: &str) -> Option<&SmithChildRoute> {
        self.profile_routes.get(route_key).or_else(|| {
            let (name, _) = route_key.strip_prefix("smith-profile:")?.rsplit_once('@')?;
            self.profile_routes
                .values()
                .find(|route| route.agent_profile_name == name)
        })
    }

    fn route_for(&self, selection: &ChildModelSelection) -> Result<&SmithChildRoute, RuntimeError> {
        match selection {
            ChildModelSelection::Inherit => Ok(&self.default_route),
            ChildModelSelection::Explicit { provider, model } => {
                if let Some(route_key) = provider
                    && let Some(route) = self.profile_route(route_key)
                {
                    if model == &route.model {
                        return Ok(route);
                    }
                    return Err(RuntimeError::config(format!(
                        "child profile route `{route_key}` resolves model `{}` rather than `{model}`",
                        route.model
                    )));
                }
                let same_provider = provider
                    .as_ref()
                    .is_none_or(|name| name == &self.default_route.provider_name);
                if same_provider && model == &self.default_route.model {
                    Ok(&self.default_route)
                } else {
                    Err(RuntimeError::config(
                        "the requested child provider/model has no preflighted agent-profile route",
                    ))
                }
            }
        }
    }
}

impl ChildRuntimeFactory for SmithChildFactory {
    fn artifact_store(&self) -> Option<Arc<dyn ArtifactStore>> {
        self.artifact_store.clone()
    }

    fn session_store(&self) -> Option<Arc<dyn SessionStore>> {
        self.session_store.clone()
    }

    fn checkpoint_store(&self) -> Option<Arc<dyn CheckpointStore>> {
        self.checkpoint_store.clone()
    }

    fn policy_fingerprint(&self, spec: &DurableChildSpec) -> Result<Fingerprint, RuntimeError> {
        let route = match self.route_for(&spec.model) {
            Ok(route) => route,
            // A child this configuration can no longer route was recorded under
            // a policy that is gone. That policy has changed, which Runtime
            // reports on the child; failing here would refuse the parent.
            Err(error) => {
                return Ok(Fingerprint::of(
                    format!("smith-child-route-unavailable\0{}", error.message).into_bytes(),
                ));
            }
        };
        let prompt_revisions = route
            .prompt_contributor
            .fragments()
            .iter()
            .map(|fragment| format!("{}@{}", fragment.id, fragment.revision))
            .collect::<Vec<_>>();
        let skill_names = self
            .skills
            .iter()
            .map(|ability| ability.name().to_owned())
            .collect::<Vec<_>>();
        let encoded = serde_json::to_vec(&json!({
            "schema_version": 1,
            "spec": spec,
            "provider_name": route.provider_name,
            "provider_kind": route.provider_kind,
            "model": route.model,
            "model_profile": route.model_profile,
            "agent_profile_name": route.agent_profile_name,
            "agent_profile_revision": route.agent_profile_revision,
            "agent_profile_placement": "child",
            "agent_profile_posture": route.agent_profile_posture.as_str(),
            "context_policy_revision": route.context_policy.revision,
            // The request sizer is deliberately absent: its revision moves with
            // estimate formulas, and an interrupted child must stay resumable
            // across upgrades that only change estimates.
            "prompt_revisions": prompt_revisions,
            "skill_names": skill_names,
            "workspace_root": self.workspace.root(),
            "read_only": route.read_only,
            "read_only_network_modules": route.read_only_network_modules,
            "hosted_tools": route.hosted_tools,
            "web_allow_private_networks": route.module_context.web.as_ref().map(|web| web.allow_private_networks),
            "web_searxng_url": route.module_context.web.as_ref().and_then(|web| match web.search.as_ref() {
                Some(smith_module::SearchBackendConfig::SearXng { url }) => url.as_ref(),
                _ => None,
            }),
            "web_search_backend": route.module_context.web.as_ref().and_then(|web| web.search.as_ref()).map(|backend| match backend {
                smith_module::SearchBackendConfig::Disabled => "disabled",
                smith_module::SearchBackendConfig::DuckDuckGo => "duckduckgo",
                smith_module::SearchBackendConfig::Brave { .. } => "brave",
                smith_module::SearchBackendConfig::Tavily { .. } => "tavily",
                smith_module::SearchBackendConfig::SearXng { .. } => "searxng",
            }),
            "execution": route.execution.label(),
            "modules": route.modules.enabled,
            "module_revisions": route.modules.compiled.iter()
                .filter(|module| route.modules.enabled.contains(module.module.id()))
                .map(|module| (module.module.id(), module.module.revision()))
                .collect::<Vec<_>>(),
            "module_settings": format!("{:?}", route.modules.settings),
            "plugin_revisions": route.plugins.as_ref().map(|plugins| plugins.modules.iter().map(|module| (module.id.as_str(), module.revision.as_str())).collect::<Vec<_>>()),
        }))
        .map_err(|error| {
            RuntimeError::new(
                ErrorKind::Serialization,
                format!("Smith child policy could not be fingerprinted: {error}"),
            )
        })?;
        Ok(Fingerprint::of(encoded))
    }

    fn child_builder(&self, spec: &ChildSpec) -> Result<RuntimeBuilder, RuntimeError> {
        let route = self.route_for(&spec.model)?;

        let workspace: Arc<dyn Workspace> = match &spec.workspace {
            WorkspacePolicy::SharedProject | WorkspacePolicy::ReadOnlyView => {
                self.workspace.clone()
            }
            WorkspacePolicy::ExplicitDirectory { path } => {
                Arc::new(ProjectWorkspace::new(path)?.with_host_access()?)
            }
            WorkspacePolicy::IsolatedWorktree => {
                return Err(RuntimeError::new(
                    ErrorKind::Config,
                    "isolated-worktree children are not available yet; use a shared, \
                     read-only, or explicit-directory workspace policy",
                ));
            }
        };

        let mut loop_config = route.loop_config.clone();
        loop_config.model = route.model.clone();
        let tool_authority = Arc::new(SmithToolAuthority::new(workspace.root()));
        let tool_coverage = tool_authority.coverage().clone();

        // A child reaches write-capable tools only when three things hold at
        // once: its resolved route's agent-profile posture is not read-only,
        // its spawn declared a full tool scope, and its spawn's workspace
        // policy is not the read-only view. The workspace key is not
        // optional. Just above, `WorkspacePolicy::ReadOnlyView` is mapped to
        // this same shared `self.workspace` handle as
        // `WorkspacePolicy::SharedProject` — there is no separate read-only
        // wrapper, so within this factory nothing about the workspace object
        // itself refuses a write. The tool set chosen here is what actually
        // enforces "read-only" for that policy. `WorkspacePolicy::ReadOnlyView`
        // is also what `AgentTool` defaults an absent `workspace` argument to,
        // so without this third key a build-posture spawn that asked for
        // `tools: "all"` but named no workspace would silently receive
        // write-capable tools against the shared project.
        let write_capable = !route.read_only
            && spec.tools == ToolViewScope::All
            && !matches!(spec.workspace, WorkspacePolicy::ReadOnlyView);
        let mut module_context = route.module_context.clone();
        module_context.posture = if write_capable {
            smith_module::ModulePosture::ReadWrite
        } else {
            smith_module::ModulePosture::ReadOnly
        };
        module_context.is_child_session = true;
        let module_model = Arc::new(crate::module_model::ModuleModelService::new(
            route.execution.clone(),
            route.provider.clone(),
            route.model.clone(),
            ContextBudget::from_limits(&route.model_profile.limits, &route.context_policy)
                .input_budget,
        ));
        module_context.model = Some(module_model.clone());
        module_context.workspace_root = Some(std::path::PathBuf::from(workspace.root()));
        let mut modules = route.modules.clone();
        if let Some(plugins) = &route.plugins {
            modules
                .compiled
                .extend(plugins.wasm_modules.compiled.clone());
            modules.known.extend(plugins.wasm_modules.known.clone());
            modules.enabled.extend(plugins.wasm_modules.enabled.clone());
        }
        let mut module_plan = smith_module::mount_modules(&modules, &module_context);
        crate::factory::modules::report_web_diagnostic(
            &mut module_plan,
            route.web_diagnostic.as_deref(),
        );
        crate::factory::modules::apply_sandbox_authority(&mut module_plan);
        crate::factory::modules::enforce_posture(
            &mut module_plan,
            module_context.posture,
            &route.read_only_network_modules,
        );
        crate::factory::modules::reject_sandbox_pipeline_ordering(&mut module_plan);
        let image_limits = crate::factory::image_limits_for_provider_kind(&route.provider_kind);
        let audio_input = route.audio_input.clone();
        let mut options = smith_tools::BuiltInToolOptions::new(
            smith_tools::background::unavailable(),
            image_limits,
        )
        .with_audio_input(audio_input)
        .with_secrets(self.secrets.clone())
        .with_scrubbed_env_vars(Arc::clone(&self.scrubbed_env_vars));
        options.inline_bytes = Some(route.tool_output_context.inline_bytes as usize);
        let mut tools = if write_capable {
            smith_tools::all_with_options(options)
        } else {
            smith_tools::read_only_with_options(options)
        };
        let plugin_tools = route
            .plugins
            .as_ref()
            .map_or_else(Vec::new, |plugins| plugins.tools());
        let plugin_names = plugin_tools
            .iter()
            .map(|tool| tool.spec().name)
            .collect::<std::collections::BTreeSet<_>>();
        crate::factory::modules::reject_sandbox_tool_names(
            &mut module_plan,
            tools
                .iter()
                .chain(&plugin_tools)
                .map(|tool| tool.spec().name)
                .collect(),
        );
        for contribution in module_plan
            .mounted
            .iter()
            .flat_map(|module| &module.contributions)
        {
            if let smith_module::ModuleContribution::Tool(tool) = contribution {
                tools.push(tool.clone());
            }
        }
        // The same rule a read-only root applies to remote tools: a plugin
        // tool that reaches the network is not a read here.
        tools.extend(plugin_tools.into_iter().filter(|tool| {
            write_capable || crate::factory::capabilities::read_only_extension(tool.spec())
        }));
        if self.return_questions {
            tools.push(Arc::new(crate::questionnaire::SmithQuestionnaireTool));
        }
        tools.push(Arc::new(WriteTodosTool::new()));
        if let Some(store) = self.artifact_store.clone() {
            tools.extend(
                route
                    .tool_output_context
                    // A child never delegates, so it has no children to name.
                    .artifact_tools(store, self.artifact_catalog.clone(), None),
            );
        }
        let todo_component = Arc::new(TodoComponent::public());
        let sandbox_names = module_plan
            .mounted
            .iter()
            .filter(|module| {
                matches!(
                    module.descriptor.origin,
                    smith_module::ModuleOrigin::Sandboxed { .. }
                )
            })
            .flat_map(|module| {
                module
                    .contributions
                    .iter()
                    .filter_map(|contribution| match contribution {
                        smith_module::ModuleContribution::Tool(tool) => Some(tool.spec().name),
                        _ => None,
                    })
            })
            .collect::<std::collections::BTreeSet<_>>();
        let abilities = seal_tool_abilities(tools.iter().cloned().map(|tool| {
            let source = if sandbox_names.contains(&tool.spec().name) {
                RegistrySource::Host
            } else if plugin_names.contains(&tool.spec().name) {
                RegistrySource::Provider
            } else {
                RegistrySource::BuiltIn
            };
            (tool, source)
        }))
        .map_err(|error| RuntimeError::conflict(error.to_string()))?;
        let scope_inputs = ScopeInputs::new().with_identity(
            ScopeIdentity::new()
                .with_workspace(workspace.root())
                .with_agent("child"),
        );
        // Everything above already applied the read-only posture to a child
        // that may not write, so Runtime's read-only view keeps all of it that
        // cannot write rather than only filesystem reads.
        let read_only_names = (!write_capable).then(|| {
            tools
                .iter()
                .map(|tool| tool.spec().name)
                .collect::<Vec<_>>()
        });
        let child_limits = self.capability_limits.for_child(&route.capabilities);
        let scope_inputs = child_limits.apply(scope_inputs)?;
        let activatable = crate::capability_limits::activatable_tools(
            &tools,
            &abilities,
            &child_limits,
            self.return_questions,
        );
        let activation_budget = ActivationBudget::new(
            ContextBudget::from_limits(&route.model_profile.limits, &route.context_policy)
                .capability_budget,
            8,
        );

        // A profile that names an installed agent runs its child turns on
        // that agent. The route's provider stays exactly where it is -- it
        // supplies model identity and the limits planned against above -- and
        // is simply never called to produce a turn.
        let external_agent = match &route.execution {
            TurnExecution::Provider => None,
            TurnExecution::InstalledAgent(plan) => Some(plan.backend_with_instructions(
                std::path::PathBuf::from(workspace.root()),
                // The CLI runs its own tools under its own permission policy,
                // outside everything the three keys above decided. A child
                // that was not granted write-capable tools does not get them
                // back through the agent it happens to run on.
                write_capable,
                Some(crate::prompt::CHILD_REPORT),
            )),
            TurnExecution::MissingProgram { kind, program, .. } => {
                return Err(RuntimeError::new(
                    ErrorKind::Config,
                    format!(
                        "child profile `{}` runs turns on the installed agent `{kind}`, but \
                         `{program}` is not on PATH; install it, or declare \
                         `[harness.{kind}]` with an absolute `executable`",
                        route.agent_profile_name
                    ),
                ));
            }
        };

        let hosted_tools =
            if write_capable || route.read_only_network_modules.iter().any(|id| id == "web") {
                route.hosted_tools.clone()
            } else {
                Vec::new()
            };
        let prompt_contributor =
            if crate::prompt::web_research_eligible(&tools, &hosted_tools, &child_limits) {
                route.prompt_contributor.with_web_research()
            } else {
                route.prompt_contributor.clone()
            };
        let mut builder = RuntimeBuilder::new(route.model.clone())
            .request_sizer(Arc::new(
                crate::image_sizing::SmithRequestSizer::for_provider_and_model(
                    &route.provider_kind,
                    route.model.as_str(),
                ),
            ))
            .provider(route.provider.clone())
            .observer(route.web_search_session.clone())
            .provider_name(route.provider_name.clone())
            .model_profile(route.model_profile.clone())
            .loop_config(loop_config)
            .hosted_tools(hosted_tools)
            .context_policy(route.context_policy.clone())
            .cache_capability(
                route
                    .cache_endpoint_identity
                    .as_ref()
                    .and_then(|_| route.provider.capabilities(&route.model))
                    .map(|capabilities| {
                        agent_runtime::context::ProviderCacheCapability::from_contract(
                            RegistryRevision::new(CACHE_CAPABILITY_REVISION),
                            route.provider_name.clone(),
                            capabilities.cache_contract(),
                        )
                    })
                    .unwrap_or_else(|| {
                        agent_runtime::context::ProviderCacheCapability::none(
                            RegistryRevision::new(CACHE_CAPABILITY_REVISION),
                            route.provider_name.clone(),
                        )
                    }),
            )
            .security_check(
                tool_authority,
                SecurityCheckMode::Authoritative,
                tool_coverage,
                ActionClass::new("smith-built-in-tools"),
            )
            .approval(self.approval.clone())
            .workspace(workspace)
            .tools(tools)
            .tool_output_processor(Arc::new(crate::secrets::FilterOutput(self.secrets.clone())))
            .live_ability_routing()
            .pinned_abilities(crate::capability_limits::pinned_core(&abilities))
            .scope_inputs(scope_inputs)
            .capability_resolver(Arc::new(CapabilityResolver::new()))
            .activation_policy(Arc::new(FailClosedPolicy))
            // ReturnToParent uses the coordinator, not the root UI broker.
            // Do not advertise questions for a headless parent.
            .activation_context(crate::abilities::activation_context(self.return_questions))
            .activation_budget(activation_budget)
            .context_contributor(Arc::new(prompt_contributor))
            .context_contributor(todo_component.clone())
            .tool_output_processor(todo_component.clone())
            .turn_commit_hook(todo_component)
            .clock(self.clock.clone());
        if let Some(names) = read_only_names {
            builder = builder.read_only_tool_names(names);
        }
        let cli = external_agent.is_some();
        if let Some(backend) = external_agent {
            builder = builder
                .external_agent(backend)
                .external_excluded_tools(crate::cli_bridge::excluded_tool_names());
        } else if !route.model_fallbacks.is_empty() {
            builder = builder.model_fallbacks(
                route.model_fallbacks.clone(),
                route.first_response_timeout_ms,
            );
            builder = builder
                .observer(self.switches.clone())
                .observer(route.audio_input.clone());
            for observer in &route.fallback_observers {
                builder = builder.observer(observer.clone());
            }
        }
        if let Some(identity) = route.cache_endpoint_identity.as_ref() {
            builder = builder.cache_endpoint_identity(identity.clone());
        }
        if let Some(contributor) = self.memory.clone() {
            builder = builder.context_contributor(Arc::new(contributor));
        }
        if let Some(index) = activatable {
            builder = builder.context_contributor(Arc::new(index));
        }
        if let Some(coordinator) = self.semantic_summary.clone() {
            builder = builder.semantic_summary(if cli {
                coordinator.cli
            } else {
                coordinator.automatic
            });
        }
        if let Some(store) = self.artifact_store.clone() {
            builder = builder
                .tool_output_processor(Arc::new(route.tool_output_context.offloader(store)?));
        }
        if let Some(store) = self.session_store.clone() {
            builder = builder.session_store(module_model.accounting_store(store));
        }
        if let Some(store) = self.checkpoint_store.clone() {
            builder = builder.checkpoint_store(store);
        }
        for descriptor in abilities.descriptors() {
            builder = builder.tool_ability_descriptor(descriptor);
        }
        let mut skills = self.skills.clone();
        if let Some(plugins) = &route.plugins {
            skills.retain(|skill| !skill.name().contains(':'));
            skills.extend(plugins.skills.resolve()?.abilities().iter().cloned());
        }
        for skill in skills {
            builder = builder.ability(skill);
        }
        let mut builder = crate::factory::modules::apply(builder, &module_plan, &child_limits)
            .turn_commit_hook(module_model);
        if let Some(filter) =
            crate::factory::modules::sandbox_health_filter(&modules, &module_plan, true)
        {
            builder = builder.tool_view_resolver(filter);
        }
        Ok(builder)
    }
}

/// The delegation surface a built Smith runtime carries until its session
/// exists: the child factory and the slot the coordinator is installed into.
#[derive(Debug, Clone)]
pub struct SmithDelegation {
    pub(crate) factory: Arc<SmithChildFactory>,
    pub(crate) slot: Arc<OnceLock<DelegationCoordinator>>,
    pub(crate) wait_timers: Arc<AgentWaitTimers>,
}

// The root event stream does not carry a child's provider events. Mirror
// switches separately so they are visible without opening the child transcript
// and never change the root model or its usage accounting.
#[derive(Debug, Default)]
pub(crate) struct ChildSwitches {
    events: std::sync::Mutex<Vec<crate::client::SmithEventKind>>,
    ready: tokio::sync::Notify,
}

impl agent_runtime_core::observer::EventObserver for ChildSwitches {
    fn observe(&self, event: &agent_runtime_core::event::EventEnvelope) {
        if matches!(event.payload, RuntimeEvent::ModelFallback { .. }) {
            self.events
                .lock()
                .expect("child switches")
                .push(crate::client::SmithEvent::project_or_unknown(event).payload);
            self.ready.notify_one();
        }
    }
}

impl SmithDelegation {
    /// Pending child model changes for the parent display, once each.
    pub fn take_model_switches(&self) -> Vec<crate::client::SmithEventKind> {
        std::mem::take(&mut self.factory.switches.events.lock().expect("child switches"))
    }

    /// Wake the headless writer while a child waits on a fallback.
    pub async fn switches_ready(&self) {
        self.factory.switches.ready.notified().await;
    }

    /// Process-local wait timers shared with the model-facing agent tool.
    pub fn wait_timers(&self) -> &Arc<AgentWaitTimers> {
        &self.wait_timers
    }

    /// The coordinator, once [`wire_delegation`] has run.
    pub fn coordinator(&self) -> Option<&DelegationCoordinator> {
        self.slot.get()
    }
}

/// Installs the delegation coordinator for a freshly started root session and
/// starts bounded child-completion admission with the standard wait policy.
pub async fn wire_delegation(
    session: &SessionHandle,
    delegation: &SmithDelegation,
) -> Result<DelegationLifecycle, RuntimeError> {
    wire_delegation_with_wait_policy(session, delegation, DelegationWaitPolicy::default()).await
}

/// Installs delegation with a resolved host wait policy.
///
/// Smith owns the model-facing timer; direct coordinator waits retain the
/// runtime's maximum and may still be narrowed by the host policy.
pub async fn wire_delegation_with_wait_policy(
    session: &SessionHandle,
    delegation: &SmithDelegation,
    wait_policy: DelegationWaitPolicy,
) -> Result<DelegationLifecycle, RuntimeError> {
    let runtime_wait_max = DelegationConfig::default().wait_max;
    let coordinator = DelegationCoordinator::new(
        session,
        delegation.factory.clone(),
        DelegationConfig {
            limits: DelegationLimits {
                max_running_children: DEFAULT_MAX_RUNNING_CHILDREN,
                ..DelegationLimits::default()
            },
            delegation_tool_names: vec![AGENT_TOOL_NAME.to_owned()],
            wait_default: wait_policy.default_timeout().min(runtime_wait_max),
            wait_max: wait_policy.max_timeout().min(runtime_wait_max),
            // Delivery and `agent wait` excerpt a long reply at the 4 KiB
            // report cut-off; only an explicit `agent result` opts into the
            // larger output ceiling.
            delivery_inline_bytes: (delegation
                .factory
                .default_route
                .tool_output_context
                .child_reply_inline_bytes() as usize)
                .clamp(1, MAX_CHILD_DELIVERY_INLINE_BYTES),
            deliver_during_turn: true,
            ..DelegationConfig::default()
        },
    )?;
    coordinator.recover().await?;
    delegation
        .slot
        .set(coordinator.clone())
        .map_err(|_| RuntimeError::new(ErrorKind::Conflict, "delegation is already wired"))?;

    Ok(start_delegation_lifecycle_tasks(
        session,
        coordinator,
        delegation.wait_timers.clone(),
    ))
}

mod follow_up;
mod lifecycle;
mod progress;
mod tool;
mod transcript;
mod wait_timers;

pub use follow_up::FollowUpDelivery;
pub use wait_timers::{AgentWaitTimers, ChildWaitMonitor};

pub(crate) use lifecycle::DelegationParkingMonitor;
use lifecycle::start_delegation_lifecycle_tasks;
pub use lifecycle::{DelegationLifecycle, next_admission_retry_delay};
pub use tool::{AgentTool, AgentToolProfile};
pub use transcript::{
    ChildTranscriptEntry, ChildTranscriptPage, ChildTranscriptReader,
    project_child_transcript_history,
};

impl crate::tool_output::ChildDirectory for OnceLock<DelegationCoordinator> {
    fn child_for_session(
        &self,
        session: &agent_runtime_core::ids::SessionId,
    ) -> Option<agent_runtime_core::ids::ChildId> {
        self.get()?
            .list()
            .into_iter()
            .find(|status| &status.session == session)
            .map(|status| status.child)
    }
}
