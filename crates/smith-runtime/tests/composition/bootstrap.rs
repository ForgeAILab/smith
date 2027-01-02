use super::prompt_cache::{done_stream, tool_stream};
use super::*;
use agent_runtime_core::content::ContentPart;
use agent_runtime_core::provider::ProviderRequest;
use serde_json::json;
use smith_runtime::session::{ProjectId, SessionPaths};

async fn run(
    mut req: RuntimeRequest,
    input: &str,
    mut streams: Vec<ScriptedStream>,
) -> Vec<ProviderRequest> {
    streams.push(done_stream());
    let provider = Arc::new(FakeProvider::new(
        "example-model",
        Capabilities::basic_streaming(),
        streams,
    ));
    req.provider = Some(provider.clone());
    let smith = factory::build_request(req).await.unwrap();
    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    session.run(UserInput::text(input)).await.unwrap();
    session.shutdown().await.unwrap();
    provider.requests()
}

fn root(fixture: &Fixture) -> RuntimeRequest {
    let mut req = request(fixture, HostSurface::Headless);
    let store = Arc::new(smith_runtime::artifact::SmithArtifactStore::new(
        SessionPaths::new(fixture.home.path(), &ProjectId::new("test").unwrap()),
    ));
    req.artifact_store = Some(store.clone());
    req.artifact_catalog = Some(store);
    if let Some(target) = req.config.agent.profile.vision.selected() {
        let config = resolve(
            &ResolveRequest::new(fixture.project.path())
                .with_home_dir(fixture.home.path())
                .with_advisor_route(target.clone()),
        )
        .unwrap()
        .config;
        req.vision_profile = Some(Box::new(factory::VisionProfileRequest {
            config,
            catalog_sources: vec![],
            provider: Some(Arc::new(FakeProvider::new(
                "eyes",
                Capabilities::basic_streaming(),
                vec![],
            ))),
        }));
    }
    req.modules = smith_module::ModuleComposition::with_defaults(
        vec![
            smith_module::CompiledModule {
                module: Arc::new(smith_module_vision::VisionModule),
                origin: smith_module::ModuleOrigin::FirstParty,
            },
            smith_module::CompiledModule {
                module: Arc::new(smith_module_web::WebModule),
                origin: smith_module::ModuleOrigin::FirstParty,
            },
            smith_module::CompiledModule {
                module: Arc::new(smith_module_harness_feedback::HarnessFeedbackModule),
                origin: smith_module::ModuleOrigin::FirstParty,
            },
        ],
        vec![],
    );
    req
}

fn has(req: &ProviderRequest, name: &str) -> bool {
    req.tools.iter().any(|t| t.name == name)
}

#[tokio::test]
async fn a1_first_request_prefix_is_independent_of_tool_words() {
    let fixture = Fixture::new(&format!(
        r#"{}
[profiles.camera]
provider = "camera"
model = "eyes"
[providers.camera]
kind = "openai-compatible"
base_url = "https://vision.example/v1"
[models."camera/eyes"]
context_tokens = 32000
max_input_tokens = 30000
max_output_tokens = 2048
input_modalities = ["text", "image"]
"#,
        FAKE_CONFIG
            .replace("[profiles.dev]", "[profiles.dev]\nvision = \"camera\"")
            .replace(
                "context_tokens = 128000",
                "context_tokens = 128000\ninput_modalities = [\"text\"]"
            )
    ));
    let mut prefixes = vec![];
    for input in [
        "Say hi.",
        "Please check this.",
        "Please review this.",
        "Please investigate this.",
        "Reply as json.",
        "Reply in plain text.",
        "Look at notes.json please.",
        "read inspect examine open file source repository review video videos clip footage frames watch mp4 m4v mov mkv webm avi mpeg mpg flv wmv ogv 3gp list browse tree directory files search find locate grep symbol usages text edit fix implement replace create change update refactor modify patch write shell command run test tests cargo compile check verify validation benchmark build task background output poll status logs progress image vision screenshot view picture stop kill terminate cancel agent delegate delegation sub-agent subagent reviewer parallel investigate advisor advice consult ask question clarify choice user plan todo todos steps multi-step workflow track artifact page inventory catalog ids lost missing goal goals persistent objective multi-turn",
        "file-read network-http remote-tool video-view artifact-list goal-management",
        // Also exercise unpinned tools below the 64-word cut.
        "video clip mp4 ask question inventory ids lost goal objective persistent multi-turn",
    ] {
        let mut req = root(&fixture);
        // Some old tool keywords (vision, advisor) are also guide triggers, tested separately.
        req.skills = SmithSkillSources::default();
        let mut first = run(req, input, vec![]).await.remove(0);
        assert!(first.messages.pop().unwrap().joined_text().contains(input));
        let tools = serde_json::to_vec(&first.tools).unwrap();
        prefixes.push((
            tools,
            serde_json::to_vec(&first.messages).unwrap(),
            first.tools.len(),
        ));
    }
    assert!(prefixes.iter().all(|p| p == &prefixes[0]));
    assert_eq!(prefixes[0].2, 14);
}

#[tokio::test]
async fn a2_delegation_tool_and_text_have_the_same_gate() {
    for (surface, enabled, denial, expected) in [
        (HostSurface::Child, true, "", false),
        (HostSurface::Headless, false, "", false),
        (HostSurface::Headless, true, "profile", false),
        (HostSurface::Headless, true, "session", false),
        (HostSurface::Headless, true, "", true),
    ] {
        let fixture = Fixture::new(&if denial == "profile" {
            format!("{FAKE_CONFIG}\n[profiles.dev.capabilities]\ndeny = [\"tool:agent\"]")
        } else {
            FAKE_CONFIG.into()
        });
        let mut req = request(&fixture, surface);
        req.config.agent.profile.delegation.value = enabled;
        if denial == "session" {
            req.capability_denials.push("tool:agent".into());
        }
        let first = run(
            req,
            if expected {
                "Say hello."
            } else {
                "Please review this."
            },
            vec![],
        )
        .await
        .remove(0);
        let text = first
            .messages
            .iter()
            .map(|m| m.joined_text())
            .collect::<String>();
        assert_eq!(
            text.contains("Delegate only a bounded"),
            expected,
            "{surface:?} {enabled} {denial}"
        );
        assert_eq!(
            has(&first, "agent"),
            expected,
            "{surface:?} {enabled} {denial}"
        );
        assert!(
            !text
                .lines()
                .filter(|l| l.contains("activate with registry.activate"))
                .any(|l| l.split([',', ' ', '.']).any(|w| w == "agent"))
        );
    }
}

#[tokio::test]
async fn a3_three_requests_only_append_messages() {
    let fixture = Fixture::new(FAKE_CONFIG);
    let requests = run(
        root(&fixture),
        "Say hi.",
        vec![
            tool_stream("one", "list", json!({})),
            tool_stream("two", "list", json!({})),
        ],
    )
    .await;
    assert_eq!(requests.len(), 3);
    for pair in requests.windows(2) {
        let n = pair[0].messages.len();
        assert!(pair[1].messages.len() > n);
        assert_eq!(
            serde_json::to_vec(&pair[0].tools).unwrap(),
            serde_json::to_vec(&pair[1].tools).unwrap()
        );
        assert_eq!(
            serde_json::to_vec(&pair[0].messages).unwrap(),
            serde_json::to_vec(&pair[1].messages[..n]).unwrap()
        );
    }
}

#[tokio::test]
async fn a5_search_by_job() {
    let fixture = Fixture::new(FAKE_CONFIG);
    for (query, names) in [
        ("video", &["video_view"][..]),
        ("web page", &["web_fetch"]),
        ("goal", &["get_goal", "create_goal", "update_goal"]),
        ("artifacts", &["artifact.list"]),
        ("question", &["ask_user"]),
    ] {
        let mut req = root(&fixture);
        req.surface = HostSurface::Terminal;
        let (broker, _questions) = smith_host::InteractiveInteraction::new();
        req.interaction = Some(Arc::new(broker));
        let requests = run(
            req,
            "hi",
            vec![tool_stream(
                "lookup",
                "registry.search",
                json!({"query":query}),
            )],
        )
        .await;
        let result = serde_json::to_string(requests[1].messages.last().unwrap()).unwrap();
        for name in names {
            assert!(
                result.contains(&format!("tool:{name}")),
                "{query}: {result}"
            );
        }
    }
}

#[tokio::test]
async fn a5_call_requires_activation() {
    let fixture = Fixture::new(FAKE_CONFIG);
    let requests = run(
        root(&fixture),
        "hi",
        vec![
            tool_stream("early", "get_goal", json!({})),
            tool_stream(
                "activate",
                "registry.activate",
                json!({"ids":["tool:get_goal"]}),
            ),
            tool_stream("late", "get_goal", json!({})),
        ],
    )
    .await;
    assert_eq!(requests.len(), 4);
    assert!(!has(&requests[0], "get_goal"));
    let result = |index: usize| {
        let [ContentPart::ToolResult(block)] =
            requests[index].messages.last().unwrap().content.as_slice()
        else {
            panic!("expected tool result")
        };
        assert_eq!(block.name, "get_goal");
        block
    };
    assert!(result(1).is_error);
    assert!(
        result(1)
            .content
            .iter()
            .filter_map(ContentPart::as_text)
            .any(|t| t.contains("was not active"))
    );
    assert!(has(&requests[2], "get_goal"));
    assert!(!result(3).is_error);
}

#[tokio::test]
async fn a6_guide_keywords_still_load_guides() {
    let fixture = Fixture::new(FAKE_CONFIG);
    for (input, expected) in [
        ("edit the file", false),
        ("troubleshoot troubleshooting diagnostics", true),
    ] {
        let first = run(request(&fixture, HostSurface::Headless), input, vec![])
            .await
            .remove(0);
        let text = first
            .messages
            .iter()
            .map(|m| m.joined_text())
            .collect::<String>();
        let loaded = smith_runtime::built_in_skills::harness_guide_skills()
            .into_iter()
            .filter_map(|guide| {
                let agent_runtime::ability::SkillSource::Inline(body) = guide.source else {
                    unreachable!()
                };
                text.contains(body.as_str()).then_some(guide.name)
            })
            .collect::<Vec<_>>();
        if expected {
            assert_eq!(loaded, ["smith.guide.troubleshooting"]);
        } else {
            assert!(loaded.is_empty(), "{loaded:?}");
        }
    }
}

#[tokio::test]
async fn a8_exact_tool_name_is_subject_to_the_word_cut() {
    let fixture = Fixture::new(FAKE_CONFIG);
    let filler = (0..70).map(|i| format!("a{i} ")).collect::<String>();
    for prefix in ["", &filler] {
        let first = run(
            root(&fixture),
            &format!("{prefix}Use web_fetch on this page."),
            vec![],
        )
        .await
        .remove(0);
        assert_eq!(has(&first, "web_fetch"), prefix.is_empty());
    }
}
