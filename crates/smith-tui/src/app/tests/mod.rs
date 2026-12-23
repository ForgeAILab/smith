#[cfg(test)]
mod tests {
    use super::*;
    use agent_runtime_core::approval::{
        ApprovalDecision, ApprovalOrigin, ApprovalPolicy, ApprovalRequest,
    };
    use agent_runtime_core::cancel::CancelReason;
    use agent_runtime_core::clock::{Deadline, SystemClock, Timestamp};
    use agent_runtime_core::delegation::WorkspacePolicy;
    use agent_runtime_core::error::RuntimeError;
    use agent_runtime_core::goal::{
        GoalProjection, GoalStatus, GoalTokenUsage, GoalUsageProvenance,
    };
    use agent_runtime_core::ids::{
        AttemptId, ChildId, EventId, GoalId, InteractionRequestId, QuestionId, RequestId,
        SessionId, SteerId, ToolCallId, TurnId,
    };
    use agent_runtime_core::interaction::InteractionSensitivity;
    use agent_runtime_core::manifest::{ActivatedCapability, SegmentKind};
    use agent_runtime_core::provider::{ModelId, ProviderAttemptPurpose};
    use agent_runtime_core::tool::{PreparedToolCall, ToolCallDisplay, ToolEffects};
    use agent_runtime_core::usage::{
        CounterKind, Provenance, UsageDelta, UsageRecord, UsageSource,
    };
    use crossterm::event::{
        KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use smith_runtime::client::{
        CacheState, ChildPhase, ChildRecoveryState, EstimationConfidence,
        GoalUpdateCause, PlanItemStatus, SmithEvent as EventEnvelope,
        SmithEventKind as RuntimeEvent, TurnFinish,
    };
    use smith_host::approval::InteractiveApproval;

    use crate::app::MouseOutcome;
    use crate::commands::{
        self, AdvisorChoice, GoalAction, HostCommand, SelectionCommand, SessionControl,
    };
    use crate::questionnaire::{QuestionnaireChoice, QuestionnaireForm, QuestionnaireQuestion};
    use crate::transcript::{Block, LocalResult, ToolStatus};
    use ratatui::layout::Rect;

    fn revert_preview(
        scope: &str,
        fingerprint: &str,
        text: &str,
    ) -> smith_client::recovery_report::RevertPreview {
        smith_client::recovery_report::RevertPreview {
            scope: scope.to_owned(),
            fingerprint: fingerprint.to_owned(),
            origin: smith_client::recovery_report::RevertOrigin::Unknown,
            patch: recovery_preview(text).patch,
        }
    }

    fn recovery_preview(text: &str) -> smith_client::recovery_report::RecoveryPreview {
        smith_client::recovery_report::RecoveryPreview {
            patch: vec![smith_client::diff_report::DiffLine {
                kind: smith_client::diff_report::DiffLineKind::Context,
                text: text.to_owned(),
            }],
        }
    }

    fn fingerprint(seed: &str) -> agent_runtime_registry::Fingerprint {
        agent_runtime_registry::Fingerprint::of(seed)
    }

    /// One child's transcript rendered back to comparable one-liners.
    ///
    /// The child's history is [`Block`]s, exactly like the root timeline's;
    /// this only flattens them so an assertion can read as a list.
    fn child_log(app: &App, child: &str) -> Vec<String> {
        app.child_blocks(child)
            .iter()
            .map(|block| match block {
                Block::Notice { kind: source, text } => format!("{} · {text}", source.label()),
                Block::Tool { name, status, .. } => format!("{} {name}", status.label()),
                Block::Assistant { text, .. } => format!("completed: {text}"),
                Block::Error { message } => format!("failed: {message}"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    fn app() -> App {
        let mut app = App::new("gpt-5.3", "~/work/api");
        app.set_resources(RuntimeResources {
            models: vec![ResourceEntry::new(
                "local/model-2",
                "local/model-2",
                "configured limits",
            )],
            providers: vec![ResourceEntry::new(
                "local",
                "local",
                "openai-compatible · 1 model",
            )],
            connections: vec![
                ResourceEntry::new("local", "local", "API key · connected"),
                ResourceEntry::new("openrouter", "OpenRouter", "API key · available"),
                ResourceEntry::new("chatgpt", "ChatGPT", "Smith OAuth · experimental"),
            ],
            disconnections: vec![ResourceEntry::new(
                "local",
                "local",
                "API key · connected",
            )],
            profiles: vec![ResourceEntry::new("work", "work", "local/model-2")],
            sessions: vec![ResourceEntry::new(
                "session-7",
                "session-7 · recent work",
                "2 turns · local/model-2",
            )],
            thinking: vec![
                ResourceEntry::new("default", "provider default", "clear override"),
                ResourceEntry::new("on", "on", "enable thinking"),
                ResourceEntry::new("off", "off", "disable thinking"),
            ],
            efforts: vec![
                ResourceEntry::new("default", "provider default", "clear override"),
                ResourceEntry::new("low", "low", "advertised effort"),
                ResourceEntry::new("high", "high", "advertised effort"),
            ],
            current_session: Some("current-session".into()),
            ..RuntimeResources::default()
        });
        app
    }

    fn assert_feedback_hint(app: &App, expected: &str) {
        assert_eq!(
            app.feedback_notice().map(|notice| notice.text.as_str()),
            Some(expected),
        );
        assert!(!app.transcript.blocks().iter().any(|block| {
            matches!(block, Block::Notice { text, .. } if text == expected)
        }));
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 40))
                .expect("test terminal");
        terminal
            .draw(|frame| crate::render::draw(frame, app, crate::theme::Theme::new()))
            .expect("frame");
        let buffer = terminal.backend().buffer();
        let hint = (0..160)
            .map(|x| buffer[(x, 39)].symbol())
            .collect::<String>();
        assert!(hint.contains(expected), "{hint}");
    }

    fn expect_whole_submission(action: Option<Action>) -> PreparedSubmission {
        match action {
            Some(Action::Submit {
                submission,
                target: SubmissionTarget::WholeTurn,
            }) => submission,
            other => panic!("expected a prepared whole-turn submission, got {other:?}"),
        }
    }

    fn event(payload: RuntimeEvent) -> EventEnvelope {
        event_at(Timestamp::ZERO, payload)
    }

    /// A tool request as any agent's stream reports one: the call's identity
    /// and its argument shape, never the values.
    fn tool_requested(call: &str, name: &str) -> RuntimeEvent {
        RuntimeEvent::ToolCallRequested {
            call: ToolCallId::new(call),
            name: name.to_owned(),
            argument_keys: vec!["path".to_owned()],
            argument_fingerprint: agent_runtime_registry::Fingerprint::of("arguments"),
            arguments: None,
        }
    }

    fn tool_completed(call: &str, name: &str, is_error: bool) -> RuntimeEvent {
        RuntimeEvent::ToolCallCompleted {
            call: ToolCallId::new(call),
            name: name.to_owned(),
            is_error,
        }
    }

    fn event_at(timestamp: Timestamp, payload: RuntimeEvent) -> EventEnvelope {
        EventEnvelope::new(
            0,
            EventId::new("e"),
            SessionId::new("s"),
            None,
            timestamp,
            payload,
        )
    }

    fn turn_event(turn: &str, payload: RuntimeEvent) -> EventEnvelope {
        EventEnvelope::new(
            0,
            EventId::new(format!("event-{turn}")),
            SessionId::new("s"),
            Some(TurnId::new(turn)),
            Timestamp::ZERO,
            payload,
        )
    }

    fn text_delta(text: &str) -> RuntimeEvent {
        RuntimeEvent::TextDelta {
            request: RequestId::new("request-fixture"),
            attempt: AttemptId::new("attempt-fixture"),
            text: text.to_owned(),
        }
    }

    fn goal_projection(status: GoalStatus, charged_tokens: Option<u64>) -> GoalProjection {
        GoalProjection {
            id: GoalId::new("goal-1"),
            generation: 3,
            objective: "Ship persistent goals".into(),
            status,
            token_budget: Some(100),
            usage: GoalTokenUsage {
                charged_tokens,
                provenance: if charged_tokens.is_some() {
                    GoalUsageProvenance::ProviderReported
                } else {
                    GoalUsageProvenance::Unknown
                },
                active_elapsed_ms: 1_250,
            },
            created_at: Timestamp(10),
            updated_at: Timestamp(20),
            stopped_reason: None,
        }
    }

    fn commit_output() -> RuntimeEvent {
        RuntimeEvent::ProviderAttemptOutputCommitted {
            request: RequestId::new("request-fixture"),
            attempt: AttemptId::new("attempt-fixture"),
        }
    }

    fn discard_output() -> RuntimeEvent {
        RuntimeEvent::ProviderAttemptOutputDiscarded {
            request: RequestId::new("request-fixture"),
            attempt: AttemptId::new("attempt-fixture"),
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn ctrl(ch: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
    }

    fn questionnaire_form(request_id: &str, deadline: Deadline) -> QuestionnaireForm {
        QuestionnaireForm::new(
            request_id,
            vec![QuestionnaireQuestion::new(
                "direction",
                "Direction",
                "Which direction should Smith take?",
                vec![
                    QuestionnaireChoice::new("minimal", "Minimal"),
                    QuestionnaireChoice::new("complete", "Complete"),
                ],
            )],
            deadline,
        )
        .expect("valid questionnaire fixture")
    }

    fn type_text(app: &mut App, text: &str) {
        for ch in text.chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
    }

    async fn prompt(tool: &str) -> ApprovalPrompt {
        prompt_with(tool, serde_json::json!({"command": "rm -rf build"})).await
    }

    async fn prompt_with(tool: &str, arguments: serde_json::Value) -> ApprovalPrompt {
        pending_prompt_with(tool, arguments).await.0
    }

    async fn pending_prompt_with(
        tool: &str,
        arguments: serde_json::Value,
    ) -> (ApprovalPrompt, tokio::task::JoinHandle<ApprovalDecision>) {
        pending_prompt_with_deadline(tool, arguments, Deadline::never()).await
    }

    async fn pending_prompt_with_deadline(
        tool: &str,
        arguments: serde_json::Value,
        deadline: Deadline,
    ) -> (ApprovalPrompt, tokio::task::JoinHandle<ApprovalDecision>) {
        pending_prompt_with_id("c1", tool, arguments, deadline).await
    }

    async fn pending_prompt_with_id(
        call_id: &str,
        tool: &str,
        arguments: serde_json::Value,
        deadline: Deadline,
    ) -> (ApprovalPrompt, tokio::task::JoinHandle<ApprovalDecision>) {
        // The simplest way to obtain a real prompt is to drive the policy the
        // runtime would call.
        let (policy, mut requests) = InteractiveApproval::new(1);
        let tool = tool.to_owned();
        let call_id = call_id.to_owned();
        let decision = tokio::spawn(async move {
            let effects = ToolEffects::read_only().with_write("/repo");
            let (permissions, resource) = effects.authorization_request(&tool, "/repo");
            let request = ApprovalRequest::new(
                PreparedToolCall::new(
                    ToolCallId::new(call_id),
                    &tool,
                    arguments,
                    permissions,
                    resource,
                    effects,
                    ToolCallDisplay::new(format!("Run {tool}")),
                ),
                deadline,
                ApprovalOrigin::new(
                    agent_runtime_core::ids::SessionId::new("session-1"),
                    RequestId::new("request-1"),
                ),
            );
            policy.decide(&request).await
        });
        let prompt = requests.recv().await.expect("an approval prompt");
        (prompt, decision)
    }

    fn agent_first_app() -> App {
        let mut app = app();
        app.status.switch_model(Some("zai".to_owned()), "glm-5.2");
        app.status.set_agent("build");
        app.set_resources(RuntimeResources {
            files: vec![ResourceEntry::new(
                "file:src/lib.rs",
                "src/lib.rs",
                "file · 42 bytes",
            )],
            child_agents: vec![ResourceEntry::new(
                "agent:review",
                "review",
                "child profile · review · zai/glm-5.2 · ctx 131072 · custom instructions configured",
            )],
            main_profiles: vec![
                ResourceEntry::new("build", "build", "coding").active(true),
                ResourceEntry::new("plan", "plan", "read-only planning"),
                ResourceEntry::new("review", "review", "read-only review"),
            ],
            ..app.resources.clone()
        });
        app
    }

    include!("reducer.rs");
    include!("pending_input.rs");
    include!("file_commands.rs");
    include!("extensions.rs");
    include!("input.rs");
    include!("prompts.rs");
    include!("confirmations.rs");
    include!("interaction_defects.rs");
    include!("key_ordering.rs");
    include!("keymap.rs");
    include!("resources.rs");
    include!("child_lifecycle.rs");
    include!("child_transcript.rs");
    include!("rotation.rs");
    include!("background_tasks.rs");
}
