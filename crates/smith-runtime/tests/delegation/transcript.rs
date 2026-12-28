use super::*;

use agent_runtime_core::ids::ChildId;
use smith_runtime::delegation::{ChildTranscriptEntry, project_child_transcript_history};
use smith_runtime::journal::DefaultRedactor;
use smith_runtime::tool_output::ToolOutputContextPolicy;

fn tool(
    coordinator: &agent_runtime::delegation::DelegationCoordinator,
    store: Option<Arc<dyn ArtifactStore>>,
    redactor: DefaultRedactor,
) -> AgentTool {
    let slot = Arc::new(OnceLock::new());
    slot.set(coordinator.clone()).unwrap();
    AgentTool::new(slot).with_transcript_output(
        store,
        redactor,
        ToolOutputContextPolicy {
            inline_bytes: 8192,
            artifact_page_bytes: 2048,
            reply_bytes: 65536,
        },
    )
}

#[test]
fn local_projection_excludes_instructions_hidden_reasoning_and_credentials() {
    use agent_runtime_core::content::{Message, ToolCall, ToolResultBlock};

    let reasoning = |text: &str, redacted| ContentPart::Reasoning {
        text: text.into(),
        redacted,
        signature: Some("PROTECTED_SIGNATURE".into()),
        producer: None,
    };
    let canonical = vec![
        Message::system("INTERNAL_INSTRUCTIONS"),
        Message::user("task with TOP_SECRET"),
        Message::assistant(vec![
            reasoning("visible explanation TOP_SECRET", false),
            reasoning("HIDDEN_REASONING", true),
            ContentPart::ToolCall(ToolCall {
                id: ToolCallId::new("lookup"),
                name: "search".into(),
                arguments: serde_json::json!({"api_key": "STRUCTURAL_SECRET", "query": "TOP_SECRET"}),
            }),
        ]),
        Message::tool_result(ToolResultBlock {
            call_id: ToolCallId::new("lookup"),
            name: "search".into(),
            content: vec![
                ContentPart::text("result TOP_SECRET"),
                reasoning("NESTED_HIDDEN", true),
            ],
            is_error: false,
        }),
    ];
    let projected = project_child_transcript_history(
        &canonical,
        &DefaultRedactor::new().with_secret("TOP_SECRET"),
    );
    let wire = serde_json::to_string(&projected).unwrap();
    for excluded in [
        "INTERNAL_INSTRUCTIONS",
        "PROTECTED_SIGNATURE",
        "HIDDEN_REASONING",
        "NESTED_HIDDEN",
        "TOP_SECRET",
        "STRUCTURAL_SECRET",
    ] {
        assert!(!wire.contains(excluded), "{wire}");
    }
    assert!(wire.contains("visible explanation [redacted]"));
    assert!(wire.contains("result [redacted]"));
    assert_eq!(
        projected[1].tool_calls().next().unwrap().id.as_str(),
        "lookup"
    );
    assert!(
        serde_json::to_string(&canonical)
            .unwrap()
            .contains("TOP_SECRET")
    );
}

#[tokio::test]
async fn transcript_pins_pages_without_consuming_completion_or_executing_work() {
    let fixture = Fixture::new();
    let provider = scripted(2, "a completed reply");
    let smith = factory::build_request(request(&fixture, provider.clone()))
        .await
        .unwrap();
    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    let delegation = smith.delegation().unwrap();
    let lifecycle = wire_delegation(&session, delegation).await.unwrap();
    lifecycle.shutdown().await;
    let coordinator = delegation.coordinator().unwrap();
    let tool = tool(coordinator, None, DefaultRedactor::new());
    let ctx = agent_context(session.id());
    invoke_agent(
        &tool,
        serde_json::json!({"action": "spawn", "task": "initial task"}),
        &ctx,
    )
    .await
    .unwrap();
    let child = ChildId::new("child-1");
    coordinator.wait_task_outcome(&child).await.unwrap();
    let cursor_before = coordinator.child_outcome_cursor();
    let calls_before = provider.requests().len();
    let first = invoke_agent(
        &tool,
        serde_json::json!({
            "action": "transcript", "child_id": "child-1", "page_size": 1
        }),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!first.is_error, "{:?}", first.value);
    assert_eq!(first.value["entries"][0]["role"], "assistant");
    assert_eq!(first.value["entries"][0]["text"], "a completed reply");
    assert!(first.value["next_cursor"].is_string());
    assert_eq!(coordinator.child_outcome_cursor(), cursor_before);
    assert_eq!(provider.requests().len(), calls_before);

    coordinator
        .follow_up(&child, UserInput::text("later follow-up task"))
        .await
        .unwrap();
    coordinator.wait_task_outcome(&child).await.unwrap();
    let calls_after_followup = provider.requests().len();
    let ready_after_followup = coordinator.take_ready_task_outcomes();
    assert!(!ready_after_followup.is_empty());
    let second = invoke_agent(&tool, serde_json::json!({
        "action": "transcript", "child_id": "child-1", "cursor": first.value["next_cursor"], "page_size": 100
    }), &ctx).await.unwrap();
    assert!(!second.is_error, "{:?}", second.value);
    assert_eq!(second.value["entries"].as_array().unwrap().len(), 1);
    assert_eq!(second.value["entries"][0]["role"], "user");
    assert_eq!(second.value["entries"][0]["text"], "initial task");
    assert!(second.value.get("next_cursor").is_none());
    assert_eq!(second.value["watermark"], first.value["watermark"]);
    assert!(!second.value.to_string().contains("later follow-up task"));

    let fresh = invoke_agent(
        &tool,
        serde_json::json!({"action": "transcript", "child_id": "child-1"}),
        &ctx,
    )
    .await
    .unwrap();
    assert!(fresh.value.to_string().contains("later follow-up task"));
    assert_eq!(provider.requests().len(), calls_after_followup);
    assert_eq!(
        coordinator.take_ready_task_outcomes(),
        ready_after_followup,
        "diagnostic reads must leave completion eligible for delivery"
    );

    for args in [
        serde_json::json!({"action":"transcript", "child_id":"missing"}),
        serde_json::json!({"action":"transcript", "child_id":"child-1", "entry":"m999:p0"}),
        serde_json::json!({"action":"transcript", "child_id":"child-1", "query":""}),
        serde_json::json!({"action":"transcript", "child_id":"child-1", "query":"initial", "entry":"m0:p0"}),
        serde_json::json!({"action":"transcript", "child_id":"child-1", "cursor":"invalid"}),
        serde_json::json!({"action":"transcript", "child_id":"child-1", "page_size":0}),
        serde_json::json!({"action":"transcript", "child_id":"child-1", "page_size":101}),
    ] {
        assert!(invoke_agent(&tool, args, &ctx).await.unwrap().is_error);
    }
    let mut unrelated = agent_context(&SessionId::new("unrelated-root"));
    unrelated.call_id = ToolCallId::new("unrelated-read");
    for args in [
        serde_json::json!({"action":"transcript", "child_id":"child-1"}),
        serde_json::json!({"action":"transcript", "child_id":"child-1", "query":"initial", "cursor":first.value["next_cursor"]}),
        serde_json::json!({"action":"transcript", "child_id":"child-1", "entry":first.value["entries"][0]["id"]}),
    ] {
        let denied = invoke_agent(&tool, args, &unrelated).await.unwrap();
        assert!(denied.is_error);
        assert!(denied.value.to_string().contains("owning root"));
    }
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn running_child_history_is_read_without_new_provider_work() {
    let fixture = Fixture::new();
    let provider = Arc::new(CrashThenReplyProvider::new());
    let smith = factory::build_request(request(&fixture, provider.clone()))
        .await
        .unwrap();
    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    let delegation = smith.delegation().unwrap();
    let lifecycle = wire_delegation(&session, delegation).await.unwrap();
    lifecycle.shutdown().await;
    let coordinator = delegation.coordinator().unwrap();
    let tool = tool(coordinator, None, DefaultRedactor::new());
    let ctx = agent_context(session.id());
    invoke_agent(
        &tool,
        serde_json::json!({"action":"spawn", "task":"inspect this running task"}),
        &ctx,
    )
    .await
    .unwrap();
    provider.wait_for_calls(1).await;
    let page = invoke_agent(
        &tool,
        serde_json::json!({"action":"transcript", "child_id":"child-1"}),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!page.is_error, "{:?}", page.value);
    assert_eq!(page.value["state"], "running");
    assert_eq!(
        page.value["entries"][0]["text"],
        "inspect this running task"
    );
    assert_eq!(provider.requests().len(), 1);
    assert!(matches!(
        coordinator.status(&ChildId::new("child-1")).unwrap().state,
        ChildState::Running
    ));
    coordinator.stop(&ChildId::new("child-1")).await.unwrap();
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn oversized_replies_are_bounded_redacted_and_parent_readable() {
    let fixture = Fixture::new();
    let reply = format!(
        "BEGIN\n{}\nTOP_SECRET\nEND",
        "a complete report line\n".repeat(1500)
    );
    let provider = scripted(1, &reply);
    let store = Arc::new(SmithArtifactStore::new(
        smith_runtime::host::paths(&fixture.config(), fixture.project.path()).unwrap(),
    ));
    let mut req = request(&fixture, provider.clone());
    req.artifact_store = Some(store.clone());
    let smith = factory::build_request(req).await.unwrap();
    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    let delegation = smith.delegation().unwrap();
    let lifecycle = wire_delegation(&session, delegation).await.unwrap();
    lifecycle.shutdown().await;
    let coordinator = delegation.coordinator().unwrap();
    let tool = tool(
        coordinator,
        Some(store.clone()),
        DefaultRedactor::new().with_secret("TOP_SECRET"),
    );
    let ctx = agent_context(session.id());
    invoke_agent(
        &tool,
        serde_json::json!({"action":"spawn", "task":"write the report"}),
        &ctx,
    )
    .await
    .unwrap();
    coordinator
        .wait_task_outcome(&ChildId::new("child-1"))
        .await
        .unwrap();
    let page = invoke_agent(
        &tool,
        serde_json::json!({"action":"transcript", "child_id":"child-1"}),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!page.is_error, "{:?}", page.value);
    assert!(serde_json::to_vec(&page).unwrap().len() <= 4096);
    let outline = &page.value["entries"][1];
    assert!(outline["text"].as_str().unwrap().starts_with("BEGIN "));
    assert!(outline.get("artifact").is_none());
    let search = invoke_agent(
        &tool,
        serde_json::json!({"action":"transcript", "child_id":"child-1", "query":"end"}),
        &ctx,
    )
    .await
    .unwrap();
    assert_eq!(search.value["entries"].as_array().unwrap().len(), 1);
    assert_eq!(search.value["entries"][0]["id"], outline["id"]);
    assert!(search.value.to_string().contains("[redacted] END"));
    assert!(!search.value.to_string().contains("TOP_SECRET"));
    let none = invoke_agent(
        &tool,
        serde_json::json!({"action":"transcript", "child_id":"child-1", "query":"top_secret"}),
        &ctx,
    )
    .await
    .unwrap();
    assert_eq!(none.value["entries"], serde_json::json!([]));
    assert!(none.value["note"].as_str().unwrap().contains("No matching"));
    let open =
        serde_json::json!({"action":"transcript", "child_id":"child-1", "entry":outline["id"]});
    let detail = invoke_agent(&tool, open.clone(), &ctx).await.unwrap();
    assert!(!detail.is_error, "{:?}", detail.value);
    let archived: ChildTranscriptEntry =
        serde_json::from_value(detail.value["entries"][0].clone()).unwrap();
    let reference = archived.artifact.unwrap();
    assert_eq!(reference.provenance.session, *session.id());
    let bytes = store
        .read(ArtifactRead {
            session: session.id().clone(),
            id: reference.id.clone(),
            offset: 0,
            limit: MAX_ARTIFACT_READ_BYTES,
        })
        .await
        .unwrap()
        .bytes;
    let complete: ChildTranscriptEntry = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        complete.text.as_deref(),
        Some(reply.replace("TOP_SECRET", "[redacted]").as_str())
    );
    assert!(
        store
            .read(ArtifactRead {
                session: SessionId::new("another-parent"),
                id: reference.id,
                offset: 0,
                limit: MAX_ARTIFACT_READ_BYTES,
            })
            .await
            .is_err()
    );
    // The same entry remains idempotently readable from another tool call.
    let again = invoke_agent(&tool, open, &agent_context(session.id()))
        .await
        .unwrap();
    assert_eq!(again.value, detail.value);
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn archived_tool_results_keep_call_pairing_and_parent_readable_complete_content() {
    let fixture = Fixture::new();
    let complete = format!(
        "BEGIN\n{}\nTOP_SECRET\nEND",
        "retained source evidence\n".repeat(700)
    );
    std::fs::write(fixture.project.path().join("large.txt"), &complete).unwrap();
    let mut read = tool_call_fragments(
        0,
        "read-evidence",
        "read",
        r#"{"path":"large.txt","limit":10000}"#,
    );
    read.push(ProviderStreamEvent::Finish {
        reason: FinishReason::ToolCalls,
    });
    let provider = Arc::new(FakeProvider::new(
        "example-model",
        Capabilities::basic_streaming(),
        vec![
            ScriptedStream::new(read),
            ScriptedStream::new(vec![
                ProviderStreamEvent::TextDelta {
                    text: "evidence reviewed".into(),
                },
                ProviderStreamEvent::Finish {
                    reason: FinishReason::Stop,
                },
            ]),
        ],
    ));
    let store = Arc::new(SmithArtifactStore::new(
        smith_runtime::host::paths(&fixture.config(), fixture.project.path()).unwrap(),
    ));
    let mut req = request(&fixture, provider.clone());
    req.workspace = Some(Arc::new(
        ProjectWorkspace::new(fixture.project.path()).unwrap(),
    ));
    req.artifact_store = Some(store.clone());
    let smith = factory::build_request(req).await.unwrap();
    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    let delegation = smith.delegation().unwrap();
    let lifecycle = wire_delegation(&session, delegation).await.unwrap();
    lifecycle.shutdown().await;
    let coordinator = delegation.coordinator().unwrap();
    let tool = tool(
        coordinator,
        Some(store.clone()),
        DefaultRedactor::new().with_secret("TOP_SECRET"),
    );
    let ctx = agent_context(session.id());
    invoke_agent(
        &tool,
        serde_json::json!({"action":"spawn", "task":"read large.txt"}),
        &ctx,
    )
    .await
    .unwrap();
    coordinator
        .wait_task_outcome(&ChildId::new("child-1"))
        .await
        .unwrap();
    let page = invoke_agent(
        &tool,
        serde_json::json!({"action":"transcript", "child_id":"child-1"}),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!page.is_error, "{:?}", page.value);
    assert_eq!(page.value["unavailable"], serde_json::json!([]));
    let entries: Vec<ChildTranscriptEntry> =
        serde_json::from_value(page.value["entries"].clone()).unwrap();
    let call = entries
        .iter()
        .find(|entry| entry.kind == "tool_call")
        .unwrap();
    let result = entries
        .iter()
        .find(|entry| entry.kind == "tool_result")
        .unwrap();
    assert_eq!(call.call_id, result.call_id);
    assert_eq!(call.tool_name.as_deref(), Some("read"));
    assert!(result.artifact.is_none());
    assert!(call.arguments.is_none());
    let query = invoke_agent(&tool, serde_json::json!({"action":"transcript","child_id":"child-1","query":"retained SOURCE evidence"}), &ctx).await.unwrap();
    assert_eq!(query.value["entries"][0]["id"], result.id);
    assert!(!query.value.to_string().contains("TOP_SECRET"));
    let detail = invoke_agent(
        &tool,
        serde_json::json!({"action":"transcript", "child_id":"child-1", "entry": result.id}),
        &ctx,
    )
    .await
    .unwrap();
    let result: ChildTranscriptEntry =
        serde_json::from_value(detail.value["entries"][0].clone()).unwrap();
    let reference = result
        .artifact
        .as_ref()
        .expect("large result gets an accessible parent copy");
    assert_eq!(reference.provenance.session, *session.id());
    let mut bytes = Vec::new();
    let mut offset = 0;
    loop {
        let chunk = store
            .read(ArtifactRead {
                session: session.id().clone(),
                id: reference.id.clone(),
                offset,
                limit: MAX_ARTIFACT_READ_BYTES,
            })
            .await
            .unwrap();
        bytes.extend(chunk.bytes);
        match chunk.next_offset {
            Some(next) => offset = next,
            None => break,
        }
    }
    let restored: ChildTranscriptEntry = serde_json::from_slice(&bytes).unwrap();
    let text = restored.text.unwrap();
    assert!(text.contains("BEGIN") && text.contains("END"));
    assert!(text.contains("retained source evidence"));
    assert!(!text.contains("TOP_SECRET"));
    assert!(text.contains("[redacted]"));
    assert_eq!(provider.requests().len(), 2);
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_dormant_child_transcript_is_readable_after_parent_restart() {
    let fixture = Fixture::new();
    let provider = scripted(1, "retained child answer");
    let sessions = Arc::new(InMemorySessionStore::new());
    let checkpoints = Arc::new(InMemoryCheckpointStore::new());
    let parent_id = SessionId::new("transcript-durable-parent");
    let build = || {
        let mut req = request(&fixture, provider.clone());
        req.session_store = Some(sessions.clone());
        req.checkpoint_store = Some(checkpoints.clone());
        req
    };
    let first = factory::build_request(build()).await.unwrap();
    let first_session = first
        .runtime()
        .start_session(StartSession::create(parent_id.clone(), Vec::new()))
        .await
        .unwrap();
    let first_delegation = first.delegation().unwrap();
    let lifecycle = wire_delegation(&first_session, first_delegation)
        .await
        .unwrap();
    lifecycle.shutdown().await;
    let coordinator = first_delegation.coordinator().unwrap();
    let first_tool = tool(coordinator, None, DefaultRedactor::new());
    invoke_agent(
        &first_tool,
        serde_json::json!({"action":"spawn", "task":"a retained delegated task"}),
        &agent_context(first_session.id()),
    )
    .await
    .unwrap();
    let child = ChildId::new("child-1");
    coordinator.wait_task_outcome(&child).await.unwrap();
    coordinator.flush().await.unwrap();
    first_session.shutdown().await.unwrap();

    let second = factory::build_request(build()).await.unwrap();
    let second_session = second
        .runtime()
        .start_session(StartSession::resume(parent_id))
        .await
        .unwrap();
    let second_delegation = second.delegation().unwrap();
    let lifecycle = wire_delegation(&second_session, second_delegation)
        .await
        .unwrap();
    lifecycle.shutdown().await;
    let coordinator = second_delegation.coordinator().unwrap();
    assert!(
        coordinator.child_events(&child).is_none(),
        "history inspection must not create a live handle"
    );
    let second_tool = tool(coordinator, None, DefaultRedactor::new());
    let page = invoke_agent(
        &second_tool,
        serde_json::json!({"action":"transcript", "child_id":"child-1"}),
        &agent_context(second_session.id()),
    )
    .await
    .unwrap();
    assert!(!page.is_error, "{:?}", page.value);
    assert!(page.value.to_string().contains("a retained delegated task"));
    assert!(page.value.to_string().contains("retained child answer"));
    assert_eq!(provider.requests().len(), 1);
    assert!(coordinator.child_events(&child).is_none());
    second_session.shutdown().await.unwrap();
}

#[tokio::test]
async fn outlines_and_queries_page_by_wire_size_and_find_sparse_matches_in_200_entries() {
    use serde_json::json;
    let fixture = Fixture::new();
    let reply = format!("unrelated reply {}", "quoted \"line\"\n".repeat(14));
    let smith = factory::build_request(request(&fixture, scripted(100, &reply)))
        .await
        .unwrap();
    let session = smith
        .runtime()
        .start_session(StartSession::new())
        .await
        .unwrap();
    let delegation = smith.delegation().unwrap();
    let lifecycle = wire_delegation(&session, delegation).await.unwrap();
    lifecycle.shutdown().await;
    let coordinator = delegation.coordinator().unwrap();
    let agent = tool(
        coordinator,
        None,
        DefaultRedactor::new().with_secret("TOP_SECRET"),
    );
    let ctx = agent_context(session.id());
    let child = ChildId::new("child-1");
    for n in 0..100 {
        let error = if matches!(n, 13 | 98) {
            "ECONNRESET"
        } else {
            "ok"
        };
        let task = format!(
            "step {n} {} TOP_SECRET {error} {}",
            "İ\"中\n".repeat(40),
            "suffix ".repeat(18)
        );
        if n == 0 {
            invoke_agent(&agent, json!({"action":"spawn","task":task}), &ctx)
                .await
                .unwrap();
        } else {
            coordinator
                .follow_up(&child, UserInput::text(task))
                .await
                .unwrap();
        }
        coordinator.wait_task_outcome(&child).await.unwrap();
    }
    let search = invoke_agent(
        &agent,
        json!({"action":"transcript","child_id":"child-1","query":"econnreset"}),
        &ctx,
    )
    .await
    .unwrap();
    assert!(!search.is_error, "{}", search.value);
    let matches = search.value["entries"].as_array().unwrap();
    assert_eq!(matches.len(), 2);
    for row in matches {
        assert!(
            row["text"]
                .as_str()
                .unwrap()
                .contains("[redacted] ECONNRESET"),
            "{row}"
        );
    }
    assert!(search.value.get("next_cursor").is_none());
    assert!(!search.value.to_string().contains("unrelated"));

    // The oldest match is not the oldest entry. Do not send the parent on
    // to an empty page, even when the last match exactly fills page_size.
    let newest = invoke_agent(
        &agent,
        json!({"action":"transcript","child_id":"child-1","query":"ECONNRESET","page_size":1}),
        &ctx,
    )
    .await
    .unwrap();
    assert_eq!(newest.value["entries"], json!([matches[1]]));
    assert!(newest.value["next_cursor"].is_string());
    let older = invoke_agent(
        &agent,
        json!({"action":"transcript","child_id":"child-1","cursor":newest.value["next_cursor"],"page_size":1}),
        &ctx,
    ).await.unwrap();
    assert_eq!(older.value["entries"], json!([matches[0]]));
    assert!(older.value.get("next_cursor").is_none());
    let opened = invoke_agent(
        &agent,
        json!({"action":"transcript","child_id":"child-1","entry":matches[0]["id"]}),
        &ctx,
    )
    .await
    .unwrap();
    let full = opened.value["entries"][0]["text"].as_str().unwrap();
    assert!(full.starts_with("step 13 ") && full.contains('\n') && full.ends_with("suffix "));
    assert!(!full.contains("TOP_SECRET"));

    for (query, stride) in [(None, 1), (Some("suffix"), 2)] {
        // The fixture alternates user tasks and assistant replies. Only the
        // tasks match "suffix". Each page must be the newest remaining slice.
        let ids: Vec<_> = (0..200)
            .step_by(stride)
            .map(|i| format!("m{i}:p0"))
            .collect();
        let mut remaining = ids.as_slice();
        let mut args =
            json!({"action":"transcript","child_id":"child-1","page_size":100,"query":query});
        loop {
            let page = invoke_agent(&agent, args, &ctx).await.unwrap();
            assert!(!page.is_error, "{}", page.value);
            let bytes = serde_json::to_vec(&page).unwrap().len();
            assert!(bytes <= 4096, "{bytes}");
            let rows = page.value["entries"].as_array().unwrap();
            assert!(!rows.is_empty());
            if remaining.len() == ids.len() {
                assert!(
                    bytes > 3500 && rows.len() < 100 && page.value["next_cursor"].is_string(),
                    "{bytes}"
                );
            }
            let (older, expected) = remaining.split_at(remaining.len() - rows.len());
            for (row, id) in rows.iter().zip(expected) {
                assert_eq!(row["id"], *id);
                let text = row["text"].as_str().unwrap();
                assert!(!text.contains('\n') && !text.contains("TOP_SECRET"));
                if let Some(query) = query {
                    assert!(text.contains(query));
                }
            }
            remaining = older;
            if remaining.is_empty() {
                assert!(page.value.get("next_cursor").is_none());
                break;
            }
            let cursor = page.value["next_cursor"]
                .as_str()
                .expect("older entries remain");
            // A continuation retains the query as well as the history.
            args =
                json!({"action":"transcript","child_id":"child-1","page_size":100,"cursor":cursor});
        }
    }
    session.shutdown().await.unwrap();
}
