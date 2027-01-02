use super::*;
use agent_runtime_core::provider::PromptCacheControl;

const ANTHROPIC_CACHE_CONFIG: &str = r#"
default_profile = "claude"

[profiles.claude]
provider = "anthropic"
model = "claude-opus-5-5"

[providers.anthropic]
kind = "anthropic-messages"
base_url = "https://api.anthropic.com/v1"
credential = "env:ANTHROPIC_API_KEY"

[models."anthropic/claude-opus-5-5"]
context_tokens = 200000
max_input_tokens = 168000
max_output_tokens = 32000

[approval]
mode = "allow-all"
"#;

fn explicit_cache_capabilities() -> Capabilities {
    let mut caps = Capabilities::basic_streaming();
    caps.prompt_cache = PromptCacheControl::Explicit { max_breakpoints: 4 };
    caps
}

pub(super) fn tool_stream(id: &str, name: &str, args: serde_json::Value) -> ScriptedStream {
    let mut events = tool_call_fragments(0, id, name, &args.to_string());
    events.push(ProviderStreamEvent::Finish {
        reason: FinishReason::ToolCalls,
    });
    ScriptedStream::new(events)
}

pub(super) fn done_stream() -> ScriptedStream {
    ScriptedStream::new(vec![
        ProviderStreamEvent::TextDelta {
            text: "done".into(),
        },
        ProviderStreamEvent::Finish {
            reason: FinishReason::Stop,
        },
    ])
}

#[tokio::test]
async fn anthropic_turn_reconciles_prompt_cache_emits_rolling_boundary_and_avoids_speculative_activation()
 {
    let fixture = Fixture::new(ANTHROPIC_CACHE_CONFIG);
    let provider = Arc::new(FakeProvider::new(
        "claude-opus-5-5",
        explicit_cache_capabilities(),
        vec![
            tool_stream("call-1", "list", serde_json::json!({"path": "."})),
            done_stream(),
        ],
    ));
    let recorder = RecordingObserver::shared();
    let runtime = factory::build_request(RuntimeRequest {
        credentials: Some(resolver(Some(TOKEN))),
        provider: Some(provider.clone()),
        observers: vec![Arc::clone(&recorder) as Arc<dyn EventObserver>],
        ..request(&fixture, HostSurface::Headless)
    })
    .await
    .expect("anthropic composition");

    let session = runtime
        .runtime()
        .start_session(StartSession::new())
        .await
        .expect("session");
    session
        .run(UserInput::text(
            "Fix the failing test in config.py and verify the complete output.",
        ))
        .await
        .expect("turn");

    let events = recorder.events();
    let cache_plans: Vec<_> = events
        .iter()
        .filter_map(|envelope| match &envelope.payload {
            RuntimeEvent::CachePlanChanged {
                provider_cache_supported,
                ..
            } => Some(*provider_cache_supported),
            _ => None,
        })
        .collect();
    assert!(
        !cache_plans.is_empty() && cache_plans.iter().all(|supported| *supported),
        "Anthropic provider cache must reconcile as supported, saw {cache_plans:?}"
    );

    let requests = provider.requests();
    assert_eq!(requests.len(), 2);

    let step1_tools: Vec<&str> = requests[0]
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert!(
        !step1_tools.contains(&"update_goal") && !step1_tools.contains(&"create_goal"),
        "ordinary coding prompt must not speculatively pre-activate goal tools: {step1_tools:?}"
    );

    let step1_wire = serde_json::to_string(&requests[0].messages).expect("serialize step 1");
    assert!(
        !step1_wire.contains("smith.configuration"),
        "ordinary coding prompt must not speculatively pre-activate Smith configuration references"
    );

    let step2_boundary = requests[1]
        .cache_boundary
        .expect("step 2 must emit an authoritative cache boundary");
    assert!(
        step2_boundary.stable_system_block_count >= 1,
        "expected stable system block count >= 1, got {step2_boundary:?}"
    );
    assert_eq!(
        step2_boundary.ephemeral_message_count, 3,
        "step 2 should cover user + assistant tool call + tool result in its rolling ephemeral boundary"
    );
    assert_eq!(
        requests[0].tools, requests[1].tools,
        "tool schemas must remain identical across steps when no new capability is activated"
    );
}

#[tokio::test]
async fn mid_session_capability_activation_appends_without_reshuffling_prior_tools() {
    let fixture = Fixture::new(ANTHROPIC_CACHE_CONFIG);
    let provider = Arc::new(FakeProvider::new(
        "claude-opus-5-5",
        explicit_cache_capabilities(),
        vec![
            tool_stream(
                "call-activate",
                "registry.activate",
                serde_json::json!({"ids": ["tool:create_goal"]}),
            ),
            done_stream(),
        ],
    ));
    let runtime = factory::build_request(RuntimeRequest {
        credentials: Some(resolver(Some(TOKEN))),
        provider: Some(provider.clone()),
        ..request(&fixture, HostSurface::Headless)
    })
    .await
    .expect("anthropic composition");

    let session = runtime
        .runtime()
        .start_session(StartSession::new())
        .await
        .expect("session");
    session
        .run(UserInput::text("Inspect src/lib.rs"))
        .await
        .expect("turn");

    let requests = provider.requests();
    assert_eq!(requests.len(), 2);

    let before: Vec<&str> = requests[0]
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    let after: Vec<&str> = requests[1]
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();

    assert!(
        !before.contains(&"create_goal"),
        "create_goal should not be active before activation"
    );
    assert!(
        after.contains(&"create_goal"),
        "create_goal should be active after registry.activate: {after:?}"
    );
    assert_eq!(
        &after[..before.len()],
        before.as_slice(),
        "activating an alphabetically earlier tool must preserve the prior tool prefix order"
    );
}
