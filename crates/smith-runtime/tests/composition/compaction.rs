use super::*;

/// A deliberately small budget that reaches compaction on the third turn.
/// Sized so the session's pinned tools (`write_todos` included) still fit
/// under the high watermark once compaction has dropped optional history.
const COMPACTION_CONFIG: &str = r#"
default_profile = "dev"

[profiles.dev]
provider = "local"
model = "example-model"

[providers.local]
kind = "fake"

[models."local/example-model"]
context_tokens = 1100
max_input_tokens = 1100
max_output_tokens = 100

[context]
output_reserve = 100
compaction_high_watermark_percent = 85
compaction_low_watermark_percent = 60

[approval]
mode = "allow-all"
"#;

#[tokio::test]
async fn the_shared_factory_compacts_optional_history_before_an_over_budget_turn() {
    let fixture = Fixture::new(COMPACTION_CONFIG);
    let scripts = (0..3)
        .map(|turn| {
            ScriptedStream::new(vec![
                ProviderStreamEvent::TextDelta {
                    text: format!("answer-{turn}:{}", "a".repeat(800)),
                },
                ProviderStreamEvent::Finish {
                    reason: FinishReason::Stop,
                },
            ])
        })
        .collect();
    let provider = Arc::new(FakeProvider::new(
        "example-model",
        Capabilities::basic_streaming(),
        scripts,
    ));
    let recorder = RecordingObserver::shared();
    let request = RuntimeRequest {
        provider: Some(provider.clone() as Arc<dyn Provider>),
        observers: vec![recorder.clone() as Arc<dyn EventObserver>],
        system_prompt: Some("s".to_owned()),
        built_in_tools: false,
        ..request(&fixture, HostSurface::Child)
    };
    let smith = factory::build_request(request).await.expect("a runtime");

    assert_eq!(smith.policy().compaction_policy.high_watermark, 850);
    assert_eq!(smith.policy().compaction_policy.low_watermark, 600);

    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .expect("a session");
    // Leave room for the child's reporting instruction without raising the
    // pressure boundary. The unabridged history must still trigger compaction.
    for turn in 0..3 {
        session
            .run(UserInput::text(format!("turn-{turn}:{}", "u".repeat(600))))
            .await
            .expect("the turn runs");
    }

    assert_eq!(
        provider.requests().len(),
        3,
        "the third request would fail preflight if the compactor were absent"
    );
    let last_plan = recorder
        .payloads()
        .into_iter()
        .filter_map(|event| match event {
            RuntimeEvent::ContextPlanned {
                input_tokens,
                input_budget_tokens,
                totals,
                ..
            } => Some((input_tokens, input_budget_tokens, totals)),
            _ => None,
        })
        .next_back()
        .expect("a context plan");
    assert_eq!(last_plan.1, 1000);
    // Only messages are left to reclaim here, and they go no further than the
    // request needs: it fits the budget, not the lower pressure boundary.
    assert!(
        last_plan.0 <= last_plan.1,
        "the compacted request used {} of {} tokens",
        last_plan.0,
        last_plan.1
    );
    let compacted = recorder
        .payloads()
        .into_iter()
        .filter_map(|event| match event {
            RuntimeEvent::ContextCompacted {
                reclaimed_tokens,
                summaries,
                ..
            } => Some((reclaimed_tokens, summaries)),
            _ => None,
        })
        .next_back()
        .expect("a structural compaction event");
    assert!(
        compacted.0 > 0,
        "structural compaction did not reclaim input tokens"
    );
    assert!(
        compacted.1.is_empty() && last_plan.2.keys().all(|kind| kind.as_str() != "summary"),
        "the deterministic structural compactor fabricated a semantic summary"
    );

    session.shutdown().await.expect("a clean shutdown");
}

#[tokio::test]
async fn configured_image_window_projects_old_history_and_exempts_new_user_images() {
    use agent_runtime_core::content::{ContentPart, Message};

    const IMAGE: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=";
    let fixture = Fixture::new(&format!(
        "{}\n[context]\ninline_images = 2\n",
        FAKE_CONFIG.replace(
            "context_tokens = 128000",
            "input_modalities = [\"text\", \"image\"]\ncontext_tokens = 128000"
        ),
    ));
    let image = || ContentPart::Image {
        url: IMAGE.into(),
        detail: Some("high".into()),
    };
    let history = (0..60)
        .map(|index| {
            let mut message = Message::user(format!("earlier screenshot {index}"));
            message.content.push(image());
            message
        })
        .collect();
    let provider = Arc::new(FakeProvider::text_reply("seen"));
    let mut runtime = request(&fixture, HostSurface::Headless);
    runtime.provider = Some(provider.clone());
    let smith = factory::build_request(runtime).await.expect("a runtime");
    let session = smith
        .runtime()
        .start_session(StartSession::new().with_history(history))
        .await
        .expect("a session");
    session
        .run(UserInput {
            parts: vec![ContentPart::text("new screenshot"), image()],
        })
        .await
        .expect("a turn");
    let requests = provider.requests();
    let wire = serde_json::to_string(&requests[0].messages).expect("provider messages");
    assert_eq!(
        wire.matches(IMAGE).count(),
        3,
        "two historical images plus the newest user's image: {wire}"
    );
    assert_eq!(
        wire.matches("not included in this request]").count(),
        58,
        "{wire}"
    );
    assert_eq!(
        serde_json::to_string(&session.history())
            .expect("canonical history")
            .matches(IMAGE)
            .count(),
        61
    );
    session.shutdown().await.expect("clean shutdown");
}
