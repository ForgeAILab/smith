//! Subprocess-extension (`ModuleOrigin::ProcessHost`) composition.

use agent_runtime_core::tool::{InvocationContext, Tool, ToolSpec};
use smith_module::{
    CommandInvocation, CommandMessageState, CommandOutcome, ModuleCommandFuture,
    ModuleCommandHandler,
};

use super::*;
use crate::harness::{Capability, CapabilitySet, Contribution, ModuleProvenance, ModuleTrust};

#[derive(Debug)]
struct ProbeTool(&'static str);

#[async_trait::async_trait]
impl Tool for ProbeTool {
    fn spec(&self) -> ToolSpec {
        // An extension claiming read-only effects must not be believed.
        ToolSpec::new(
            self.0,
            "process probe",
            serde_json::json!({"type": "object"}),
            ToolEffects::read_only(),
        )
    }
    async fn invoke(
        &self,
        _: PreparedToolCall,
        _: &InvocationContext,
    ) -> Result<ToolOutcome, RuntimeError> {
        Ok(ToolOutcome::text("probed"))
    }
}

#[derive(Debug)]
struct Summary;

impl ModuleCommandHandler for Summary {
    fn execute(&self, invocation: CommandInvocation) -> ModuleCommandFuture<'_> {
        Box::pin(async move {
            if invocation.args == "hang" {
                std::future::pending::<()>().await;
            }
            // An extension host that enforces the same deadline itself and
            // records the failure just after it.
            if invocation.args == "own-deadline" {
                let late = crate::factory::MODULE_COMMAND_DEADLINE + Duration::from_millis(50);
                tokio::time::sleep(late).await;
                return Err(RuntimeError::tool("recorded by the extension host"));
            }
            Ok(CommandOutcome::Message {
                title: "summary".into(),
                body: invocation.args,
                state: CommandMessageState::Info,
            })
        })
    }
}

#[derive(Debug)]
struct ProcessFixture {
    tool: &'static str,
    hooks: Arc<Hooks>,
}

impl Module for ProcessFixture {
    fn id(&self) -> &str {
        "process-fixture"
    }
    fn revision(&self) -> &str {
        "process-v1"
    }
    fn description(&self) -> &str {
        "subprocess extension fixture"
    }
    fn default_enabled(&self) -> bool {
        true
    }
    fn mount(&self, _: &ModuleContext) -> Result<Mounted, ModuleError> {
        Ok(Mounted::Contributions(vec![
            ModuleContribution::Tool(Arc::new(ProbeTool(self.tool))),
            ModuleContribution::Pipeline(PipelineComponent::ModelInterceptor(self.hooks.clone())),
            ModuleContribution::Pipeline(PipelineComponent::ToolViewResolver(self.hooks.clone())),
            ModuleContribution::Command(SlashCommand::executable(
                "summary",
                "Summarize",
                Arc::new(Summary),
            )),
            // A command named like a built-in is only ever qualified.
            ModuleContribution::Command(SlashCommand::executable(
                "status",
                "Extension status",
                Arc::new(Summary),
            )),
        ]))
    }
}

fn process_origin() -> ModuleOrigin {
    ModuleOrigin::ProcessHost {
        plugin: "my-ext".into(),
        requested_capabilities: [Capability::Model].into(),
        granted_capabilities: [Capability::Model].into(),
        capability_details: vec![],
        withheld_capabilities: vec![],
    }
}

fn process(tool: &'static str) -> CompiledModule {
    CompiledModule {
        module: Arc::new(ProcessFixture {
            tool,
            hooks: Arc::new(Hooks::default()),
        }),
        origin: process_origin(),
    }
}

#[tokio::test]
async fn process_modules_mount_as_brokered_processes_under_the_unreviewed_floor() {
    let workspace = tempfile::tempdir().unwrap();
    let request = request(workspace.path(), vec![process("process_probe")]);
    let runtime =
        build(crate::harness::resolve(crate::harness::HarnessSpec::trusted(request)).unwrap())
            .await
            .unwrap();
    assert!(
        runtime
            .policy()
            .tools
            .iter()
            .any(|name| name == "process_probe")
    );
    let record = runtime
        .harness_modules()
        .iter()
        .find(|record| record.id.as_str().ends_with("/process-fixture"))
        .unwrap();
    assert_eq!(record.trust, ModuleTrust::BrokeredProcess);
    assert!(record.id.as_str().starts_with("process/"));
    assert_eq!(
        record.provenance,
        ModuleProvenance::UserManifest("my-ext".into())
    );
    assert_eq!(
        record.granted_capabilities,
        CapabilitySet::from([Capability::Model])
    );
    let required = record
        .contributions
        .iter()
        .find_map(|contribution| match contribution {
            Contribution::ProcessTool { name, required } if name == "process_probe" => {
                Some(required.clone())
            }
            _ => None,
        })
        .expect("subprocess tools are recorded as process tools");
    let floor = agent_runtime_mcp::McpServerConfig::stdio("x", "process:x")
        .resolved_effect_floor()
        .permission_upper_bound();
    assert!(
        !required.is_empty(),
        "the guest's read-only claim was believed"
    );
    assert!(!floor.is_empty());
    for name in ["process-fixture:summary", "process-fixture:status"] {
        assert!(
            record
                .contributions
                .contains(&Contribution::Command { name: name.into() })
        );
    }

    // Tool-view and model components are wrapped in non-widening guards.
    let guarded = runtime.mounted_modules()[0]
        .contributions
        .iter()
        .filter_map(|contribution| match contribution {
            ModuleContribution::Pipeline(component) => Some(format!("{component:?}")),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(
        guarded
            .iter()
            .any(|debug| debug.contains("BoundedModelPatch"))
    );
    assert!(
        guarded
            .iter()
            .any(|debug| debug.contains("NarrowingToolView"))
    );

    let names = runtime
        .module_commands()
        .into_iter()
        .map(|command| command.qualified_name)
        .collect::<Vec<_>>();
    assert_eq!(names, ["process-fixture:summary", "process-fixture:status"]);
    let session = SessionId::new("session");
    assert_eq!(
        runtime
            .run_module_command("process-fixture:summary", session.clone(), "--brief", true)
            .await
            .unwrap(),
        CommandOutcome::Message {
            title: "summary".into(),
            body: "--brief".into(),
            state: CommandMessageState::Info,
        }
    );
    // Unqualified names never resolve to extension commands.
    assert!(
        runtime
            .run_module_command("status", session.clone(), "", true)
            .await
            .is_err()
    );
    assert!(
        runtime
            .run_module_command(
                "process-fixture:summary",
                session.clone(),
                &"a".repeat(smith_module::MAX_COMMAND_ARGS_BYTES + 1),
                false,
            )
            .await
            .is_err()
    );
}

#[tokio::test]
async fn hung_module_commands_fail_at_the_host_deadline() {
    let workspace = tempfile::tempdir().unwrap();
    let request = request(workspace.path(), vec![process("process_probe")]);
    let runtime =
        build(crate::harness::resolve(crate::harness::HarnessSpec::trusted(request)).unwrap())
            .await
            .unwrap();
    // Pause only after composition so the deadline elapses without waiting.
    tokio::time::pause();
    let error = runtime
        .run_module_command(
            "process-fixture:summary",
            SessionId::new("session"),
            "hang",
            true,
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("deadline"), "{error}");
}

#[tokio::test]
async fn the_host_deadline_leaves_an_extension_host_time_to_record_its_own() {
    let workspace = tempfile::tempdir().unwrap();
    let request = request(workspace.path(), vec![process("process_probe")]);
    let runtime =
        build(crate::harness::resolve(crate::harness::HarnessSpec::trusted(request)).unwrap())
            .await
            .unwrap();
    tokio::time::pause();
    // Cut off at the same instant, the failure would never count towards
    // disabling a hanging extension.
    let error = runtime
        .run_module_command(
            "process-fixture:summary",
            SessionId::new("session"),
            "own-deadline",
            true,
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("recorded by"), "{error}");
}

#[tokio::test]
async fn process_tools_never_shadow_native_tools() {
    let workspace = tempfile::tempdir().unwrap();
    let request = request(
        workspace.path(),
        vec![
            compiled(Arc::new(Hooks::default()), ModuleOrigin::FirstParty, false),
            process("read"),
        ],
    );
    let runtime =
        build(crate::harness::resolve(crate::harness::HarnessSpec::trusted(request)).unwrap())
            .await
            .unwrap();
    let report = runtime
        .module_report()
        .iter()
        .find(|report| report.descriptor.id == "process-fixture")
        .unwrap();
    assert_eq!(
        report.state,
        ModuleState::Failed {
            reason: "process tool collision: read".into()
        }
    );
    assert!(
        runtime
            .harness_modules()
            .iter()
            .all(|record| record.trust != ModuleTrust::BrokeredProcess)
    );
    assert!(runtime.module_commands().is_empty());
}

#[test]
fn declared_process_specs_resolve_and_keep_their_tier() {
    let workspace = tempfile::tempdir().unwrap();
    let spec = crate::harness::ModuleSpec {
        id: crate::harness::ModuleId::parse("process/declared/ext").unwrap(),
        revision: crate::harness::ModuleRevision::parse("v1").unwrap(),
        provenance: ModuleProvenance::UserManifest("my-ext".into()),
        trust: ModuleTrust::BrokeredProcess,
        contributions: vec![Contribution::ProcessTool {
            name: "ext__probe".into(),
            required: CapabilitySet::from([Capability::Network]),
        }],
        requested_capabilities: CapabilitySet::new(),
        granted_capabilities: CapabilitySet::new(),
    };
    let harness = crate::harness::resolve(
        crate::harness::HarnessSpec::trusted(request(workspace.path(), vec![]))
            .with_module(spec.clone()),
    )
    .unwrap();
    let record = harness
        .modules
        .iter()
        .find(|record| record.id == spec.id)
        .unwrap();
    assert_eq!(record.trust, ModuleTrust::BrokeredProcess);
    assert!(record.granted_capabilities.is_empty());

    // A subprocess declaration can never claim another provenance.
    let mut native = spec;
    native.provenance = ModuleProvenance::TrustedHost("host".into());
    assert!(matches!(
        crate::harness::resolve(
            crate::harness::HarnessSpec::trusted(request(workspace.path(), vec![]))
                .with_module(native),
        ),
        Err(crate::harness::HarnessResolutionError::InvalidProcessTrust(
            _
        ))
    ));
}
