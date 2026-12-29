//! Privacy boundary across the TUI, host, storage and versioned result.

use super::fixtures::{CONFIG, fixture_request};
use super::*;
use crate::chatgpt_accounts::tests::{CANARY, inspect_switched_pool};

#[tokio::test]
async fn chatgpt_account_display_does_not_escape_into_a_turn() {
    let home = tempfile::tempdir().unwrap();
    let user = home.path().join(".smith");
    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir(project.path().join(".smith")).unwrap();
    std::fs::write(project.path().join(".smith/config.toml"), CONFIG).unwrap();
    let config = resolve(&fixture_request(project.path(), home.path()))
        .unwrap()
        .config;
    #[cfg(feature = "module-harness-feedback")]
    let provider = {
        let mut feedback = tool_call_fragments(
            0,
            "feedback",
            "harness_feedback",
            r#"{"kind":"bug","area":"fixture","title":"Fixture issue","what_happened":"Fixture failure"}"#,
        );
        feedback.push(usage_event(10, 2));
        feedback.push(ProviderStreamEvent::Finish {
            reason: FinishReason::ToolCalls,
        });
        Arc::new(FakeProvider::new(
            "example-model",
            Capabilities::basic_streaming(),
            vec![
                ScriptedStream::new(feedback),
                ScriptedStream::new(vec![
                    ProviderStreamEvent::TextDelta {
                        text: "fixture answer".into(),
                    },
                    ProviderStreamEvent::Finish {
                        reason: FinishReason::Stop,
                    },
                ]),
            ],
        ))
    };
    #[cfg(not(feature = "module-harness-feedback"))]
    let provider = Arc::new(FakeProvider::text_reply("fixture answer"));
    let runtime = RuntimeRequest {
        workspace: Some(Arc::new(ProjectWorkspace::new(project.path()).unwrap())),
        approval: Some(Arc::new(HeadlessApproval::new())),
        provider: Some(provider.clone()),
        modules: crate::modules::composition_from_resolved_config(&config),
        ..RuntimeRequest::new(config, HostSurface::Headless)
    };
    let host = Box::pin(smith_runtime::host::start(host_request(
        runtime,
        project.path(),
    )))
    .await
    .unwrap();
    let pool = inspect_switched_pool(&host, home.path(), project.path()).await;

    // Use the very same pool and session to drive the versioned headless output.
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = Box::pin(run_with_io(
        &host,
        UserInput::text("hello"),
        OutputFormat::Json,
        HeadlessBrokers {
            credential_pool: Some(&pool),
            ..Default::default()
        },
        BackgroundExit::Error,
        &mut stdout,
        &mut stderr,
    ))
    .await
    .unwrap();
    assert_eq!(outcome.exit_code, 0);
    let result: serde_json::Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(result["account"]["reference"], "authfile:chatgpt-2");
    assert_eq!(
        result["account"],
        serde_json::json!({
            "id":"chatgpt-2", "reserve_percent":0,"switches":[],
            "position": 1, "reference": "authfile:chatgpt-2", "exhausted": false, "unused_members": 1
        })
    );
    fn check_private(value: &str) {
        for hint in [CANARY, "Business", "weekly 11%", "5h 24%"] {
            assert!(!value.contains(hint));
        }
    }
    check_private(&result.to_string());
    check_private(&String::from_utf8_lossy(&stderr));
    assert!(!provider.requests().is_empty());
    check_private(&format!("{:?}", provider.requests()));
    check_private(&format!("{:?}", host.snapshot()));
    check_private(&format!("{:?}", host.session().history()));
    Box::pin(host.shutdown()).await.unwrap();
    #[cfg(feature = "module-harness-feedback")]
    {
        let feedback = smith_module_harness_feedback::FeedbackStore::open(&user)
            .list()
            .unwrap();
        assert_eq!(feedback.reports.len(), 1);
        check_private(&serde_json::to_string(&feedback.reports).unwrap());
    }
    // Scan the fixture's persisted journals, snapshots, logs and reports.
    fn assert_private(root: &std::path::Path) {
        for item in std::fs::read_dir(root).unwrap() {
            let item = item.unwrap();
            let ty = item.file_type().unwrap();
            if ty.is_dir() {
                assert_private(&item.path());
            } else if ty.is_file() && item.file_name() != "auth.json" {
                let bytes = std::fs::read(item.path()).unwrap();
                check_private(&String::from_utf8_lossy(&bytes));
            }
        }
    }
    assert_private(&user);
}

#[tokio::test]
async fn headless_swap_writes_one_stderr_line_and_structured_positions() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir(project.path().join(".smith")).unwrap();
    let text = CONFIG.replace(
        "kind = \"fake\"",
        r#"kind="chatgpt-responses"
base_url="https://chatgpt.com/backend-api/codex"
[providers.local.accounts.main]
credential="authfile:chatgpt"
[providers.local.accounts.backup]
credential="authfile:chatgpt-2""#,
    );
    std::fs::write(project.path().join(".smith/config.toml"), text).unwrap();
    let config = resolve(&fixture_request(project.path(), home.path()))
        .unwrap()
        .config;
    let pool = SharedPool::new(smith_runtime::pool::CredentialPool::configured(
        &config.provider,
        None,
        0,
    ));
    let now = smith_client::time_display::now_ms();
    pool.write(|p| p.exhaust(0, Some(now + 60_000), now));
    let runtime = RuntimeRequest {
        credential_pool: Some(pool.clone()),
        workspace: Some(Arc::new(ProjectWorkspace::new(project.path()).unwrap())),
        approval: Some(Arc::new(HeadlessApproval::new())),
        provider: Some(Arc::new(FakeProvider::text_reply("reply"))),
        modules: crate::modules::composition_from_resolved_config(&config),
        ..RuntimeRequest::new(config, HostSurface::Headless)
    };
    let host = Box::pin(smith_runtime::host::start(host_request(
        runtime,
        project.path(),
    )))
    .await
    .unwrap();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let outcome = Box::pin(run_with_io(
        &host,
        UserInput::text("hello"),
        OutputFormat::Json,
        HeadlessBrokers {
            credential_pool: Some(&pool),
            ..Default::default()
        },
        BackgroundExit::Error,
        &mut stdout,
        &mut stderr,
    ))
    .await
    .unwrap();
    assert_eq!(outcome.exit_code, 0);
    let json: serde_json::Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(json["account"]["id"], "backup");
    assert_eq!(json["account"]["switches"][0]["from"], 0);
    assert_eq!(json["account"]["switches"][0]["to"], 1);
    assert_eq!(
        String::from_utf8(stderr)
            .unwrap()
            .matches("Continuing with backup.")
            .count(),
        1
    );
    Box::pin(host.shutdown()).await.unwrap();
}
