use super::*;
use smith_runtime::host::HostSessionError;

// host routing behavior tests.

#[test]
fn runtime_timeline_uses_stable_ids_terminal_plan_and_redacted_gate_evidence() {
    use std::collections::BTreeSet;

    use crate::local_command::timeline::runtime_entries;
    use agent_runtime_core::clock::Timestamp;
    use agent_runtime_core::ids::{EventId, ToolCallId, TurnId};
    use smith_client::timeline_report::{TimelineReport, render_plain};
    use smith_runtime::client::{PlanSensitivity, TurnFinish};

    let session = SessionId::new("session-1");
    let turn = TurnId::new("turn-7");
    let envelope = |seq, payload| {
        EventEnvelope::new(
            seq,
            EventId::new(format!("event-{seq}")),
            session.clone(),
            Some(turn.clone()),
            Timestamp::ZERO,
            payload,
        )
    };
    let events = vec![
        envelope(
            1,
            RuntimeEvent::PlanUpdated {
                revision: 3,
                sensitivity: PlanSensitivity::Public,
                counts: BTreeMap::from([
                    ("pending".to_owned(), 0),
                    ("in_progress".to_owned(), 0),
                    ("completed".to_owned(), 2),
                    ("cancelled".to_owned(), 1),
                ]),
                items: Some(Vec::new()),
            },
        ),
        envelope(
            2,
            RuntimeEvent::ToolCallRequested {
                call: ToolCallId::new("call-4"),
                name: "shell".to_owned(),
                argument_keys: vec!["command".to_owned()],
                argument_fingerprint: serde_json::from_value(serde_json::json!(
                    "0123456789abcdef0123456789abcdef"
                ))
                .expect("fingerprint"),
                arguments: Some(serde_json::json!({"command": "secret-command"})),
            },
        ),
        envelope(
            3,
            RuntimeEvent::ToolCallCompleted {
                call: ToolCallId::new("call-4"),
                name: "shell".to_owned(),
                is_error: false,
            },
        ),
        envelope(
            4,
            RuntimeEvent::TurnCompleted {
                finish: TurnFinish::Completed,
                visible_output: true,
            },
        ),
        envelope(
            5,
            RuntimeEvent::ChildSpawned {
                child: ChildId::new("child-2"),
                workspace: WorkspacePolicy::ReadOnlyView,
                max_turns: 1,
                max_tokens: None,
                deadline_ms: None,
            },
        ),
        envelope(
            6,
            RuntimeEvent::ChildCompleted {
                child: ChildId::new("child-2"),
                result: "secret-child-result".to_owned(),
            },
        ),
        envelope(
            7,
            RuntimeEvent::ChildLimitReached {
                child: ChildId::new("child-2"),
                limit: smith_runtime::client::LimitKind::Output,
            },
        ),
    ];

    let timeline = runtime_entries(&events);
    assert_eq!(timeline.children, BTreeSet::from([ChildId::new("child-2")]));
    let joined = render_plain(&TimelineReport::Entries(timeline.entries));
    assert_eq!(
        joined.lines().collect::<Vec<_>>(),
        [
            "root turn-7 · completed · plan 0 active/0 pending/2 done/1 cancelled · gates 1 passed/0 failed",
            "child child-2 · started · ReadOnlyView · 1 turn limit",
            "child child-2 · task completed",
            "child child-2 · task stopped at limit (output)",
        ]
    );
    assert!(!joined.contains("secret-command"));
    assert!(!joined.contains("secret-child-result"));
}

#[tokio::test]
async fn pending_user_admission_gate_beats_automatic_goal_continuation() {
    let home = tempfile::tempdir().expect("home");
    let project = tempfile::tempdir().expect("project");
    std::fs::create_dir_all(project.path().join(".smith")).expect("config directory");
    std::fs::write(
        project.path().join(".smith/config.toml"),
        LOCAL_COMMAND_CONFIG,
    )
    .expect("config");
    let config = resolve(
        &ResolveRequest::new(project.path())
            .with_known_modules(crate::modules::known_modules())
            .with_home_dir(home.path()),
    )
    .expect("resolution")
    .config;
    let provider = Arc::new(agent_runtime::provider::fake::FakeProvider::new(
        "example-model",
        agent_runtime_core::provider::Capabilities::basic_streaming(),
        vec![agent_runtime::provider::fake::ScriptedStream::new(vec![
            agent_runtime_core::provider::ProviderStreamEvent::TextDelta {
                text: "user work completed".to_owned(),
            },
            agent_runtime_core::provider::ProviderStreamEvent::Finish {
                reason: agent_runtime_core::provider::FinishReason::Stop,
            },
        ])],
    ));
    let runtime = RuntimeRequest {
        provider: Some(provider.clone()),
        workspace: Some(Arc::new(
            ProjectWorkspace::new(project.path()).expect("workspace"),
        )),
        approval: Some(Arc::new(agent_runtime_core::approval::DenyAll)),
        ..RuntimeRequest::new(config, HostSurface::Terminal)
    };
    let host = smith_runtime::host::start(
        HostSessionRequest::new(runtime, project.path())
            .checkpoint_keys(Arc::new(TestCheckpointKeys)),
    )
    .await
    .expect("host");

    host.set_goal_continuation_enabled(false);
    host.control_goal(GoalCommand::Create {
        objective: "finish the goal".to_owned(),
        token_budget: None,
    })
    .await
    .expect("goal creation");
    tokio::task::yield_now().await;
    assert!(
        provider.requests().is_empty(),
        "a disabled goal gate admitted automatic work"
    );

    let user = host
        .session()
        .send(UserInput::text("real user wins the boundary"))
        .expect("real-user admission");
    host.set_goal_continuation_enabled(true);
    user.completed().await;
    host.set_goal_continuation_enabled(false);

    let requests = provider.requests();
    let first = serde_json::to_string(&requests[0].messages).expect("provider request");
    assert!(first.contains("real user wins the boundary"), "{first}");
    host.shutdown().await.expect("shutdown");
}

#[test]
fn session_update_timestamps_are_human_readable() {
    let now = time::OffsetDateTime::from_unix_timestamp(1_700_000_000)
        .expect("valid fixture time")
        .to_offset(time::UtcOffset::UTC);
    assert_eq!(
        format_session_updated_at(Timestamp(1_699_999_877_000), time::UtcOffset::UTC, now,),
        "2 min ago"
    );
    assert_eq!(
        format_session_updated_at(Timestamp(1_699_989_195_000), time::UtcOffset::UTC, now,),
        "3 h ago"
    );
    assert_eq!(
        format_session_updated_at(Timestamp(1_699_900_000_000), time::UtcOffset::UTC, now),
        "yesterday"
    );
}

#[test]
fn session_update_age_covers_each_bucket_with_a_fixed_clock() {
    let now = time::OffsetDateTime::from_unix_timestamp(1_700_000_000).expect("fixed clock");
    for (seconds, expected) in [
        (0, "just now"),
        (59, "just now"),
        (60, "1 min ago"),
        (120, "2 min ago"),
        (3_599, "59 min ago"),
        (3_600, "1 h ago"),
        (7_200, "2 h ago"),
        (86_399, "23 h ago"),
        (86_400, "yesterday"),
        (172_799, "yesterday"),
        (172_800, "2 days ago"),
        (604_799, "6 days ago"),
        (604_800, "2023-11-07"),
    ] {
        let updated = now - time::Duration::seconds(seconds);
        let timestamp =
            Timestamp(u64::try_from(updated.unix_timestamp()).expect("timestamp") * 1_000);
        assert_eq!(
            format_session_updated_at(timestamp, time::UtcOffset::UTC, now),
            expected,
            "age {seconds}s"
        );
    }
    assert_eq!(
        format_session_updated_at(Timestamp(1_700_000_060_000), time::UtcOffset::UTC, now),
        "just now"
    );
    assert_eq!(
        format_session_updated_at(Timestamp(u64::MAX), time::UtcOffset::UTC, now),
        "unknown"
    );
}

#[test]
fn older_session_age_uses_the_local_date_instead_of_utc() {
    let updated = time::Date::from_calendar_date(2026, time::Month::September, 28)
        .expect("date")
        .midnight()
        .assume_utc();
    let now = updated + time::Duration::days(8);
    let timestamp = Timestamp(u64::try_from(updated.unix_timestamp()).expect("timestamp") * 1_000);
    let offset = time::UtcOffset::from_hms(-4, 0, 0).expect("local offset");
    assert_eq!(
        format_session_updated_at(timestamp, offset, now),
        "2026-09-27"
    );
}

#[tokio::test]
async fn exit_resume_hint_uses_user_history_even_when_the_provider_fails_before_usage() {
    use agent_runtime::provider::fake::{FakeProvider, ScriptedStream};
    use agent_runtime_core::provider::{
        Capabilities, ProviderError, ProviderErrorKind, ProviderStreamEvent,
    };

    let home = tempfile::tempdir().expect("home");
    let project = tempfile::tempdir().expect("project");
    std::fs::create_dir_all(project.path().join(".smith")).expect("config directory");
    std::fs::write(
        project.path().join(".smith/config.toml"),
        LOCAL_COMMAND_CONFIG,
    )
    .expect("config");
    let config = resolve(
        &ResolveRequest::new(project.path())
            .with_known_modules(crate::modules::known_modules())
            .with_home_dir(home.path()),
    )
    .expect("resolution")
    .config;
    let provider = Arc::new(FakeProvider::new(
        "example-model",
        Capabilities::basic_streaming(),
        vec![ScriptedStream::new(vec![ProviderStreamEvent::Error {
            error: ProviderError::new(ProviderErrorKind::Server, "failed before usage"),
        }])],
    ));
    let runtime = RuntimeRequest {
        provider: Some(provider.clone()),
        workspace: Some(Arc::new(
            ProjectWorkspace::new(project.path()).expect("workspace"),
        )),
        approval: Some(Arc::new(agent_runtime_core::approval::DenyAll)),
        ..RuntimeRequest::new(config.clone(), HostSurface::Terminal)
    };
    let host = smith_runtime::host::start(
        HostSessionRequest::new(runtime, project.path())
            .checkpoint_keys(Arc::new(TestCheckpointKeys)),
    )
    .await
    .expect("host");
    host.set_goal_continuation_enabled(false);
    assert!(host.paths().is_some(), "persistent session");
    assert_eq!(session_resume_hint(&host), None);
    // A second empty host closes before cleanup; the prompted host must stay.
    let empty_id = {
        let runtime = RuntimeRequest {
            provider: Some(provider.clone()),
            workspace: Some(Arc::new(
                ProjectWorkspace::new(project.path()).expect("workspace"),
            )),
            approval: Some(Arc::new(agent_runtime_core::approval::DenyAll)),
            ..RuntimeRequest::new(config, HostSurface::Terminal)
        };
        let empty = smith_runtime::host::start(
            HostSessionRequest::new(runtime, project.path())
                .checkpoint_keys(Arc::new(TestCheckpointKeys)),
        )
        .await
        .expect("empty host");
        let paths = empty.paths().expect("paths").clone();
        let id = empty.session().id().clone();
        empty.shutdown().await.expect("empty shutdown");
        assert!(paths.snapshot(&id).expect("snapshot").exists());
        crate::runtime_host::remove_empty_interactive_session(&empty).await;
        assert!(!paths.snapshot(&id).expect("snapshot").exists());
        assert!(!paths.journal(&id).expect("journal").exists());
        id
    };
    assert_ne!(&empty_id, host.session().id());

    let submitted = host
        .session()
        .send(UserInput::text("fix the failing build"))
        .expect("user admission");
    submitted.completed().await;
    assert!(!provider.requests().is_empty(), "provider was reached");
    assert_eq!(
        session_resume_hint(&host),
        Some(format!(
            "resume with smith --resume {}",
            host.session().id()
        ))
    );
    host.shutdown().await.expect("shutdown");
    crate::runtime_host::remove_empty_interactive_session(&host).await;
    let paths = host.paths().expect("paths");
    assert!(
        paths
            .snapshot(host.session().id())
            .expect("snapshot")
            .exists()
    );
    assert!(
        paths
            .journal(host.session().id())
            .expect("journal")
            .exists()
    );
    assert_eq!(
        session_resume_hint(&host),
        Some(format!(
            "resume with smith --resume {}",
            host.session().id()
        ))
    );
}

#[test]
fn palette_reconfiguration_preserves_or_replaces_the_intended_session() {
    let mut selection = Selection {
        profile: Some("old".into()),
        provider: Some("explicit-provider".into()),
        model: Some("explicit-model".into()),
        ..Selection::default()
    };
    let mut resume = Some("older-session".into());

    apply_palette_command(
        &mut selection,
        &mut resume,
        "current-session".into(),
        SelectionCommand::Profile("work".into()),
    );
    assert_eq!(selection.profile.as_deref(), Some("work"));
    assert_eq!(selection.provider, None);
    assert_eq!(selection.model, None);
    assert_eq!(resume.as_deref(), Some("current-session"));

    apply_palette_command(
        &mut selection,
        &mut resume,
        "current-session".into(),
        SelectionCommand::Agent("review".into()),
    );
    assert_eq!(selection.profile.as_deref(), Some("work"));
    assert_eq!(selection.agent.as_deref(), Some("review"));

    apply_palette_command(
        &mut selection,
        &mut resume,
        "current-session".into(),
        SelectionCommand::Model {
            provider: Some("local".into()),
            model: "next-model".into(),
        },
    );
    assert_eq!(selection.profile.as_deref(), Some("work"));
    assert_eq!(selection.agent.as_deref(), Some("review"));
    assert_eq!(selection.provider.as_deref(), Some("local"));
    assert_eq!(selection.model.as_deref(), Some("next-model"));
    assert_eq!(resume.as_deref(), Some("current-session"));

    apply_palette_command(
        &mut selection,
        &mut resume,
        "current-session".into(),
        SelectionCommand::NewSession,
    );
    assert_eq!(resume, None);

    apply_palette_command(
        &mut selection,
        &mut resume,
        "ignored".into(),
        SelectionCommand::Resume("selected-session".into()),
    );
    assert_eq!(resume.as_deref(), Some("selected-session"));
}

#[test]
fn reasoning_startup_errors_are_distinguished_for_compatible_switch_cleanup() {
    let reasoning = anyhow::Error::new(FactoryError::Reasoning {
        provider: "example".to_owned(),
        model: ModelId::new("fixed-model"),
        message: "reasoning is not adjustable".to_owned(),
    })
    .context("starting the Smith session");
    assert!(is_reasoning_startup_error(&reasoning));

    let wrapped_reasoning =
        anyhow::Error::new(HostSessionError::Factory(FactoryError::Reasoning {
            provider: "example".to_owned(),
            model: ModelId::new("fixed-model"),
            message: "reasoning is not adjustable".to_owned(),
        }))
        .context("starting the Smith session");
    assert!(is_reasoning_startup_error(&wrapped_reasoning));

    let unrelated = anyhow::anyhow!("provider is unavailable");
    assert!(!is_reasoning_startup_error(&unrelated));

    let resume_disabled = anyhow::Error::new(HostSessionError::ResumeDisabled {
        session: SessionId::new("saved-session"),
    })
    .context("starting the Smith session");
    assert!(!is_reasoning_startup_error(&resume_disabled));
}

#[test]
fn an_invocation_effort_is_never_what_the_startup_recovery_path_clears() {
    // A saved override on resume, and an in-session choice: both were made
    // against another binding, so both are recoverable.
    assert!(reasoning_selection_is_recoverable(
        &Selection::default(),
        true
    ));
    assert!(reasoning_selection_is_recoverable(
        &Selection {
            reasoning_effort: Some("high".into()),
            ..Selection::default()
        },
        false
    ));

    // An invocation effort on its own is not recoverable: there is nothing
    // to clear but the flag, and the flag is the instruction. The run must
    // fail with the reasoning diagnostic instead of starting at some other
    // effort.
    assert!(!reasoning_selection_is_recoverable(
        &Selection {
            effort: Some("high".into()),
            ..Selection::default()
        },
        false
    ));

    // A fresh start with nothing selected has nothing to recover.
    assert!(!reasoning_selection_is_recoverable(
        &Selection::default(),
        false
    ));

    // Whatever the arm clears, the flag survives it — which is why a retry
    // that still cannot honor the flag fails rather than starting.
    let mut cleared = Selection {
        effort: Some("high".into()),
        reasoning_effort: Some("low".into()),
        reasoning_enabled: Some(true),
        ..Selection::default()
    };
    assert!(reasoning_selection_is_recoverable(&cleared, true));
    cleared.reasoning_enabled = None;
    cleared.reasoning_effort = None;
    cleared.reasoning_enabled_reset = true;
    cleared.reasoning_effort_reset = true;
    assert_eq!(cleared.effort.as_deref(), Some("high"));
    assert!(
        !reasoning_selection_is_recoverable(&cleared, true),
        "a second retry would loop instead of reporting the failure"
    );
}

#[test]
fn child_and_advisor_resolve_their_own_effort_instead_of_the_parents_mode() {
    use smith_config::model::ProfileUse;
    use smith_config::resolve::{AdvisorTarget, Source, Sourced};

    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir(project.path().join(".smith")).unwrap();
    std::fs::write(
        project.path().join(".smith/config.toml"),
        r#"
[profiles.review]
provider = "chatgpt"
model = "gpt-5.6-sol"
use = ["main", "child"]
[profiles.review.reasoning]
effort = "low"
[providers.chatgpt]
kind = "chatgpt-responses"
base_url = "https://chatgpt.com/backend-api/codex"
credential = "authfile:chatgpt"
"#,
    )
    .unwrap();
    let parent = Selection {
        effort: Some("persistent".into()),
        reasoning_effort: Some("ultra".into()),
        ..Selection::default()
    };
    for profile in [Some("review".to_owned()), None] {
        let selection = crate::runtime_host::secondary_selection(&parent, profile.clone());
        assert_eq!(selection.overrides().reasoning_effort, None);
        assert_eq!(selection.session_overrides().reasoning_effort, None);
        let request = ResolveRequest::new(project.path())
            .with_home_dir(home.path())
            .with_cli(selection.overrides())
            .with_session(selection.session_overrides());
        let route = if profile.is_some() {
            request.with_profile_use(ProfileUse::Child)
        } else {
            request.with_advisor_route(Sourced::new(
                AdvisorTarget::Profile("review".into()),
                Source::session("advisor"),
            ))
        };
        assert_eq!(
            resolve(&route)
                .unwrap()
                .config
                .reasoning
                .effort
                .unwrap()
                .value,
            "low"
        );
    }
    assert_eq!(parent.reasoning_effort.as_deref(), Some("ultra"));
    assert_eq!(parent.effort.as_deref(), Some("persistent"));
}

#[test]
fn shared_fallback_keeps_its_controls_after_palette_and_cli_selections() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir(project.path().join(".smith")).unwrap();
    std::fs::write(
        project.path().join(".smith/config.toml"),
        r#"
fallback_profile = "spare"
[profiles.work]
provider = "local"
model = "original"
[profiles.spare]
provider = "other"
model = "backup"
context_window = "large"
[profiles.spare.reasoning]
effort = "low"
[providers.local]
kind = "fake"
[providers.other]
kind = "fake"
"#,
    )
    .unwrap();
    let mut selection = Selection {
        profile: Some("work".into()),
        effort: Some("high".into()),
        context_window_flag: Some("60k".into()),
        ..Default::default()
    };
    let check = |selection: &Selection, model: &str, effort: &str, window: &str| {
        let mut request = ResolveRequest::new(project.path())
            .with_home_dir(home.path())
            .with_cli(selection.overrides())
            .with_session(selection.session_overrides());
        // A selected model only has a fallback when its login is spent.
        request.exhausted_selection = selection.model.is_some();
        let config = resolve(&request).unwrap().config;
        assert_eq!(config.model.value, model);
        assert_eq!(config.reasoning.effort.unwrap().value, effort);
        assert_eq!(config.context_window.unwrap().value, window);
        let backup = &config.fallback.models[0].config;
        assert_eq!(backup.provider.name.value, "other");
        assert_eq!(backup.model.value, "backup");
        assert_eq!(backup.reasoning.effort.as_ref().unwrap().value, "low");
        assert_eq!(backup.context_window.as_ref().unwrap().value, "large");
    };
    check(&selection, "original", "high", "60k");
    let mut resume = None;
    for command in [
        SelectionCommand::Model {
            provider: Some("local".into()),
            model: "manual".into(),
        },
        SelectionCommand::Effort(Some("medium".into())),
        SelectionCommand::ContextWindow(Some("32k".into())),
    ] {
        apply_palette_command(&mut selection, &mut resume, "session".into(), command);
    }
    check(&selection, "manual", "medium", "32k");
}
