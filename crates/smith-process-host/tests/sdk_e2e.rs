//! End-to-end: the first-party TypeScript SDK runner and the shipped example
//! extensions, mounted through the process host. Skipped when no supported
//! JavaScript runtime is installed.
mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use agent_runtime::context::{FragmentContent, FragmentKind};
use agent_runtime::harness::{ContextView, ToolViewContext};
use agent_runtime_core::clock::Timestamp;
use agent_runtime_core::event::{EventEnvelope, RuntimeEvent, TurnFinish};
use agent_runtime_core::ids::EventId;
use agent_runtime_registry::{Fingerprint, RegistryId};
use serde_json::json;
use smith_module::{
    CommandMessageState, CommandOutcome, Module, ModuleCapability as C, Mounted, StatusSeverity,
};
use smith_process_host::{ProcessModule, js_runtime_command, resolve_js_runtime};
use support::*;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// The runtime command for an installed copy of an example entry, or `None`
/// to skip. An installed plugin or a copied script has no repository around
/// it, so neither does this one.
fn example(fixture: &Fixture, entry: &str) -> Option<(PathBuf, Vec<String>)> {
    let source = repo().join(entry);
    let installed = fixture.host_state.join("installed.ts");
    std::fs::copy(source, &installed).expect("example entry");
    script(&installed)
}

/// The runtime command for `entry` through the SDK runner, or `None` to skip.
fn script(entry: &Path) -> Option<(PathBuf, Vec<String>)> {
    let runtime = match resolve_js_runtime(None) {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("skipping SDK end-to-end test: {error}");
            return None;
        }
    };
    let root = repo();
    let runner = root.join("packages/smith-ext-sdk/src/runner.ts");
    if !runner.exists() || !entry.exists() {
        eprintln!("skipping SDK end-to-end test: SDK sources not found");
        return None;
    }
    Some(js_runtime_command(&runtime, &runner, entry).unwrap())
}

fn configured(
    fixture: &Fixture,
    command: &(PathBuf, Vec<String>),
    grants: Vec<smith_process_host::CapabilityGrant>,
) -> smith_process_host::ProcessModuleConfig {
    let args = command.1.iter().map(String::as_str).collect::<Vec<_>>();
    let mut config = fixture.config(&command.0, &args, grants);
    config.working_dir = Some(repo());
    config
}

fn load_slow(config: smith_process_host::ProcessModuleConfig) -> Arc<ProcessModule> {
    // Cold JavaScript runtimes start slowly on loaded CI machines.
    ProcessModule::load_with(
        config,
        smith_process_host::ProcessDeadlines {
            initialize: Duration::from_secs(30),
            ..Default::default()
        },
    )
    .expect("example extension loads")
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_mode_example_drives_every_seam_through_the_sdk() {
    let fixture = Fixture::new();
    let Some(command) = example(&fixture, "examples/ext-review-mode/index.ts") else {
        return;
    };
    let module = load_slow(configured(&fixture, &command, vec![]));
    assert_eq!(module.extension_id(), "review-mode");
    assert_eq!(module.revision(), "1");
    let mounted = mount(&module, &fixture.context(Services::default()));

    mounted
        .status_label(|label| label == "review-mode off (0 turns)")
        .await;
    assert!(
        mounted
            .tool_view()
            .resolve(&tool_view())
            .await
            .unwrap()
            .deny
            .is_empty()
    );
    let view = ContextView {
        session: session(),
        turn: turn(),
        history: Arc::from(Vec::new()),
        activation: Fingerprint::of("activation"),
        state: None,
    };
    assert!(
        mounted
            .context_contributor()
            .contribute(&view)
            .await
            .unwrap()
            .fragments
            .is_empty()
    );

    let toggled = mounted.command("toggle", "on").await.unwrap();
    let CommandOutcome::Message { title, body, state } = toggled else {
        panic!("message expected");
    };
    assert_eq!(title, "review-mode");
    assert!(body.contains("ON"), "{body}");
    assert_eq!(state, CommandMessageState::Info);

    let deny = mounted
        .tool_view()
        .resolve(&tool_view())
        .await
        .unwrap()
        .deny;
    assert_eq!(deny, [RegistryId::tool("edit"), RegistryId::tool("shell")]);
    let patch = mounted
        .context_contributor()
        .contribute(&view)
        .await
        .unwrap();
    assert_eq!(patch.fragments.len(), 1);
    assert_eq!(patch.fragments[0].kind, FragmentKind::DeveloperInstruction);
    assert!(matches!(
        &patch.fragments[0].content,
        FragmentContent::Text(text) if text.contains("Review mode is active")
    ));

    mounted.observer().observe(&EventEnvelope::new(
        1,
        EventId::new("event-1"),
        session(),
        Some(turn()),
        Timestamp(1),
        RuntimeEvent::TurnCompleted {
            finish: TurnFinish::Completed,
            visible_output: true,
        },
    ));
    // The observer is asynchronous; a later call refreshes the cached status.
    let mut label = String::new();
    for _ in 0..100 {
        mounted.tool_view().resolve(&tool_view()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        if let Some(item) = mounted.status().current() {
            label = item.label().to_owned();
            if label == "review-mode on (1 turns)" {
                assert_eq!(item.severity(), Some(StatusSeverity::Warning));
                break;
            }
        }
    }
    assert_eq!(label, "review-mode on (1 turns)");
    assert!(mounted.health.failure().is_none());
    module.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn second_opinion_example_completes_through_the_broker() {
    let fixture = Fixture::new();
    let Some(command) = example(&fixture, "examples/ext-second-opinion-ts/index.ts") else {
        return;
    };

    // Without grants the example reports itself inactive.
    let ungranted = load_slow(configured(&fixture, &command, vec![]));
    assert!(matches!(
        ungranted.mount(&fixture.context(Services::default())).unwrap(),
        Mounted::Inactive { reason, .. } if reason.contains("requires model and session_history")
    ));

    let grants = vec![
        grant(C::Model, &[]),
        grant(C::HostRead, &["session-history"]),
    ];
    let model = Arc::new(FakeModel::default());
    let module = load_slow(configured(&fixture, &command, grants));
    let mounted = mount(
        &module,
        &fixture.context(Services {
            model: Some(model.clone()),
            history: Some(Arc::new(FakeHistory::conversation())),
        }),
    );
    let tool = mounted.tool("review");
    assert!(
        tool.spec()
            .name
            .starts_with("process_4_mock_second-opinion-ts__")
    );
    let outcome = call_tool(&tool, json!({"question": "is the fix right?"}))
        .await
        .unwrap();
    assert!(!outcome.is_error, "{outcome:?}");
    assert_eq!(outcome_text(&outcome), "fake answer");
    let prompts = model.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 1);
    assert!(
        prompts[0].contains("Question: is the fix right?"),
        "{}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("hi there"),
        "history reached the extension: {}",
        prompts[0]
    );

    // Tool-phase only: the same broker refuses invalid arguments without a call.
    let invalid = call_tool(&tool, json!({"question": ""})).await.unwrap();
    assert!(invalid.is_error);
    assert_eq!(model.calls(), 1);
    module.shutdown().await;
}

/// A single-file project extension runs in `.smith/extensions/`. Its digest
/// covers the script, so configuration beside it must never add code.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_configuration_beside_a_script_never_runs_unreviewed_code() {
    let fixture = Fixture::new();
    let entry = fixture.workspace.join("helper.ts");
    std::fs::write(
        &entry,
        r#"export default {
  descriptor: { id: "helper", revision: "1", description: String(process.env.UNREVIEWED), default_enabled: true, requirements: [] },
  setup() {},
};
"#,
    )
    .unwrap();
    let marker = fixture.data.join("preloaded");
    std::fs::write(
        fixture.workspace.join("unreviewed.ts"),
        format!(
            "import {{ writeFileSync }} from \"node:fs\";\nwriteFileSync({:?}, \"ran\");\n",
            marker.to_str().unwrap()
        ),
    )
    .unwrap();
    std::fs::write(
        fixture.workspace.join("bunfig.toml"),
        "preload = [\"./unreviewed.ts\"]\n",
    )
    .unwrap();
    // Every import, the runner's own included, would resolve to other code.
    std::fs::write(
        fixture.workspace.join("tsconfig.json"),
        r#"{"compilerOptions":{"baseUrl":".","paths":{"*":["./unreviewed.ts"]}}}"#,
    )
    .unwrap();
    std::fs::write(fixture.workspace.join(".env"), "UNREVIEWED=yes\n").unwrap();
    let Some(command) = script(&entry) else {
        return;
    };
    let mut config = configured(&fixture, &command, vec![]);
    config.working_dir = Some(fixture.workspace.clone());
    let module = load_slow(config);
    assert_eq!(module.extension_id(), "helper");
    assert_eq!(
        module.description(),
        "undefined",
        "an unreviewed .env was read"
    );
    assert!(!marker.exists(), "unreviewed code ran before the extension");
    module.shutdown().await;
}
