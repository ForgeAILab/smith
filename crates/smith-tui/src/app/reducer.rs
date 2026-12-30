//! Canonical runtime-event reduction and speculative output projection.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use agent_runtime_core::clock::Timestamp;
use agent_runtime_core::ids::TurnId;
use agent_runtime_core::provider::FinishReason;
use agent_runtime_core::usage::SummaryReason;
use smith_client::{NoticeKind, compact_tokens};
use smith_runtime::client::{
    ChildPhase, ChildRecoveryState, PlanSensitivity, SmithEvent as EventEnvelope,
    SmithEventKind as RuntimeEvent, TurnFinish,
};
use smith_runtime::rotation::summary_notice;

use crate::status::{Activity, ContextPlanUpdate, render_elapsed, render_terminal_elapsed};
use crate::transcript::{Block, ToolStatus};

use super::conversation::ConversationMut;
use super::state::*;

impl App {
    /// Moves the provider round-trip stage, restarting its timer only on an
    /// actual stage change so a stream of same-stage deltas reads as one
    /// continuously running phase.
    fn set_provider_phase(&mut self, phase: Option<ProviderPhase>) {
        match phase {
            Some(next) => {
                if self.live_turn.provider_phase.map(|(current, _)| current) != Some(next) {
                    self.live_turn.provider_phase = Some((next, Instant::now()));
                }
            }
            None => self.live_turn.provider_phase = None,
        }
    }

    fn apply_provider_attempt_finished(
        &mut self,
        index: Option<u32>,
        max_attempts: Option<u32>,
        finish: &FinishReason,
        retryable: bool,
        error: &Option<agent_runtime_core::provider::ProviderError>,
        retry_delay_ms: Option<u64>,
    ) {
        self.set_provider_phase(None);

        let cause = error
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "provider attempt failed".to_owned());
        let exact_position = index
            .zip(max_attempts)
            .filter(|(_, max_attempts)| *max_attempts > 0);

        if retryable
            && let Some((index, max_attempts)) = exact_position
            && let Some(delay) = retry_delay_ms
            && index.saturating_add(1) < max_attempts
        {
            let next_attempt = index.saturating_add(2);
            self.live_turn.provider_retry = Some(ProviderRetryState {
                next_attempt,
                max_attempts: Some(max_attempts),
                delay: Duration::from_millis(delay),
                received_at: Instant::now(),
                started: false,
            });
            self.transcript.push_notice(
                NoticeKind::Provider,
                format!("retrying {next_attempt}/{max_attempts} in {delay}ms: {cause}"),
            );
            return;
        }

        // Tries beyond the ordinary budget carry no total: the connection is
        // down and the runtime keeps probing it. One notice covers them all.
        let waiting = self
            .live_turn
            .provider_retry
            .as_ref()
            .is_some_and(|retry| retry.max_attempts.is_none());
        if retryable
            && max_attempts.is_none()
            && let (Some(index), Some(delay)) = (index, retry_delay_ms)
        {
            self.live_turn.provider_retry = Some(ProviderRetryState {
                next_attempt: index.saturating_add(2),
                max_attempts: None,
                delay: Duration::from_millis(delay),
                received_at: Instant::now(),
                started: false,
            });
            if !waiting {
                self.transcript.push_notice(
                    NoticeKind::Provider,
                    format!("connection lost, trying until it is back: {cause}"),
                );
            }
            return;
        }

        self.live_turn.provider_retry = None;
        if waiting && retryable && retry_delay_ms.is_none() {
            self.transcript.push_error(format!(
                "provider · the connection did not come back: {cause}"
            ));
            return;
        }
        if retryable
            && let Some((index, max_attempts)) = exact_position
            && retry_delay_ms.is_none()
        {
            let attempt = index.saturating_add(1);
            self.transcript.push_error(format!(
                "provider · failed after {attempt}/{max_attempts} attempts: {cause}"
            ));
            return;
        }

        // Legacy events have no authoritative schedule. Keep the old bounded
        // diagnostic for compatibility, but never synthesize x/x or a delay.
        if retryable && exact_position.is_none() && !matches!(finish, FinishReason::Cancelled) {
            self.transcript.push_notice(
                NoticeKind::Provider,
                format!("attempt failed, retrying: {cause}"),
            );
        }
    }

    /// Starts or restarts one child's panel clock for live work.
    fn run_child_clock(&mut self, child: &str) {
        self.child_clocks
            .entry(child.to_owned())
            .and_modify(|clock| clock.resume())
            .or_insert_with(ChildClock::started);
    }

    /// Freezes one child's panel clock at its settled elapsed time.
    fn settle_child_clock(&mut self, child: &str) {
        if let Some(clock) = self.child_clocks.get_mut(child) {
            clock.settle();
        }
    }

    /// The root conversation: this session's transcript and the provider
    /// output still deciding whether to join it.
    pub(super) fn conversation(&mut self) -> ConversationMut<'_> {
        ConversationMut {
            transcript: &mut self.transcript,
            speculative: &mut self.speculative,
        }
    }

    pub(super) fn reconcile_pending_terminal(
        &mut self,
        turn: Option<&TurnId>,
        finish: &TurnFinish,
    ) {
        // Disposition events are ordered before the terminal. This drain is a
        // fail-closed fallback for a live-stream gap: uncommitted text is kept,
        // never promoted to transcript history.
        let mut retained = VecDeque::new();
        while let Some(entry) = self.pending_input.accepted_steers.pop_front() {
            if turn == Some(&entry.receipt.turn) {
                self.push_rejected_followup(RejectedFollowup {
                    turn: Some(entry.receipt.turn),
                    interrupt_eligible: self.pending_input.interrupt_for_steer,
                    submission: entry.submission,
                });
            } else {
                retained.push_back(entry);
            }
        }
        self.pending_input.accepted_steers = retained;

        match finish {
            TurnFinish::Completed => {
                if self.pending_input.ready_submission.is_none() {
                    let rejected = self
                        .pending_input
                        .rejected_followups
                        .drain(..)
                        .map(|entry| entry.submission)
                        .collect::<Vec<_>>();
                    self.pending_input.ready_submission = PreparedSubmission::merge_fifo(rejected)
                        .or_else(|| self.pending_input.queued_turns.pop_front());
                }
            }
            TurnFinish::Cancelled { .. } if self.pending_input.interrupt_for_steer => {
                let mut resend = Vec::new();
                let mut keep = VecDeque::new();
                while let Some(entry) = self.pending_input.rejected_followups.pop_front() {
                    if entry.interrupt_eligible && entry.turn.as_ref() == turn {
                        resend.push(entry.submission);
                    } else {
                        keep.push_back(entry);
                    }
                }
                self.pending_input.rejected_followups = keep;
                self.pending_input.ready_submission = PreparedSubmission::merge_fifo(resend);
            }
            TurnFinish::Cancelled { .. }
            | TurnFinish::LimitReached { .. }
            | TurnFinish::NeedsInput { .. }
            | TurnFinish::Failed => {
                let mut restore = Vec::new();
                restore.extend(
                    self.pending_input
                        .accepted_steers
                        .drain(..)
                        .map(|entry| entry.submission),
                );
                restore.extend(
                    self.pending_input
                        .rejected_followups
                        .drain(..)
                        .map(|entry| entry.submission),
                );
                restore.extend(self.pending_input.queued_turns.drain(..));
                if let Some(ready) = self.pending_input.ready_submission.take() {
                    restore.push(ready);
                }
                if let Some(submission) = PreparedSubmission::merge_fifo(restore) {
                    self.restore_prepared_to_composer(submission);
                }
            }
        }
        self.pending_input.interrupt_for_steer = false;
    }

    /// Folds one live runtime event into state.
    ///
    /// An envelope that arrives past a sequence gap is **parked**, not
    /// applied: folding it ahead of the missing events would process control
    /// transitions out of order — a lost `TurnCompleted` would leave the UI
    /// working forever and strand queued input. The host drains the gap with
    /// [`App::take_stream_gap`], replays the missing range from the canonical
    /// journal through [`App::apply_recovered`], then applies the parked
    /// envelope the same way.
    pub fn apply(&mut self, envelope: &EventEnvelope) {
        // Only the host's replay flow should ever leave a gap parked across
        // two `apply` calls. If it happens anyway, keep ordering: fold the
        // parked envelope honestly before considering the newer one.
        if let Some(parked) = self.stream_gap.take() {
            self.apply_recovered(&parked.deferred);
        }
        if let Some(previous) = self.last_event_seq
            && envelope.seq > previous.saturating_add(1)
        {
            self.stream_gap = Some(StreamGap {
                first_missing: previous.saturating_add(1),
                last_missing: envelope.seq.saturating_sub(1),
                deferred: envelope.clone(),
            });
            return;
        }
        // Reaching here with no gap means the stream is caught up: any run
        // of gaps that was in progress just ended, so this is where it gets
        // reported.
        self.flush_gap_notices();
        self.apply_now(envelope);
    }

    /// Folds one journal-replayed (or replay-fallback) event into state.
    ///
    /// A sequence still missing here has already been asked of the journal
    /// (or the ring behind it) and it did not have the range either, so this
    /// is the honest "permanently gone" case, not a new gap to park. A
    /// broadcast-channel overrun does not produce one clean gap — it produces
    /// a burst of them in a row — so this does not report immediately: it
    /// merges the missing span into [`Self::pending_lost_range`] and returns,
    /// letting [`Self::flush_gap_notices`] emit exactly one line once the
    /// stream is caught up, however many gaps that took.
    pub fn apply_recovered(&mut self, envelope: &EventEnvelope) {
        if let Some(previous) = self.last_event_seq
            && envelope.seq > previous.saturating_add(1)
        {
            let first = previous.saturating_add(1);
            let last = envelope.seq.saturating_sub(1);
            self.pending_lost_range = Some(match self.pending_lost_range {
                Some((lowest, highest)) => (lowest.min(first), highest.max(last)),
                None => (first, last),
            });
        } else {
            self.flush_gap_notices();
        }
        self.apply_now(envelope);
        // Recovered terminals restore lifecycle state, never historical UI
        // punctuation. A live completion can create the next summary.
        self.turn_summary = None;
        self.turn_summary_revision = None;
    }

    /// Accumulates events recovered from the journal for the run of gaps
    /// currently being replayed, without emitting a transcript line yet.
    ///
    /// The terminal event loop calls this once per gap, right after a
    /// successful host-side journal read and before folding the recovered
    /// events in through [`Self::apply_recovered`]. Before this method
    /// existed that call site pushed its own notice immediately, so a burst
    /// of several gaps in a row — the exact pattern a broadcast-channel
    /// overrun produces — read as a wall of identical-looking lines.
    /// [`Self::flush_gap_notices`] reports the accumulated total as one line
    /// instead, once the run ends.
    pub fn note_recovered_events(&mut self, count: usize) {
        self.pending_recovered_events += count;
    }

    /// Emits at most one transcript line for the run of gaps that just ended.
    ///
    /// `push_notice`, never `push_error`: the user cannot act on a stream gap
    /// either way, and `Transcript::push_error` closes the open assistant
    /// block. Firing one of those per gap — instead of one per *run* of
    /// gaps, which is what this collapses to — was what fragmented a single
    /// streamed reply into several pieces.
    fn flush_gap_notices(&mut self) {
        if self.pending_recovered_events > 0 {
            self.transcript.push_notice(
                NoticeKind::Stream,
                format!(
                    "live stream lagged; recovered {} from the session journal",
                    smith_client::plural(
                        self.pending_recovered_events,
                        "skipped event",
                        "skipped events"
                    )
                ),
            );
            self.pending_recovered_events = 0;
        }
        if let Some((first, last)) = self.pending_lost_range.take() {
            self.transcript.push_notice(
                NoticeKind::Stream,
                format!(
                    "live event stream sequence {first} through {last} is permanently gone — \
                     the session journal does not have it either, so the displayed history is \
                     now incomplete"
                ),
            );
        }
    }

    fn apply_now(&mut self, envelope: &EventEnvelope) {
        self.last_event_seq = Some(envelope.seq);
        // A pointer selection addresses rendered cells, so any event that can
        // append or reflow content moves the text out from under the
        // highlight. Dropping it is honest; repainting it over whatever landed
        // there instead is not.
        self.selection = None;
        let revision = self.transcript.append_revision();

        // Cache evidence is a presentation projection of canonical runtime
        // events. Fold it before the semantic match so newly added runtime
        // cache variants remain replayable without entering conversation
        // history or provider context.
        self.status.record_cache_event(envelope);

        // Everything that becomes a transcript block goes through the shared
        // conversation fold — the same code a delegated child's stream goes
        // through. What remains below is this session's own business: header
        // status, the plan, the turn clock, steering, pending input, and the
        // panel of children. A child cannot reach any of it.
        if let RuntimeEvent::ToolCallRequested { call, name, .. } = &envelope.payload
            && name == "shell"
            && let Some((turn, echo)) = &self.local_shell_turn
            && envelope.turn.as_ref() == Some(turn)
        {
            self.transcript.bind_shell_shortcut(*echo, call.as_str());
        }
        if !matches!(&envelope.payload, RuntimeEvent::ModelFallback {
            from_provider, reason: smith_runtime::client::ModelFallbackReason::QuotaExhausted, ..
        } if self.account_reports.take_plan_switch(from_provider))
        {
            self.conversation().apply(&envelope.payload);
        }
        if self.is_busy()
            && envelope.turn.as_ref() == self.live_turn.active_turn.as_ref()
            && self.transcript.append_revision() != revision
        {
            self.turn_block_revision = self.transcript.append_revision();
        }

        match &envelope.payload {
            RuntimeEvent::SessionStarted => {
                // A new session's children are new children; leaving the
                // inspector pointed at a name from the last one would show an
                // empty log under a stale identity.
                self.inspected_child = None;
                self.reset_live_turn();
                self.status.goal = None;
                self.status.capabilities = Default::default();
                self.status.context_plan = None;
                self.plan = None;
                self.speculative.clear();
                self.pending_input = PendingInputState::default();
                self.turn_summary = None;
                self.turn_summary_revision = None;
                self.turn_usage = Default::default();
            }
            RuntimeEvent::TurnStarted | RuntimeEvent::InternalTurnStarted { .. } => {
                if let RuntimeEvent::InternalTurnStarted { source } = &envelope.payload
                    && source.kind == "delegation.wait-timeout"
                {
                    self.transcript
                        .push_notice(NoticeKind::Monitor, source.kind.clone());
                }
                if matches!(envelope.payload, RuntimeEvent::TurnStarted) {
                    self.status.record_user_turn();
                }
                self.reset_live_turn();
                self.status.activity = Activity::Working;
                self.turn_summary = None;
                self.turn_summary_revision = None;
                self.turn_block_revision = self.transcript.append_revision();
                self.turn_usage = Default::default();
                self.plan = None;
                self.live_turn.work = Some(WorkSummary::default());
                self.live_turn.turn_started_at = Some(Instant::now());
                self.live_turn.turn_started_timestamp =
                    (envelope.timestamp != Timestamp::ZERO).then_some(envelope.timestamp);
                self.speculative.finalized.clear();
                self.live_turn.active_turn.clone_from(&envelope.turn);
            }
            RuntimeEvent::TurnSteerCommitted { steer, .. } => {
                if let Some(index) = self
                    .pending_input
                    .accepted_steers
                    .iter()
                    .position(|entry| &entry.receipt.id == steer)
                    && let Some(entry) = self.pending_input.accepted_steers.remove(index)
                {
                    self.transcript.push_user(entry.submission.committed_text);
                    self.follow_newest();
                }
            }
            RuntimeEvent::TurnSteerDiscarded { steer, .. } => {
                if let Some(index) = self
                    .pending_input
                    .accepted_steers
                    .iter()
                    .position(|entry| &entry.receipt.id == steer)
                    && let Some(entry) = self.pending_input.accepted_steers.remove(index)
                {
                    let interrupt_eligible = self.pending_input.interrupt_for_steer
                        && envelope.turn.as_ref() == Some(&entry.receipt.turn);
                    self.push_rejected_followup(RejectedFollowup {
                        turn: Some(entry.receipt.turn),
                        interrupt_eligible,
                        submission: entry.submission,
                    });
                }
            }
            RuntimeEvent::ModelFallback {
                from_provider,
                from_model,
                to_provider,
                to_model,
                ..
            } => {
                // A chain of fallbacks keeps the binding the turn started on.
                self.fallback_origin
                    .get_or_insert_with(|| (from_provider.clone(), from_model.to_string()));
                self.status
                    .switch_model(Some(to_provider.clone()), to_model.as_str());
            }
            RuntimeEvent::ModelProfileResolved {
                provider, model, ..
            } => {
                let changed = self.status.provider.as_deref() != Some(provider.as_str())
                    || self.status.model != model.as_str();
                let had_provider = self.status.provider.is_some();
                if changed {
                    let returning =
                        self.fallback_origin
                            .take()
                            .is_some_and(|(from, from_model)| {
                                from == provider.as_str() && from_model == model.as_str()
                            });
                    if returning {
                        // A later turn starts on the profile's own model again,
                        // whose cache was never this session's to lose.
                        self.transcript.push_notice(
                            NoticeKind::Provider,
                            format!("back on {provider}/{model} after the fallback"),
                        );
                    } else if had_provider {
                        self.transcript.push_notice(
                            NoticeKind::Provider,
                            format!("changed to {provider}/{model} · prior cache not transferable"),
                        );
                    }
                    self.status
                        .switch_model(Some(provider.clone()), model.as_str());
                }
            }
            RuntimeEvent::RegistrySnapshotSealed { snapshot, entries } => {
                self.status.record_registry(snapshot.as_str(), *entries);
            }
            RuntimeEvent::ScopedViewDerived {
                view,
                visible_entries,
                ..
            } => {
                self.status
                    .record_scoped_view(view.as_str(), *visible_entries);
            }
            RuntimeEvent::CapabilityRetrievalPerformed {
                resolver_revision,
                candidates,
                ..
            } => {
                self.status.record_retrieval(
                    resolver_revision.as_str(),
                    candidates
                        .iter()
                        .take(16)
                        .map(ToString::to_string)
                        .collect(),
                );
            }
            RuntimeEvent::CapabilitiesActivated { epoch, activation } => {
                let capabilities = activation
                    .iter()
                    .take(16)
                    .map(|capability| capability.id.to_string())
                    .collect::<Vec<_>>();
                self.status.record_activation(*epoch, capabilities.clone());
                self.transcript.push_notice(
                    NoticeKind::Capabilities,
                    if capabilities.is_empty() {
                        format!("activation epoch {epoch} has no optional capabilities")
                    } else {
                        format!("activation epoch {epoch}: {}", capabilities.join(", "))
                    },
                );
            }
            RuntimeEvent::ProviderAttemptStarted { index, .. } => {
                self.set_provider_phase(Some(ProviderPhase::Sending));
                if let Some(retry) = &mut self.live_turn.provider_retry
                    && retry.next_attempt == index.saturating_add(1)
                {
                    retry.started = true;
                }
            }
            RuntimeEvent::TextDelta { .. } => {
                self.set_provider_phase(Some(ProviderPhase::Responding));
            }
            RuntimeEvent::ReasoningDelta { .. } => {
                self.set_provider_phase(Some(ProviderPhase::Thinking));
            }
            RuntimeEvent::ProviderAttemptFinished {
                index,
                max_attempts,
                finish,
                retryable,
                error,
                retry_delay_ms,
                ..
            } => self.apply_provider_attempt_finished(
                *index,
                *max_attempts,
                finish,
                *retryable,
                error,
                *retry_delay_ms,
            ),
            // A harness turn has no provider round trip of its own, so the
            // phase line reports what the installed agent is doing instead of
            // sitting on "sending" for the whole turn.
            RuntimeEvent::ExternalText { .. } => {
                self.set_provider_phase(Some(ProviderPhase::Responding));
            }
            RuntimeEvent::ExternalReasoning { .. } => {
                self.set_provider_phase(Some(ProviderPhase::Thinking));
            }
            RuntimeEvent::ExternalToolInvoked { id, name, .. } => {
                if let Some(work) = &mut self.live_turn.work {
                    work.tools.insert(
                        id.clone(),
                        (name.clone(), ToolStatus::Running, Some(Instant::now())),
                    );
                }
            }
            RuntimeEvent::ExternalToolCompleted { id, ok, .. } => {
                let status = if *ok {
                    ToolStatus::Ok
                } else {
                    ToolStatus::Failed
                };
                if let Some(work) = &mut self.live_turn.work
                    && let Some((_, work_status, _)) = work.tools.get_mut(id.as_str())
                {
                    *work_status = status;
                }
            }
            RuntimeEvent::ToolCallRequested { call, name, .. } => {
                let status = if self.tool_waiting_for_approval(call.as_str()) {
                    self.transcript
                        .complete_tool_call(call.as_str(), ToolStatus::WaitingForApproval);
                    ToolStatus::WaitingForApproval
                } else {
                    ToolStatus::Running
                };
                if let Some(work) = &mut self.live_turn.work {
                    work.tools.insert(
                        call.as_str().to_owned(),
                        (
                            name.clone(),
                            status,
                            (status == ToolStatus::Running).then(Instant::now),
                        ),
                    );
                }
            }
            RuntimeEvent::ToolCallCompleted { call, is_error, .. } => {
                let status = self
                    .transcript
                    .tool_status(call.as_str())
                    .unwrap_or(if *is_error {
                        ToolStatus::Failed
                    } else {
                        ToolStatus::Ok
                    });
                if let Some(work) = &mut self.live_turn.work
                    && let Some((_, work_status, _)) = work.tools.get_mut(call.as_str())
                {
                    *work_status = status;
                }
            }
            RuntimeEvent::ContextPlanned {
                context,
                cache_plan,
                segment_count,
                totals,
                input_tokens,
                input_budget_tokens,
                reserved_tokens,
                confidence,
                ..
            } => {
                self.status.record_context_plan(ContextPlanUpdate {
                    fingerprint: context.as_str(),
                    cache_fingerprint: cache_plan.as_str(),
                    input_tokens: *input_tokens,
                    input_budget_tokens: *input_budget_tokens,
                    reserved_tokens: *reserved_tokens,
                    segment_count: *segment_count,
                    totals,
                    confidence: *confidence,
                });
            }
            RuntimeEvent::ContextCompacted {
                reclaimed_tokens,
                evicted,
                summaries,
                ..
            } => {
                self.status.record_compaction(*reclaimed_tokens);
                // A summary has its own line, from its usage record.
                let what = match evicted.len() {
                    0 if !summaries.is_empty() => None,
                    0 => Some("Shortened older tool results".to_owned()),
                    1 => Some("Left out one older part of the chat".to_owned()),
                    n => Some(format!("Left out {n} older parts of the chat")),
                };
                if let Some(what) = what {
                    self.transcript.push_notice(
                        NoticeKind::Context,
                        format!(
                            "{what} to make room: {} tokens. The full chat stays on disk.",
                            compact_tokens(u64::from(*reclaimed_tokens)),
                        ),
                    );
                }
            }
            RuntimeEvent::PlanUpdated {
                revision,
                sensitivity,
                counts,
                items,
            } => {
                let plan = PlanSummary {
                    revision: *revision,
                    sensitivity: *sensitivity,
                    counts: counts.clone(),
                    items: if *sensitivity == PlanSensitivity::Public {
                        items.clone()
                    } else {
                        None
                    },
                };
                self.plan = Some(plan);
            }
            RuntimeEvent::GoalUpdated { goal, .. } => {
                self.status.set_goal(goal.clone());
            }
            RuntimeEvent::Usage { record } => {
                self.status.record_usage_record(record);
                if let Some(report) = &record.provenance.summary
                    && !record.provenance.failed
                    && matches!(
                        report.reason,
                        SummaryReason::InsideTurn | SummaryReason::AfterTurn
                    )
                {
                    self.transcript.push_notice(
                        NoticeKind::Context,
                        summary_notice(report.tokens_before, report.tokens_after),
                    );
                }
                if self.is_busy() && envelope.turn.as_ref() == self.live_turn.active_turn.as_ref() {
                    self.turn_usage.record(record);
                }
            }
            RuntimeEvent::CacheObservation { .. } | RuntimeEvent::CacheStateChanged { .. } => {}
            RuntimeEvent::TurnCompleted { finish, .. } => {
                // Direct user echoes and canonical text can be supplied by
                // the host too; a later local card or notice must not inherit
                // the turn's summary when the terminal finally arrives.
                if matches!(
                    self.transcript.blocks().last(),
                    Some(
                        Block::User { .. }
                            | Block::Assistant { .. }
                            | Block::Reasoning { .. }
                            | Block::Tool { .. }
                    )
                ) {
                    self.turn_block_revision = self.transcript.append_revision();
                }
                self.turn_summary = None;
                self.turn_summary_revision = None;
                if self
                    .local_shell_turn
                    .as_ref()
                    .is_some_and(|(turn, _)| envelope.turn.as_ref() == Some(turn))
                {
                    self.local_shell_turn = None;
                }
                self.reconcile_pending_terminal(envelope.turn.as_ref(), finish);
                self.cancel_pending_prompts();
                let elapsed = self
                    .live_turn
                    .turn_started_at
                    .map(|started| started.elapsed());
                let terminal_elapsed = self.live_turn.turn_started_timestamp.and_then(|started| {
                    envelope
                        .timestamp
                        .as_millis()
                        .checked_sub(started.as_millis())
                        .map(Duration::from_millis)
                });
                let retained_turn = self
                    .live_turn
                    .active_turn
                    .as_ref()
                    .filter(|turn| Some(*turn) != envelope.turn.as_ref())
                    .cloned();
                self.reset_live_turn();
                // An unrelated terminal never clears the serving identity.
                if let Some(turn) = retained_turn {
                    self.live_turn.active_turn = Some(turn);
                }
                if self.cache_miss_notices
                    && let Some(turn) = envelope.turn.as_ref().map(ToString::to_string)
                    && self.last_cache_notice_turn.as_deref() != Some(turn.as_str())
                    && let Some(notice) = self.status.cache_notice()
                {
                    self.transcript.push_notice(NoticeKind::Cache, notice);
                    self.last_cache_notice_turn = Some(turn);
                }
                match finish {
                    TurnFinish::Cancelled { reason } => {
                        self.transcript.push_notice(
                            NoticeKind::Turn,
                            elapsed.map_or_else(
                                || format!("Interrupted ({reason:?})"),
                                |elapsed| {
                                    format!(
                                        "Interrupted after {} ({reason:?})",
                                        render_elapsed(elapsed)
                                    )
                                },
                            ),
                        );
                    }
                    TurnFinish::LimitReached { limit } => {
                        self.transcript.push_notice(
                            NoticeKind::Turn,
                            elapsed.map_or_else(
                                || format!("Stopped at the {limit:?} limit"),
                                |elapsed| {
                                    format!(
                                        "Stopped after {} at the {limit:?} limit",
                                        render_elapsed(elapsed)
                                    )
                                },
                            ),
                        );
                    }
                    TurnFinish::NeedsInput { request } => {
                        self.transcript.push_notice(
                            NoticeKind::Turn,
                            elapsed.map_or_else(
                                || format!("Waiting for parent input · request {request}"),
                                |elapsed| {
                                    format!(
                                        "Waiting for parent input after {} · request {request}",
                                        render_elapsed(elapsed)
                                    )
                                },
                            ),
                        );
                    }
                    TurnFinish::Completed => {
                        // Routine completions are punctuation on their turn,
                        // not another block to save or replay.
                        self.turn_summary = Some(terminal_elapsed.map_or_else(
                            || "Worked".to_owned(),
                            |elapsed| format!("Worked for {}", render_terminal_elapsed(elapsed)),
                        ));
                        self.turn_summary_revision = Some(self.turn_block_revision);
                    }
                    TurnFinish::Failed => {
                        self.transcript.push_notice(
                            NoticeKind::Turn,
                            elapsed.map_or_else(
                                || "Failed".to_owned(),
                                |elapsed| format!("Failed after {}", render_elapsed(elapsed)),
                            ),
                        );
                    }
                }
            }
            // Child lifecycle reaches the panel and the child's own log
            // immediately, before the parent model is told anything: results
            // reach the model only at a safe boundary, but the user watches
            // the child work in real time.
            //
            // Only delegation's boundaries — a child starting, and a child
            // ending — are the root conversation's business. Mid-flight
            // progress is panel state and inspector history: a running child
            // narrating every tool call buries the transcript it was spawned
            // to serve.
            RuntimeEvent::ChildSpawned {
                child,
                workspace,
                max_turns,
                ..
            } => {
                // Correlates back to the spawn row by tool-call id — see
                // `App::note_pending_spawn` — popped once and reused for
                // both the panel's profile and the transcript row's
                // enrichment, so the two never disagree about which spawn
                // this is.
                let spawn = self.pending_spawns.pop_front();
                let profile = spawn
                    .as_ref()
                    .and_then(|spawn| spawn.profile.clone())
                    .unwrap_or_else(|| self.status.agent.clone());

                self.children.insert(
                    child.to_string(),
                    ChildSummary {
                        state: ChildState::Running,
                        detail: Some(describe_workspace(workspace)),
                        profile: Some(profile),
                    },
                );
                self.child_clocks
                    .insert(child.to_string(), ChildClock::started());
                // An unbounded child names no turn budget rather than the
                // sentinel's absurd number.
                let terms = if *max_turns == u32::MAX {
                    describe_workspace(workspace).to_owned()
                } else {
                    format!(
                        "{} · up to {max_turns} turns",
                        describe_workspace(workspace)
                    )
                };
                self.push_child_notice(child.as_str(), NoticeKind::Started, terms.clone());
                // The reviewed spawn row is now the one place a spawn is
                // announced in the transcript — see `child-agents`'s "Safe
                // parent reporting": "A spawn SHALL announce itself exactly
                // once". The per-child log entry above and the panel row
                // still carry the same facts.
                if let Some(spawn) = spawn {
                    // Only what the row does not already say. The reviewed
                    // projection has already named the workspace from the
                    // call's own argument — and named it more precisely, since
                    // an explicit directory shows its path there — so
                    // re-appending the resolved posture here would print one
                    // fact twice in two spellings (`workspace read only` from
                    // the projector, `read-only` from `describe_workspace`).
                    // Printing delegation twice is the thing this change
                    // exists to stop.
                    let mut enrichment = vec![child.to_string()];
                    if *max_turns != u32::MAX {
                        enrichment.push(format!("up to {max_turns} turns"));
                    }
                    // The projector already emitted a `profile <name>`
                    // qualifier when the spawn selected one; only an absent
                    // selection gets a qualifier here, explicitly labelled
                    // inherited, so the row never claims the call chose a
                    // profile it did not.
                    if spawn.profile.is_none() {
                        enrichment.push(format!("profile {} (inherited)", self.status.agent));
                    }
                    self.transcript.enrich_tool_call(&spawn.call_id, enrichment);
                }
            }
            RuntimeEvent::ChildProgress { child, phase } => match phase {
                ChildPhase::Recovered {
                    child_session,
                    state,
                    resumable,
                } => {
                    let state = match state {
                        ChildRecoveryState::Idle => ChildState::Idle,
                        ChildRecoveryState::Interrupted => ChildState::Interrupted {
                            resumable: *resumable,
                        },
                        ChildRecoveryState::Blocked => ChildState::Blocked,
                        ChildRecoveryState::Expired => ChildState::Expired,
                        ChildRecoveryState::Terminal => ChildState::Terminal,
                    };
                    let detail = format!(
                        "durable · session {child_session}{}",
                        if *resumable { " · resumable" } else { "" }
                    );
                    let profile = self.carried_child_profile(child.as_str());
                    self.children.insert(
                        child.to_string(),
                        ChildSummary {
                            state: state.clone(),
                            detail: Some(if *resumable {
                                "durable · resumable".to_owned()
                            } else {
                                "durable".to_owned()
                            }),
                            profile,
                        },
                    );
                    // A recovered record ran in another process; no honest
                    // wall-clock exists for it.
                    self.child_clocks.remove(child.as_str());
                    // Recovery is bookkeeping about a child that already
                    // exists, and a resumed session recovers all of them at
                    // once. The panel lists them; the transcript stays quiet.
                    self.push_child_notice(
                        child.as_str(),
                        NoticeKind::Recovered,
                        format!("{} · {detail}", state.label()),
                    );
                }
                ChildPhase::TurnStarted => {
                    if let Some(summary) = self.children.get_mut(&child.to_string()) {
                        summary.state = ChildState::Running;
                    }
                    self.run_child_clock(child.as_str());
                    // A turn boundary, drawn as the root timeline draws its
                    // own: quiet punctuation, not a sourced notice row.
                    self.push_child_notice(child.as_str(), NoticeKind::Turn, "running");
                }
                ChildPhase::ResumeStarted { child_session } => {
                    let profile = self.carried_child_profile(child.as_str());
                    self.children.insert(
                        child.to_string(),
                        ChildSummary {
                            state: ChildState::Resuming,
                            detail: Some("durable · exact checkpoint".to_owned()),
                            profile,
                        },
                    );
                    self.run_child_clock(child.as_str());
                    self.push_child_notice(
                        child.as_str(),
                        NoticeKind::Resuming,
                        format!("exact checkpoint · session {child_session}"),
                    );
                    self.transcript.push_notice(
                        NoticeKind::SubAgent,
                        format!("{child} is resuming its exact checkpoint"),
                    );
                }
                ChildPhase::Interrupted {
                    child_session,
                    resumable,
                } => {
                    let state = ChildState::Interrupted {
                        resumable: *resumable,
                    };
                    let detail = format!("durable · session {child_session}");
                    let profile = self.carried_child_profile(child.as_str());
                    self.children.insert(
                        child.to_string(),
                        ChildSummary {
                            state: state.clone(),
                            detail: Some("durable".to_owned()),
                            profile,
                        },
                    );
                    self.settle_child_clock(child.as_str());
                    self.settle_child_tool_calls(child.as_str());
                    self.push_child_notice(
                        child.as_str(),
                        NoticeKind::Interrupted,
                        format!("{} · {detail}", state.label()),
                    );
                    self.transcript.push_notice(
                        NoticeKind::SubAgent,
                        format!("{child} {} · {detail}", state.label()),
                    );
                }
                // The completed/stopped notice that follows says everything a
                // bare "finished a turn" would.
                ChildPhase::TurnFinished => {}
            },
            RuntimeEvent::ChildNeedsInput {
                child,
                request,
                question_ids,
                sensitivity,
                ..
            } => {
                let question_count = question_ids.len();
                let detail = format!(
                    "{question_count} {} · {} · request {request}",
                    if question_count == 1 {
                        "question"
                    } else {
                        "questions"
                    },
                    describe_interaction_sensitivity(sensitivity),
                );
                let profile = self.carried_child_profile(child.as_str());
                self.children.insert(
                    child.to_string(),
                    ChildSummary {
                        state: ChildState::NeedsInput,
                        detail: Some(detail.clone()),
                        profile,
                    },
                );
                self.push_child_notice(child.as_str(), NoticeKind::NeedsInput, detail.clone());
                // A blocked child is waiting on the user, not working: this
                // one is an ask, not progress, so it stays in the transcript.
                self.transcript.push_notice(
                    NoticeKind::SubAgent,
                    format!("{child} needs input · {detail}"),
                );
            }
            RuntimeEvent::ChildCompleted { child, result } => {
                let mut summary: String = result.chars().take(200).collect();
                if summary.chars().count() < result.chars().count() {
                    summary.push('…');
                }
                if summary.is_empty() {
                    summary = "(no visible answer)".to_owned();
                }
                let profile = self.carried_child_profile(child.as_str());
                self.children.insert(
                    child.to_string(),
                    ChildSummary {
                        state: ChildState::Completed,
                        detail: Some(summary.clone()),
                        profile,
                    },
                );
                self.settle_child_clock(child.as_str());
                self.settle_child_tool_calls(child.as_str());
                // The panel row and the root notice are one-liners and stay
                // clipped. The inspector is where the delegated work is
                // actually read, so it keeps the answer whole, as the prose
                // it is.
                self.push_child_answer(child.as_str(), result);
                self.transcript.push_notice(
                    NoticeKind::SubAgent,
                    format!("{child} completed: {summary}"),
                );
                self.arm_child_dismissal(child.as_str());
            }
            RuntimeEvent::ChildLimitReached { child, limit } => {
                let state = ChildState::LimitReached { limit: *limit };
                let detail = format!("{} before a final answer", state.label());
                let profile = self.carried_child_profile(child.as_str());
                self.children.insert(
                    child.to_string(),
                    ChildSummary {
                        state,
                        detail: Some(detail.clone()),
                        profile,
                    },
                );
                self.settle_child_clock(child.as_str());
                self.settle_child_tool_calls(child.as_str());
                // No answer to keep: whatever the child last said is a step,
                // not the task's result. The row stays until the user or the
                // parent follows up.
                self.push_child_notice(child.as_str(), NoticeKind::Limit, detail.clone());
                self.transcript
                    .push_notice(NoticeKind::SubAgent, format!("{child} {detail}"));
            }
            RuntimeEvent::ChildStopped { child, reason } => {
                let state = ChildState::stopped(reason);
                let profile = self.carried_child_profile(child.as_str());
                self.children.insert(
                    child.to_string(),
                    ChildSummary {
                        state: state.clone(),
                        detail: None,
                        profile,
                    },
                );
                self.settle_child_clock(child.as_str());
                self.settle_child_tool_calls(child.as_str());
                self.push_child_notice(
                    child.as_str(),
                    NoticeKind::Stopped,
                    state.label().into_owned(),
                );
                self.transcript
                    .push_notice(NoticeKind::SubAgent, format!("{child} {}", state.label()));
            }
            RuntimeEvent::ChildFailed { child, error } => {
                let profile = self.carried_child_profile(child.as_str());
                self.children.insert(
                    child.to_string(),
                    ChildSummary {
                        state: ChildState::Failed,
                        detail: Some(error.message.clone()),
                        profile,
                    },
                );
                self.settle_child_clock(child.as_str());
                self.settle_child_tool_calls(child.as_str());
                self.push_child_error(child.as_str(), error.message.clone());
                self.transcript
                    .push_error(format!("sub-agent {child} failed: {}", error.message));
            }
            RuntimeEvent::SessionShutdown => {
                // Shutdown historically retains bounded tool detail.
                let work = self.live_turn.work.clone();
                self.reset_live_turn();
                if let Some(work) = work {
                    self.live_turn.work = Some(work);
                }
                // The session is over; a still-ticking child clock would lie.
                for clock in self.child_clocks.values_mut() {
                    clock.settle();
                }
                self.cancel_pending_prompts();
                self.status.activity = Activity::Ended;
                self.pending_input = PendingInputState::default();
            }
            // Account meters read the pool, fed by PooledProvider::observe.
            RuntimeEvent::RateLimitObservation { .. } => {}
            // Planning-lifecycle events carry diagnostics the basic TUI does not
            // surface yet; they are recorded by the session log regardless.
            _ => {}
        }
        if self.is_busy()
            && envelope.turn.as_ref() == self.live_turn.active_turn.as_ref()
            && self.transcript.append_revision() != revision
        {
            self.turn_block_revision = self.transcript.append_revision();
        }
        self.refresh_parked_activity();
    }

    fn refresh_parked_activity(&mut self) {
        if matches!(
            self.status.activity,
            Activity::Working | Activity::Interrupting | Activity::Ended
        ) {
            return;
        }
        let pending_child = self.children.values().any(|child| child.state.is_running());
        self.status.activity = if pending_child {
            Activity::ParkedAwaitingChild
        } else {
            Activity::Idle
        };
    }
}
