//! Shared fixtures for the process host integration tests.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_runtime::harness::{
    ContextContributor, HistoryProjector, ModelInterceptor, ToolOutputProcessor, ToolViewResolver,
    TurnCommitHook,
};
use agent_runtime_core::cancel::Cancellation;
use agent_runtime_core::clock::{Clock, Deadline, SystemClock};
use agent_runtime_core::content::{ContentPart, Message, Role};
use agent_runtime_core::error::RuntimeError;
use agent_runtime_core::ids::{RequestId, SessionId, ToolCallId, TurnId};
use agent_runtime_core::observer::EventObserver;
use agent_runtime_core::tool::{InvocationContext, PreparedToolCall, Tool, ToolOutcome};
use agent_runtime_core::usage::{CounterKind, UsageDelta};
use agent_runtime_testkit::transport::ReplayTransport;
use agent_runtime_testkit::workspace::MemoryWorkspace;
use smith_module::{
    CommandInvocation, CommandOutcome, Module, ModuleCapability, ModuleContext, ModuleContribution,
    ModuleHealth, ModuleModel, ModuleModelFuture, ModuleModelInvocation, ModuleModelRequest,
    ModuleModelResponse, ModulePosture, ModuleWatcher, Mounted, PipelineComponent, SessionHistory,
    StatusSource,
};
use smith_process_host::{
    BrokerLimits, CapabilityGrant, ProcessDeadlines, ProcessModule, ProcessModuleConfig,
};

pub(crate) const SESSION: &str = "session-1";
pub(crate) const TURN: &str = "turn-1";

pub(crate) fn mock_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_smith-ext-mock"))
}

pub(crate) fn session() -> SessionId {
    SessionId::new(SESSION)
}

pub(crate) fn turn() -> TurnId {
    TurnId::new(TURN)
}

pub(crate) fn grant(capability: ModuleCapability, roots: &[&str]) -> CapabilityGrant {
    CapabilityGrant {
        capability,
        roots: roots.iter().map(|root| (*root).into()).collect(),
        hosts: Vec::new(),
        allow_http: false,
    }
}

/// Private directories below a canonical temp root (macOS temp dirs sit
/// behind the `/var` -> `/private/var` symlink).
pub(crate) struct Fixture {
    _root: tempfile::TempDir,
    pub(crate) workspace: PathBuf,
    pub(crate) host_state: PathBuf,
    pub(crate) data: PathBuf,
}

impl Fixture {
    pub(crate) fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        let workspace = base.join("workspace");
        let host_state = base.join("host-state");
        let data = base.join("data");
        for dir in [&workspace, &host_state, &data] {
            std::fs::create_dir_all(dir).unwrap();
        }
        Self {
            _root: root,
            workspace,
            host_state,
            data,
        }
    }

    pub(crate) fn config(
        &self,
        program: &Path,
        args: &[&str],
        grants: Vec<CapabilityGrant>,
    ) -> ProcessModuleConfig {
        ProcessModuleConfig {
            plugin_name: "mock".into(),
            module_id: "mock/ext".into(),
            program: program.to_path_buf(),
            args: args.iter().map(|arg| (*arg).into()).collect(),
            working_dir: None,
            env: BTreeMap::new(),
            scrubbed_env_vars: Vec::new(),
            watchdog_executable: None,
            requested_capabilities: grants.clone(),
            granted_capabilities: grants,
            host_state_dir: self.host_state.clone(),
            data_dir: self.data.clone(),
            limits: BrokerLimits::default(),
            session_health: Arc::new(ModuleHealth::default()),
            reserved_tool_names: BTreeSet::new(),
            launch_guard: None,
        }
    }

    pub(crate) fn mock(&self, scenario: &str, grants: Vec<CapabilityGrant>) -> ProcessModuleConfig {
        self.config(&mock_bin(), &[scenario], grants)
    }

    pub(crate) fn context(&self, services: Services) -> ModuleContext {
        ModuleContext {
            session_identity: Default::default(),
            feedback_redactor: None,
            recent_failures: None,
            settings: Default::default(),
            workspace_root: Some(self.workspace.clone()),
            user_dir: self.host_state.clone(),
            is_child_session: false,
            posture: ModulePosture::ReadWrite,
            transport: Arc::new(ReplayTransport::single(Vec::new())),
            http: None,
            model: services.model.map(|model| model as Arc<dyn ModuleModel>),
            image_binding: None,
            vision: None,
            vision_unset: true,
            image_capable_profiles: Vec::new(),
            web: None,
            main_model_accepts_images: false,
            session_history: services
                .history
                .map(|history| history as Arc<dyn SessionHistory>),
            semantic_summary_enabled: false,
            max_input_tokens: 32_768,
            built_in_tools: true,
        }
    }
}

#[derive(Default)]
pub(crate) struct Services {
    pub(crate) model: Option<Arc<FakeModel>>,
    pub(crate) history: Option<Arc<FakeHistory>>,
}

/// A tool-free model route that records every prompt.
#[derive(Debug, Default)]
pub(crate) struct FakeModel {
    pub(crate) prompts: Mutex<Vec<String>>,
    pub(crate) delay: Duration,
}

impl FakeModel {
    /// A model that answers only after `delay`.
    pub(crate) fn slow(delay: Duration) -> Self {
        Self {
            delay,
            ..Self::default()
        }
    }

    pub(crate) fn calls(&self) -> usize {
        self.prompts.lock().unwrap().len()
    }
}

impl ModuleModel for FakeModel {
    fn complete(
        &self,
        request: ModuleModelRequest,
        _invocation: ModuleModelInvocation,
    ) -> ModuleModelFuture<'_> {
        let prompt = request
            .messages
            .iter()
            .map(|(_, text)| text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        self.prompts.lock().unwrap().push(prompt);
        let delay = self.delay;
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            Ok(ModuleModelResponse {
                text: "fake answer".into(),
                finish_reason: "stop".into(),
                usage: UsageDelta::new().with(CounterKind::Output, 3),
            })
        })
    }
}

/// Canonical history of two messages.
#[derive(Debug)]
pub(crate) struct FakeHistory(pub(crate) Vec<Message>);

impl FakeHistory {
    pub(crate) fn conversation() -> Self {
        Self(vec![
            Message::user("hi there".to_owned()),
            Message {
                role: Role::Assistant,
                content: vec![ContentPart::text("hello")],
            },
        ])
    }
}

impl SessionHistory for FakeHistory {
    fn with_history(
        &self,
        _session: &SessionId,
        visitor: &mut dyn FnMut(&[Message]),
    ) -> Result<(), RuntimeError> {
        visitor(&self.0);
        Ok(())
    }
}

pub(crate) fn invocation() -> InvocationContext {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    InvocationContext {
        session: session(),
        turn: Some(turn()),
        call_id: ToolCallId::new("call-1"),
        request: RequestId::new("request-1"),
        workspace: Arc::new(MemoryWorkspace::new("/workspace")),
        clock: clock.clone(),
        cancel: Cancellation::new(),
        deadline: Deadline::after(clock.as_ref(), 60_000),
        output_limit: 100_000,
    }
}

pub(crate) fn fast() -> ProcessDeadlines {
    ProcessDeadlines {
        tool: Duration::from_secs(2),
        pipeline: Duration::from_millis(200),
        ..ProcessDeadlines::default()
    }
}

pub(crate) fn load(config: ProcessModuleConfig) -> Arc<ProcessModule> {
    ProcessModule::load_with(config, fast()).expect("mock extension loads")
}

/// The contributions of one successful mount.
pub(crate) struct Mount {
    pub(crate) contributions: Vec<ModuleContribution>,
    pub(crate) health: Arc<ModuleHealth>,
}

pub(crate) fn mount(module: &ProcessModule, context: &ModuleContext) -> Mount {
    match module.mount(context).expect("mount succeeds") {
        Mounted::TrackedContributions {
            contributions,
            health,
        } => Mount {
            contributions,
            health,
        },
        other => panic!("tracked contributions expected, got {other:?}"),
    }
}

impl Mount {
    pub(crate) fn tool(&self, name: &str) -> Arc<dyn Tool> {
        self.contributions
            .iter()
            .find_map(|contribution| match contribution {
                ModuleContribution::Tool(tool)
                    if tool.spec().name.ends_with(&format!("__{name}")) =>
                {
                    Some(tool.clone())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("tool {name}"))
    }

    pub(crate) fn tools(&self) -> Vec<String> {
        self.contributions
            .iter()
            .filter_map(|contribution| match contribution {
                ModuleContribution::Tool(tool) => Some(tool.spec().name),
                _ => None,
            })
            .collect()
    }

    pub(crate) async fn command(
        &self,
        name: &str,
        args: &str,
    ) -> Result<CommandOutcome, RuntimeError> {
        let handler = self
            .contributions
            .iter()
            .find_map(|contribution| match contribution {
                ModuleContribution::Command(command) if command.name == name => {
                    command.handler.clone()
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("command {name}"));
        handler
            .execute(CommandInvocation::new(session(), args, true).unwrap())
            .await
    }

    /// Switches the mock's pipeline behavior.
    pub(crate) async fn mode(&self, mode: &str) {
        assert_eq!(
            self.command("mode", mode).await.expect("mode command runs"),
            CommandOutcome::NoOp
        );
    }

    pub(crate) async fn message(&self, name: &str, args: &str) -> String {
        match self.command(name, args).await.expect("command runs") {
            CommandOutcome::Message { body, .. } => body,
            other => panic!("message expected, got {other:?}"),
        }
    }

    fn pipeline(&self) -> impl Iterator<Item = &PipelineComponent> {
        self.contributions
            .iter()
            .filter_map(|contribution| match contribution {
                ModuleContribution::Pipeline(component) => Some(component),
                _ => None,
            })
    }

    pub(crate) fn history_projector(&self) -> Arc<dyn HistoryProjector> {
        self.pipeline()
            .find_map(|component| match component {
                PipelineComponent::HistoryProjector(c) => Some(c.clone()),
                _ => None,
            })
            .unwrap()
    }

    pub(crate) fn context_contributor(&self) -> Arc<dyn ContextContributor> {
        self.pipeline()
            .find_map(|component| match component {
                PipelineComponent::ContextContributor(c) => Some(c.clone()),
                _ => None,
            })
            .unwrap()
    }

    pub(crate) fn tool_view(&self) -> Arc<dyn ToolViewResolver> {
        self.pipeline()
            .find_map(|component| match component {
                PipelineComponent::ToolViewResolver(c) => Some(c.clone()),
                _ => None,
            })
            .unwrap()
    }

    pub(crate) fn model_interceptor(&self) -> Arc<dyn ModelInterceptor> {
        self.pipeline()
            .find_map(|component| match component {
                PipelineComponent::ModelInterceptor(c) => Some(c.clone()),
                _ => None,
            })
            .unwrap()
    }

    pub(crate) fn tool_output(&self) -> Arc<dyn ToolOutputProcessor> {
        self.pipeline()
            .find_map(|component| match component {
                PipelineComponent::ToolOutputProcessor(c) => Some(c.clone()),
                _ => None,
            })
            .unwrap()
    }

    pub(crate) fn turn_commit(&self) -> Arc<dyn TurnCommitHook> {
        self.pipeline()
            .find_map(|component| match component {
                PipelineComponent::TurnCommitHook(c) => Some(c.clone()),
                _ => None,
            })
            .unwrap()
    }

    pub(crate) fn observer(&self) -> Arc<dyn EventObserver> {
        self.contributions
            .iter()
            .find_map(|contribution| match contribution {
                ModuleContribution::Observer { observer, .. } => Some(observer.clone()),
                _ => None,
            })
            .unwrap()
    }

    pub(crate) fn watcher(&self) -> Option<Arc<dyn ModuleWatcher>> {
        self.contributions
            .iter()
            .find_map(|contribution| match contribution {
                ModuleContribution::Watcher { source, .. } => Some(source.clone()),
                _ => None,
            })
    }

    pub(crate) fn status(&self) -> Arc<dyn StatusSource> {
        self.contributions
            .iter()
            .find_map(|contribution| match contribution {
                ModuleContribution::StatusItem { source, .. } => Some(source.clone()),
                _ => None,
            })
            .unwrap()
    }

    /// Waits for the cached status label to satisfy `predicate`.
    pub(crate) async fn status_label(&self, predicate: impl Fn(&str) -> bool) -> String {
        let status = self.status();
        for _ in 0..200 {
            if let Some(item) = status.current()
                && predicate(item.label())
            {
                return item.label().to_owned();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "status never matched; last = {:?}",
            status.current().map(|item| item.label().to_owned())
        );
    }
}

pub(crate) async fn call_tool(
    tool: &Arc<dyn Tool>,
    arguments: serde_json::Value,
) -> Result<ToolOutcome, RuntimeError> {
    let ctx = invocation();
    let prepared = PreparedToolCall::from_static_effects(
        ctx.call_id.clone(),
        &tool.spec(),
        arguments,
        "/workspace",
    );
    tool.invoke(prepared, &ctx).await
}

pub(crate) fn outcome_text(outcome: &ToolOutcome) -> String {
    serde_json::to_value(&outcome.content).unwrap()[0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[cfg(unix)]
pub(crate) fn alive(pid: u32) -> bool {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None).is_ok()
}

#[cfg(unix)]
pub(crate) async fn gone(pid: u32) -> bool {
    for _ in 0..400 {
        if !alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}
