#[cfg(test)]
mod tests {
    use super::*;
    use agent_runtime::registry::Permission;
    use agent_runtime_core::approval::{ApprovalOrigin, ApprovalPolicy, ApprovalRequest};
    use agent_runtime_core::cancel::CancelReason;
    use agent_runtime_core::clock::{Deadline, SystemClock, Timestamp};
    use agent_runtime_core::content::{ContentPart, Message, ToolCall, ToolResultBlock};
    use agent_runtime_core::goal::{
        GoalProjection, GoalStatus, GoalTokenUsage, GoalUsageProvenance,
    };
    use agent_runtime_core::ids::{
        AttemptId, EventId, GoalId, RequestId, SessionId, SteerId, ToolCallId, TurnId,
    };
    use agent_runtime_core::manifest::SegmentKind;
    use agent_runtime_core::security::{PermissionSet, SecurityResource};
    use agent_runtime_core::steer::SteerReceipt;
    use agent_runtime_core::tool::{PreparedToolCall, ToolCallDisplay, ToolEffects};
    use agent_runtime_core::usage::{
        CounterKind, Provenance, UsageDelta, UsageRecord, UsageSource,
    };
    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::style::{Color, Modifier};
    use smith_client::NoticeKind;
    use smith_client::status_report::{StatusGoal, StatusReport};
    use smith_runtime::client::{
        EstimationConfidence, PlanItemProjection, PlanItemStatus, PlanSensitivity,
        SmithEvent as EventEnvelope, SmithEventKind as RuntimeEvent, TurnFinish,
    };
    use unicode_width::UnicodeWidthStr;

    use crate::questionnaire::{QuestionnaireChoice, QuestionnaireForm, QuestionnaireQuestion};
    use crate::theme::glyph;
    use crate::transcript::{LocalResult, ToolStatus};

    fn recovery_preview(text: &str) -> smith_client::recovery_report::RecoveryPreview {
        smith_client::recovery_report::RecoveryPreview {
            patch: vec![smith_client::diff_report::DiffLine {
                kind: smith_client::diff_report::DiffLineKind::Context,
                text: text.to_owned(),
            }],
        }
    }

    fn status_report() -> StatusReport {
        StatusReport {
            session: "s1".to_owned(),
            profile: "dev".to_owned(),
            provider: "local".to_owned(),
            chatgpt_account: None,
            chatgpt_usage: None,
            model: "gpt-5.3".to_owned(),
            permission: "ask".to_owned(),
            reasoning: "provider default".to_owned(),
            reasoning_controls: "unsupported".to_owned(),
            advisor: "off · none configured".to_owned(),
        summary_start: "starts at 105,400 tokens (85% of the input budget)".into(),
            prompt_cache: "usage not reported".to_owned(),
            cache_maintenance: "off".to_owned(),
            resume_checkpoint: "not yet saved".to_owned(),
            project: "~/work/api".to_owned(),
            git: "clean".to_owned(),
            goal: StatusGoal::None,
            children: 0,
            usage: "nothing spent yet".to_owned(),
            cost: "nothing spent yet".to_owned(),
        }
    }

    fn render(app: &App, width: u16, height: u16, theme: Theme) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("a test terminal");
        terminal
            .draw(|frame| draw(frame, app, theme))
            .expect("a frame");
        screen_text(terminal.backend().buffer())
    }

    /// The drawn frame as the terminal shows it, one row per line.
    ///
    /// Walks glyphs rather than cells so a double-width character reads back
    /// as itself: the trailing cell of a wide glyph is stored blank, and
    /// collecting cells one by one would put a space inside every Chinese
    /// word an assertion looks for.
    fn screen_text(buffer: &Buffer) -> String {
        (0..buffer.area.height)
            .map(|y| {
                crate::selection::glyph_bounds(buffer, buffer.area, y)
                    .map(|(x, _)| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn render_synced(app: &mut App, width: u16, height: u16, theme: Theme) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("a test terminal");
        terminal
            .draw(|frame| draw_synced(frame, app, theme))
            .expect("a frame");
        screen_text(terminal.backend().buffer())
    }

    fn event(payload: RuntimeEvent) -> EventEnvelope {
        event_at(Timestamp::ZERO, payload)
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

    fn conversation() -> App {
        let mut app = App::new("gpt-5.3", "~/work/api");
        app.transcript.push_user("explain the retry policy");
        app.apply(&event(RuntimeEvent::TurnStarted));
        app.apply(&event(RuntimeEvent::TextDelta {
            request: RequestId::new("request-1"),
            attempt: AttemptId::new("attempt-1"),
            text: "The retry policy classifies failures.".into(),
        }));
        app.apply(&event(RuntimeEvent::ProviderAttemptOutputCommitted {
            request: RequestId::new("request-1"),
            attempt: AttemptId::new("attempt-1"),
        }));
        app.apply(&event(RuntimeEvent::ToolCallRequested {
            call: ToolCallId::new("c1"),
            name: "read".into(),
            argument_keys: vec!["path".into()],
            argument_fingerprint: agent_runtime_registry::Fingerprint::of("arguments"),
            arguments: None,
        }));
        app.set_tool_display(
            "c1",
            smith_tools::project_tool_call_display(
                "read",
                &serde_json::json!({"path": "src/retry.rs"}),
            )
            .expect("reviewed read projection"),
        );
        app.apply(&event(RuntimeEvent::ToolCallCompleted {
            call: ToolCallId::new("c1"),
            name: "read".into(),
            is_error: false,
        }));
        app.apply(&event(RuntimeEvent::ContextPlanned {
            context: agent_runtime_registry::Fingerprint::of("context"),
            cache_plan: agent_runtime_registry::Fingerprint::of("cache"),
            segment_count: 2,
            totals: std::collections::BTreeMap::from([
                (SegmentKind::new("history"), 10_000),
                (SegmentKind::new("tool_schema"), 2_400),
            ]),
            input_tokens: 12_400,
            input_budget_tokens: 100_000,
            reserved_tokens: 28_000,
            confidence: EstimationConfidence::Exact,
            images_text_only: None,
            images_windowed: None,
        }));
        app.apply(&event(RuntimeEvent::Usage {
            record: UsageRecord {
                source: UsageSource::ProviderAttempt,
                provenance: Provenance::default(),
                delta: UsageDelta::new().with(CounterKind::InputUncached, 12_400),
            },
        }));
        app
    }

    /// Drives the real approval policy to obtain a real prompt.
    async fn prompt(
        tool: &str,
        arguments: serde_json::Value,
    ) -> smith_host::approval::ApprovalPrompt {
        use smith_host::approval::InteractiveApproval;

        let (policy, mut requests) = InteractiveApproval::new(1);
        let tool = tool.to_owned();
        tokio::spawn(async move {
            let effects = if tool == "shell" {
                ToolEffects::read_only()
                    .with_write("/repo")
                    .with_spawn()
                    .with_network()
            } else {
                ToolEffects::read_only().with_write("/repo")
            };
            let (permissions, _) = effects.authorization_request(&tool, "/repo");
            let segments = arguments
                .get("path")
                .and_then(serde_json::Value::as_str)
                .map(|path| {
                    path.split('/')
                        .filter(|segment| !segment.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let request = ApprovalRequest::new(
                PreparedToolCall::new(
                    ToolCallId::new("c1"),
                    &tool,
                    arguments,
                    permissions,
                    SecurityResource::filesystem("/repo", segments),
                    effects,
                    ToolCallDisplay::new(format!("Run {tool}")),
                ),
                Deadline::after(&SystemClock, 60_000),
                ApprovalOrigin::new(
                    agent_runtime_core::ids::SessionId::new("session-1"),
                    agent_runtime_core::ids::RequestId::new("request-1"),
                ),
            );
            let _ = policy.decide(&request).await;
        });
        requests.recv().await.expect("a prompt")
    }

    /// An approval waiting on an `edit` of `src/retry.rs`.
    async fn edit_approval(old: &str, new: &str) -> App {
        let mut app = conversation();
        app.present_approval(
            prompt(
                "edit",
                serde_json::json!({
                    "path": "src/retry.rs",
                    "old_string": old,
                    "new_string": new,
                }),
            )
            .await,
        );
        app
    }

    /// Asserts every expected fragment appears, reporting the whole screen on
    /// failure so a broken layout is readable rather than a boolean.
    fn insta_like(screen: &str, expected: &[&str]) {
        for fragment in expected {
            assert!(
                screen.contains(fragment),
                "expected to find `{fragment}` in:\n{screen}"
            );
        }
    }

    /// The body rows of an inline prompt pane: everything between its title
    /// row and the first question or choice row, trimmed of indentation.
    fn pane_rows<'a>(screen: &'a str, title: &str) -> Vec<&'a str> {
        screen
            .lines()
            .skip_while(|row| row.trim() != title)
            .skip(1)
            .take_while(|row| {
                let row = row.trim_start_matches(['❯', ' ']);
                !(row.starts_with("Do you want to proceed?") || row.starts_with("1. "))
            })
            .map(str::trim)
            .collect()
    }
    include!("layout.rs");
    include!("embedded.rs");
    include!("transcript.rs");
    include!("markdown.rs");
    include!("composer.rs");
    include!("composer_grammar.rs");
    include!("modal.rs");
    mod bridge {
        include!("bridge.rs");
    }
    include!("interaction_defects.rs");
    include!("startup.rs");
    include!("picker_startup.rs");
    include!("list_rows.rs");
    include!("informational.rs");
    mod plugins_report {
        include!("plugins_report.rs");
    }
    mod modules_report {
        include!("modules_report.rs");
    }
    mod module_status {
        include!("module_status.rs");
    }
}
