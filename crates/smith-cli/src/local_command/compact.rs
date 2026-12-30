use smith_client::local_result::LocalResult;
use smith_client::message_report::MessageReport;
use smith_runtime::cache_controller::IdleCompactionOutcome;
use smith_runtime::host::HostSession;

pub(crate) async fn report(host: &HostSession, instructions: Option<String>) -> LocalResult {
    let outcome = host.compact_with_instructions(instructions).await;
    LocalResult::Message(Box::new(outcome_report(outcome)))
}

pub(crate) fn settings(host: &HostSession) -> MessageReport {
    let title = "compact-settings".to_owned();
    let Some(summary) = &host.runtime().policy().semantic_summary else {
        return MessageReport::Empty {
            title,
            message: "This session is not saved, so it has no summaries.".to_owned(),
        };
    };
    let model = summary
        .model
        .strip_suffix(":semantic-summary")
        .unwrap_or(&summary.model);
    let idle = match host.cache_lifecycle() {
        Some(state) if state.policy.idle_compaction => {
            let seconds = state.policy.inactivity_limit_ms / 1_000;
            if seconds % 60 == 0 {
                format!("after {} min without activity", seconds / 60)
            } else {
                format!("after {seconds} s without activity")
            }
        }
        _ => "off".to_owned(),
    };
    MessageReport::Notice {
        title,
        message: format!(
            "Summary model: {model}\nCompact when idle: {idle}\n\n\
             Change them with:\n\
             /compact-settings model PROVIDER/MODEL\n\
             /compact-settings instructions WHAT TO KEEP EVERY TIME\n\
             /compact-settings idle 15m\n\
             Use `default` as the value to go back."
        ),
    }
}

pub(crate) fn outcome_report(
    outcome: Result<IdleCompactionOutcome, agent_runtime_core::error::RuntimeError>,
) -> MessageReport {
    let title = "compact".to_owned();
    match outcome {
        Ok(IdleCompactionOutcome::Completed) => MessageReport::Notice {
            title,
            message: "Context compacted. Earlier work is summarized; your recent messages, the latest exchange and the files still needed are kept."
                .to_owned(),
        },
        Ok(IdleCompactionOutcome::NoSummary) => MessageReport::Empty {
            title,
            message: "Nothing to compact: there is nothing before the latest exchange that is not summarized already."
                .to_owned(),
        },
        Ok(IdleCompactionOutcome::NotIdle) => MessageReport::Empty {
            title,
            message: "A turn is still running, so nothing was compacted. Run /compact again after it finishes."
                .to_owned(),
        },
        Ok(IdleCompactionOutcome::Busy) => MessageReport::Empty {
            title,
            message: "The session was busy with a turn, recovery, or pending request, so nothing was compacted. Run /compact again once it is idle."
                .to_owned(),
        },
        Ok(IdleCompactionOutcome::RequestPending) => MessageReport::Empty {
            title,
            message: "Another compaction request is still waiting to run. Wait for its result before running /compact again."
                .to_owned(),
        },
        Ok(IdleCompactionOutcome::EventGap) => MessageReport::Error {
            title,
            message: "Compaction unavailable: Smith missed session events and cannot confirm a safe boundary. Restart Smith and resume this session to compact it."
                .to_owned(),
        },
        Ok(IdleCompactionOutcome::Shutdown) => MessageReport::Error {
            title,
            message: "Compaction unavailable: the session is shutting down.".to_owned(),
        },
        Ok(IdleCompactionOutcome::Failed) => MessageReport::Error {
            title,
            message: "Compaction failed. Original history and the previous summary are preserved. See /status --verbose for details."
                .to_owned(),
        },
        Err(error) => MessageReport::Error {
            title,
            message: error.to_string(),
        },
    }
}
