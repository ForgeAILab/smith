use super::*;
use agent_runtime_core::content::{ContentPart, Message};
use serde_json::json;

fn window(budget: u32, extra: &str) -> Fixture {
    let config = CONFIG
        .replace("128000", &(budget + 8192).to_string())
        .replace("124000", &budget.to_string());
    Fixture::with_config(&format!("{config}\n{extra}"))
}

// Use complete 10K exchanges so a misplaced retention boundary is visible on the wire.
async fn saved(fixture: &Fixture, exchanges: usize) -> HostSessionRequest {
    let paths = smith_runtime::host::paths(&fixture.config(), fixture.project.path()).unwrap();
    let id = SessionId::new("saved-chat");
    let history = (0..exchanges)
        .flat_map(|i| {
            [
                Message::user(format!("question-{i}.")),
                Message::assistant(vec![ContentPart::text(format!(
                    "reply-{i}. {}",
                    "word ".repeat(7990)
                ))]),
            ]
        })
        .collect();
    FileSessionStore::new(paths)
        .save(&SessionSnapshot {
            id: id.clone(),
            history,
            usage: UsageLedger::new(),
            identity: SessionIdentityState::default(),
            manifests: vec![],
            extension_state: Default::default(),
            updated: Timestamp::ZERO,
        })
        .await
        .unwrap();
    fixture.request(HostSurface::Headless).resume(id)
}

fn fake(scripts: Vec<ScriptedStream>) -> Arc<FakeProvider> {
    Arc::new(FakeProvider::new(
        "example-model",
        Capabilities::basic_streaming(),
        scripts,
    ))
}

fn notes() -> ScriptedStream {
    compaction_reply(&format!("CUT HERE {}", "useful notes ".repeat(20)), 500)
}

fn read(id: &str) -> ScriptedStream {
    let mut events = tool_call_fragments(0, id, "read", &json!({"path":"evidence"}).to_string());
    events.push(ProviderStreamEvent::Finish {
        reason: FinishReason::ToolCalls,
    });
    ScriptedStream::new(events)
}

async fn boundary(budget: u32, extra: &str, threshold: u64, users: u64, recent: u64, ceiling: u64) {
    let fixture = window(budget, extra);
    let mut request = saved(&fixture, 10).await;
    let reply = |input| {
        ScriptedStream::new(vec![
            ProviderStreamEvent::TextDelta { text: "ok".into() },
            usage_event(input, 0),
            ProviderStreamEvent::Finish {
                reason: FinishReason::Stop,
            },
        ])
    };
    let provider = fake(vec![
        reply(100_000),
        reply(threshold - 1),
        reply(threshold),
        notes(),
        reply(100),
    ]);
    request.runtime.provider = Some(provider.clone());
    let host = start(request).await.unwrap();
    let policy = host.runtime().policy();
    assert_eq!(policy.model_profile.limits.max_input_tokens, budget);
    let p = policy.semantic_summary.as_ref().unwrap();
    assert_eq!(
        (p.input_budget_tokens * u64::from(p.trigger_percent)).div_ceil(100),
        threshold
    );
    assert_eq!(
        (p.retain_user_tokens, p.retain_exchange_tokens),
        (users, Some(recent))
    );
    assert_eq!(p.input_budget_tokens * 15 / 100, ceiling);
    for (i, n) in [1, 2, 4, 5].into_iter().enumerate() {
        host.session()
            .run(UserInput::text(format!("continue {i}")))
            .await
            .unwrap();
        assert_eq!(provider.requests().len(), n, "turn {i}");
    }
    let calls = provider.requests();
    assert!(calls[3].tools.is_empty());
    let wire = serde_json::to_string(&calls[4].messages).unwrap();
    assert!(
        wire.contains("CUT HERE") && wire.contains("question-0.") && !wire.contains("reply-0.")
    );
    assert!(wire.contains("reply-9."));
    assert_eq!(wire.contains("reply-6."), recent > 40_000);
    assert_eq!(wire.contains("reply-7."), recent > 30_000);
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn large_window() {
    boundary(828_400, "", 200_000, 20_000, 23_529, 35_294).await;
}
#[tokio::test]
async fn small_window() {
    boundary(196_000, "", 166_600, 19_600, 20_000, 29_400).await;
}
#[tokio::test]
async fn zero_restores_full_window() {
    boundary(
        828_400,
        "[context.compaction]\ncompact_above=0",
        704_140,
        20_000,
        82_840,
        124_260,
    )
    .await;
}
#[tokio::test]
async fn profile_override() {
    boundary(828_400,"[context.compaction]\ncompact_above=100000\n[profiles.dev.context.compaction]\ncompact_above=300000",300_000,20_000,35_294,52_941).await;
}

#[tokio::test]
async fn cold_single_request() {
    let fixture = window(828_400, "");
    let mut request = saved(&fixture, 22).await;
    let provider = fake(vec![compaction_reply("short", 150_000), notes()]);
    request.runtime.provider = Some(provider.clone());
    let host = start(request).await.unwrap();
    host.session()
        .run(UserInput::text("question"))
        .await
        .unwrap();
    assert_eq!(provider.requests().len(), 1);
    assert!(
        !host
            .session()
            .snapshot()
            .extension_state
            .contains_key("harness.semantic_summary")
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn between_steps_then_no_second_cut() {
    let fixture = window(828_400, "");
    std::fs::write(fixture.project.path().join("evidence"), "latest tool data").unwrap();
    let mut request = saved(&fixture, 25).await;
    let provider = fake(vec![
        read("one"),
        read("two"),
        notes(),
        read("three"),
        compaction_reply("done", 100),
    ]);
    request.runtime.provider = Some(provider.clone());
    let host = start(request).await.unwrap();
    host.session()
        .run(UserInput::text("read three times"))
        .await
        .unwrap();
    let calls = provider.requests();
    assert_eq!(
        calls.iter().map(|r| r.tools.is_empty()).collect::<Vec<_>>(),
        [false, false, true, false, false]
    );
    let wire = serde_json::to_string(&calls[3].messages).unwrap();
    assert!(
        wire.contains("CUT HERE")
            && wire.contains("latest tool data")
            && wire.contains("reply-23.")
            && !wire.contains("reply-22.")
    );
    assert!(calls[4].messages.starts_with(&calls[3].messages));
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn idle_and_manual_still_use_the_full_window() {
    use smith_runtime::cache_controller::IdleCompactionOutcome;
    let fixture = window(
        828_400,
        "[context.cache]\ninactivity_limit_ms=1000\nkeepalive_margin_ms=0",
    );
    let clock = agent_runtime_testkit::ManualClock::shared(0);
    let mut request = saved(&fixture, 6).await;
    let provider = fake(vec![
        compaction_reply("warm", 60_000),
        compaction_reply("latest", 60_000),
        notes(),
        compaction_reply("done", 100),
    ]);
    request.runtime.clock = Some(clock.clone());
    request.runtime.provider = Some(provider.clone());
    let host = start(request).await.unwrap();
    for text in ["first", "second"] {
        host.session().run(UserInput::text(text)).await.unwrap();
    }
    clock.advance(1000);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while host
            .cache_lifecycle()
            .unwrap()
            .idle_compaction_outcome
            .is_none()
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        host.cache_lifecycle().unwrap().idle_compaction_outcome,
        Some(IdleCompactionOutcome::NoSummary)
    );
    assert_eq!(provider.requests().len(), 2);
    assert_eq!(
        host.compact().await.unwrap(),
        IdleCompactionOutcome::Completed
    );
    host.session()
        .run(UserInput::text("continue"))
        .await
        .unwrap();
    let calls = provider.requests();
    assert_eq!(calls.len(), 4);
    let wire = serde_json::to_string(&calls[3].messages).unwrap();
    assert!(wire.contains("CUT HERE") && wire.contains("question-0.") && wire.contains("latest"));
    assert!(!wire.contains("reply-5.") && !wire.contains("warm"));
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn fallback_waits_for_its_own_plans() {
    let fixture = window(
        828_400,
        r#"
[profiles.dev.fallback]
models = [{provider="backup",model="spare"}]
[providers.backup]
kind="fake"
[models."backup/spare"]
context_tokens=510000
max_input_tokens=500000
max_output_tokens=4096
"#,
    );
    std::fs::write(fixture.project.path().join("evidence"), "last batch").unwrap();
    let mut request = saved(&fixture, 22).await;
    request.runtime.provider = Some(fake(vec![ScriptedStream::new(vec![
        ProviderStreamEvent::Error {
            error: ProviderError::new(ProviderErrorKind::LimitExhausted, "used up"),
        },
    ])]));
    let backup = Arc::new(FakeProvider::new(
        "spare",
        Capabilities::basic_streaming(),
        vec![
            read("first"),
            read("second"),
            notes(),
            compaction_reply("done", 100),
        ],
    ));
    request
        .runtime
        .fallback_providers
        .insert(("backup".into(), "spare".into()), backup.clone());
    let host = start(request).await.unwrap();
    host.session()
        .run(UserInput::text("continue"))
        .await
        .unwrap();
    let calls = backup.requests();
    assert_eq!(
        calls.iter().map(|r| r.tools.is_empty()).collect::<Vec<_>>(),
        [false, false, true, false]
    );
    let wire = serde_json::to_string(&calls[3].messages).unwrap();
    assert!(
        wire.contains("CUT HERE")
            && wire.contains("last batch")
            && wire.contains("reply-21.")
            && !wire.contains("reply-19.")
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn cli_keeps_its_full_policy() {
    let fixture = window(828_400, "");
    let mut request = saved(&fixture, 10).await;
    // Inject the fake directly so no installed agent can run.
    let model = "cli/claude-code/sonnet";
    request.runtime.config.model.value = model.into();
    let provider = Arc::new(FakeProvider::new(
        model,
        Capabilities::basic_streaming(),
        vec![
            compaction_reply("warm", 100_000),
            compaction_reply("done", 300_000),
            notes(),
        ],
    ));
    request.runtime.provider = Some(provider.clone());
    let host = start(request).await.unwrap();
    let policy = host.runtime().policy().semantic_summary.as_ref().unwrap();
    assert_eq!(
        (policy.input_budget_tokens, policy.trigger_percent),
        (828_400, 85)
    );
    assert_eq!(
        (policy.retain_user_tokens, policy.retain_exchange_tokens),
        (20_000, Some(82_840))
    );
    for text in ["first", "second"] {
        host.session().run(UserInput::text(text)).await.unwrap();
    }
    assert_eq!(provider.requests().len(), 2);
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn inherited_child_uses_the_automatic_policy() {
    let fixture = window(828_400, "");
    let mut request = fixture.request(HostSurface::Headless);
    let provider = fake(vec![
        compaction_reply(&format!("old child work {}", "word ".repeat(24_000)), 100),
        compaction_reply("parent delivery", 100),
        compaction_reply("new child work", 200_000),
        notes(),
        compaction_reply("second delivery", 100),
    ]);
    request.runtime.provider = Some(provider.clone());
    let host = start(request).await.unwrap();
    let mut events = host.session().subscribe();
    let delegation = host.runtime().delegation().unwrap();
    let coordinator = delegation.coordinator().unwrap();
    let SpawnOutcome::Spawned { child, .. } = coordinator
        .spawn(ChildSpec {
            task: UserInput::text("inspect the evidence"),
            model: ChildModelSelection::Inherit,
            limits: ChildLimits::turns(3),
            tools: ToolViewScope::ReadOnly,
            workspace: WorkspacePolicy::ReadOnlyView,
        })
        .await
        .unwrap()
    else {
        panic!("child did not start")
    };
    for follow_up in [false, true] {
        if follow_up {
            delegation
                .follow_up(&child, UserInput::text("continue"))
                .await
                .unwrap();
        }
        coordinator.wait_task_outcome(&child).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while let Some(event) = events.next().await {
                if matches!(event.payload, RuntimeEvent::TurnCompleted { .. }) {
                    return;
                }
            }
            panic!("missing parent delivery");
        })
        .await
        .unwrap();
    }
    let calls = provider.requests();
    assert_eq!(calls.len(), 5);
    assert!(calls[3].tools.is_empty());
    assert!(
        serde_json::to_string(&calls[3].messages)
            .unwrap()
            .contains("old child work")
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn resumed_mid_turn_waits_for_two_new_plans() {
    let fixture = window(828_400, "");
    std::fs::write(fixture.project.path().join("evidence"), "saved batch").unwrap();
    let mut request = saved(&fixture, 22).await;
    // Save only the boundary after a completed tool batch, not an in-flight
    // provider call (which is not safe for automatic replay).
    #[derive(Debug, Default)]
    struct BetweenSteps(std::sync::OnceLock<TurnCheckpoint>);
    use agent_runtime_core::error::RuntimeError;
    #[async_trait::async_trait]
    impl CheckpointStore for BetweenSteps {
        async fn load_latest(&self, _: &SessionId) -> Result<Option<TurnCheckpoint>, RuntimeError> {
            Ok(self.0.get().cloned())
        }
        async fn save(&self, checkpoint: &TurnCheckpoint) -> Result<(), RuntimeError> {
            if matches!(checkpoint.state, TurnState::Planning { step: 1 }) {
                self.0.get_or_init(|| checkpoint.clone());
            }
            Ok(())
        }
    }
    let store = Arc::new(BetweenSteps::default());
    request.runtime.config.context.compact_above.value = 0;
    request.runtime.checkpoint_store = Some(store.clone());
    request.runtime.provider = Some(fake(vec![read("old"), compaction_reply("discarded", 100)]));
    let host = start(request).await.unwrap();
    let session = host.session().id().clone();
    host.session()
        .run(UserInput::text("continue reading"))
        .await
        .unwrap();
    assert!(store.0.get().is_some());
    let path = host.paths().unwrap().snapshot(&session).unwrap();
    host.shutdown().await.unwrap();
    drop(host);
    std::fs::remove_file(path).unwrap();
    let mut request = fixture.request(HostSurface::Headless).resume(session);
    request.runtime.checkpoint_store = Some(store);
    let provider = fake(vec![
        read("one"),
        read("two"),
        notes(),
        compaction_reply("done", 100),
    ]);
    request.runtime.provider = Some(provider.clone());
    let host = start(request).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(45), async {
        while provider.requests().len() < 4 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("resumed calls: {}", provider.requests().len()));
    let calls = provider.requests();
    assert_eq!(
        calls.iter().map(|r| r.tools.is_empty()).collect::<Vec<_>>(),
        [false, false, true, false]
    );
    assert!(
        serde_json::to_string(&calls[0].messages)
            .unwrap()
            .contains("saved batch")
    );
    assert!(
        serde_json::to_string(&calls[3].messages)
            .unwrap()
            .contains("CUT HERE")
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn resume_overflow_keeps_the_new_models_full_exchange_allowance() {
    // 130K cannot fit the new 124K model. A 50K automatic threshold would
    // keep only 11,764 tokens of exchanges instead of the usual 20,000.
    let fixture = window(124_000, "[context.compaction]\ncompact_above=50000");
    let mut request = saved(&fixture, 13).await;
    let provider = fake((0..6).map(|_| notes()).collect());
    request.runtime.provider = Some(provider.clone());
    let host = start(request).await.unwrap();
    let state = host.session().snapshot();
    assert_eq!(
        state.extension_state["harness.semantic_summary"].value["purpose"],
        "context.model_handoff"
    );
    let cut_calls = provider.requests().len();
    host.session()
        .run(UserInput::text("continue"))
        .await
        .unwrap();
    let calls = provider.requests();
    let wire = serde_json::to_string(&calls[cut_calls].messages).unwrap();
    assert!(wire.contains("CUT HERE") && wire.contains("reply-11.") && !wire.contains("reply-10."));
    host.shutdown().await.unwrap();
}
