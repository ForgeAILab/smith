//! Shared-contract adapters over one process instance.
//!
//! Tools and commands return their failures to the caller. Every pipeline
//! component fails open: on error, timeout, or crash it records the failure
//! and returns the neutral patch, so a broken extension never corrupts a turn.
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use agent_runtime::context::{
    CacheClass, ContextFragment, ContextLane, ContextPosition, FragmentContent, FragmentKind,
    FragmentSource,
};
use agent_runtime::harness::{
    BeforeProviderPatch, ComponentDescriptor, ContextContributor, ContextPatch, ContextView,
    HistoryProjection, HistoryProjector, HistoryView, ModelInterceptor, ModelRequestPatch,
    ModelView, ToolOutputPatch, ToolOutputProcessor, ToolOutputView, ToolViewContext,
    ToolViewPatch, ToolViewResolver, TurnCommitHook, TurnCommitPatch, TurnCommitView,
};
use agent_runtime_core::content::{ContentPart, Message};
use agent_runtime_core::error::RuntimeError;
use agent_runtime_core::event::EventEnvelope;
use agent_runtime_core::ids::SessionId;
use agent_runtime_core::observer::EventObserver;
use agent_runtime_core::provider::Sampling;
use agent_runtime_core::tool::{
    InvocationContext, PreparedToolCall, Tool, ToolContent, ToolOutcome, ToolSpec,
};
use agent_runtime_registry::{RegistryDomain, RegistryId, RegistryRevision};
use serde::Serialize;
use serde_json::{Value, json};
use smith_module::{
    CommandInvocation, CommandMessageState, CommandOutcome, ModuleCommandFuture,
    ModuleCommandHandler, ModuleContribution, ModuleNotice, ModulePollFuture, ModuleWatcher,
    PipelineComponent, SlashCommand, StatusItem, StatusSource,
};
use smith_runtime::client::{SmithEvent, SmithEventKind};
use tokio::sync::broadcast;

use crate::ProcessError;
use crate::host::project_messages;
use crate::instance::{Call, ProcessInstance};
use crate::module::{Phase, Plan};
use crate::protocol::{
    CommandRunParams, ContextResult, ContextViewParams, HistoryMessage, HistoryProjectParams,
    HistoryProjectResult, MAX_MESSAGE_BYTES, ModelInterceptParams, ModelInterceptResult,
    ToolCallParams, ToolOutputParams, ToolOutputResult, ToolViewParams, ToolViewResult,
    TurnCommitParams, UsageSummary, WatcherResult, WireCommandOutcome, WireMessageState,
    WireOutcome, WireToolCall, method,
};

/// Events buffered per observer before the oldest are dropped.
const OBSERVER_QUEUE: usize = 256;
/// How long one observer event may wait for the extension to read input.
const OBSERVER_SEND: Duration = Duration::from_secs(2);
/// Most notices one watcher poll may return.
const MAX_NOTICES: usize = 8;
/// Largest watcher notice, in bytes.
const MAX_NOTICE_BYTES: usize = 4096;
/// Most canonical messages projected into one pipeline view.
const MAX_VIEW_MESSAGES: usize = 256;
/// Most fragments one context contribution may return.
const MAX_FRAGMENTS: usize = 64;
/// Room left in a frame for the JSON-RPC envelope around a view.
const ENVELOPE_RESERVE: usize = 1024;

/// Builds the executable contributions for a validated plan.
pub(crate) fn contributions(
    instance: &Arc<ProcessInstance>,
    plan: Plan,
) -> Vec<ModuleContribution> {
    let namespace = instance.namespace().to_owned();
    let mut contributions = Vec::new();
    for (name, spec) in plan.tools {
        contributions.push(ModuleContribution::Tool(Arc::new(ProcessTool {
            instance: instance.clone(),
            name,
            spec,
        })));
    }
    for (name, description) in plan.commands {
        let handler = Arc::new(ProcessCommand {
            instance: instance.clone(),
            name: name.clone(),
        });
        contributions.push(ModuleContribution::Command(SlashCommand::executable(
            name,
            description,
            handler,
        )));
    }
    for (phase, id, descriptor) in plan.pipelines {
        let component = Arc::new(ProcessPipeline {
            instance: instance.clone(),
            id,
            descriptor,
        });
        contributions.push(ModuleContribution::Pipeline(match phase {
            Phase::History => PipelineComponent::HistoryProjector(component),
            Phase::Context => PipelineComponent::ContextContributor(component),
            Phase::ToolView => PipelineComponent::ToolViewResolver(component),
            Phase::Model => PipelineComponent::ModelInterceptor(component),
            Phase::ToolOutput => PipelineComponent::ToolOutputProcessor(component),
            Phase::TurnCommit => PipelineComponent::TurnCommitHook(component),
        }));
    }
    for name in plan.observers {
        let (sender, receiver) = broadcast::channel(OBSERVER_QUEUE);
        crate::runtime::io().spawn(forward_events(
            Arc::downgrade(instance),
            name.clone(),
            receiver,
        ));
        contributions.push(ModuleContribution::Observer {
            name: format!("{namespace}.{name}"),
            observer: Arc::new(ProcessObserver {
                _instance: instance.clone(),
                sender,
            }),
        });
    }
    for id in plan.watchers {
        contributions.push(ModuleContribution::Watcher {
            name: format!("{namespace}.{id}"),
            source: Arc::new(ProcessWatcher {
                instance: instance.clone(),
                id,
            }),
        });
    }
    for id in plan.statuses {
        contributions.push(ModuleContribution::StatusItem {
            name: format!("{namespace}.{id}"),
            source: Arc::new(CachedStatus {
                _instance: instance.clone(),
                cache: instance.status_cache(),
                id,
            }),
        });
    }
    contributions
}

fn encode<T: Serialize>(value: &T) -> Result<Value, ProcessError> {
    serde_json::to_value(value).map_err(|_| ProcessError::Malformed("unencodable host view".into()))
}

fn malformed(what: &str) -> impl FnOnce(serde_json::Error) -> ProcessError + '_ {
    move |_| ProcessError::Malformed(format!("invalid {what}"))
}

/// Extension outcomes may carry only inline text and images: artifact
/// references and tool-call parts are host-owned.
fn checked_outcome(
    outcome: ToolOutcome,
    payload_bytes: usize,
) -> Result<ToolOutcome, ProcessError> {
    match &outcome.content {
        ToolContent::Inline(parts) => {
            if parts
                .iter()
                .any(|part| !matches!(part, ContentPart::Text { .. } | ContentPart::Image { .. }))
            {
                return Err(ProcessError::Malformed(
                    "tool content may contain only text and images".into(),
                ));
            }
        }
        ToolContent::Artifact { .. } => {
            return Err(ProcessError::Malformed(
                "artifact references are host-owned".into(),
            ));
        }
    }
    let bytes = serde_json::to_vec(&outcome)
        .map_err(|_| ProcessError::Malformed("unencodable tool outcome".into()))?;
    if bytes.len() > payload_bytes.min(MAX_MESSAGE_BYTES) {
        return Err(ProcessError::Oversized("tool outcome".into()));
    }
    Ok(outcome)
}

struct CancelOnDrop(agent_runtime_core::cancel::Cancellation);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0
            .cancel(agent_runtime_core::cancel::CancelReason::Host(
                "module invocation ended".into(),
            ));
    }
}

#[derive(Debug)]
struct ProcessTool {
    instance: Arc<ProcessInstance>,
    name: String,
    spec: ToolSpec,
}

#[async_trait::async_trait]
impl Tool for ProcessTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    async fn invoke(
        &self,
        prepared: PreparedToolCall,
        ctx: &InvocationContext,
    ) -> Result<ToolOutcome, RuntimeError> {
        let params = encode(&ToolCallParams {
            id: self.name.clone(),
            session: ctx.session.to_string(),
            turn: ctx
                .turn
                .as_ref()
                .map_or_else(String::new, ToString::to_string),
            request: ctx.request.to_string(),
            call_id: ctx.call_id.to_string(),
            arguments_json: prepared.into_arguments().to_string(),
        })
        .map_err(|error| RuntimeError::tool(error.to_string()))?;
        // The brokered model call is cancelled with this invocation, and
        // retains provider-reported usage when it is.
        let mut invocation = ctx.clone();
        invocation.cancel = ctx.cancel.child();
        let _cancel = CancelOnDrop(invocation.cancel.clone());
        let mut call = Call::new(
            format!("tool {}", self.name),
            method::TOOL_CALL,
            params,
            self.instance.deadlines().tool,
            Some(ctx.session.clone()),
        );
        call.invocation = Some(invocation);
        call.tool_phase = true;
        let payload = self.instance.payload_bytes();
        let work = self.instance.invoke(call, |value| {
            let outcome = serde_json::from_value(value).map_err(malformed("ToolOutcome"))?;
            checked_outcome(outcome, payload)
        });
        let result = tokio::select! {
            result = work => result,
            () = ctx.cancel.cancelled() => Err(ProcessError::Cancelled),
        };
        match result {
            Ok(outcome) => Ok(outcome),
            Err(ProcessError::ModelRefused) => {
                Ok(ToolOutcome::error("module model request refused"))
            }
            Err(error) => Err(RuntimeError::tool(error.to_string())),
        }
    }
}

#[derive(Debug)]
struct ProcessCommand {
    instance: Arc<ProcessInstance>,
    name: String,
}

fn command_outcome(value: Value) -> Result<CommandOutcome, ProcessError> {
    let outcome = match serde_json::from_value(value).map_err(malformed("CommandOutcome"))? {
        WireCommandOutcome::Message { title, body, state } => CommandOutcome::Message {
            title,
            body,
            state: match state {
                WireMessageState::Info => CommandMessageState::Info,
                WireMessageState::Empty => CommandMessageState::Empty,
                WireMessageState::Error => CommandMessageState::Error,
            },
        },
        WireCommandOutcome::SubmitPrompt {
            text,
            display_label,
        } => CommandOutcome::SubmitPrompt {
            text,
            display_label,
        },
        WireCommandOutcome::NoOp => CommandOutcome::NoOp,
    };
    // Refused, never truncated.
    outcome.check_bounds().map_err(|error| match error {
        smith_module::CommandBoundsError::TooLarge { .. } => {
            ProcessError::Oversized(error.to_string())
        }
        smith_module::CommandBoundsError::Empty { .. } => {
            ProcessError::Malformed(error.to_string())
        }
    })?;
    Ok(outcome)
}

impl ModuleCommandHandler for ProcessCommand {
    fn execute(&self, invocation: CommandInvocation) -> ModuleCommandFuture<'_> {
        Box::pin(async move {
            invocation
                .check_bounds()
                .map_err(|error| RuntimeError::tool(error.to_string()))?;
            let session = invocation.session.clone();
            let params = encode(&CommandRunParams {
                name: self.name.clone(),
                session: session.to_string(),
                args: invocation.args,
                interactive: invocation.interactive,
            })
            .map_err(|error| RuntimeError::tool(error.to_string()))?;
            let call = Call::new(
                format!("command {}", self.name),
                method::COMMAND_RUN,
                params,
                self.instance.deadlines().command,
                Some(session),
            );
            self.instance
                .invoke(call, command_outcome)
                .await
                .map_err(|error| RuntimeError::tool(error.to_string()))
        })
    }
}

#[derive(Debug)]
struct ProcessPipeline {
    instance: Arc<ProcessInstance>,
    id: String,
    descriptor: ComponentDescriptor,
}

/// The newest canonical messages (at most 256) that fit one frame together
/// with the rest of the view, or `None` when not even the newest fits.
fn fitting_history(
    history: &[Message],
    encoded_len: impl Fn(&[HistoryMessage]) -> usize,
) -> Option<Vec<HistoryMessage>> {
    let limit = MAX_MESSAGE_BYTES - ENVELOPE_RESERVE;
    let start = history.len().saturating_sub(MAX_VIEW_MESSAGES);
    let projected = project_messages(&history[start..]);
    if encoded_len(&projected) <= limit {
        return Some(projected);
    }
    let last = projected.len().checked_sub(1)?;
    if encoded_len(&projected[last..]) > limit {
        return None;
    }
    let (mut low, mut high) = (1, last);
    while low < high {
        let middle = low + (high - low) / 2;
        if encoded_len(&projected[middle..]) <= limit {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    Some(projected[low..].to_vec())
}

fn json_len<T: Serialize>(value: &T) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
}

impl ProcessPipeline {
    fn label(&self, phase: &str) -> String {
        format!("{phase} {}", self.id)
    }

    async fn run<T>(
        &self,
        phase: &str,
        method: &'static str,
        params: Value,
        session: &SessionId,
        parse: impl FnOnce(Value) -> Result<T, ProcessError>,
    ) -> Option<T> {
        let call = Call::new(
            self.label(phase),
            method,
            params,
            self.instance.deadlines().pipeline,
            Some(session.clone()),
        );
        self.instance.invoke(call, parse).await.ok()
    }

    fn view_history(
        &self,
        history: &[Message],
        encoded: impl Fn(&[HistoryMessage]) -> usize,
    ) -> Option<Vec<HistoryMessage>> {
        // Without the session-history grant a component sees no history.
        if !self.instance.history_granted() {
            return Some(Vec::new());
        }
        fitting_history(history, encoded)
    }
}

fn fragment_kind(kind: &str, lane: &str) -> Option<(FragmentKind, ContextLane)> {
    Some(match (kind, lane) {
        ("system_instruction", "instructions") => {
            (FragmentKind::SystemInstruction, ContextLane::Instructions)
        }
        ("developer_instruction", "instructions") => (
            FragmentKind::DeveloperInstruction,
            ContextLane::Instructions,
        ),
        ("memory", "memory") => (FragmentKind::Memory, ContextLane::Memory),
        ("retrieval", "memory") => (FragmentKind::Retrieval, ContextLane::Memory),
        ("continuation", "tail_context") => (FragmentKind::Continuation, ContextLane::TailContext),
        _ => return None,
    })
}

fn fragments(result: ContextResult, namespace: &str) -> Result<Vec<ContextFragment>, ProcessError> {
    if result.fragments.len() > MAX_FRAGMENTS {
        return Err(ProcessError::Oversized("fragments".into()));
    }
    let mut ids = std::collections::BTreeSet::new();
    result
        .fragments
        .into_iter()
        .map(|fragment| {
            smith_ext_broker::identifier(&fragment.id)
                .map_err(|error| ProcessError::Malformed(format!("fragment id: {error}")))?;
            smith_ext_broker::revision(&fragment.revision)
                .map_err(|error| ProcessError::Malformed(format!("fragment revision: {error}")))?;
            if !ids.insert(fragment.id.clone()) {
                return Err(ProcessError::Malformed("duplicate fragment id".into()));
            }
            let (kind, lane) = fragment_kind(&fragment.kind, &fragment.lane)
                .ok_or_else(|| ProcessError::Malformed("protected fragment placement".into()))?;
            let cache_class = match fragment.cache_class.as_deref() {
                None | Some("stable") => CacheClass::Stable,
                Some("ephemeral") => CacheClass::Ephemeral,
                Some("no_cache") => CacheClass::NoCache,
                Some(_) => return Err(ProcessError::Malformed("unknown cache class".into())),
            };
            Ok(ContextFragment::new(
                format!("{namespace}.{}", fragment.id),
                kind,
                FragmentSource::Host,
                RegistryRevision::new(fragment.revision),
                FragmentContent::Text(fragment.text),
            )
            .with_position(ContextPosition::new(lane, fragment.sequence))
            .with_cache_class(cache_class))
        })
        .collect()
}

#[async_trait::async_trait]
impl HistoryProjector for ProcessPipeline {
    fn descriptor(&self) -> ComponentDescriptor {
        self.descriptor.clone()
    }

    async fn project(&self, view: &HistoryView) -> Result<HistoryProjection, RuntimeError> {
        if self.instance.disabled_for(&view.session) {
            return Ok(HistoryProjection::default());
        }
        let session = view.session.to_string();
        let turn = view.turn.to_string();
        let params = |messages: &[HistoryMessage]| {
            encode(&HistoryProjectParams {
                id: &self.id,
                session: &session,
                turn: &turn,
                messages,
            })
        };
        let Some(messages) = self.view_history(&view.history, |slice| {
            params(slice).map_or(usize::MAX, |value| json_len(&value))
        }) else {
            tracing::warn!("history view withheld from process extension: too large");
            return Ok(HistoryProjection::default());
        };
        let Ok(params) = params(&messages) else {
            return Ok(HistoryProjection::default());
        };
        let result = self
            .run(
                "history projector",
                method::HISTORY_PROJECT,
                params,
                &view.session,
                |value| {
                    serde_json::from_value::<HistoryProjectResult>(value)
                        .map_err(malformed("history projection"))
                },
            )
            .await;
        if result.is_some_and(|result| !result.unchanged) {
            // Canonical history is replaced only with host-owned summary
            // provenance, which no external extension can supply.
            self.instance.note_once(
                &format!("history.{}", self.id),
                "history projector returned replacement messages; external projectors cannot replace canonical history, so the unmodified history was used",
            );
        }
        Ok(HistoryProjection::default())
    }
}

#[async_trait::async_trait]
impl ContextContributor for ProcessPipeline {
    fn descriptor(&self) -> ComponentDescriptor {
        self.descriptor.clone()
    }

    async fn contribute(&self, view: &ContextView) -> Result<ContextPatch, RuntimeError> {
        if self.instance.disabled_for(&view.session) {
            return Ok(ContextPatch::default());
        }
        let session = view.session.to_string();
        let turn = view.turn.to_string();
        let activation = view.activation.as_str().to_owned();
        let params = |history: &[HistoryMessage]| {
            encode(&ContextViewParams {
                id: &self.id,
                session: &session,
                turn: &turn,
                history,
                activation: &activation,
                state: Value::Null,
            })
        };
        let Some(history) = self.view_history(&view.history, |slice| {
            params(slice).map_or(usize::MAX, |value| json_len(&value))
        }) else {
            tracing::warn!("context view withheld from process extension: too large");
            return Ok(ContextPatch::default());
        };
        let Ok(params) = params(&history) else {
            return Ok(ContextPatch::default());
        };
        let namespace = self.instance.namespace().to_owned();
        Ok(self
            .run(
                "context contributor",
                method::CONTRIBUTE_CONTEXT,
                params,
                &view.session,
                |value| {
                    let result =
                        serde_json::from_value(value).map_err(malformed("context patch"))?;
                    fragments(result, &namespace)
                },
            )
            .await
            .map(ContextPatch::new)
            .unwrap_or_default())
    }
}

#[async_trait::async_trait]
impl ToolViewResolver for ProcessPipeline {
    fn descriptor(&self) -> ComponentDescriptor {
        self.descriptor.clone()
    }

    async fn resolve(&self, view: &ToolViewContext) -> Result<ToolViewPatch, RuntimeError> {
        if self.instance.disabled_for(&view.session) {
            return Ok(ToolViewPatch::default());
        }
        let session = view.session.to_string();
        let params = ToolViewParams {
            id: &self.id,
            session: &session,
            // A tool view is session scoped; it has no turn.
            turn: "",
            available_tools: view
                .visible
                .iter()
                .filter(|id| id.domain == RegistryDomain::Tool)
                .map(|id| id.name.as_str())
                .collect(),
        };
        let Ok(params) = encode(&params) else {
            return Ok(ToolViewPatch::default());
        };
        let deny = self
            .run(
                "tool view resolver",
                method::RESOLVE_TOOL_VIEW,
                params,
                &view.session,
                |value| {
                    serde_json::from_value::<ToolViewResult>(value)
                        .map_err(malformed("tool view patch"))
                },
            )
            .await
            .map(|result| result.deny)
            .unwrap_or_default();
        // Narrowing only: denials are bounded, and the runtime never lets a
        // resolver re-add an id the posture or an earlier resolver removed.
        Ok(smith_module::narrow_tool_view_patch(ToolViewPatch {
            deny: deny
                .into_iter()
                .filter(|name| !name.is_empty() && name.len() <= 128)
                .map(RegistryId::tool)
                .collect(),
            routing_hints: Vec::new(),
        }))
    }
}

#[async_trait::async_trait]
impl ModelInterceptor for ProcessPipeline {
    fn descriptor(&self) -> ComponentDescriptor {
        self.descriptor.clone()
    }

    async fn before_model(&self, view: &ModelView) -> Result<ModelRequestPatch, RuntimeError> {
        if self.instance.disabled_for(&view.session) {
            return Ok(ModelRequestPatch::default());
        }
        let session = view.session.to_string();
        let turn = view.turn.to_string();
        let model = view.request.model.to_string();
        let params = ModelInterceptParams {
            id: &self.id,
            session: &session,
            turn: &turn,
            model: &model,
            temperature: view.request.sampling.temperature,
            max_output_tokens: view.request.max_output_tokens,
            stop_sequences: &view.request.stop,
        };
        let Ok(params) = encode(&params) else {
            return Ok(ModelRequestPatch::default());
        };
        let Some(result) = self
            .run(
                "model interceptor",
                method::INTERCEPT_MODEL,
                params,
                &view.session,
                |value| {
                    serde_json::from_value::<ModelInterceptResult>(value)
                        .map_err(malformed("model patch"))
                },
            )
            .await
        else {
            return Ok(ModelRequestPatch::default());
        };
        if result.stop_sequences.is_some() {
            self.instance.note_once(
                &format!("model.{}.stop", self.id),
                "model interceptor stop sequences are not patchable and were ignored",
            );
        }
        let patch = ModelRequestPatch {
            tool_choice: None,
            sampling: result.temperature.map(|temperature| Sampling {
                temperature: Some(temperature as f32),
                top_p: view.request.sampling.top_p,
            }),
            reasoning: None,
            max_output_tokens: result.max_output_tokens.map(Some),
        };
        // Only allowlisted, non-widening options survive.
        Ok(smith_module::narrow_model_patch(patch, &view.request))
    }
}

#[async_trait::async_trait]
impl ToolOutputProcessor for ProcessPipeline {
    fn descriptor(&self) -> ComponentDescriptor {
        self.descriptor.clone()
    }

    async fn process(
        &self,
        view: &ToolOutputView,
        outcome: ToolOutcome,
    ) -> Result<ToolOutputPatch, RuntimeError> {
        if self.instance.disabled_for(&view.session) {
            return Ok(ToolOutputPatch::outcome(outcome));
        }
        // Artifact-backed outcomes carry a session-private, host-owned
        // reference; they pass through untouched.
        let ToolContent::Inline(parts) = &outcome.content else {
            return Ok(ToolOutputPatch::outcome(outcome));
        };
        let session = view.session.to_string();
        let turn = view.turn.to_string();
        let request = view.request.to_string();
        let call_id = view.call.id.to_string();
        let params = ToolOutputParams {
            id: &self.id,
            session: &session,
            turn: &turn,
            request: &request,
            call: WireToolCall {
                id: &call_id,
                name: &view.call.name,
                arguments_json: view.call.arguments.to_string(),
            },
            outcome: WireOutcome {
                value: &outcome.value,
                content: parts,
                is_error: outcome.is_error,
            },
        };
        // Host-side view limits must not blame or disable a healthy extension.
        if json_len(&params) > MAX_MESSAGE_BYTES - ENVELOPE_RESERVE {
            tracing::warn!("tool output view withheld from process extension: too large");
            return Ok(ToolOutputPatch::outcome(outcome));
        }
        let Ok(params) = encode(&params) else {
            return Ok(ToolOutputPatch::outcome(outcome));
        };
        let payload = self.instance.payload_bytes();
        let original = outcome.clone();
        let processed = self
            .run(
                "tool output processor",
                method::PROCESS_TOOL_OUTPUT,
                params,
                &view.session,
                |value| {
                    let result: ToolOutputResult = serde_json::from_value(value)
                        .map_err(malformed("processed ToolOutcome"))?;
                    // Echoing the original back is always allowed.
                    if result.outcome == original {
                        Ok(result.outcome)
                    } else {
                        checked_outcome(result.outcome, payload)
                    }
                },
            )
            .await;
        Ok(ToolOutputPatch::outcome(processed.unwrap_or(outcome)))
    }
}

fn usage_summary(view: &TurnCommitView) -> UsageSummary {
    use agent_runtime_core::usage::CounterKind as K;
    let mut summary = UsageSummary {
        records: view.usage.len(),
        ..UsageSummary::default()
    };
    for record in view.usage.iter() {
        for (kind, value) in record.delta.iter() {
            let slot = match kind {
                K::InputUncached => &mut summary.input_uncached,
                K::InputCached => &mut summary.input_cached,
                K::CacheWrite => &mut summary.cache_write,
                K::Output => &mut summary.output,
                K::Reasoning => &mut summary.reasoning,
                K::WebSearchRequests => continue,
            };
            *slot = slot.saturating_add(value);
        }
    }
    summary
}

impl ProcessPipeline {
    async fn turn_commit(&self, view: &TurnCommitView, phase: &'static str) {
        if self.instance.disabled_for(&view.session) {
            return;
        }
        let session = view.session.to_string();
        let turn = view.turn.to_string();
        let Ok(params) = encode(&TurnCommitParams {
            id: &self.id,
            session: &session,
            turn: &turn,
            phase,
            usage: usage_summary(view),
        }) else {
            return;
        };
        // Read-only notification: the result is never applied.
        self.run(
            "turn commit hook",
            method::TURN_COMMIT,
            params,
            &view.session,
            |_| Ok(()),
        )
        .await;
    }
}

#[async_trait::async_trait]
impl TurnCommitHook for ProcessPipeline {
    fn descriptor(&self) -> ComponentDescriptor {
        self.descriptor.clone()
    }

    async fn before_provider(
        &self,
        view: &TurnCommitView,
    ) -> Result<BeforeProviderPatch, RuntimeError> {
        self.turn_commit(view, "before_provider").await;
        Ok(BeforeProviderPatch::continue_with(
            TurnCommitPatch::default(),
        ))
    }

    async fn after_commit(&self, view: &TurnCommitView) -> Result<TurnCommitPatch, RuntimeError> {
        self.turn_commit(view, "committed").await;
        Ok(TurnCommitPatch::default())
    }
}

/// Feeds the redaction-safe event projection to the extension without ever
/// blocking the runtime: `observe` only enqueues into a bounded ring that
/// drops the oldest events when the extension falls behind.
#[derive(Debug)]
struct ProcessObserver {
    _instance: Arc<ProcessInstance>,
    sender: broadcast::Sender<Arc<EventEnvelope>>,
}

impl EventObserver for ProcessObserver {
    fn observe(&self, event: &EventEnvelope) {
        // Fails only when the forwarder has stopped; never blocks.
        let _ = self.sender.send(Arc::new(event.clone()));
    }
}

/// The `SmithEvent` v1 projection emitted by `stream-json`, with raw tool
/// arguments, external tool details, and host metadata removed.
pub(crate) fn project_event(event: &EventEnvelope) -> Option<Value> {
    let mut projected = SmithEvent::project_or_unknown(event);
    match &mut projected.payload {
        SmithEventKind::ToolCallRequested { arguments, .. } => *arguments = None,
        SmithEventKind::ExternalToolInvoked { detail, .. }
        | SmithEventKind::ExternalToolCompleted { detail, .. } => *detail = Value::Null,
        _ => {}
    }
    projected.metadata = Default::default();
    serde_json::to_value(projected).ok()
}

async fn forward_events(
    instance: Weak<ProcessInstance>,
    name: String,
    mut receiver: broadcast::Receiver<Arc<EventEnvelope>>,
) {
    let mut lagged = 0u64;
    loop {
        let event = match receiver.recv().await {
            Ok(event) => event,
            Err(broadcast::error::RecvError::Lagged(count)) => {
                lagged = lagged.saturating_add(count);
                tracing::warn!(observer = %name, dropped = count, "process extension observer lagged; oldest events dropped");
                if let Some(instance) = instance.upgrade() {
                    instance.note_once(
                        &format!("observer.{name}"),
                        "observer fell behind; the oldest events were dropped",
                    );
                }
                continue;
            }
            Err(broadcast::error::RecvError::Closed) => return,
        };
        let connection = {
            let Some(instance) = instance.upgrade() else {
                return;
            };
            if instance.disabled_for(&event.session) {
                continue;
            }
            instance.live_connection()
        };
        let Some(connection) = connection else {
            continue;
        };
        let Some(projected) = project_event(&event) else {
            continue;
        };
        let params = json!({"name": name, "event": projected});
        if let Err(error) = connection
            .shared
            .notify(method::OBSERVER_EVENT, params, OBSERVER_SEND)
            .await
        {
            tracing::debug!(observer = %name, error = %error, lagged, "observer event not delivered");
        }
    }
}

#[derive(Debug)]
struct ProcessWatcher {
    instance: Arc<ProcessInstance>,
    id: String,
}

fn notices(value: Value) -> Result<Vec<ModuleNotice>, ProcessError> {
    let result: WatcherResult = serde_json::from_value(value).map_err(malformed("notices"))?;
    if result.notices.len() > MAX_NOTICES {
        return Err(ProcessError::Oversized("notices".into()));
    }
    result
        .notices
        .into_iter()
        .map(|notice| {
            if notice.text.len() > MAX_NOTICE_BYTES {
                Err(ProcessError::Oversized("notice".into()))
            } else {
                Ok(ModuleNotice { text: notice.text })
            }
        })
        .collect()
}

impl ModuleWatcher for ProcessWatcher {
    fn poll(&self, session: &SessionId) -> ModulePollFuture<'_> {
        let session = session.clone();
        Box::pin(async move {
            let mut call = Call::new(
                format!("watcher {}", self.id),
                method::WATCHER_POLL,
                json!({"id": self.id}),
                self.instance.deadlines().watcher,
                Some(session),
            );
            // Polls share one 500 ms budget; a busy instance skips the poll.
            call.skip_if_busy = true;
            call.refresh_status = false;
            match self.instance.invoke(call, notices).await {
                Ok(notices) => Ok(notices),
                Err(ProcessError::Busy | ProcessError::Restarting) => Ok(Vec::new()),
                Err(error) => Err(RuntimeError::tool(error.to_string())),
            }
        })
    }
}

#[derive(Debug)]
struct CachedStatus {
    _instance: Arc<ProcessInstance>,
    cache: Arc<Mutex<BTreeMap<String, StatusItem>>>,
    id: String,
}

impl StatusSource for CachedStatus {
    fn current(&self) -> Option<StatusItem> {
        // Rendering reads the host cache; it never waits on IPC.
        self.cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&self.id)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_runtime_core::clock::Timestamp;
    use agent_runtime_core::event::RuntimeEvent;
    use agent_runtime_core::ids::{EventId, ToolCallId};

    #[test]
    fn observer_projection_never_carries_raw_arguments_or_metadata() {
        let payload: RuntimeEvent = serde_json::from_value(json!({
            "event": "tool_call_requested",
            "call": "call-1",
            "name": "shell",
            "argument_keys": ["command"],
            "argument_fingerprint": "fp",
            "arguments": {"command": "echo sk-secret-value"},
        }))
        .expect("tool call event");
        let event = EventEnvelope::new(
            3,
            EventId::new("event-1"),
            SessionId::new("session"),
            None,
            Timestamp(5),
            payload,
        );
        let projected = project_event(&event).unwrap();
        let text = projected.to_string();
        assert!(!text.contains("sk-secret-value"), "{text}");
        assert_eq!(projected["payload"]["event"], "tool_call_requested");
        assert_eq!(projected["payload"]["argument_keys"], json!(["command"]));
        assert!(projected.get("metadata").is_none());
        let _ = ToolCallId::new("unused");
    }

    #[test]
    fn fragments_keep_only_safe_lanes_and_namespace_ids() {
        let result: ContextResult = serde_json::from_value(json!({"fragments": [
            {"id": "a", "kind": "developer_instruction", "lane": "instructions", "sequence": 2, "revision": "1", "text": "be careful", "cache_class": "ephemeral"}
        ]}))
        .unwrap();
        let fragments = fragments(result, "ns").unwrap();
        assert_eq!(fragments[0].id.as_str(), "ns.a");
        assert_eq!(
            fragments[0].position,
            ContextPosition::new(ContextLane::Instructions, 2)
        );
        assert_eq!(fragments[0].cache_class, CacheClass::Ephemeral);
        for (kind, lane) in [
            ("history", "conversation"),
            ("summary", "memory"),
            ("developer_instruction", "conversation"),
        ] {
            let result: ContextResult = serde_json::from_value(json!({"fragments": [
                {"id": "a", "kind": kind, "lane": lane, "revision": "1", "text": "x"}
            ]}))
            .unwrap();
            assert!(super::fragments(result, "ns").is_err(), "{kind}/{lane}");
        }
    }

    #[test]
    fn extension_outcomes_cannot_forge_host_owned_content() {
        let text = ToolOutcome::text("ok");
        assert!(checked_outcome(text, MAX_MESSAGE_BYTES).is_ok());
        let forged: ToolOutcome = serde_json::from_value(json!({
            "value": null,
            "content": [{"type": "tool_call", "id": "c", "name": "shell", "arguments": {}}],
        }))
        .unwrap();
        assert!(checked_outcome(forged, MAX_MESSAGE_BYTES).is_err());
        let big = ToolOutcome::text("x".repeat(2048));
        assert!(matches!(
            checked_outcome(big, 1024),
            Err(ProcessError::Oversized(_))
        ));
    }
}
