use super::*;

use smith_runtime::background_tasks::{BackgroundServices, TaskStatus};

fn tool_call_stream(call: &str, tool: &str, arguments: serde_json::Value) -> ScriptedStream {
    let mut events = tool_call_fragments(0, call, tool, &arguments.to_string());
    events.push(ProviderStreamEvent::Finish {
        reason: FinishReason::ToolCalls,
    });
    ScriptedStream::new(events)
}

/// Runs both calls through the runtime's executor, whose permission check a
/// direct `invoke` skips.
#[tokio::test]
async fn the_agent_can_stop_a_background_task_it_started() {
    let fixture = Fixture::new(FAKE_CONFIG);
    let provider = Arc::new(FakeProvider::new(
        "example-model",
        Capabilities::basic_streaming(),
        vec![
            tool_call_stream(
                "call-start",
                "shell",
                serde_json::json!({"command": "sleep 30", "run_in_background": true}),
            ),
            tool_call_stream(
                "call-stop",
                "task_stop",
                serde_json::json!({"task_id": "task:1"}),
            ),
            ScriptedStream::new(vec![
                ProviderStreamEvent::TextDelta {
                    text: "done".to_owned(),
                },
                ProviderStreamEvent::Finish {
                    reason: FinishReason::Stop,
                },
            ]),
        ],
    ));
    let background = BackgroundServices::new();
    let mut req = request(&fixture, HostSurface::Headless);
    req.workspace = Some(Arc::new(
        ProjectWorkspace::new(fixture.project.path()).expect("project workspace"),
    ));
    req.provider = Some(provider.clone());
    req.background_services = Some(background.clone());

    let smith = factory::build_request(req).await.expect("a runtime");
    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .expect("a session");
    session
        .run(UserInput::text("start a task, then stop it"))
        .await
        .expect("turn runs");

    let status = background
        .registry()
        .get_task_output(session.id(), "task:1", 0, 1)
        .await
        .expect("background task status")
        .status;
    let wire = serde_json::to_string(&provider.requests()[2].messages).expect("tool results");
    assert_eq!(status, TaskStatus::Stopped, "{wire}");
    assert!(wire.contains("task task:1: stopped"), "{wire}");

    session.shutdown().await.expect("clean shutdown");
}
