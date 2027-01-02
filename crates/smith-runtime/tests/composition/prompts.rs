use super::*;

#[tokio::test]
async fn provider_planning_records_every_versioned_smith_prompt_fragment() {
    let fixture = Fixture::new(FAKE_CONFIG);
    let provider = Arc::new(FakeProvider::text_reply("done"));
    let project_instructions =
        ProjectInstructionsSnapshot::from_body("PROJECT_PROMPT_MARKER: run exact checks.")
            .expect("bounded project instructions");
    let request = RuntimeRequest {
        provider: Some(provider.clone() as Arc<dyn Provider>),
        project_instructions: Some(project_instructions.clone()),
        ..request(&fixture, HostSurface::Headless)
    };
    let smith = factory::build_request(request).await.expect("a runtime");
    assert_eq!(
        smith
            .policy()
            .project_instructions
            .as_ref()
            .expect("project composition evidence"),
        &project_instructions.identity()
    );
    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .expect("a session");
    session
        .run(UserInput::text("explain this project"))
        .await
        .expect("the turn runs");

    let expected = smith_runtime::prompt::fragments(&smith_runtime::prompt::DynamicPromptContext {
        project_instructions: Some(project_instructions),
        agent_profile: Some(smith_runtime::prompt::AgentProfilePrompt {
            name: "dev".to_owned(),
            posture: AgentPosture::Build,
            instructions: None,
            revision: smith.policy().agent_profile_revision.clone(),
        }),
        todo_planning: true,
        questionnaire: false,
        delegation: true,
        ..smith_runtime::prompt::DynamicPromptContext::default()
    });
    let snapshot = session.snapshot();
    let manifest = snapshot.manifests.last().expect("a run manifest");
    let smith_segments = manifest
        .manifest
        .segments
        .iter()
        .filter(|segment| segment.id.as_str().starts_with("smith.prompt."))
        .collect::<Vec<_>>();
    assert_eq!(smith_segments.len(), expected.len());
    for (record, fragment) in smith_segments.iter().zip(expected) {
        assert_eq!(record.id.as_str(), fragment.id.as_str());
        assert_eq!(record.content_hash, fragment.content_hash());
    }

    let wire_text = provider.requests()[0]
        .messages
        .iter()
        .map(|message| message.joined_text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(wire_text.contains("understand the request"));
    assert!(wire_text.contains("committed successful tool result"));
    assert!(wire_text.contains("PROJECT_PROMPT_MARKER"));
    session.shutdown().await.expect("a clean shutdown");
}

/// The web-research section joins a run whose surface can fetch, after every
/// other Smith section; a run without web tools does not carry it.
#[tokio::test]
async fn web_research_guidance_follows_the_web_tool_surface() {
    for web in [true, false] {
        let fixture = Fixture::new(FAKE_CONFIG);
        let provider = Arc::new(FakeProvider::text_reply("done"));
        let mut request = RuntimeRequest {
            provider: Some(provider.clone() as Arc<dyn Provider>),
            ..request(&fixture, HostSurface::Headless)
        };
        if web {
            request.built_in_tools = true;
            request.modules = smith_module::ModuleComposition::with_defaults(
                vec![smith_module::CompiledModule {
                    module: Arc::new(smith_module_web::WebModule),
                    origin: smith_module::ModuleOrigin::FirstParty,
                }],
                Vec::new(),
            );
        }
        let smith = factory::build_request(request).await.expect("a runtime");
        let session = smith
            .runtime()
            .start_session(StartSession::new())
            .await
            .expect("a session");
        session
            .run(UserInput::text("what changed in the latest release?"))
            .await
            .expect("the turn runs");
        let snapshot = session.snapshot();
        let manifest = snapshot.manifests.last().expect("a run manifest");
        let ids = manifest
            .manifest
            .segments
            .iter()
            .filter(|segment| segment.id.as_str().starts_with("smith.prompt."))
            .map(|segment| segment.id.as_str().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            ids.last().map(String::as_str) == Some("smith.prompt.web-research"),
            web,
            "{ids:?}"
        );
        assert_eq!(
            ids.iter()
                .filter(|id| *id == "smith.prompt.web-research")
                .count(),
            usize::from(web)
        );
        session.shutdown().await.expect("a clean shutdown");
    }
}

#[tokio::test]
async fn a_complete_prompt_override_ignores_project_instructions() {
    let fixture = Fixture::new(FAKE_CONFIG);
    let provider = Arc::new(FakeProvider::text_reply("done"));
    let request = RuntimeRequest {
        provider: Some(provider.clone() as Arc<dyn Provider>),
        system_prompt: Some("COMPLETE_HOST_OVERRIDE_MARKER".to_owned()),
        project_instructions: Some(
            ProjectInstructionsSnapshot::from_body("PROJECT_INSTRUCTIONS_MUST_BE_ABSENT")
                .expect("bounded project instructions"),
        ),
        ..request(&fixture, HostSurface::Headless)
    };
    let smith = factory::build_request(request).await.expect("a runtime");
    assert_eq!(smith.policy().project_instructions, None);
    assert!(
        smith
            .policy()
            .system_prompt
            .contains("COMPLETE_HOST_OVERRIDE_MARKER")
    );
    assert!(
        !smith
            .policy()
            .system_prompt
            .contains("PROJECT_INSTRUCTIONS_MUST_BE_ABSENT")
    );

    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .expect("a session");
    session
        .run(UserInput::text("answer once"))
        .await
        .expect("a turn");
    let wire = serde_json::to_string(&provider.requests()[0].messages).expect("provider request");
    assert!(wire.contains("COMPLETE_HOST_OVERRIDE_MARKER"), "{wire}");
    assert!(
        !wire.contains("PROJECT_INSTRUCTIONS_MUST_BE_ABSENT"),
        "{wire}"
    );
    session.shutdown().await.expect("a clean shutdown");
}

const CHATGPT_CONFIG: &str = r#"
default_profile = "dev"
[profiles.dev]
provider = "chatgpt"
model = "gpt-6.3-astra"
[providers.chatgpt]
kind = "chatgpt-responses"
base_url = "https://chatgpt.com/backend-api/codex"
credential = "authfile:chatgpt"
"#;

#[tokio::test]
async fn saved_terra_ultra_selection_only_delegates_while_selected_and_allowed() {
    // The exact effort list written by earlier logins is explicit metadata.
    let fixture = Fixture::new(&format!(
        r#"{}
[models."chatgpt/gpt-5.6-terra".reasoning]
mandatory = true
efforts = ["low", "medium", "high", "xhigh", "max", "ultra"]
default_enabled = true
default_effort = "medium"
dialect = "openai-effort"
"#,
        CHATGPT_CONFIG.replace("gpt-6.3-astra", "gpt-5.6-terra")
    ));
    for (effort, delegation, denied) in [
        ("ultra", true, false),
        ("high", true, false),
        ("ultra", false, false),
        ("ultra", true, true),
    ] {
        let fake = Arc::new(FakeProvider::text_reply("done"));
        let mut req = request(&fixture, HostSurface::Terminal);
        req.provider = Some(Arc::new(model_catalog::ReasoningCapable(fake.clone())));
        req.approval = Some(Arc::new(agent_runtime_core::approval::DenyAll));
        req.config.agent.profile.delegation.value = delegation;
        if denied {
            req.capability_denials.push("tool:agent".into());
        }
        req.config.reasoning.effort = Some(smith_config::resolve::Sourced::new(
            effort.into(),
            smith_config::resolve::Source::session("reasoning.effort"),
        ));
        let smith = factory::build_request(req).await.unwrap();
        assert_eq!(smith.policy().reasoning.effective_effort(), effort);
        assert_eq!(smith.delegation().is_some(), delegation);
        let session = smith
            .runtime()
            .start_session(StartSession::new())
            .await
            .unwrap();
        let outcome = session.run(UserInput::text("go")).await.unwrap();
        assert!(!fake.requests().is_empty(), "{outcome:?}");
        let request = &fake.requests()[0];
        assert_eq!(
            request.reasoning.as_ref().unwrap().effort.as_deref(),
            Some(effort)
        );
        let prompt = request
            .messages
            .iter()
            .map(|m| m.joined_text())
            .collect::<String>();
        assert_eq!(
            prompt.contains("Delegation without being asked is on."),
            delegation && !denied && effort == "ultra"
        );
        // The user's text says nothing about delegating, so only Ultra has the
        // tool ready without a search.
        assert_eq!(
            request.tools.iter().any(|tool| tool.name == "agent"),
            delegation && !denied && effort == "ultra"
        );
        assert!(!prompt.contains("Keep working until you meet the user's goal"));
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn persistent_keeps_one_instruction_across_shell_approval() {
    use std::time::Duration;
    let fixture = Fixture::new(&format!(
        "{CHATGPT_CONFIG}\n[profiles.dev.reasoning]\neffort = \"persistent\"\n[approval]\nmode = \"ask\""
    ));
    let mut shell = tool_call_fragments(0, "shell-id", "shell", r#"{"command":"printf ok"}"#);
    shell.push(ProviderStreamEvent::Finish {
        reason: FinishReason::ToolCalls,
    });
    let fake = Arc::new(FakeProvider::new(
        "gpt-6.3-astra",
        Capabilities::basic_streaming(),
        vec![
            ScriptedStream::new(shell),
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
    let (approval, mut prompts) = smith_host::InteractiveApproval::new(1);
    let mut req = request(&fixture, HostSurface::Terminal);
    req.workspace = Some(Arc::new(
        ProjectWorkspace::new(fixture.project.path()).unwrap(),
    ));
    req.provider = Some(Arc::new(model_catalog::ReasoningCapable(fake.clone())));
    req.approval = Some(Arc::new(approval));
    req.config.agent.profile.delegation.value = false;
    let smith = factory::build_request(req).await.unwrap();
    assert!(!smith.policy().agent_delegation);
    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    let mut run = tokio::spawn(async move { session.run(UserInput::text("check")).await });
    let prompt = tokio::select! {
        prompt = prompts.recv() => prompt.unwrap(),
        result = &mut run => panic!("turn ended without asking: {result:?}"),
        () = tokio::time::sleep(Duration::from_secs(5)) => panic!("missing approval request"),
    };
    assert_eq!(prompt.tool(), "shell");
    assert_eq!(fake.requests().len(), 1);
    prompt.deny("not approved");
    run.await.unwrap().unwrap();
    let requests = fake.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        let text = request
            .messages
            .iter()
            .map(|m| m.joined_text())
            .collect::<String>();
        assert_eq!(
            text.matches("Keep working until you meet the user's goal")
                .count(),
            1
        );
        assert!(!text.contains("Delegation without being asked"));
    }
}

#[tokio::test]
async fn guidance_follows_profile_denials() {
    let fixture = Fixture::new(FAKE_CONFIG);
    let mut observed = Vec::new();
    for denied in [
        vec![],
        vec!["tool:write_todos"],
        vec!["tool:web_fetch", "tool:web_search"],
        vec!["tool:harness_feedback"],
    ] {
        let provider = Arc::new(FakeProvider::text_reply("done"));
        let mut req = request(&fixture, HostSurface::Headless);
        req.provider = Some(provider.clone());
        req.built_in_tools = true;
        req.modules = smith_module::ModuleComposition::with_defaults(
            vec![
                smith_module::CompiledModule {
                    module: Arc::new(smith_module_web::WebModule),
                    origin: smith_module::ModuleOrigin::FirstParty,
                },
                smith_module::CompiledModule {
                    module: Arc::new(smith_module_harness_feedback::HarnessFeedbackModule),
                    origin: smith_module::ModuleOrigin::FirstParty,
                },
            ],
            Vec::new(),
        );
        if !denied.is_empty() {
            req.config.agent.profile.capabilities.deny = Some(smith_config::resolve::Sourced::new(
                denied.into_iter().map(str::to_owned).collect(),
                smith_config::resolve::Source::built_in("test"),
            ));
        }
        let smith = factory::build_request(req).await.unwrap();
        let session = smith
            .runtime()
            .start_session(StartSession::new())
            .await
            .unwrap();
        session.run(UserInput::text("hello")).await.unwrap();
        let text = provider.requests()[0]
            .messages
            .iter()
            .map(|m| m.joined_text())
            .collect::<Vec<_>>()
            .join("\n");
        observed.push(
            [
                "Use write_todos",
                "Check a claim that depends on the web",
                "Do not announce a report",
            ]
            .map(|needle| text.contains(needle)),
        );
        session.shutdown().await.unwrap();
    }
    assert_eq!(
        observed,
        [
            [true, true, true],
            [false, true, true],
            [true, false, true],
            [true, true, false]
        ]
    );
}
