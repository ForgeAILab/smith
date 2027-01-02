//! Exercise Smith's agent tool against a serving child. The tool and
//! authorization gates make both sides of the completion race deterministic.
use super::*;
#[cfg(feature = "cli-agents")]
use agent_runtime::agent::external::{
    ExternalAgentBackend, ExternalTurnRequest, ExternalTurnStream,
};
use agent_runtime::delegation::{ChildRuntimeFactory, DelegationConfig, DelegationCoordinator};
#[cfg(feature = "cli-agents")]
use agent_runtime::runtime::RuntimeBuilder;
use agent_runtime::runtime::SessionHandle;
use agent_runtime_core::approval::{ApprovalDecision, ApprovalPolicy, ApprovalRequest};
use agent_runtime_core::content::Message;
use agent_runtime_core::ids::ChildId;
use agent_runtime_core::tool::{LegacyTool, ToolEffects};
use agent_runtime_testkit::conformance::delegation::{
    ScriptedChildFactory, child_spec, text_child_script,
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::Notify;

const CORRECTION: &str = "Check only the parser.\nKeep the examples.";

#[derive(Debug, Default)]
struct Gate {
    entered: Notify,
    release: Notify,
}

impl Gate {
    async fn wait(&self) {
        tokio::time::timeout(Duration::from_secs(5), self.entered.notified())
            .await
            .expect("gate not reached");
    }
}

#[async_trait]
impl LegacyTool for Gate {
    fn name(&self) -> &str {
        "inspect"
    }
    fn description(&self) -> &str {
        "Inspect the project"
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object"})
    }
    fn effects(&self) -> ToolEffects {
        ToolEffects::new(vec![])
    }
    async fn invoke_legacy(
        &self,
        _: Value,
        ctx: &InvocationContext,
    ) -> Result<ToolOutcome, RuntimeError> {
        self.entered.notify_one();
        tokio::select! {
            _ = self.release.notified() => Ok(ToolOutcome::json(json!("inspected"))),
            _ = ctx.cancel.cancelled() => Err(RuntimeError::cancelled("inspection cancelled")),
        }
    }
}

#[derive(Debug, Default)]
struct Approvals {
    operations: Mutex<Vec<String>>,
    pause: Option<Gate>,
    deny: bool,
}

#[async_trait]
impl ApprovalPolicy for Approvals {
    async fn decide(&self, request: &ApprovalRequest) -> ApprovalDecision {
        let operation = request.prepared().tool();
        self.operations.lock().unwrap().push(operation.to_owned());
        if operation == "delegation.steer" {
            if let Some(pause) = &self.pause {
                pause.entered.notify_one();
                pause.release.notified().await;
            }
            if self.deny {
                return ApprovalDecision::deny("message denied by owner");
            }
        }
        ApprovalDecision::Allow
    }
}

struct Parent {
    session: SessionHandle,
    coordinator: DelegationCoordinator,
    tool: AgentTool,
    approvals: Arc<Approvals>,
    provider: Arc<FakeProvider>,
}

impl Parent {
    async fn new(children: Arc<dyn ChildRuntimeFactory>, approvals: Approvals) -> Self {
        let fixture = Fixture::new();
        let provider = scripted(1, "unused");
        let approvals = Arc::new(approvals);
        let mut build = request(&fixture, provider.clone());
        build.approval = Some(approvals.clone());
        let smith = factory::build_request(build).await.unwrap();
        let session = smith
            .runtime()
            .start_session(StartSession::new())
            .await
            .unwrap();
        let coordinator =
            DelegationCoordinator::new(&session, children, DelegationConfig::default()).unwrap();
        let tool = AgentTool::new(Arc::new(OnceLock::from(coordinator.clone())));
        Self {
            session,
            coordinator,
            tool,
            approvals,
            provider,
        }
    }

    async fn inspecting(approvals: Approvals) -> (Self, ChildId, Arc<Gate>, Arc<FakeProvider>) {
        let gate = Arc::new(Gate::default());
        let mut script = Vec::new();
        for (id, reply) in [("inspect-1", "report"), ("inspect-2", "next report")] {
            let mut events = tool_call_fragments(0, id, "inspect", "{}");
            events.push(ProviderStreamEvent::Finish {
                reason: FinishReason::ToolCalls,
            });
            script.push(ScriptedStream::new(events));
            script.extend(text_child_script(reply));
        }
        let children =
            Arc::new(ScriptedChildFactory::new(vec![script]).with_tools(vec![gate.clone()]));
        let parent = Self::new(children.clone(), approvals).await;
        let child = parent.spawn().await;
        gate.wait().await;
        (parent, child, gate, children.provider(0))
    }

    async fn spawn(&self) -> ChildId {
        let SpawnOutcome::Spawned { child, .. } = self
            .coordinator
            .spawn(child_spec("Inspect the project"))
            .await
            .unwrap()
        else {
            panic!("expected a child")
        };
        child
    }

    async fn call(&self, args: Value) -> ToolOutcome {
        invoke_agent(&self.tool, args, &agent_context(self.session.id()))
            .await
            .unwrap()
    }

    async fn send(&self, child: &ChildId, text: &str) -> ToolOutcome {
        self.call(json!({"action":"follow_up", "child_id":child.as_str(), "task":text}))
            .await
    }

    fn operations(&self) -> Vec<String> {
        self.approvals.operations.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn correction_reaches_the_next_step_after_the_tool_with_one_outcome() {
    let (parent, child, gate, provider) = Parent::inspecting(Approvals::default()).await;
    let armed = parent
        .call(json!({"action":"wait", "child_id":child.as_str(), "timeout_ms":30000}))
        .await
        .value;
    assert_eq!(armed["armed"], true);
    let sent = parent.send(&child, CORRECTION).await;
    assert!(!sent.is_error, "{:?}", sent.value);
    assert_eq!(sent.value["follow_up_sent"], child.as_str());
    assert_eq!(sent.value["mode"], "running_task");
    let status = parent
        .call(json!({"action":"wait", "child_id":child.as_str(), "timeout_ms":0}))
        .await
        .value;
    assert_eq!(status["armed"], true);
    assert_eq!(status["deadline"], armed["deadline"]);
    assert_eq!(provider.requests().len(), 1);
    gate.release.notify_one();
    let finished = parent.coordinator.wait(&child).await.unwrap();
    assert_eq!(finished.turns_used, 1);
    assert_eq!(finished.last_result.as_deref(), Some("report"));
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let messages = &requests[1].messages;
    assert!(
        matches!(messages[messages.len()-2].content.as_slice(), [ContentPart::ToolResult(result)] if !result.is_error && result.call_id.as_str() == "inspect-1")
    );
    assert_eq!(messages.last(), Some(&Message::user(CORRECTION)));
    assert_eq!(
        messages
            .iter()
            .filter(|m| **m == Message::user(CORRECTION))
            .count(),
        1
    );

    let page = parent
        .call(json!({"action":"transcript", "child_id":child.as_str()}))
        .await
        .value;
    let entries = page["entries"].as_array().unwrap();
    // Outlines flatten whitespace; the full entry and provider input do not.
    let index = entries
        .iter()
        .position(|e| e["text"] == CORRECTION.replace('\n', " "))
        .expect("committed message");
    let entry = parent
        .call(
            json!({"action":"transcript", "child_id":child.as_str(), "entry":entries[index]["id"]}),
        )
        .await
        .value;
    assert_eq!(entry["entries"][0]["text"], CORRECTION);
    assert_eq!(entries[index - 1]["kind"], "tool_result");
    assert_eq!(entries[index]["role"], "user");
    assert_eq!(entries[index + 1]["text"], "report");
    assert!(
        matches!(parent.coordinator.take_ready_task_outcomes().as_slice(), [ChildTaskOutcome::Completed {result, ..}] if result.text == "report")
    );
    assert_eq!(
        parent.operations(),
        ["delegation.spawn", "delegation.steer"]
    );
    parent.session.shutdown().await.unwrap();
}

#[tokio::test]
async fn finishing_during_approval_starts_one_new_task_with_the_original_text() {
    let (parent, child, gate, provider) = Parent::inspecting(Approvals {
        pause: Some(Gate::default()),
        ..Default::default()
    })
    .await;
    let pause = parent.approvals.pause.as_ref().unwrap();
    let (sent, ()) = tokio::join!(parent.send(&child, CORRECTION), async {
        pause.wait().await;
        gate.release.notify_one();
        assert_eq!(
            parent.coordinator.wait(&child).await.unwrap().state,
            ChildState::Idle
        );
        pause.release.notify_one();
    });
    assert_eq!(sent.value["mode"], "new_task", "{:?}", sent.value);
    gate.wait().await;
    gate.release.notify_one();
    assert_eq!(parent.coordinator.wait(&child).await.unwrap().turns_used, 2);
    assert_eq!(
        parent.operations(),
        [
            "delegation.spawn",
            "delegation.steer",
            "delegation.follow_up"
        ]
    );
    let requests = provider.requests();
    assert_eq!(requests.len(), 4);
    assert!(!requests[1].messages.contains(&Message::user(CORRECTION)));
    assert_eq!(
        requests[2].messages.last(),
        Some(&Message::user(CORRECTION))
    );
    parent.session.shutdown().await.unwrap();
}

#[tokio::test]
async fn turn_changed_attempts_ordinary_follow_up_but_never_redirects_the_replacement() {
    let (parent, child, gate, provider) = Parent::inspecting(Approvals {
        pause: Some(Gate::default()),
        ..Default::default()
    })
    .await;
    let pause = parent.approvals.pause.as_ref().unwrap();
    let (sent, ()) = tokio::join!(parent.send(&child, CORRECTION), async {
        pause.wait().await;
        gate.release.notify_one();
        parent.coordinator.wait(&child).await.unwrap();
        parent
            .coordinator
            .follow_up(&child, UserInput::text("replacement task"))
            .await
            .unwrap();
        gate.wait().await;
        pause.release.notify_one();
    });
    // The second task used the last turn slot. Ordinary follow-up must enforce
    // that limit, not apply the message to the replacement turn's mailbox.
    assert!(
        sent.is_error && sent.value.as_str().unwrap().contains("turn limit"),
        "{:?}",
        sent.value
    );
    assert_eq!(
        parent.operations(),
        [
            "delegation.spawn",
            "delegation.steer",
            "delegation.follow_up",
            "delegation.follow_up"
        ]
    );
    gate.release.notify_one();
    assert_eq!(parent.coordinator.wait(&child).await.unwrap().turns_used, 2);
    assert!(
        provider
            .requests()
            .iter()
            .all(|request| !request.messages.contains(&Message::user(CORRECTION)))
    );
    parent.session.shutdown().await.unwrap();
}

#[tokio::test]
async fn failed_child_is_not_retried() {
    let failure = ProviderStreamEvent::Error {
        error: ProviderError::new(
            agent_runtime_core::provider::ProviderErrorKind::BadRequest,
            "cannot serve",
        ),
    };
    let children = Arc::new(ScriptedChildFactory::new(vec![vec![ScriptedStream::new(
        vec![failure],
    )]]));
    let parent = Parent::new(children.clone(), Approvals::default()).await;
    let child = parent.spawn().await;
    assert_eq!(
        parent.coordinator.wait(&child).await.unwrap().state,
        ChildState::Failed
    );
    let refused = parent.send(&child, CORRECTION).await;
    assert!(refused.is_error && refused.value.as_str().unwrap().contains("failed"));
    assert_eq!(
        parent.operations(),
        ["delegation.spawn", "delegation.steer"]
    );
    assert_eq!(children.provider(0).requests().len(), 1);
    parent.session.shutdown().await.unwrap();
}

#[tokio::test]
async fn denial_and_input_limit_never_attempt_a_new_task() {
    for deny in [true, false] {
        let (parent, child, gate, provider) = Parent::inspecting(Approvals {
            deny,
            ..Default::default()
        })
        .await;
        let oversized =
            "x".repeat(agent_runtime_core::steer::SteerLimits::default().max_input_bytes + 1);
        let (text, expected) = if deny {
            (CORRECTION, "denied")
        } else {
            (oversized.as_str(), "byte")
        };
        let refused = parent.send(&child, text).await;
        assert!(refused.is_error);
        let message = refused.value.as_str().unwrap();
        assert!(message.contains(expected), "{message}");
        assert!(!message.contains(text));
        assert_eq!(
            parent.operations(),
            ["delegation.spawn", "delegation.steer"]
        );
        gate.release.notify_one();
        assert_eq!(parent.coordinator.wait(&child).await.unwrap().turns_used, 1);
        assert!(
            !provider.requests()[1]
                .messages
                .contains(&Message::user(text))
        );
        parent.session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn unknown_child_returns_an_error_without_provider_work_or_spawn() {
    let parent = Parent::new(
        Arc::new(ScriptedChildFactory::new(vec![])),
        Approvals::default(),
    )
    .await;
    let refused = parent.send(&ChildId::new("missing"), CORRECTION).await;
    assert!(refused.is_error);
    assert!(
        refused
            .value
            .as_str()
            .unwrap()
            .contains("unknown child `missing`")
    );
    assert!(parent.coordinator.list().is_empty());
    assert!(parent.provider.requests().is_empty());
    assert_eq!(parent.operations(), ["delegation.steer"]);
    parent.session.shutdown().await.unwrap();
}

#[derive(Debug)]
#[cfg(feature = "cli-agents")]
struct InstalledAgent(Arc<Gate>);

#[cfg(feature = "cli-agents")]
impl ChildRuntimeFactory for InstalledAgent {
    fn child_builder(&self, spec: &ChildSpec) -> Result<RuntimeBuilder, RuntimeError> {
        Ok(ScriptedChildFactory::new(vec![vec![]])
            .child_builder(spec)?
            .external_agent(self.0.clone()))
    }
}

#[async_trait]
#[cfg(feature = "cli-agents")]
impl ExternalAgentBackend for Gate {
    async fn run_turn(&self, _: ExternalTurnRequest) -> Result<ExternalTurnStream, RuntimeError> {
        self.entered.notify_one();
        Ok(Box::pin(futures_util::stream::pending()))
    }
}

#[tokio::test]
#[cfg(feature = "cli-agents")]
async fn installed_agent_cannot_take_a_message_and_stopped_child_cannot_restart() {
    let gate = Arc::new(Gate::default());
    let parent = Parent::new(Arc::new(InstalledAgent(gate.clone())), Approvals::default()).await;
    let child = parent.spawn().await;
    gate.wait().await;
    let refused = parent.send(&child, CORRECTION).await;
    assert!(refused.is_error);
    let message = refused.value.as_str().unwrap();
    for detail in [
        "installed coding agent",
        "cannot take messages while it runs",
        "wait for its outcome",
        "stop",
    ] {
        assert!(message.contains(detail), "{message}");
    }
    assert_eq!(
        parent.coordinator.status(&child).unwrap().state,
        ChildState::Running
    );
    parent.coordinator.stop(&child).await.unwrap();
    let stopped = parent.send(&child, CORRECTION).await;
    assert!(stopped.is_error && stopped.value.as_str().unwrap().contains("stopped"));
    assert!(
        !parent
            .operations()
            .iter()
            .any(|op| op == "delegation.follow_up")
    );
    assert_eq!(parent.coordinator.status(&child).unwrap().turns_used, 1);
    parent.session.shutdown().await.unwrap();
}
