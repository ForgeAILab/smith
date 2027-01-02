use super::*;
use serde_json::json;
use smith_runtime::summary::{SmithProviderSummaryModel, SmithSemanticSummaryConfig};

fn tool(id: &str, name: &str, args: serde_json::Value) -> ScriptedStream {
    let mut events = tool_call_fragments(0, id, name, &args.to_string());
    events.push(ProviderStreamEvent::Finish {
        reason: FinishReason::ToolCalls,
    });
    ScriptedStream::new(events)
}
fn fake(streams: Vec<ScriptedStream>) -> Arc<FakeProvider> {
    Arc::new(FakeProvider::new(
        "example-model",
        Capabilities::basic_streaming(),
        streams,
    ))
}
fn write(path: &str, id: &str, value: &str) -> ScriptedStream {
    tool(
        id,
        "edit",
        json!({"path":path,"operation":"overwrite","new_string":value}),
    )
}

#[tokio::test]
async fn frozen_whole_files_are_versioned_reads_even_after_restart() {
    for resume in [false, true] {
        let fixture = Fixture::new();
        let path = fixture.project.path().join("work.toml");
        let stale = fixture.project.path().join("stale.txt");
        let secret = "fixture-only-password-for-snapshot";
        let initial = format!("# before\napi_key = \"{secret}\"\n");
        std::fs::write(&path, &initial).unwrap();
        std::fs::write(&stale, "version one").unwrap();
        let mut scripts = vec![
            tool(
                "change",
                "edit",
                json!({"path":"work.toml","old_string":"before","new_string":"changed"}),
            ),
            tool(
                "second",
                "edit",
                json!({"path":"stale.txt","old_string":"one","new_string":"two"}),
            ),
            compaction_reply("done", 10),
            compaction_reply("retained", 10),
            compaction_reply("notes", 10),
        ];
        let mut after = vec![
            write(
                "work.toml",
                "use-snapshot",
                "# saved\napi_key = \"[secret:credential]\"\n",
            ),
            write("stale.txt", "stale", "wrong"),
            compaction_reply("complete", 10),
        ];
        if !resume {
            scripts.append(&mut after);
        }
        let mut provider = fake(scripts);
        let build = |provider: Arc<FakeProvider>| {
            let mut request = compact_fixture(&fixture, HostSurface::Headless);
            request
                .runtime
                .semantic_summary
                .as_mut()
                .unwrap()
                .policy
                .retain_exchange_tokens = Some(0);
            request.runtime.persistence_redactor = Some(DefaultRedactor::new().with_secret(secret));
            request.runtime.provider = Some(provider);
            request
        };
        let mut host = start(build(provider.clone())).await.unwrap();
        for prompt in ["make changes", "finish"] {
            host.session().run(UserInput::text(prompt)).await.unwrap();
        }
        assert_eq!(
            host.compact().await.unwrap(),
            smith_runtime::cache_controller::IdleCompactionOutcome::Completed
        );
        let state = host.session().snapshot();
        let attachments = &state.extension_state["harness.semantic_summary"].value["attachments"];
        assert!(
            attachments[0]["label"]
                .as_str()
                .unwrap()
                .starts_with("stale.txt (as of this summary")
        );
        assert_eq!(
            attachments[1]["text"],
            "# changed\napi_key = \"[secret:credential]\"\n"
        );
        assert!(!attachments.to_string().contains(secret));
        if resume {
            host.shutdown().await.unwrap();
            drop(host);
            provider = fake(after);
            host = start(build(provider.clone()).resume(state.id))
                .await
                .unwrap();
        }
        std::fs::write(&stale, "external update").unwrap();
        host.session().run(UserInput::text("save")).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            initial.replace("before", "saved"),
            "{:?}",
            host.tool_result_text(&ToolCallId::new("use-snapshot"))
        );
        assert_eq!(std::fs::read_to_string(stale).unwrap(), "external update");
        let calls = provider.requests();
        let first = serde_json::to_string(&calls[calls.len() - 3].messages).unwrap();
        assert!(
            first.contains("version two")
                && !first.contains("external update")
                && !first.contains(secret)
        );
        assert!(
            calls
                .last()
                .unwrap()
                .messages
                .starts_with(&calls[calls.len() - 3].messages)
        );
        host.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn one_message_and_120_tool_exchanges_keep_the_prefix_until_each_cut() {
    let fixture = Fixture::new();
    std::fs::write(fixture.project.path().join("evidence"), "e".repeat(1300)).unwrap();
    std::fs::write(fixture.project.path().join("work"), "zero").unwrap();
    let mut streams: Vec<_> = (0..120)
        .map(|i| match i {
            0 => tool(
                "first",
                "edit",
                json!({"path":"work","old_string":"zero","new_string":"first change"}),
            ),
            60 => tool(
                "later",
                "edit",
                json!({"path":"work","old_string":"first change","new_string":"second change"}),
            ),
            _ => tool(&format!("r{i}"), "read", json!({"path":"evidence"})),
        })
        .collect();
    streams.push(compaction_reply("done", 1));
    let provider = fake(streams);
    let small = fake(
        (0..8)
            .map(|i| compaction_reply(&format!("CUT{i} {}", "notes ".repeat(40)), 2000))
            .collect(),
    );
    let mut summary = SmithSemanticSummaryConfig::standard();
    summary.provider = Some("small".into());
    summary.model = Some(Arc::new(
        SmithProviderSummaryModel::new(
            small.clone(),
            "small",
            agent_runtime_core::provider::ModelId::new("example-model"),
            Arc::new(agent_runtime_core::clock::SystemClock),
            4096,
            10_000,
        )
        .unwrap(),
    ));
    summary.policy.input_budget_tokens = 24_000;
    summary.policy.retain_exchange_tokens = Some(2_000);
    let mut request = fixture.request(HostSurface::Headless);
    request.runtime.semantic_summary = Some(summary);
    request.runtime.provider = Some(provider.clone());
    request.checkpoint_keys = Some(Arc::new(UnavailableCheckpointKeys));
    let host = start(request).await.unwrap();
    host.session()
        .run(UserInput::text("keep working"))
        .await
        .unwrap();
    let calls = provider.requests();
    assert_eq!(calls.len(), 121);
    let mut cuts = vec![];
    for (i, pair) in calls.windows(2).enumerate() {
        let next = &pair[1].messages;
        if !next.starts_with(&pair[0].messages) {
            let wire = serde_json::to_string(next).unwrap();
            assert!(
                wire.contains(&format!("CUT{}", cuts.len())),
                "unexpected prefix break at {i}, cuts: {cuts:?}"
            );
            assert!(wire.contains("keep working") && wire.contains("work (as of this summary"));
            assert!(wire.contains(if i < 60 {
                "first change"
            } else {
                "second change"
            }));
            assert!(!wire.contains("evidence (as of this summary"));
            cuts.push(i);
        }
    }
    assert_eq!(cuts.len(), 2, "{cuts:?}");
    assert!(cuts[0] < 60 && cuts[1] > 60);
    assert_eq!(small.requests().len(), 2);
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn obsolete_turn_settings_load_with_a_note_and_zero_disables_proactive_compaction() {
    assert_eq!(
        Fixture::new().config().context.fallback_compact_above.value,
        100_000
    );
    let fixture = Fixture::with_config(&format!(
        "{CONFIG}\n[context.compaction]\nmin_turns=4\nretain_turns=2\nfallback_compact_above=0\n"
    ));
    assert_eq!(fixture.config().context.fallback_compact_above.value, 0);
    let host = start(fixture.request(HostSurface::Headless)).await.unwrap();
    assert!(
        host.runtime()
            .account_reports
            .take_notices()
            .iter()
            .any(|line| line.contains("min_turns") && line.contains("ignored"))
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn resume_from_400k_into_200k_writes_notes_before_any_structural_trim() {
    let fixture = Fixture::with_config(
        &CONFIG
            .replace("128000", "640000")
            .replace("124000", "620000"),
    );
    let mut request = fixture.request(HostSurface::Headless);
    request.runtime.provider = Some(fake(vec![
        compaction_reply("done", 10),
        compaction_reply("next", 10),
    ]));
    let host = start(request).await.unwrap();
    host.session()
        .run(UserInput::text(format!(
            "early work {} end of work",
            "a ".repeat(800_000)
        )))
        .await
        .unwrap();
    host.session()
        .run(UserInput::text("carry on"))
        .await
        .unwrap();
    let id = host.session().id().clone();
    host.shutdown().await.unwrap();
    drop(host);
    std::fs::write(
        fixture.project.path().join(".smith/config.toml"),
        CONFIG
            .replace("128000", "205000")
            .replace("124000", "200000")
            .replace("example-model", "smaller"),
    )
    .unwrap();
    let mut request = fixture.request(HostSurface::Headless).resume(id);
    let provider = Arc::new(FakeProvider::new(
        "smaller",
        Capabilities::basic_streaming(),
        (0..5)
            .map(|i| compaction_reply(&format!("notes {i} {}", "useful evidence ".repeat(20)), 20))
            .collect(),
    ));
    request.runtime.provider = Some(provider.clone());
    let host = start(request).await.unwrap();
    assert_eq!(provider.requests().len(), 3);
    let state = host.session().snapshot();
    assert_eq!(
        state.extension_state["harness.semantic_summary"].value["purpose"],
        "context.model_handoff"
    );
    host.session()
        .run(UserInput::text("continue"))
        .await
        .unwrap();
    let calls = provider.requests();
    assert_eq!(calls.len(), 4);
    let wire = |i: usize| serde_json::to_string(&calls[i].messages).unwrap();
    assert!(wire(0).contains("early work"));
    assert!(wire(1).contains("notes 0"));
    assert!(wire(2).contains("notes 1") && wire(2).contains("end of work"));
    assert!(
        wire(3).contains("notes 2")
            && wire(3).contains("carry on")
            && !wire(3).contains("early work")
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn remembered_plan_handoff_summarizes_first_and_reports_the_reduction_once() {
    let primary = CONFIG.replace(
        "kind = \"fake\"",
        r#"kind = "openai-compatible"
base_url = "https://api.z.ai/api/coding/paas/v4"
credential = "env:ZAI_KEY""#,
    );
    let fixture = Fixture::with_config(&format!(
        r#"fallback_profile = "sol"
{primary}
[profiles.sol]
provider = "backup"
model = "spare"
[providers.backup]
kind = "fake"
[models."backup/spare"]
context_tokens = 205000
max_input_tokens = 200000
max_output_tokens = 4096
[context.compaction]
fallback_compact_above = 1000
"#
    ));
    let state = fixture.home.path().join(".smith");
    let mut request = fixture.request(HostSurface::Headless);
    let main = fake(vec![
        compaction_reply("early finding", 100),
        compaction_reply("retained", 100),
    ]);
    let backup = Arc::new(FakeProvider::new(
        "spare",
        Capabilities::basic_streaming(),
        vec![
            compaction_reply("HANDOFF NOTES", 100),
            compaction_reply("done", 100),
        ],
    ));
    request.runtime.active_accounts =
        Some(smith_runtime::pool_state::ActiveAccounts::load(&state).await);
    request.runtime.clock = Some(agent_runtime_testkit::ManualClock::shared(0));
    request.runtime.provider = Some(main.clone());
    request
        .runtime
        .fallback_providers
        .insert(("backup".into(), "spare".into()), backup.clone());
    let mut policy = SmithSemanticSummaryConfig::standard();
    policy.policy.retain_exchange_tokens = Some(0);
    policy.policy.retain_user_tokens = 10;
    request.runtime.semantic_summary = Some(policy);
    let host = start(request).await.unwrap();
    host.session()
        .run(UserInput::text("old data ".repeat(1000)))
        .await
        .unwrap();
    host.session()
        .run(UserInput::text("last instruction"))
        .await
        .unwrap();
    std::fs::write(
        state.join("accounts.json"),
        r#"{"plans":[{"provider":"local","login":"env:ZAI_KEY","until_ms":60000}]}"#,
    )
    .unwrap();
    host.prepare_message().await;
    assert_eq!(backup.requests().len(), 1);
    host.session()
        .run(UserInput::text("continue"))
        .await
        .unwrap();
    assert_eq!(main.requests().len(), 2);
    let calls = backup.requests();
    assert_eq!(calls.len(), 2);
    let wire = serde_json::to_string(&calls[1].messages).unwrap();
    assert!(
        wire.contains("HANDOFF NOTES")
            && wire.contains("last instruction")
            && !wire.contains("old data")
    );
    let notices = host.runtime().account_reports.take_notices();
    assert_eq!(notices.len(), 1);
    assert!(
        notices[0].contains("Continuing with sol (chat summarized:"),
        "{notices:?}"
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn failed_configured_writer_really_uses_the_conversation_binding() {
    use smith_config::resolve::{AdvisorTarget, Source, Sourced};
    let fixture = Fixture::with_config(&format!(
        r#"{CONFIG}
[context.compaction]
model="small/notes"
[providers.small]
kind="fake"
[models."small/notes"]
context_tokens=16000
max_input_tokens=12000
max_output_tokens=1024
"#
    ));
    let secondary = resolve(
        &ResolveRequest::new(fixture.project.path())
            .with_home_dir(fixture.home.path())
            .with_advisor_route(Sourced::new(
                AdvisorTarget::Model {
                    provider: "small".into(),
                    model: "notes".into(),
                },
                Source::built_in("test"),
            )),
    )
    .unwrap();
    let mut request = compact_fixture(&fixture, HostSurface::Headless);
    let main = fake(
        (0..4)
            .map(|_| compaction_reply("ok", 1))
            .chain([compaction_reply("using conversation model", 30)])
            .collect(),
    );
    let small = Arc::new(FakeProvider::new(
        "notes",
        Capabilities::basic_streaming(),
        vec![ScriptedStream::new(vec![ProviderStreamEvent::Error {
            error: ProviderError::new(ProviderErrorKind::LimitExhausted, "used up"),
        }])],
    ));
    request.runtime.provider = Some(main.clone());
    request.runtime.compaction_profile =
        Some(Box::new(smith_runtime::factory::VisionProfileRequest {
            config: secondary.config,
            catalog_sources: Vec::new(),
            provider: Some(small.clone()),
        }));
    let host = start(request).await.unwrap();
    for _ in 0..4 {
        host.session().run(UserInput::text("hello")).await.unwrap();
    }
    assert_eq!(
        host.compact().await.unwrap(),
        smith_runtime::cache_controller::IdleCompactionOutcome::Completed
    );
    assert_eq!(small.requests().len(), 1);
    assert_eq!(main.requests().len(), 5);
    assert_eq!(
        host.session().snapshot().extension_state["harness.semantic_summary"].value["summary"],
        "using conversation model"
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn large_files_return_recent_lines_not_whole_file_authority() {
    let fixture = Fixture::new();
    let path = fixture.project.path().join("large");
    let original = "0123456789 first\n".repeat(5000);
    std::fs::write(&path, &original).unwrap();
    std::fs::write(fixture.project.path().join("gone"), "gone").unwrap();
    std::fs::write(fixture.project.path().join("binary"), "was text").unwrap();
    let mut request = compact_fixture(&fixture, HostSurface::Headless);
    request.runtime.provider = Some(fake(vec![
        tool(
            "large",
            "read",
            json!({"path":"large","offset":4100,"limit":5}),
        ),
        tool("gone", "read", json!({"path":"gone"})),
        tool("binary", "read", json!({"path":"binary"})),
        compaction_reply("old", 10),
        compaction_reply("retained", 10),
        compaction_reply("notes", 10),
        write("large", "unsafe", "no"),
        compaction_reply("stop", 10),
    ]));
    let host = start(request).await.unwrap();
    for msg in ["read", "keep"] {
        host.session().run(UserInput::text(msg)).await.unwrap();
    }
    std::fs::remove_file(fixture.project.path().join("gone")).unwrap();
    std::fs::write(fixture.project.path().join("binary"), b"\0not text").unwrap();
    host.compact().await.unwrap();
    let state = host.session().snapshot();
    let texts = state.extension_state["harness.semantic_summary"].value["attachments"]
        .as_array()
        .unwrap();
    assert_eq!(texts.len(), 1);
    let body = texts[0]["text"].as_str().unwrap();
    assert!(body.contains("omitted") && body.contains("4100\t0123456789 first"));
    assert!(body.chars().count() <= 20_000);
    host.session().run(UserInput::text("try")).await.unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn mid_round_switch_summarizes_only_if_the_new_window_would_overflow() {
    for large in [false, true] {
        let fixture = Fixture::with_config(&format!(
            r#"{CONFIG}
[context]
tool_output_inline_bytes = 60000
[context.compaction]
fallback_compact_above = 1
[profiles.dev.fallback]
models = [{{provider="backup",model="spare"}}]
[providers.backup]
kind="fake"
[models."backup/spare"]
context_tokens=36000
max_input_tokens=31000
max_output_tokens=4096
"#
        ));
        let mut streams = vec![];
        for i in 0..5 {
            let path = format!("part{i}");
            std::fs::write(
                fixture.project.path().join(&path),
                format!(
                    "evidence-{i} {}",
                    "line of data ".repeat(if large { 2350 } else { 2 })
                ),
            )
            .unwrap();
            streams.push(tool(&format!("r{i}"), "read", json!({"path":path})));
        }
        streams.push(ScriptedStream::new(vec![ProviderStreamEvent::Error {
            error: ProviderError::new(ProviderErrorKind::LimitExhausted, "used up"),
        }]));
        let primary = fake(streams);
        let backup = Arc::new(FakeProvider::new(
            "spare",
            Capabilities::basic_streaming(),
            (0..6)
                .map(|i| compaction_reply(&format!("summary-{i} {}", "fact ".repeat(45)), 500))
                .collect(),
        ));
        let mut request = fixture.request(HostSurface::Headless);
        request.runtime.provider = Some(primary.clone());
        request
            .runtime
            .fallback_providers
            .insert(("backup".into(), "spare".into()), backup.clone());
        let host = start(request).await.unwrap();
        host.session()
            .run(UserInput::text("read all parts"))
            .await
            .unwrap();
        let calls = backup.requests();
        assert_eq!(primary.requests().len(), 6);
        let last = serde_json::to_string(&calls.last().unwrap().messages).unwrap();
        assert!(last.contains("evidence-4"));
        if large {
            assert!(
                calls.len() > 1 && calls[0].tools.is_empty(),
                "expected a summary before the first fallback step"
            );
            assert!(last.contains("summary-") && !last.contains("evidence-0"));
        } else {
            assert_eq!(calls.len(), 1);
            assert!(last.contains("evidence-0"));
        }
        host.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn working_set_prioritizes_recent_edits_then_reads_and_stops_at_both_caps() {
    for large in [false, true] {
        let fixture = Fixture::new();
        let mut streams = vec![];
        for i in 0..11 {
            let path = format!("file{i}");
            std::fs::write(fixture.project.path().join(&path), "start").unwrap();
            if i < 2 {
                streams.push(tool(
                    &format!("edit{i}"),
                    "edit",
                    json!({"path":path,"old_string":"start","new_string":"edited"}),
                ));
            } else {
                streams.push(tool(&format!("read{i}"), "read", json!({"path":path})));
            }
        }
        streams.extend([
            compaction_reply("ok", 1),
            compaction_reply("latest", 1),
            compaction_reply("notes", 1),
        ]);
        let mut request = compact_fixture(&fixture, HostSurface::Headless);
        request.runtime.provider = Some(fake(streams));
        let host = start(request).await.unwrap();
        for text in ["work", "more"] {
            host.session().run(UserInput::text(text)).await.unwrap();
        }
        if large {
            for i in 0..11 {
                std::fs::write(
                    fixture.project.path().join(format!("file{i}")),
                    "a\n".repeat(12_000),
                )
                .unwrap();
            }
        }
        host.compact().await.unwrap();
        let state = host.session().snapshot();
        let items = state.extension_state["harness.semantic_summary"].value["attachments"]
            .as_array()
            .unwrap();
        let order: Vec<_> = items
            .iter()
            .map(|item| item["label"].as_str().unwrap().split(' ').next().unwrap())
            .collect();
        let expected = [
            "file1", "file0", "file10", "file9", "file8", "file7", "file6", "file5",
        ];
        if large {
            assert!(items.len() >= 4 && items.len() < 8);
            let total: usize = items
                .iter()
                .map(|a| {
                    a["text"].as_str().unwrap().chars().count()
                        + a["label"].as_str().unwrap().chars().count()
                })
                .sum();
            assert!(total <= 100_000);
        } else {
            assert_eq!(items.len(), 8);
        }
        assert_eq!(order, expected[..items.len()]);
        host.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn compact_runs_on_a_small_chat_that_the_idle_timer_left_alone() {
    use smith_runtime::cache_controller::IdleCompactionOutcome;

    // The standard policy: the whole chat fits in what automatic compaction keeps.
    let fixture = Fixture::with_config(&format!(
        "{CONFIG}\n[context.cache]\ninactivity_limit_ms = 1000\nkeepalive_margin_ms = 0\n"
    ));
    let clock = agent_runtime_testkit::ManualClock::shared(0);
    let build = |provider: Arc<FakeProvider>| {
        let mut request = fixture.request(HostSurface::Headless);
        request.runtime.clock = Some(clock.clone());
        request.runtime.provider = Some(provider);
        request
    };
    let provider = fake(vec![
        compaction_reply("answer 0", 10),
        compaction_reply("answer 1", 10),
    ]);
    let host = start(build(provider.clone())).await.unwrap();
    host.session()
        .run(UserInput::text("request 0"))
        .await
        .unwrap();
    assert_eq!(
        host.compact().await.unwrap(),
        IdleCompactionOutcome::NoSummary,
        "one exchange has nothing before it"
    );
    host.session()
        .run(UserInput::text("request 1"))
        .await
        .unwrap();
    clock.advance(1000);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while host.cache_lifecycle().unwrap().idle_compaction_outcome
            != Some(IdleCompactionOutcome::NoSummary)
            || !host
                .resume_capsule()
                .unwrap()
                .cache
                .idle_compaction_attempted
        {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the idle timer finds nothing to do");
    assert_eq!(provider.requests().len(), 2);
    let session = host.session().id().clone();
    host.shutdown().await.unwrap();

    let provider = fake(vec![
        compaction_reply("SMALL SUMMARY", 10),
        compaction_reply("answer 2", 10),
    ]);
    let host = start(build(provider.clone()).resume(session))
        .await
        .unwrap();
    assert_eq!(
        host.compact().await.unwrap(),
        IdleCompactionOutcome::Completed
    );
    assert_eq!(
        host.compact().await.unwrap(),
        IdleCompactionOutcome::NoSummary,
        "nothing new since the summary"
    );
    host.session()
        .run(UserInput::text("request 2"))
        .await
        .unwrap();
    let calls = provider.requests();
    assert_eq!(calls.len(), 2);
    let wire = serde_json::to_string(&calls[1].messages).unwrap();
    for kept in ["SMALL SUMMARY", "request 0", "request 1", "answer 1"] {
        assert!(wire.contains(kept), "{kept} is missing: {wire}");
    }
    assert!(!wire.contains("answer 0"));
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_summary_model_decides_which_files_stay() {
    for (list, kept) in [
        (
            "\n<keep-files>\n- read.txt\nunopened.txt\n../outside.txt\nnew.txt\n</keep-files>",
            vec!["read.txt", "new.txt"],
        ),
        ("\n<keep-files>\n</keep-files>", vec![]),
        ("", vec!["new.txt", "old.txt", "read.txt"]),
        (
            "\n<keep-files>\nunopened.txt\n</keep-files>",
            vec!["new.txt", "old.txt", "read.txt"],
        ),
    ] {
        let fixture = Fixture::new();
        for name in ["read.txt", "old.txt", "new.txt", "unopened.txt"] {
            std::fs::write(fixture.project.path().join(name), format!("text of {name}")).unwrap();
        }
        let provider = fake(vec![
            tool("r", "read", json!({"path":"read.txt"})),
            tool(
                "o",
                "edit",
                json!({"path":"old.txt","old_string":"text","new_string":"edited"}),
            ),
            tool(
                "n",
                "edit",
                json!({"path":"new.txt","old_string":"text","new_string":"edited"}),
            ),
            compaction_reply("done", 10),
            compaction_reply("answer", 10),
            compaction_reply(&format!("the notes{list}"), 10),
        ]);
        let mut request = fixture.request(HostSurface::Headless);
        request.runtime.provider = Some(provider.clone());
        let host = start(request).await.unwrap();
        for prompt in ["work", "finish"] {
            host.session().run(UserInput::text(prompt)).await.unwrap();
        }
        assert_eq!(
            host.compact().await.unwrap(),
            smith_runtime::cache_controller::IdleCompactionOutcome::Completed
        );
        let asked = provider.requests().last().unwrap().messages[1].joined_text();
        assert!(asked.contains("Files that can be kept:"), "{asked}");
        assert!(!asked.contains("unopened.txt"));
        let state = host.session().snapshot();
        let value = &state.extension_state["harness.semantic_summary"].value;
        assert_eq!(value["summary"], "the notes");
        let names: Vec<_> = value["attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| a["label"].as_str()?.split_once(" (as of this summary"))
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, kept, "list: {list:?}");
        host.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn retired_high_watermark_warns_only_when_present() {
    for (extra, expected) in [
        ("", 0),
        ("\n[context]\ncompaction_high_watermark_percent=85", 1),
    ] {
        let fixture = Fixture::with_config(&format!("{CONFIG}{extra}"));
        let host = start(fixture.request(HostSurface::Headless)).await.unwrap();
        let notices = host.runtime().account_reports.take_notices();
        assert_eq!(
            notices
                .iter()
                .filter(|s| s.contains("high_watermark")
                    && s.contains("context.compaction.compact_above"))
                .count(),
            expected
        );
        host.shutdown().await.unwrap();
    }
}
