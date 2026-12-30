//! Bounded one-shot passes. No partially written notes enter the conversation.
use super::*;

#[derive(Clone)]
pub(super) struct Route<'a> {
    pub provider: Arc<dyn Provider>,
    pub name: &'a str,
    pub model: ModelId,
    pub input: u32,
    pub output: u32,
}

impl SmithProviderSummaryModel {
    pub(super) async fn write_notes(
        &self,
        request: &SummaryModelRequest,
        route: &Route<'_>,
        usage: &mut UsageDelta,
    ) -> Result<String, RuntimeError> {
        let mut result = self.parts(request, route, usage).await;
        if let Err(error) = &mut result {
            // Provider prose may echo file contents or credentials. Use typed
            // failure evidence and only Smith-owned fixed diagnostic strings.
            let reason = if error.class.is_unclassified()
                && error.message.starts_with("semantic summary ")
            {
                error.message.as_str()
            } else {
                "provider failure"
            };
            let diagnostic = format!(
                "{}/{}: {reason} ({:?}, {:?})",
                route.name, route.model, error.kind, error.class
            );
            tracing::warn!(provider=route.name,model=%route.model, reason, kind=?error.kind,class=?error.class,"summary_model_unavailable");
            error.metadata.insert("summary.failure", diagnostic);
        }
        result
    }

    async fn parts(
        &self,
        request: &SummaryModelRequest,
        route: &Route<'_>,
        usage: &mut UsageDelta,
    ) -> Result<String, RuntimeError> {
        let purpose = match request.purpose.as_str() {
            SEMANTIC_SUMMARY_PURPOSE | HANDOFF => ProviderAttemptPurpose::Ordinary,
            SEMANTIC_SUMMARY_IDLE_COMPACTION_PURPOSE => ProviderAttemptPurpose::IdleCompaction,
            _ => {
                return Err(RuntimeError::config(
                    "Smith summary adapter received an unexpected purpose",
                ));
            }
        };
        let instructions = format!(
            "<summary-purpose id=\"{}\" max_chars=\"{}\">\n{}\n</summary-purpose>",
            request.purpose,
            request.max_output_chars,
            self.instructions
                .render(request.purpose == SEMANTIC_SUMMARY_IDLE_COMPACTION_PURPOSE)
        );
        // Leave a margin over the planner's four characters per token for
        // punctuation-heavy tool JSON. Count bytes, never split a UTF-8 scalar.
        let available = (route.input as usize * 3).saturating_sub(instructions.len() + 384);
        if available < 256 {
            return Err(RuntimeError::limit(
                "semantic summary window too small for instructions",
            ));
        }
        let mut source = transcript(&request.messages, false);
        // A normal long chat (even 820K into 128K) keeps complete results.
        // Shorten only when keeping them would cost over a dozen passes.
        if source.len() > available * 12 {
            source = transcript(&request.messages, true);
        }
        if source.len() > available * 32 {
            return Err(RuntimeError::limit("semantic summary needs too many parts"));
        }
        let executor = OneShotExecutor::Provider {
            provider: route.provider.clone(),
            model: route.model.clone(),
        };
        let mut notes = String::new();
        let mut rest = source.as_str();
        for part in 1..=32 {
            let room = available.saturating_sub(notes.len());
            if room < 128 {
                return Err(RuntimeError::limit(
                    "semantic summary notes leave no room for the next part",
                ));
            }
            let mut end = room.min(rest.len());
            while !rest.is_char_boundary(end) {
                end -= 1;
            }
            let (next, remaining) = rest.split_at(end);
            let previous = if notes.is_empty() {
                String::new()
            } else {
                format!("<notes-so-far>\n{notes}\n</notes-so-far>\n")
            };
            let input = format!(
                "{previous}<conversation>\n{next}\n</conversation>\n\nWrite the notes on this conversation now."
            );
            let id = format!("summary-{}-{}-{part}", request.idempotency_key, route.model);
            let mut call = OneShotRequest::new(
                instructions.clone(),
                vec![Message::user(input)],
                SessionId::new(&id),
                RequestId::new(&id),
                AttemptId::new(&id),
            );
            call.purpose = purpose;
            call.max_output_tokens = Some(route.output);
            call.output_char_limit = Some(request.max_output_chars.saturating_add(1));
            call.deadline = Deadline::after(self.clock.as_ref(), self.timeout_ms);
            call.clock = self.clock.clone();
            let answer =
                run_one_shot(&executor, call, usage)
                    .await
                    .map_err(|error| match error {
                        OneShotError::Failed(mut error) => {
                            // Do not forward a server string even if it starts like a local error.
                            error.message = "provider failure".into();
                            error
                        }
                        OneShotError::TimedOut => RuntimeError::new(
                            ErrorKind::Timeout,
                            "semantic summary model timed out",
                        ),
                        OneShotError::ToolCall => RuntimeError::new(
                            ErrorKind::Provider,
                            "semantic summary model attempted a tool call",
                        ),
                        error => RuntimeError::new(
                            ErrorKind::Provider,
                            format!("semantic summary model did not finish: {error:?}"),
                        ),
                    })?;
            if answer.text.chars().count() > request.max_output_chars {
                return Err(RuntimeError::limit(
                    "semantic summary exceeded its character limit",
                ));
            }
            if answer.finish != OneShotFinish::Stopped {
                return Err(RuntimeError::new(
                    ErrorKind::Provider,
                    "semantic summary model did not finish normally",
                ));
            }
            notes = answer.text;
            if remaining.is_empty() {
                return Ok(notes);
            }
            rest = remaining;
        }
        Err(RuntimeError::limit("semantic summary needs too many parts"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_runtime::provider::fake::{FakeProvider, ScriptedStream, usage_event};
    use agent_runtime_core::clock::SystemClock;
    use agent_runtime_core::content::ToolResultBlock;
    use agent_runtime_core::ids::ToolCallId;
    use agent_runtime_core::provider::{Capabilities, FinishReason, ProviderStreamEvent};
    use agent_runtime_core::usage::SummaryReason;

    fn request() -> SummaryModelRequest {
        let text = format!("{}IMPORTANT FINDING{}", "a".repeat(5400), "🌏".repeat(900));
        SummaryModelRequest {
            messages: vec![Message::tool_result(ToolResultBlock {
                call_id: ToolCallId::new("x"),
                name: "test".into(),
                content: vec![ContentPart::text(text)],
                is_error: false,
            })]
            .into(),
            omitted: Arc::from([]),
            kept: Arc::from([]),
            reason: SummaryReason::Host,
            purpose: HANDOFF.into(),
            idempotency_key: "parts".into(),
            max_output_chars: 1000,
        }
    }
    #[tokio::test]
    async fn the_middle_of_a_tool_result_reaches_a_small_window_and_usage_adds_up() {
        let provider = Arc::new(FakeProvider::new(
            "writer",
            Capabilities::basic_streaming(),
            (0..8)
                .map(|i| {
                    ScriptedStream::new(vec![
                        ProviderStreamEvent::TextDelta {
                            text: format!("notes-{i}"),
                        },
                        usage_event(90, 10),
                        ProviderStreamEvent::Finish {
                            reason: FinishReason::Stop,
                        },
                    ])
                })
                .collect(),
        ));
        let mut writer = SmithProviderSummaryModel::new(
            provider.clone(),
            "test",
            ModelId::new("writer"),
            Arc::new(SystemClock),
            128,
            1_000,
        )
        .unwrap();
        writer.input_tokens = 1500;
        let result = writer.summarize(&request()).await.unwrap();
        let calls = provider.requests();
        assert!(calls.len() > 1);
        assert_eq!(result.usage.total(), 100 * calls.len() as u64);
        assert!(
            calls
                .iter()
                .any(|c| c.messages[1].joined_text().contains("IMPORTANT FINDING"))
        );
        for (i, call) in calls.iter().enumerate() {
            assert!(
                call.messages
                    .iter()
                    .map(|m| m.joined_text().len())
                    .sum::<usize>()
                    < 4500
            );
            if i > 0 {
                assert!(
                    call.messages[1]
                        .joined_text()
                        .contains(&format!("notes-{}", i - 1))
                );
            }
        }
    }
}
