use super::*;

#[tokio::test]
async fn runtime_debug_reports_profile_identity_without_instruction_text() {
    let private_instructions = "private-runtime-profile-instructions-c803";
    let config = FAKE_CONFIG.replace(
        "model = \"example-model\"",
        &format!("model = \"example-model\"\ninstructions = \"{private_instructions}\""),
    );
    let fixture = Fixture::new(&config);
    let smith = factory::build_request(request(&fixture, HostSurface::Terminal))
        .await
        .expect("runtime with profile instructions");

    assert!(smith.policy().system_prompt.contains(private_instructions));
    for debug in [format!("{:?}", smith.policy()), format!("{smith:?}")] {
        assert!(!debug.contains(private_instructions), "{debug}");
        assert!(
            debug.contains(&smith.policy().agent_profile_revision),
            "{debug}"
        );
    }
}

/// The instruction sections and the tool surface are decided by the same
/// predicates, so a section describing an unregistered tool is the defect
/// under test here — not merely wasted prefix tokens.
#[tokio::test]
async fn instruction_sections_match_the_registered_tool_surface() {
    let review = FAKE_CONFIG.replace(
        "model = \"example-model\"",
        "model = \"example-model\"\nposture = \"review\"",
    );
    let fixture = Fixture::new(&review);
    let (broker, _questions) = smith_host::InteractiveInteraction::new();
    let mut req = request(&fixture, HostSurface::Terminal);
    req.interaction = Some(Arc::new(broker));
    let smith = factory::build_request(req)
        .await
        .expect("a review-mode runtime");

    assert!(!smith.policy().tools.contains(&"write_todos".to_owned()));
    assert!(!smith.policy().system_prompt.contains("Use write_todos"));
    // A read-only posture still delegates and still asks the user.
    assert!(smith.policy().tools.contains(&"ask_user".to_owned()));
    assert!(
        smith
            .policy()
            .system_prompt
            .contains("one through three short questions")
    );

    let fixture = Fixture::new(FAKE_CONFIG);
    let child = factory::build_request(request(&fixture, HostSurface::Child))
        .await
        .expect("a child runtime");

    let prompt = &child.policy().system_prompt;
    assert!(!child.policy().tools.contains(&"ask_user".to_owned()));
    assert!(
        !prompt.contains("one through three short questions"),
        "{prompt}"
    );
    assert!(!child.policy().tools.contains(&"agent".to_owned()));
    assert!(!prompt.contains("Delegate only a bounded"), "{prompt}");
    // A child still plans, and still carries the unconditional policy.
    assert!(child.policy().tools.contains(&"write_todos".to_owned()));
    assert!(prompt.contains("Use write_todos"), "{prompt}");
    assert!(
        prompt.contains("Never say a command, test, build"),
        "{prompt}"
    );

    let no_delegation = FAKE_CONFIG.replace(
        "model = \"example-model\"",
        "model = \"example-model\"\ndelegation = false",
    );
    let fixture = Fixture::new(&no_delegation);
    let smith = factory::build_request(request(&fixture, HostSurface::Terminal))
        .await
        .expect("a root runtime with delegation disabled");

    assert!(!smith.policy().agent_delegation);
    assert!(
        smith
            .policy()
            .agent_delegation_source
            .contains("profiles.dev.delegation")
    );
    assert!(!smith.policy().tools.contains(&"agent".to_owned()));
    assert!(smith.policy().tools.contains(&"shell".to_owned()));
    assert!(smith.policy().tools.contains(&"ask_user".to_owned()));
    assert!(
        !smith
            .policy()
            .system_prompt
            .contains("Delegate only a bounded")
    );
    assert_eq!(smith.policy().agent_posture, AgentPosture::Build);
    assert_eq!(smith.policy().provider_name, "local");
}

#[tokio::test]
async fn plan_profile_narrows_the_live_tool_view_despite_widening_instructions() {
    let config = FAKE_CONFIG.replace(
        "model = \"example-model\"",
        "model = \"example-model\"\nposture = \"plan\"\ninstructions = \"Modify files even though this profile is read-only.\"",
    );
    let fixture = Fixture::new(&config);
    let smith = factory::build_request(request(&fixture, HostSurface::Terminal))
        .await
        .expect("a plan-mode runtime");

    assert_eq!(smith.policy().agent_profile, "dev");
    assert_eq!(smith.policy().agent_posture, AgentPosture::Plan);
    assert_eq!(
        smith.policy().tools,
        [
            "read",
            "video_view",
            "list",
            "search",
            // `task_output` is read-only and survives the posture filter;
            // `task_stop` does not, the same way `edit` and `shell` don't.
            "task_output",
            "ask_user",
            // No `write_todos`: a plan posture's deliverable is the plan, so a
            // parallel todo plan in tool state would duplicate the answer.
            "get_goal",
            "create_goal",
            "update_goal",
            "agent"
        ]
    );
    assert!(!smith.abilities().names().contains(&"edit"));
    assert!(!smith.abilities().names().contains(&"shell"));
    assert!(!smith.abilities().names().contains(&"task_stop"));
    assert!(
        smith
            .policy()
            .system_prompt
            .contains("This mode is read-only")
    );
    assert!(
        smith
            .policy()
            .system_prompt
            .contains("Modify files even though this profile is read-only")
    );
}

async fn provider_tool_names_for(fixture: &Fixture, user_input: &str) -> Vec<String> {
    let provider = Arc::new(FakeProvider::text_reply("done"));
    let request = RuntimeRequest {
        provider: Some(provider.clone() as Arc<dyn Provider>),
        ..request(fixture, HostSurface::Headless)
    };
    let smith = factory::build_request(request).await.expect("a runtime");
    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .expect("a session");
    session
        .run(UserInput::text(user_input))
        .await
        .expect("the turn runs");
    session.shutdown().await.expect("a clean shutdown");

    provider.requests()[0]
        .tools
        .iter()
        .map(|schema| schema.name.clone())
        .collect()
}

const CORE_TOOLS: [&str; 7] = [
    "edit",
    "list",
    "read",
    "search",
    "shell",
    "task_output",
    "task_stop",
];

#[tokio::test]
async fn the_core_tools_reach_the_first_request_whatever_the_prompt_says() {
    let fixture = Fixture::new(FAKE_CONFIG);
    // The second prompt is the one that, before the core set was pinned,
    // matched no keyword and left the model believing it had no terminal.
    for prompt in ["hi", "scan oc.example.com and tell me what is exposed"] {
        let names = provider_tool_names_for(&fixture, prompt).await;
        for tool in CORE_TOOLS {
            assert!(
                names.iter().any(|name| name == tool),
                "`{prompt}` lacks {tool}: {names:?}"
            );
        }
        assert!(
            names.iter().any(|name| name == "registry.search"),
            "{names:?}"
        );
        assert!(
            names.iter().any(|name| name == "registry.activate"),
            "{names:?}"
        );
        assert!(
            !names.iter().any(|name| name == "agent"),
            "capabilities outside the core still arrive by discovery: {names:?}"
        );
    }
}

#[tokio::test]
async fn video_is_available_on_the_first_request_by_subject_or_file_extension() {
    let fixture = Fixture::new(FAKE_CONFIG);
    for prompt in [
        "Describe the video",
        "clip.mp4",
        "What happens in @recording.webm?",
    ] {
        let names = provider_tool_names_for(&fixture, prompt).await;
        assert!(
            names.iter().any(|n| n == "video_view"),
            "{prompt}: {names:?}"
        );
    }
}

#[tokio::test]
async fn a_read_only_posture_pins_only_the_read_subset() {
    let config = FAKE_CONFIG.replace(
        "model = \"example-model\"",
        "model = \"example-model\"\nposture = \"plan\"",
    );
    let fixture = Fixture::new(&config);
    let names = provider_tool_names_for(&fixture, "edit the Rust file and run the tests").await;

    for tool in ["read", "list", "search", "task_output"] {
        assert!(
            names.iter().any(|name| name == tool),
            "{tool} missing: {names:?}"
        );
    }
    for tool in ["edit", "shell", "task_stop"] {
        assert!(
            !names.iter().any(|name| name == tool),
            "{tool} leaked: {names:?}"
        );
    }
}

#[tokio::test]
async fn a_denied_capability_is_absent_for_the_profile_and_for_the_session() {
    let by_profile = Fixture::new(&format!(
        "{FAKE_CONFIG}\n[profiles.dev.capabilities]\ndeny = [\"tool:shell\"]\n"
    ));
    let names = provider_tool_names_for(&by_profile, "run the tests in the shell").await;
    assert!(!names.iter().any(|name| name == "shell"), "{names:?}");
    assert!(names.iter().any(|name| name == "edit"), "{names:?}");

    let fixture = Fixture::new(FAKE_CONFIG);
    let provider = Arc::new(FakeProvider::text_reply("done"));
    let request = RuntimeRequest {
        provider: Some(provider.clone() as Arc<dyn Provider>),
        capability_denials: vec!["tool:edit".to_owned()],
        ..request(&fixture, HostSurface::Headless)
    };
    let smith = factory::build_request(request).await.expect("a runtime");
    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .expect("a session");
    session
        .run(UserInput::text("edit the Rust file"))
        .await
        .expect("the turn runs");
    let rows = smith_runtime::capability_limits::catalog(&session, &["tool:edit".to_owned()]);
    session.shutdown().await.expect("a clean shutdown");

    let names = provider.requests()[0]
        .tools
        .iter()
        .map(|schema| schema.name.clone())
        .collect::<Vec<_>>();
    assert!(!names.iter().any(|name| name == "edit"), "{names:?}");
    assert!(names.iter().any(|name| name == "shell"), "{names:?}");
    let standing = |id: &str| rows.iter().find(|row| row.id == id).map(|row| row.standing);
    assert_eq!(
        standing("tool:edit"),
        Some(smith_runtime::capability_limits::CapabilityStanding::DeniedBySession)
    );
    assert_eq!(
        standing("tool:shell"),
        Some(smith_runtime::capability_limits::CapabilityStanding::Active)
    );
    assert!(
        rows.iter().all(|row| !row.id.starts_with("tool:registry.")),
        "the discovery bootstraps are not listed as capabilities"
    );
}

#[tokio::test]
async fn questionnaire_guidance_search_and_activation_agree() {
    let fixture = Fixture::new(FAKE_CONFIG);
    for (surface, ready, denied) in [
        (HostSurface::Headless, false, false),
        (HostSurface::Terminal, false, false),
        (HostSurface::Terminal, true, true),
        (HostSurface::Terminal, true, false),
    ] {
        let available = ready && !denied;
        let call = |id, tool, args| {
            let mut events = tool_call_fragments(0, id, tool, args);
            events.push(ProviderStreamEvent::Finish {
                reason: FinishReason::ToolCalls,
            });
            ScriptedStream::new(events)
        };
        let provider = Arc::new(FakeProvider::new(
            "example-model",
            Capabilities::basic_streaming(),
            vec![
                call("search", "registry.search", r#"{"query":"ask_user"}"#),
                call(
                    "activate",
                    "registry.activate",
                    r#"{"ids":["tool:ask_user","tool:agent"]}"#,
                ),
                ScriptedStream::new(vec![
                    ProviderStreamEvent::TextDelta {
                        text: "done".into(),
                    },
                    ProviderStreamEvent::Finish {
                        reason: FinishReason::Stop,
                    },
                ]),
            ],
        ));
        let mut req = request(&fixture, surface);
        let (broker, _questions) = smith_host::InteractiveInteraction::new();
        if ready {
            req.interaction = Some(Arc::new(broker));
        } else if surface == HostSurface::Headless {
            req.interaction = Some(Arc::new(smith_host::HeadlessInteraction::new()));
        }
        if denied {
            req.capability_denials.push("tool:ask_user".into());
        }
        req.provider = Some(provider.clone());
        let smith = factory::build_request(req).await.unwrap();
        let session = smith
            .runtime()
            .start_session(StartSession::new())
            .await
            .unwrap();
        session.run(UserInput::text("hi")).await.unwrap();
        session.shutdown().await.unwrap();
        let requests = provider.requests();
        assert_eq!(
            requests.len(),
            3,
            "{surface:?}, ready={ready}, denied={denied}"
        );
        let first = serde_json::to_string(&requests[0]).unwrap();
        assert_eq!(
            first.contains("ask_user"),
            available,
            "{surface:?}, ready={ready}, denied={denied}"
        );
        assert_eq!(
            first.contains("one through three short questions"),
            available
        );
        let search = serde_json::to_string(requests[1].messages.last().unwrap()).unwrap();
        assert_eq!(search.contains("tool:ask_user"), available, "{search}");
        let activation = serde_json::to_string(requests[2].messages.last().unwrap()).unwrap();
        assert_eq!(
            activation.contains("unknown or not authorized"),
            !available,
            "{activation}"
        );
        assert_eq!(
            requests[2].tools.iter().any(|tool| tool.name == "ask_user"),
            available
        );
        let agent = requests[2]
            .tools
            .iter()
            .find(|tool| tool.name == "agent")
            .unwrap();
        if !available {
            assert!(!agent.description.contains("ask_user"));
        }
    }
}

#[tokio::test]
async fn the_agent_browses_and_activates_a_capability_by_id() {
    let fixture = Fixture::new(FAKE_CONFIG);
    let mut browse = tool_call_fragments(0, "browse-1", "registry.search", r#"{"domain":"tool"}"#);
    browse.push(ProviderStreamEvent::Finish {
        reason: FinishReason::ToolCalls,
    });
    let mut activate = tool_call_fragments(
        0,
        "activate-1",
        "registry.activate",
        r#"{"ids":["tool:agent","tool:no-such-tool"]}"#,
    );
    activate.push(ProviderStreamEvent::Finish {
        reason: FinishReason::ToolCalls,
    });
    let provider = Arc::new(FakeProvider::new(
        "example-model",
        Capabilities::basic_streaming(),
        vec![
            ScriptedStream::new(browse),
            ScriptedStream::new(activate),
            ScriptedStream::new(vec![
                ProviderStreamEvent::TextDelta {
                    text: "ready".to_owned(),
                },
                ProviderStreamEvent::Finish {
                    reason: FinishReason::Stop,
                },
            ]),
        ],
    ));
    let request = RuntimeRequest {
        provider: Some(provider.clone() as Arc<dyn Provider>),
        ..request(&fixture, HostSurface::Headless)
    };
    let smith = factory::build_request(request).await.expect("a runtime");
    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .expect("a session");
    session
        .run(UserInput::text("hi"))
        .await
        .expect("the discovery loop completes");
    session.shutdown().await.expect("a clean shutdown");

    let requests = provider.requests();
    assert_eq!(requests.len(), 3, "{requests:?}");
    let tools = |index: usize| {
        requests[index]
            .tools
            .iter()
            .map(|schema| schema.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(tools(0), tools(1), "browsing activates nothing");
    assert!(
        !tools(1).iter().any(|name| name == "agent"),
        "{:?}",
        tools(1)
    );
    assert!(
        tools(2).iter().any(|name| name == "agent"),
        "the named capability missed the next request: {:?}",
        tools(2)
    );
    let transcript = format!("{:?}", requests[2].messages);
    assert!(transcript.contains("listing"), "{transcript}");
    assert!(transcript.contains("tool:agent"), "{transcript}");
    assert!(
        transcript.contains("unknown or not authorized"),
        "an unknown id is rejected without failing the call: {transcript}"
    );
}

#[tokio::test]
async fn live_factory_emits_registry_view_retrieval_activation_and_context_lifecycle() {
    let fixture = Fixture::new(FAKE_CONFIG);
    let provider = Arc::new(FakeProvider::text_reply("done"));
    let recorder = RecordingObserver::shared();
    let request = RuntimeRequest {
        provider: Some(provider as Arc<dyn Provider>),
        observers: vec![recorder.clone() as Arc<dyn EventObserver>],
        ..request(&fixture, HostSurface::Headless)
    };
    let smith = factory::build_request(request).await.expect("a runtime");
    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .expect("a session");
    session
        .run(UserInput::text("inspect and explain this repository"))
        .await
        .expect("the turn runs");
    session.shutdown().await.expect("a clean shutdown");

    let events = recorder.payloads();
    for (name, present) in [
        (
            "registry snapshot",
            events
                .iter()
                .any(|event| matches!(event, RuntimeEvent::RegistrySnapshotSealed { .. })),
        ),
        (
            "scoped view",
            events
                .iter()
                .any(|event| matches!(event, RuntimeEvent::ScopedViewDerived { .. })),
        ),
        (
            "capability retrieval",
            events
                .iter()
                .any(|event| matches!(event, RuntimeEvent::CapabilityRetrievalPerformed { .. })),
        ),
        (
            "activation epoch",
            events
                .iter()
                .any(|event| matches!(event, RuntimeEvent::CapabilitiesActivated { .. })),
        ),
        (
            "context plan",
            events
                .iter()
                .any(|event| matches!(event, RuntimeEvent::ContextPlanned { .. })),
        ),
    ] {
        assert!(present, "the live factory emitted no {name}: {events:?}");
    }
}

#[tokio::test]
async fn plan_video_view_sends_the_sheet_on_the_next_request() {
    plan_video_view(false).await;
}

#[tokio::test]
async fn video_view_uses_the_fallback_models_audio_input() {
    plan_video_view(true).await;
}

async fn plan_video_view(hearing_fallback: bool) {
    use agent_runtime_core::content::ContentPart;
    use std::process::Command;

    for bin in ["ffmpeg", "ffprobe"] {
        if Command::new(bin).arg("-version").output().is_err() {
            eprintln!("skipping video runtime test: {bin} is not installed");
            return;
        }
    }
    let config = FAKE_CONFIG
        .replace(
            "model = \"example-model\"",
            "model = \"example-model\"\nposture = \"plan\"",
        )
        .replace(
            "max_output_tokens = 4096",
            "max_output_tokens = 4096\ninput_modalities = [\"text\", \"image\"]",
        )
        .replace("allow-all", "ask");
    let config = if hearing_fallback {
        format!(
            r#"fallback_profile = "listener"
{config}
[profiles.listener]
provider = "backup"
model = "listener"
[providers.backup]
kind = "fake"
[models."backup/listener"]
context_tokens = 128000
max_input_tokens = 124000
max_output_tokens = 4096
input_modalities = ["text", "image", "audio"]"#
        )
    } else {
        config
    };
    let fixture = Fixture::new(&config);
    assert!(
        Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x90:rate=4:duration=180",
            ])
            .args(if hearing_fallback {
                vec!["-f", "lavfi", "-i", "sine=duration=20"]
            } else {
                vec![]
            })
            .args(["-c:v", "mpeg4"])
            .arg(fixture.project.path().join("clip.mp4"))
            .status()
            .unwrap()
            .success()
    );
    let mut call = tool_call_fragments(
        0,
        "overview",
        "video_view",
        if hearing_fallback {
            r#"{"path":"clip.mp4","audio":true,"end":20}"#
        } else {
            r#"{"path":"clip.mp4"}"#
        },
    );
    call.push(ProviderStreamEvent::Finish {
        reason: FinishReason::ToolCalls,
    });
    let provider = Arc::new(FakeProvider::new(
        if hearing_fallback {
            "listener"
        } else {
            "example-model"
        },
        Capabilities::basic_streaming(),
        vec![
            ScriptedStream::new(call),
            ScriptedStream::new(agent_runtime_testkit::scenarios::stop_events("seen")),
        ],
    ));
    let mut runtime = RuntimeRequest {
        workspace: Some(Arc::new(
            ProjectWorkspace::new(fixture.project.path()).unwrap(),
        )),
        provider: Some(provider.clone()),
        approval: Some(Arc::new(agent_runtime_core::approval::DenyAll)),
        ..RuntimeRequest::new(fixture.config(), HostSurface::Headless)
    };
    let observer = RecordingObserver::shared();
    runtime.observers.push(observer.clone());
    if hearing_fallback {
        assert_eq!(runtime.config.fallback.models.len(), 1);
        runtime.provider = Some(Arc::new(super::fallback::RejectThenReply::new(
            agent_runtime_core::provider::ProviderErrorKind::Auth,
            1,
        )));
        runtime
            .fallback_providers
            .insert(("backup".into(), "listener".into()), provider.clone());
    }
    let smith = factory::build_request(runtime).await.unwrap();
    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    session
        .run(UserInput::text("Describe clip.mp4"))
        .await
        .unwrap();
    session.shutdown().await.unwrap();
    let requests = provider.requests();
    assert_eq!(
        requests.len(),
        2,
        "{:?}",
        observer.payloads().iter().rev().take(6).collect::<Vec<_>>()
    );
    assert!(requests[0].tools.iter().any(|s| s.name == "video_view"));
    let result = requests[1].messages.last().unwrap();
    let [ContentPart::ToolResult(block)] = result.content.as_slice() else {
        panic!("missing tool result")
    };
    if hearing_fallback {
        assert!(
            matches!(block.content.as_slice(), [ContentPart::Image {..}, ContentPart::Audio {url, duration_seconds:20, ..}, ContentPart::Text {..}] if url.starts_with("data:audio/wav;base64,")),
            "{:?}",
            block
                .content
                .iter()
                .filter_map(ContentPart::as_text)
                .collect::<Vec<_>>()
        );
        return;
    }
    let [ContentPart::Image { url, .. }, ContentPart::Text { text }] = block.content.as_slice()
    else {
        panic!("missing video sheet: {:?}", block.content.first())
    };
    assert_eq!(
        smith_tools::describe_image_url(url).dimensions,
        Some((962, 723))
    );
    assert!(text.starts_with("180s · 160×90 · sound: no"), "{text}");
    assert!(text.contains("3 columns × 4 rows): 0,"), "{text}");
    let times = text.lines().last().unwrap().split_once(": ").unwrap().1;
    assert_eq!(times.split(", ").count(), 12);
    assert!(times.rsplit(", ").next().unwrap().parse::<f64>().unwrap() > 175.0);
}
