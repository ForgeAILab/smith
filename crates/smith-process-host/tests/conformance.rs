//! `smith-ext/1` conformance against a deterministic mock extension process.
mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_runtime::harness::{
    ContextView, HistoryView, ModelView, ToolOutputView, ToolViewContext, TurnCommitView,
};
use agent_runtime_core::clock::Timestamp;
use agent_runtime_core::content::ToolCall;
use agent_runtime_core::event::{EventEnvelope, RuntimeEvent, TurnFinish};
use agent_runtime_core::ids::{EventId, RequestId, ToolCallId};
use agent_runtime_core::provider::{ModelId, ProviderRequest};
use agent_runtime_core::tool::ToolOutcome;
use agent_runtime_registry::{Fingerprint, RegistryId};
use serde_json::json;
use smith_module::{
    CommandMessageState, CommandOutcome, Module, ModuleCapability as C, ModuleOrigin,
};
use smith_process_host::{ProcessError, ProcessModule, STDERR_TAIL_LINES};
use support::*;

fn history() -> Arc<[agent_runtime_core::content::Message]> {
    Arc::from(FakeHistory::conversation().0)
}

fn context_view() -> ContextView {
    ContextView {
        session: session(),
        turn: turn(),
        history: history(),
        activation: Fingerprint::of("activation"),
        state: None,
    }
}

fn tool_view() -> ToolViewContext {
    ToolViewContext {
        session: session(),
        parent: None,
        interaction_ready: false,
        visible: vec![
            RegistryId::tool("edit"),
            RegistryId::tool("shell"),
            RegistryId::tool("read"),
        ],
        state: None,
    }
}

fn commit_view() -> TurnCommitView {
    TurnCommitView {
        session: session(),
        turn: turn(),
        finish: TurnFinish::Completed,
        provider_error_kind: None,
        visible_output: true,
        history: history(),
        state: None,
        usage: Arc::from(Vec::new()),
        started_at: Timestamp(0),
        committed_at: Timestamp(1),
    }
}

fn event(seq: u64, payload: RuntimeEvent) -> EventEnvelope {
    EventEnvelope::new(
        seq,
        EventId::new(format!("event-{seq}")),
        session(),
        Some(turn()),
        Timestamp(seq),
        payload,
    )
}

fn tool_requested(secret: &str) -> RuntimeEvent {
    serde_json::from_value(json!({
        "event": "tool_call_requested",
        "call": "call-1",
        "name": "shell",
        "argument_keys": ["command"],
        "argument_fingerprint": Fingerprint::of("args").as_str(),
        "arguments": {"command": format!("echo {secret}")},
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn handshake_mounts_every_contribution_kind() {
    let fixture = Fixture::new();
    let module = load(fixture.mock("full", vec![grant(C::SessionNotify, &[])]));
    assert_eq!(module.id(), "mock/ext");
    assert_eq!(module.revision(), "1");
    assert_eq!(module.extension_id(), "mock");
    assert_eq!(module.description(), "deterministic mock extension");
    assert!(
        matches!(module.origin(), ModuleOrigin::ProcessHost { ref plugin, .. } if plugin == "mock")
    );
    assert!(module.origin().is_external_executable());

    let mounted = mount(&module, &fixture.context(Services::default()));
    let tools = mounted.tools();
    assert_eq!(tools.len(), 10);
    assert!(
        tools.contains(&"process_4_mock_mock__echo".to_owned()),
        "{tools:?}"
    );
    let commands = mounted
        .contributions
        .iter()
        .filter(|c| matches!(c, smith_module::ModuleContribution::Command(command) if command.is_executable()))
        .count();
    assert_eq!(commands, 9);
    let phases = mounted
        .contributions
        .iter()
        .filter_map(|c| match c {
            smith_module::ModuleContribution::Pipeline(component) => Some(component.phase()),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(phases.len(), 6, "all six pipeline phases");
    assert_eq!(
        mounted.context_contributor().descriptor().id().as_str(),
        "process_4_mock_mock.p"
    );
    assert!(mounted.watcher().is_some());
    mounted
        .status_label(|label| label == "calls=0 review=false")
        .await;

    // Init-time host calls are attributed to the handshake.
    let logging = load(fixture.mock("init-log", vec![]));
    mount(&logging, &fixture.context(Services::default()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsupported_protocol_versions_fail_cleanly_naming_both_versions() {
    let fixture = Fixture::new();
    let error = ProcessModule::load_with(fixture.mock("bad-version", vec![]), fast()).unwrap_err();
    assert_eq!(
        error,
        ProcessError::UnsupportedProtocol {
            found: "2".into(),
            supported: "1".into(),
        }
    );
    let message = error.to_string();
    assert!(
        message.contains("\"2\"") && message.contains("\"1\""),
        "{message}"
    );

    let crashed = ProcessModule::load_with(fixture.mock("crash-init", vec![]), fast()).unwrap_err();
    assert!(
        matches!(&crashed, ProcessError::Exited(reason) if reason.contains("fatal: cannot start")),
        "startup failures carry the stderr tail: {crashed}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_configuration_is_refused_before_spawning() {
    let fixture = Fixture::new();
    let mut config = fixture.mock("full", vec![]);
    config.module_id = "Bad Id".into();
    assert!(matches!(
        ProcessModule::load(config),
        Err(ProcessError::Config(_))
    ));
    let mut config = fixture.mock("full", vec![]);
    config.module_id = "a".repeat(72);
    assert!(matches!(
        ProcessModule::load(config),
        Err(ProcessError::Config(_))
    ));
    let mut config = fixture.mock("full", vec![]);
    config.granted_capabilities = vec![grant(C::Model, &[])];
    assert!(
        matches!(ProcessModule::load(config), Err(ProcessError::Config(_))),
        "grants may never widen requests"
    );
    let missing = fixture.config(std::path::Path::new("/nonexistent/extension"), &[], vec![]);
    assert!(matches!(
        ProcessModule::load(missing),
        Err(ProcessError::Spawn(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_launch_guard_refuses_every_start_once_it_fails() {
    let fixture = Fixture::new();
    let allowed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut config = fixture.mock("full", vec![]);
    let gate = allowed.clone();
    config.launch_guard = Some(Arc::new(move || {
        if gate.load(std::sync::atomic::Ordering::SeqCst) {
            Ok(())
        } else {
            Err("content changed since it was trusted".into())
        }
    }));
    assert!(matches!(
        ProcessModule::load(config.clone()),
        Err(ProcessError::Disabled(reason)) if reason.contains("content changed")
    ));
    allowed.store(true, std::sync::atomic::Ordering::SeqCst);
    let module = ProcessModule::load(config).expect("allowed discovery");
    allowed.store(false, std::sync::atomic::Ordering::SeqCst);
    let error = module
        .mount(&fixture.context(Services::default()))
        .expect_err("a refused mount starts nothing");
    assert!(error.0.contains("content changed"), "{error:?}");
    assert!(module.instances().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_and_invalid_declarations_are_rejected_at_mount() {
    let fixture = Fixture::new();
    let context = fixture.context(Services::default());
    for (scenario, expected) in [
        ("duplicate-tool", "duplicate tool"),
        ("duplicate-command", "duplicate command"),
        ("duplicate-pipeline", "duplicate context contributor"),
        ("duplicate-status", "duplicate status"),
        ("duplicate-observer", "duplicate observer"),
        ("duplicate-watcher", "duplicate watcher"),
        ("bad-command", "invalid command name"),
        ("builtin-tool", "collides with a host tool"),
    ] {
        let module = load(fixture.mock(scenario, vec![]));
        let error = module.mount(&context).unwrap_err();
        assert!(error.0.contains(expected), "{scenario}: {}", error.0);
        assert!(
            module.instances().is_empty(),
            "{scenario} left a process running"
        );
    }
    let inactive = load(fixture.mock("inactive", vec![]));
    assert!(matches!(
        inactive.mount(&context).unwrap(),
        smith_module::Mounted::Inactive { reason, .. } if reason == "needs a model grant"
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_and_malformed_messages_fail_only_that_call() {
    let fixture = Fixture::new();
    let error =
        ProcessModule::load_with(fixture.mock("oversized-init", vec![]), fast()).unwrap_err();
    assert!(matches!(error, ProcessError::Oversized(_)), "{error}");

    let module = load(fixture.mock("full", vec![]));
    let mounted = mount(&module, &fixture.context(Services::default()));
    let echo = mounted.tool("echo");
    let oversized = call_tool(&mounted.tool("oversized"), json!({}))
        .await
        .unwrap_err();
    assert!(oversized.to_string().contains("too large"), "{oversized}");
    // The transport survives every refused frame; a success resets the count.
    let echoed = call_tool(&echo, json!({"x": 1})).await.unwrap();
    assert_eq!(outcome_text(&echoed), r#"echo:{"x":1}"#);
    let malformed = call_tool(&mounted.tool("malformed"), json!({}))
        .await
        .unwrap_err();
    assert!(malformed.to_string().contains("malformed"), "{malformed}");
    call_tool(&echo, json!({})).await.unwrap();
    let forged = call_tool(&mounted.tool("forge"), json!({}))
        .await
        .unwrap_err();
    assert!(forged.to_string().contains("text and images"), "{forged}");
    call_tool(&echo, json!({})).await.unwrap();
    assert!(mounted.health.failure().is_none());
    // Three consecutive protocol failures disable the extension.
    for tool in ["oversized", "malformed", "forge"] {
        call_tool(&mounted.tool(tool), json!({})).await.unwrap_err();
    }
    assert!(mounted.health.failure().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tools_call_brokered_host_services_while_in_flight() {
    let fixture = Fixture::new();
    std::fs::write(fixture.workspace.join("note.txt"), "hello").unwrap();
    let grants = vec![
        grant(C::WorkspaceRead, &["workspace"]),
        grant(C::HostRead, &["plugin-data", "session-history"]),
        grant(C::HostWrite, &["plugin-data"]),
        grant(C::Model, &[]),
    ];
    let model = Arc::new(FakeModel::default());
    let module = load(fixture.mock("full", grants));
    let mounted = mount(
        &module,
        &fixture.context(Services {
            model: Some(model.clone()),
            history: Some(Arc::new(FakeHistory::conversation())),
        }),
    );
    let read = call_tool(&mounted.tool("fs_read"), json!({"path": "note.txt"}))
        .await
        .unwrap();
    assert_eq!(outcome_text(&read), "read:hello");
    let kv = call_tool(&mounted.tool("kv"), json!({"value": "42"}))
        .await
        .unwrap();
    assert_eq!(outcome_text(&kv), "kv:42");
    assert!(fixture.data.join(smith_ext_broker::KV_STORE_FILE).exists());
    let history = call_tool(&mounted.tool("history"), json!({}))
        .await
        .unwrap();
    assert_eq!(outcome_text(&history), "history:2:user,assistant:hi there");
    let answer = call_tool(
        &mounted.tool("complete"),
        json!({"prompt": "second opinion?"}),
    )
    .await
    .unwrap();
    assert_eq!(outcome_text(&answer), "model:fake answer:stop");
    assert_eq!(
        model.prompts.lock().unwrap().as_slice(),
        ["second opinion?"]
    );
    assert!(mounted.health.failure().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ungranted_services_are_refused_with_typed_errors() {
    let fixture = Fixture::new();
    std::fs::write(fixture.workspace.join("note.txt"), "secret").unwrap();
    let model = Arc::new(FakeModel::default());
    let history = Arc::new(FakeHistory::conversation());
    let services = || Services {
        model: Some(model.clone()),
        history: Some(history.clone()),
    };
    let module = load(fixture.mock("full", vec![]));
    let mounted = mount(&module, &fixture.context(services()));

    // A model refusal is recoverable: the extension sees a typed error.
    let refused = call_tool(&mounted.tool("complete"), json!({}))
        .await
        .unwrap();
    assert!(refused.is_error);
    assert_eq!(outcome_text(&refused), "denied:capability_denied");
    // Propagated, it is a recoverable tool error that never counts as a failure.
    let propagated = call_tool(&mounted.tool("complete"), json!({"propagate": true}))
        .await
        .unwrap();
    assert_eq!(
        propagated,
        ToolOutcome::error("module model request refused")
    );
    assert_eq!(model.calls(), 0, "no provider request occurs");

    // Ungranted file and history reads fail the invocation as broker faults.
    let read = call_tool(&mounted.tool("fs_read"), json!({"path": "note.txt"}))
        .await
        .unwrap_err();
    assert!(
        read.to_string()
            .contains("capability denied: workspace_read"),
        "{read}"
    );
    call_tool(&mounted.tool("echo"), json!({})).await.unwrap();
    let history = call_tool(&mounted.tool("history"), json!({}))
        .await
        .unwrap_err();
    assert!(
        history.to_string().contains("capability denied: host_read"),
        "{history}"
    );
    assert!(mounted.health.failure().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn model_completion_is_unavailable_outside_tool_calls() {
    let fixture = Fixture::new();
    let model = Arc::new(FakeModel::default());
    let module = load(fixture.mock("full", vec![grant(C::Model, &[])]));
    let mounted = mount(
        &module,
        &fixture.context(Services {
            model: Some(model.clone()),
            history: None,
        }),
    );
    assert_eq!(
        mounted.message("complete", "").await,
        "complete:not_available_in_phase"
    );
    assert_eq!(model.calls(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn brokered_completions_pause_the_tool_deadline_and_respect_turn_limits() {
    let fixture = Fixture::new();
    let model = Arc::new(FakeModel::slow(Duration::from_millis(700)));
    let module = ProcessModule::load_with(
        fixture.mock("full", vec![grant(C::Model, &[])]),
        smith_process_host::ProcessDeadlines {
            tool: Duration::from_millis(300),
            ..fast()
        },
    )
    .unwrap();
    let mounted = mount(
        &module,
        &fixture.context(Services {
            model: Some(model.clone()),
            history: None,
        }),
    );
    let tool = mounted.tool("complete");
    // The 700 ms completion is host time, not guest compute.
    let answer = call_tool(&tool, json!({})).await.unwrap();
    assert_eq!(outcome_text(&answer), "model:fake answer:stop");
    for _ in 0..3 {
        call_tool(&tool, json!({})).await.unwrap();
    }
    assert_eq!(model.calls(), 4);
    // Every call shares the invocation's turn: the fifth is over the limit.
    let limited = call_tool(&tool, json!({})).await.unwrap();
    assert!(limited.is_error);
    assert_eq!(outcome_text(&limited), "denied:limit_reached");
    assert_eq!(model.calls(), 4, "no provider request beyond the limit");
    assert!(mounted.health.failure().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn executable_commands_return_bounded_outcomes() {
    let fixture = Fixture::new();
    let module = load(fixture.mock("full", vec![]));
    let mounted = mount(&module, &fixture.context(Services::default()));
    assert_eq!(
        mounted.command("say", "--brief").await.unwrap(),
        CommandOutcome::Message {
            title: "mock".into(),
            body: "args=--brief interactive=true".into(),
            state: CommandMessageState::Info,
        }
    );
    assert_eq!(
        mounted.command("ship", "auth").await.unwrap(),
        CommandOutcome::SubmitPrompt {
            text: "ship auth".into(),
            display_label: Some("ship".into()),
        }
    );
    assert_eq!(
        mounted.command("noop", "").await.unwrap(),
        CommandOutcome::NoOp
    );
    let huge = mounted.command("huge", "").await.unwrap_err();
    assert!(
        huge.to_string().contains("body"),
        "refused, never truncated: {huge}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn all_six_pipeline_phases_adapt_to_shared_contracts() {
    let fixture = Fixture::new();
    let module = load(fixture.mock("full", vec![grant(C::HostRead, &["session-history"])]));
    let mounted = mount(&module, &fixture.context(Services::default()));

    let projection = mounted
        .history_projector()
        .project(&HistoryView {
            session: session(),
            turn: turn(),
            history: history(),
            active_history_start: 1,
            state: None,
        })
        .await
        .unwrap();
    assert_eq!(projection.omit_prefix, 0);

    let patch = mounted
        .context_contributor()
        .contribute(&context_view())
        .await
        .unwrap();
    assert_eq!(patch.fragments.len(), 1);
    let fragment = &patch.fragments[0];
    assert_eq!(fragment.id.as_str(), "process_4_mock_mock.ctx");
    assert_eq!(
        fragment.content,
        agent_runtime::context::FragmentContent::Text("mock context; history=2".into())
    );

    assert!(
        mounted
            .tool_view()
            .resolve(&tool_view())
            .await
            .unwrap()
            .deny
            .is_empty()
    );
    mounted.message("toggle", "").await;
    let deny = mounted
        .tool_view()
        .resolve(&tool_view())
        .await
        .unwrap()
        .deny;
    assert_eq!(deny, [RegistryId::tool("edit"), RegistryId::tool("shell")]);

    let mut request = ProviderRequest::new(ModelId::new("model"), Vec::new());
    request.max_output_tokens = Some(4096);
    let model_patch = mounted
        .model_interceptor()
        .before_model(&ModelView {
            session: session(),
            turn: turn(),
            step: 0,
            internal: false,
            activation: Fingerprint::of("activation"),
            request,
            state: None,
        })
        .await
        .unwrap();
    assert_eq!(model_patch.sampling.and_then(|s| s.temperature), Some(0.25));
    assert_eq!(
        model_patch.max_output_tokens, None,
        "never widens the output ceiling"
    );
    assert!(model_patch.tool_choice.is_none() && model_patch.reasoning.is_none());

    let processed = mounted
        .tool_output()
        .process(
            &ToolOutputView {
                session: session(),
                turn: turn(),
                request: RequestId::new("request-1"),
                call: ToolCall {
                    id: ToolCallId::new("call-1"),
                    name: "read".into(),
                    arguments: json!({"path": "a"}),
                },
                state: None,
                usage: Arc::from(Vec::new()),
                now: Timestamp(0),
            },
            ToolOutcome::text("raw"),
        )
        .await
        .unwrap();
    assert_eq!(outcome_text(&processed.outcome), "processed:raw");
    // An outcome without content still reaches the extension as an array.
    let empty = ToolOutcome {
        value: json!("v"),
        content: agent_runtime_core::tool::ToolContent::Inline(Vec::new()),
        is_error: false,
    };
    let processed = mounted
        .tool_output()
        .process(
            &ToolOutputView {
                session: session(),
                turn: turn(),
                request: RequestId::new("request-1"),
                call: ToolCall {
                    id: ToolCallId::new("call-2"),
                    name: "read".into(),
                    arguments: json!({}),
                },
                state: None,
                usage: Arc::from(Vec::new()),
                now: Timestamp(0),
            },
            empty,
        )
        .await
        .unwrap();
    assert_eq!(outcome_text(&processed.outcome), "processed:");

    let hook = mounted.turn_commit();
    assert!(
        hook.before_provider(&commit_view())
            .await
            .unwrap()
            .block
            .is_none()
    );
    hook.after_commit(&commit_view()).await.unwrap();
    assert_eq!(
        mounted.message("commits", "").await,
        "before_provider,committed"
    );

    // Replacement history is ignored with a diagnostic, never applied.
    mounted.mode("replace").await;
    let projection = mounted
        .history_projector()
        .project(&HistoryView {
            session: session(),
            turn: turn(),
            history: history(),
            active_history_start: 1,
            state: None,
        })
        .await
        .unwrap();
    assert_eq!(projection.omit_prefix, 0);
    assert!(
        mounted
            .health
            .contribution_diagnostics()
            .iter()
            .any(|d| d.contains("cannot replace canonical history"))
    );
    assert!(mounted.health.failure().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn components_without_the_history_grant_see_no_history() {
    let fixture = Fixture::new();
    let module = load(fixture.mock("full", vec![]));
    let mounted = mount(&module, &fixture.context(Services::default()));
    let patch = mounted
        .context_contributor()
        .contribute(&context_view())
        .await
        .unwrap();
    assert_eq!(
        patch.fragments[0].content,
        agent_runtime::context::FragmentContent::Text("mock context; history=0".into())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failing_pipelines_fail_open_and_three_failures_disable() {
    let fixture = Fixture::new();
    let module = load(fixture.mock("full", vec![]));
    let mounted = mount(&module, &fixture.context(Services::default()));
    let contributor = mounted.context_contributor();

    mounted.mode("hang").await;
    let started = Instant::now();
    assert!(
        contributor
            .contribute(&context_view())
            .await
            .unwrap()
            .fragments
            .is_empty()
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "bounded by the pipeline deadline"
    );
    mounted.mode("error").await;
    assert!(
        contributor
            .contribute(&context_view())
            .await
            .unwrap()
            .fragments
            .is_empty()
    );
    assert!(
        mounted.health.failure().is_none(),
        "one failure does not disable"
    );

    mounted.mode("garbage").await;
    for _ in 0..3 {
        assert!(
            contributor
                .contribute(&context_view())
                .await
                .unwrap()
                .fragments
                .is_empty()
        );
    }
    let failure = mounted
        .health
        .failure()
        .expect("three consecutive failures disable");
    assert!(
        failure.contains("context contributor p failed"),
        "{failure}"
    );
    assert!(
        mounted
            .health
            .contribution_diagnostics()
            .iter()
            .any(|d| d.starts_with("last-failure:"))
    );
    // Disabled extensions are skipped without IPC and stop running.
    let disabled = call_tool(&mounted.tool("echo"), json!({}))
        .await
        .unwrap_err();
    assert!(disabled.to_string().contains("disabled"), "{disabled}");
    assert!(
        mounted
            .tool_view()
            .resolve(&tool_view())
            .await
            .unwrap()
            .deny
            .is_empty()
    );
    assert!(
        mounted.status().current().is_none(),
        "disabled status is cleared"
    );
    #[cfg(unix)]
    {
        let instance = module.instances().pop().unwrap();
        for _ in 0..200 {
            if !instance.is_running() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!instance.is_running());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crashes_fail_only_that_invocation_and_restart_the_process() {
    let fixture = Fixture::new();
    let module = load(fixture.mock("full", vec![]));
    let mounted = mount(&module, &fixture.context(Services::default()));
    let instance = module.instances().pop().unwrap();
    let first_pid = instance.pid().unwrap();

    let crash = call_tool(&mounted.tool("crash"), json!({}))
        .await
        .unwrap_err();
    assert!(crash.to_string().contains("exited"), "{crash}");
    let failure = instance.last_failure().unwrap();
    assert!(
        failure
            .stderr_tail
            .iter()
            .any(|line| line == "crashing now"),
        "{failure:?}"
    );
    assert!(mounted.health.failure().is_none());

    let echo = call_tool(&mounted.tool("echo"), json!({})).await.unwrap();
    assert_eq!(outcome_text(&echo), "echo:{}");
    let second_pid = instance.pid().unwrap();
    assert_ne!(first_pid, second_pid, "the process was restarted");

    // A pipeline crash fails open; the next call restarts the process.
    mounted.mode("crash").await;
    assert!(
        mounted
            .context_contributor()
            .contribute(&context_view())
            .await
            .unwrap()
            .fragments
            .is_empty()
    );
    assert_eq!(
        mounted
            .context_contributor()
            .contribute(&context_view())
            .await
            .unwrap()
            .fragments
            .len(),
        1
    );

    for _ in 0..3 {
        call_tool(&mounted.tool("crash"), json!({}))
            .await
            .unwrap_err();
    }
    assert!(mounted.health.failure().is_some());
    let disabled = call_tool(&mounted.tool("echo"), json!({}))
        .await
        .unwrap_err();
    assert!(disabled.to_string().contains("disabled"), "{disabled}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_restart_never_holds_a_pipeline_phase_past_its_budget() {
    let fixture = Fixture::new();
    let marker = fixture.data.join("slow-start");
    let mut config = fixture.mock("full", vec![]);
    config.env.insert(
        "MOCK_SLOW_START_FILE".into(),
        marker.to_string_lossy().into_owned(),
    );
    let module = load(config);
    let mounted = mount(&module, &fixture.context(Services::default()));
    std::fs::write(&marker, "").unwrap();
    call_tool(&mounted.tool("crash"), json!({}))
        .await
        .unwrap_err();

    let started = Instant::now();
    let patch = mounted
        .context_contributor()
        .contribute(&context_view())
        .await
        .unwrap();
    assert!(patch.fragments.is_empty(), "fails open while restarting");
    assert!(
        started.elapsed() < Duration::from_millis(600),
        "waited {:?} for a restart",
        started.elapsed()
    );
    // The restart finishes in the background and later calls use it.
    let mut fragments = 0;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        fragments = mounted
            .context_contributor()
            .contribute(&context_view())
            .await
            .unwrap()
            .fragments
            .len();
        if fragments == 1 {
            break;
        }
    }
    assert_eq!(fragments, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_deadlines_are_enforced() {
    let fixture = Fixture::new();
    let module = ProcessModule::load_with(
        fixture.mock("full", vec![]),
        smith_process_host::ProcessDeadlines {
            tool: Duration::from_millis(300),
            ..fast()
        },
    )
    .unwrap();
    let mounted = mount(&module, &fixture.context(Services::default()));
    let started = Instant::now();
    let hung = call_tool(&mounted.tool("hang"), json!({}))
        .await
        .unwrap_err();
    assert!(hung.to_string().contains("deadline"), "{hung}");
    assert!(started.elapsed() < Duration::from_secs(2));
    // The extension still serves the next call.
    call_tool(&mounted.tool("echo"), json!({})).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn observers_receive_redaction_safe_events() {
    let fixture = Fixture::new();
    let module = load(fixture.mock("full", vec![]));
    let mounted = mount(&module, &fixture.context(Services::default()));
    let observer = mounted.observer();
    observer.observe(&event(1, tool_requested("sk-live-very-secret")));
    observer.observe(&event(
        2,
        RuntimeEvent::TurnCompleted {
            finish: TurnFinish::Completed,
            visible_output: true,
        },
    ));
    let mut body = String::new();
    for _ in 0..200 {
        body = mounted.message("events", "").await;
        let seen: serde_json::Value = serde_json::from_str(&body).unwrap();
        if seen["count"] == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let seen: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(seen["count"], 2, "{body}");
    assert!(!body.contains("sk-live-very-secret"), "{body}");
    assert_eq!(seen["events"][0]["payload"]["event"], "tool_call_requested");
    assert_eq!(
        seen["events"][0]["payload"]["argument_keys"],
        json!(["command"])
    );
    assert_eq!(seen["events"][1]["payload"]["event"], "turn_completed");
    assert_eq!(seen["events"][1]["seq"], 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_observer_never_blocks_event_emission() {
    let fixture = Fixture::new();
    let module = load(fixture.mock("stall", vec![]));
    let mounted = mount(&module, &fixture.context(Services::default()));
    let observer = mounted.observer();
    let started = Instant::now();
    for seq in 0..20_000 {
        observer.observe(&event(seq, tool_requested("x")));
    }
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "emission took {:?}",
        started.elapsed()
    );
    module.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn watchers_require_session_notify_and_return_bounded_notices() {
    let fixture = Fixture::new();
    let ungranted = load(fixture.mock("full", vec![]));
    let mounted = mount(&ungranted, &fixture.context(Services::default()));
    assert!(mounted.watcher().is_none());
    assert!(
        mounted
            .health
            .contribution_diagnostics()
            .iter()
            .any(|d| d.contains("session_notify capability was not granted")),
        "{:?}",
        mounted.health.contribution_diagnostics()
    );
    // Other contributions stay mounted.
    call_tool(&mounted.tool("echo"), json!({})).await.unwrap();

    let granted = load(fixture.mock("full", vec![grant(C::SessionNotify, &[])]));
    let mounted = mount(&granted, &fixture.context(Services::default()));
    let watcher = mounted.watcher().unwrap();
    let notices = watcher.poll(&session()).await.unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].text, "notice 0");
    mounted.mode("many-notices").await;
    let error = watcher.poll(&session()).await.unwrap_err();
    assert!(error.to_string().contains("notices"), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_items_are_cached_and_never_wait_on_ipc() {
    let fixture = Fixture::new();
    let module = load(fixture.mock("full", vec![]));
    let mounted = mount(&module, &fixture.context(Services::default()));
    mounted
        .status_label(|label| label == "calls=0 review=false")
        .await;
    call_tool(&mounted.tool("echo"), json!({})).await.unwrap();
    mounted
        .status_label(|label| label == "calls=1 review=false")
        .await;
    mounted.message("toggle", "").await;
    mounted
        .status_label(|label| label == "calls=1 review=true")
        .await;
    let item = mounted.status().current().unwrap();
    assert_eq!(item.name(), "process_4_mock_mock.mode");
    assert_eq!(item.severity(), Some(smith_module::StatusSeverity::Info));

    // While a call holds the extension, rendering still returns at once.
    let hung = mounted.tool("hang");
    let pending = tokio::spawn(async move { call_tool(&hung, json!({})).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let started = Instant::now();
    assert!(mounted.status().current().is_some());
    assert!(started.elapsed() < Duration::from_millis(5));
    pending.abort();

    // Malformed status items keep the previous value and record a diagnostic.
    mounted.mode("bad-status").await;
    call_tool(&mounted.tool("echo"), json!({})).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        mounted
            .status()
            .current()
            .unwrap()
            .label()
            .starts_with("calls=")
    );
    assert!(
        mounted
            .health
            .contribution_diagnostics()
            .iter()
            .any(|d| d.contains("status.mode"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn credentials_are_scrubbed_and_stderr_stays_off_terminal_redacted() {
    let fixture = Fixture::new();
    let mut config = fixture.mock("full", vec![]);
    config
        .env
        .insert("MOCK_SECRET".into(), "sk-test-super-secret".into());
    config.env.insert("MOCK_CHECK_VAR".into(), "PATH".into());
    config.scrubbed_env_vars = vec!["PATH".into()];
    let module = load(config);
    let mounted = mount(&module, &fixture.context(Services::default()));
    call_tool(&mounted.tool("echo"), json!({})).await.unwrap();
    let instance = module.instances().pop().unwrap();
    let mut tail = Vec::new();
    for _ in 0..200 {
        tail = instance.stderr_tail();
        if tail.iter().any(|line| line.starts_with("check PATH=")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        tail.contains(&"mock extension starting scenario=full".to_owned()),
        "{tail:?}"
    );
    assert!(tail.contains(&"token=[redacted]".to_owned()), "{tail:?}");
    assert!(tail.contains(&"check PATH=absent".to_owned()), "{tail:?}");
    assert!(
        tail.iter()
            .all(|line| !line.contains("sk-test-super-secret"))
    );
    assert!(tail.len() <= STDERR_TAIL_LINES);
    assert_eq!(module.stderr_tail(), tail);

    // Without scrubbing the variable is inherited.
    let mut config = fixture.mock("full", vec![]);
    config.env.insert("MOCK_CHECK_VAR".into(), "PATH".into());
    let module = load(config);
    let _mounted = mount(&module, &fixture.context(Services::default()));
    let instance = module.instances().pop().unwrap();
    for _ in 0..200 {
        if instance
            .stderr_tail()
            .iter()
            .any(|line| line.starts_with("check PATH="))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        instance
            .stderr_tail()
            .contains(&"check PATH=present".to_owned())
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn processes_exit_on_shutdown_and_on_drop() {
    let fixture = Fixture::new();
    let module = load(fixture.mock("full", vec![]));
    let mounted = mount(&module, &fixture.context(Services::default()));
    let instance = module.instances().pop().unwrap();
    let pid = instance.pid().unwrap();
    assert!(alive(pid));
    instance.shutdown().await;
    assert!(gone(pid).await, "shutdown reaps the process");
    let stopped = call_tool(&mounted.tool("echo"), json!({}))
        .await
        .unwrap_err();
    assert!(stopped.to_string().contains("stopped"), "{stopped}");
    drop(mounted);
    drop(instance);

    let mounted = mount(&module, &fixture.context(Services::default()));
    let pid = module.instances().pop().unwrap().pid().unwrap();
    drop(mounted);
    assert!(
        gone(pid).await,
        "dropping every contribution stops the process"
    );
    assert!(module.instances().is_empty());

    let _mounted = mount(&module, &fixture.context(Services::default()));
    let pid = module.instances().pop().unwrap().pid().unwrap();
    module.shutdown().await;
    assert!(gone(pid).await);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extensions_run_under_the_hidden_watchdog() {
    let fixture = Fixture::new();
    let log = fixture.data.join("watchdog.log");
    let mut config = fixture.mock("full", vec![]);
    config.watchdog_executable = Some(mock_bin());
    config.env.insert(
        "MOCK_WATCHDOG_LOG".into(),
        log.to_string_lossy().into_owned(),
    );
    let module = load(config);
    let mounted = mount(&module, &fixture.context(Services::default()));
    let instance = module.instances().pop().unwrap();
    assert!(instance.is_supervised());
    let recorded = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        recorded,
        format!(
            "--parent {} --group -- {} full",
            std::process::id(),
            mock_bin().display()
        )
    );
    let echo = call_tool(&mounted.tool("echo"), json!({})).await.unwrap();
    assert_eq!(outcome_text(&echo), "echo:{}");
    let pid = instance.pid().unwrap();
    drop(mounted);
    drop(instance);
    assert!(gone(pid).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_extension_that_hangs_on_every_restart_is_disabled() {
    let fixture = Fixture::new();
    let marker = fixture.data.join("slow-start");
    let mut config = fixture.mock("full", vec![]);
    config.env.insert(
        "MOCK_SLOW_START_FILE".into(),
        marker.to_string_lossy().into_owned(),
    );
    let module = ProcessModule::load_with(
        config,
        smith_process_host::ProcessDeadlines {
            initialize: Duration::from_millis(700),
            pipeline: Duration::from_millis(50),
            ..fast()
        },
    )
    .unwrap();
    let mounted = mount(&module, &fixture.context(Services::default()));
    // Each restart now needs longer than the handshake allows.
    std::fs::write(&marker, "").unwrap();
    call_tool(&mounted.tool("crash"), json!({}))
        .await
        .unwrap_err();
    // Hooks give up long before an attempt ends, so none sees its result.
    for _ in 0..60 {
        mounted
            .context_contributor()
            .contribute(&context_view())
            .await
            .unwrap();
        if mounted.health.failure().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let reason = mounted
        .health
        .failure()
        .expect("disabled after three failures");
    assert!(reason.contains("restart"), "{reason}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_for_a_busy_extension_counts_against_the_deadline() {
    let fixture = Fixture::new();
    let model = Arc::new(FakeModel::slow(Duration::from_millis(1500)));
    let module = ProcessModule::load_with(
        fixture.mock("full", vec![grant(C::Model, &[])]),
        smith_process_host::ProcessDeadlines {
            command: Duration::from_millis(300),
            ..fast()
        },
    )
    .unwrap();
    let mounted = mount(
        &module,
        &fixture.context(Services {
            model: Some(model.clone()),
            history: None,
        }),
    );
    let tool = mounted.tool("complete");
    let completing = tokio::spawn(async move { call_tool(&tool, json!({})).await });
    while model.calls() == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let started = Instant::now();
    let patch = mounted
        .context_contributor()
        .contribute(&context_view())
        .await
        .unwrap();
    assert!(patch.fragments.is_empty(), "fails open while busy");
    let busy = mounted.command("say", "").await.unwrap_err();
    assert!(busy.to_string().contains("busy"), "{busy}");
    assert!(
        started.elapsed() < Duration::from_millis(1000),
        "waited {:?}",
        started.elapsed()
    );
    completing.await.unwrap().unwrap();
    assert!(mounted.health.failure().is_none());
    // The hook may have been a restriction, so its absence is not silent.
    let diagnostics = mounted.health.contribution_diagnostics();
    assert!(
        diagnostics
            .iter()
            .any(|line| line.contains("context contributor") && line.contains("skipped")),
        "{diagnostics:?}"
    );
    call_tool(&mounted.tool("echo"), json!({})).await.unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_extension_never_starts_without_its_watchdog() {
    let fixture = Fixture::new();
    let mut config = fixture.mock("full", vec![]);
    config.watchdog_executable = Some(fixture.data.join("missing-smith"));
    let error = ProcessModule::load_with(config, fast()).unwrap_err();
    assert!(
        matches!(&error, smith_process_host::ProcessError::Spawn(reason) if reason.contains("missing-smith")),
        "{error}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hook_that_lost_its_budget_in_the_queue_is_not_a_failure() {
    let fixture = Fixture::new();
    let model = Arc::new(FakeModel::slow(Duration::from_millis(250)));
    let module = ProcessModule::load_with(
        fixture.mock("full", vec![grant(C::Model, &[])]),
        smith_process_host::ProcessDeadlines {
            pipeline: Duration::from_millis(400),
            ..fast()
        },
    )
    .unwrap();
    let mounted = mount(
        &module,
        &fixture.context(Services {
            model: Some(model.clone()),
            history: None,
        }),
    );
    // The hook gets its turn after about 250 ms, and then never an answer.
    mounted.mode("hang").await;
    for call in 0..4 {
        let tool = mounted.tool("complete");
        let completing = tokio::spawn(async move { call_tool(&tool, json!({})).await });
        while model.calls() == call {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let view = context_view();
        let patch = mounted.context_contributor().contribute(&view).await;
        assert!(patch.unwrap().fragments.is_empty());
        completing.await.unwrap().unwrap();
    }
    assert!(mounted.health.failure().is_none());
}

/// The watchdog stops the extension's whole group before it exits itself.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_watchdog_is_given_time_to_finish_its_cleanup() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    let cleaned = fixture.data.join("cleaned");
    let watchdog = fixture.data.join("watchdog.sh");
    // Drops `mcp-watchdog --parent <pid> --group --` and runs the rest.
    std::fs::write(
        &watchdog,
        format!(
            "#!/bin/sh\nshift 5\ntrap 'sleep 1.3; echo done > \"{}\"; exit 0' TERM\nexec 3<&0\n\"$@\" <&3 &\nexec 3<&-\nwhile :; do sleep 0.05; done\n",
            cleaned.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&watchdog, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut config = fixture.mock("full", vec![]);
    config.watchdog_executable = Some(watchdog);
    let module = load(config);
    std::fs::remove_file(&cleaned).ok();
    let mounted = mount(&module, &fixture.context(Services::default()));
    call_tool(&mounted.tool("echo"), json!({})).await.unwrap();
    module.shutdown().await;
    assert!(
        cleaned.exists(),
        "the watchdog was killed during its cleanup"
    );
}
