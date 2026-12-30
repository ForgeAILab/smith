//! ChatGPT request bodies: effort modes and placement of system messages.

use super::*;

fn provider(model: &str) -> ChatGptProvider<ReplayTransport> {
    ChatGptProvider::new(
        ReplayTransport::single(Vec::new()),
        ChatGptProviderConfig::new(model, Capabilities::basic_streaming(), "acct_test").unwrap(),
        ProviderCredentialTarget::new("chatgpt").unwrap(),
        Arc::new(StaticProviderCredentialSource::new(Secret::new(
            "test-token",
        ))),
    )
}

#[test]
fn chatgpt_modes_change_only_the_payload_effort() {
    let session = agent_runtime_core::ids::SessionId::new("mode-session");
    for (model, selection, wire) in [
        ("gpt-6.3-astra", "ultra", "xhigh"),
        ("gpt-6.3-astra", "persistent", "disabled"),
        ("gpt-5.6-terra", "ultra", "xhigh"),
        ("gpt-5.6-sol", "xhigh", "xhigh"),
        ("gpt-6.3-astra", "max", "max"),
    ] {
        let mut request = ProviderRequest::new(ModelId::new(model), vec![Message::user("go")]);
        request.reasoning = Some(agent_runtime_core::provider::ReasoningConfig {
            effort: Some(selection.into()),
            max_tokens: None,
        });
        let (payload, _) = provider(model).build_payload(&request, &session).unwrap();
        assert_eq!(
            payload["reasoning"],
            json!({"effort":wire, "summary":"auto"})
        );
        assert_eq!(
            request.reasoning.unwrap().effort.as_deref(),
            Some(selection)
        );
    }
}

#[test]
fn changing_tail_context_does_not_move_ahead_of_cached_chatgpt_history() {
    let provider = provider("gpt-6-astra");
    let session = agent_runtime_core::ids::SessionId::new("cache-tail-session");
    let mut request = ProviderRequest::new(
        ModelId::new("gpt-6-astra"),
        vec![
            Message::system("Stable host instructions"),
            Message::user("A long reference document that must keep its prefix"),
            Message::assistant(vec![ContentPart::text("The reference is understood")]),
            Message::system("Current todo state: implementing"),
        ],
    );
    let (before, _) = provider.build_payload(&request, &session).unwrap();
    request.messages[3] = Message::system("Current todo state: verifying");
    let (after, _) = provider.build_payload(&request, &session).unwrap();

    // A non-empty `instructions` field keeps newer models from caching the
    // tools, so the host instructions open the conversation.
    assert_eq!(before["instructions"], json!(""));
    assert_eq!(after["prompt_cache_key"], before["prompt_cache_key"]);
    let first = before["input"].as_array().unwrap();
    let second = after["input"].as_array().unwrap();
    assert_eq!(
        first[0],
        json!({
            "type":"message", "role":"developer",
            "content":[{"type":"input_text","text":"Stable host instructions"}]
        })
    );
    assert_eq!(&first[..3], &second[..3]);
    assert_eq!(first.len(), 4);
    assert_eq!(
        second[3],
        json!({
            "type":"message", "role":"developer",
            "content":[{"type":"input_text","text":"Current todo state: verifying"}]
        })
    );
}

#[test]
fn a_kept_note_renders_the_same_item_closing_and_in_history() {
    let provider = provider("gpt-6-astra");
    let session = agent_runtime_core::ids::SessionId::new("kept-note-session");
    let note = || Message::system("About 2,000 input tokens remain.");
    let closing = ProviderRequest::new(
        ModelId::new("gpt-6-astra"),
        vec![
            Message::system("Stable host instructions"),
            Message::user("fix the bug"),
            note(),
        ],
    );
    // The runtime keeps the note before the response on the next request.
    let kept = ProviderRequest::new(
        ModelId::new("gpt-6-astra"),
        vec![
            Message::system("Stable host instructions"),
            Message::user("fix the bug"),
            note(),
            Message::assistant(vec![
                ContentPart::Reasoning {
                    text: "[encrypted]".into(),
                    redacted: true,
                    signature: Some("signed".into()),
                    producer: None,
                },
                ContentPart::ToolCall(ToolCall {
                    id: ToolCallId::new("call-1"),
                    name: "read".into(),
                    arguments: json!({"path": "a.rs"}),
                }),
            ]),
            Message::tool_result(ToolResultBlock {
                call_id: ToolCallId::new("call-1"),
                name: "read".into(),
                content: vec![ContentPart::text("contents")],
                is_error: false,
            }),
        ],
    );
    let (first, _) = provider.build_payload(&closing, &session).unwrap();
    let (second, _) = provider.build_payload(&kept, &session).unwrap();
    assert_eq!(second["instructions"], first["instructions"]);
    let first = first["input"].as_array().unwrap();
    let second = second["input"].as_array().unwrap();
    assert_eq!(first.len(), 3);
    assert_eq!(
        &second[..3],
        &first[..],
        "the kept note stays a developer item"
    );
    assert_eq!(second[2]["role"], "developer");
    assert_eq!(second[3]["type"], "reasoning");
}

#[test]
fn chatgpt_declares_closing_system_notes_in_place() {
    for capabilities in [
        Capabilities::basic_streaming(),
        Capabilities {
            cache_contract: Some(ProviderCacheContract::default()),
            ..Capabilities::basic_streaming()
        },
    ] {
        let config = ChatGptProviderConfig::new("gpt-6-astra", capabilities, "acct_test").unwrap();
        assert_eq!(
            config.capabilities.cache_contract().trailing_system,
            TrailingSystemPlacement::InPlace,
            "the planner must keep history markers ahead of a closing note"
        );
    }
}

#[test]
fn the_summary_can_use_terra_without_changing_the_login_or_the_chat_model() {
    let provider = provider("gpt-6.3-astra");
    let request = ProviderRequest::new(ModelId::new("gpt-5.6-terra"), vec![Message::user("notes")]);
    for (id, expected) in [
        ("summary-fixture", "gpt-5.6-terra"),
        ("chat", "gpt-6.3-astra"),
    ] {
        let (payload, _) = provider
            .build_payload(&request, &agent_runtime_core::ids::SessionId::new(id))
            .unwrap();
        assert_eq!(payload["model"], expected);
    }
}
