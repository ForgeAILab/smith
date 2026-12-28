//! Child-session presentation and inspection state.

use super::*;
use crate::status::SessionUsage;
use crate::transcript::{Block, safe_tool_name};
use agent_runtime_core::content::Message;
use agent_runtime_core::usage::{UsageDelta, UsageSource};
use smith_runtime::client::SmithEventKind as RuntimeEvent;

impl App {
    /// Rebuilds the inspector from the child's retained canonical history.
    /// The host subscribes before capturing this exclusive event boundary.
    pub fn restore_child_transcript(
        &mut self,
        child: &str,
        history: &[Message],
        next_event_sequence: u64,
        hosted: &[crate::transcript::RestoredHostedSearch],
    ) {
        self.restore_child_transcript_with_observations(
            child,
            history,
            next_event_sequence,
            hosted,
            &[],
        );
    }

    /// Includes retained native-agent and provider activity in canonical order.
    pub fn restore_child_transcript_with_observations(
        &mut self,
        child: &str,
        history: &[Message],
        next_event_sequence: u64,
        hosted: &[crate::transcript::RestoredHostedSearch],
        observations: &[(usize, EventEnvelope)],
    ) {
        let conversation = self
            .child_conversations
            .entry(child.to_owned())
            .or_default();
        for (anchor, event) in observations {
            if matches!(event.payload, RuntimeEvent::HostedSearch { .. }) {
                conversation
                    .hosted
                    .insert(event.seq, (*anchor, event.clone()));
            }
        }
        let observed_sequences = observations
            .iter()
            .map(|(_, event)| event.seq)
            .collect::<BTreeSet<_>>();
        let observations = observations
            .iter()
            .chain(
                conversation
                    .hosted
                    .iter()
                    .filter(|(sequence, _)| !observed_sequences.contains(sequence))
                    .map(|(_, observation)| observation),
            )
            .cloned()
            .collect::<Vec<_>>();
        conversation.speculative.clear();
        let speculative = &mut conversation.speculative;
        conversation
            .transcript
            .replace_from_history_with_observations(
                history,
                &[],
                hosted,
                &observations,
                |transcript, event| {
                    super::super::conversation::ConversationMut {
                        transcript,
                        speculative: &mut *speculative,
                    }
                    .apply(&event.payload);
                },
            );
        conversation.next_sequence = Some(next_event_sequence);
        conversation.history_loaded = true;
        conversation.history_len = history.len();
        conversation.history_unavailable = None;
        conversation.live = true;
        if let Some((_, event)) = observations.iter().max_by_key(|(_, event)| event.seq) {
            restore_observed_progress(conversation, event);
            if conversation.progress_sequence == Some(event.seq) {
                self.refresh_child_observed_detail(child, &event.payload);
            }
        }
    }

    /// Records a read failure without replacing the conversation already read.
    pub fn set_child_history_unavailable(&mut self, child: &str, reason: impl Into<String>) {
        let conversation = self
            .child_conversations
            .entry(child.to_owned())
            .or_default();
        conversation.history_unavailable = Some(reason.into());
        if conversation.history_len == 0 && conversation.speculative.in_flight() == 0 {
            conversation.live = false;
        }
    }

    /// Seeds uncommitted output captured atomically with canonical history.
    /// These pre-boundary events are presentation state, not fresh usage.
    pub fn restore_child_pending_event(&mut self, child: &str, envelope: &EventEnvelope) {
        let conversation = self
            .child_conversations
            .entry(child.to_owned())
            .or_default();
        let already_restored = retain_hosted_search(conversation, envelope);
        if !already_restored {
            conversation.as_mut().apply(&envelope.payload);
        }
        restore_observed_progress(conversation, envelope);
        if conversation.progress_sequence == Some(envelope.seq) {
            self.refresh_child_observed_detail(child, &envelope.payload);
        }
    }

    /// Whether canonical history has been read, independently of live activity.
    pub fn child_history_loaded(&self, child: &str) -> bool {
        self.child_conversations
            .get(child)
            .is_some_and(|conversation| conversation.history_loaded)
    }

    /// Exclusive sequence boundary for gap detection on the child's live tail.
    pub fn child_next_event_sequence(&self, child: &str) -> Option<u64> {
        self.child_conversations
            .get(child)
            .and_then(|conversation| conversation.next_sequence)
    }

    /// A host-provided explanation for unavailable retained history.
    pub fn child_history_unavailable(&self, child: &str) -> Option<&str> {
        self.child_conversations
            .get(child)
            .and_then(|conversation| conversation.history_unavailable.as_deref())
    }

    /// Restores retained failure evidence without adding duplicate messages.
    pub fn restore_child_terminal_detail(&mut self, child: &str, detail: Option<&str>) {
        self.child_conversations
            .entry(child.to_owned())
            .or_default()
            .terminal_detail = detail.map(str::to_owned);
    }

    /// Coordinator-provided terminal detail, separate from canonical messages.
    pub fn child_terminal_detail(&self, child: &str) -> Option<&str> {
        self.child_conversations
            .get(child)
            .and_then(|conversation| conversation.terminal_detail.as_deref())
    }

    /// Observed activity, without interpreting provider silence.
    pub fn child_last_activity(&self, child: &str) -> Option<&str> {
        self.child_conversations
            .get(child)
            .and_then(|conversation| conversation.progress.as_ref())
            .map(|(activity, _)| activity.as_str())
    }

    /// Time since the last progress event this process actually observed.
    pub fn child_progress_age(&self, child: &str) -> Option<Duration> {
        self.child_progress_age_at(child, Instant::now())
    }

    pub(crate) fn child_progress_age_at(&self, child: &str, now: Instant) -> Option<Duration> {
        self.child_conversations
            .get(child)
            .and_then(|conversation| conversation.progress.as_ref())
            .and_then(|(_, observed)| *observed)
            .map(|observed| now.saturating_duration_since(observed))
    }

    fn conversation_viewport(&self) -> ConversationViewport {
        ConversationViewport {
            following: self.following,
            scroll_back: self.scroll_back,
            scroll_limit: self.scroll_limit,
            scroll_to_block: self.scroll_to_block,
            result_scroll_revision: self.result_scroll_revision,
        }
    }

    fn restore_conversation_viewport(&mut self, viewport: Option<ConversationViewport>) {
        if let Some(viewport) = viewport {
            self.following = viewport.following;
            self.scroll_back = viewport.scroll_back;
            self.scroll_limit = viewport.scroll_limit;
            self.scroll_to_block = viewport.scroll_to_block;
            self.result_scroll_revision = viewport.result_scroll_revision;
        } else {
            self.follow_newest();
            self.scroll_limit = 0;
        }
        self.selection = None;
    }

    /// The ticking or frozen elapsed time for one delegated child.
    ///
    /// Absent for children known only through durable recovery: their live
    /// runtime was in another process, so no honest wall-clock exists.
    pub fn child_elapsed(&self, child: &str) -> Option<Duration> {
        self.child_clocks.get(child).map(ChildClock::elapsed)
    }

    /// Recomputes a child's panel detail from its own most recent tool row.
    ///
    /// The reviewed display for that row resolves moments after the
    /// triggering event is folded — the host answers separately, from
    /// canonical history — so this is called both right after folding a
    /// tool event (to show an honest fallback immediately) and again once
    /// [`Self::set_child_tool_display`] resolves the projection, which
    /// overwrites the fallback before the next redraw. Reading the block's
    /// own `status` rather than trusting the triggering event's kind means a
    /// late-resolving completion still reports the right outcome.
    pub(super) fn refresh_child_tool_detail(&mut self, child: &str) {
        let Some(conversation) = self.child_conversations.get(child) else {
            return;
        };
        if conversation.progress.is_some() && !conversation.last_activity_was_tool {
            return;
        }
        let Some(Block::Tool {
            name,
            display,
            protected_summary,
            status,
            ..
        }) = conversation.transcript.blocks().last()
        else {
            return;
        };
        // Matches the transcript's own unknown-tool fallback exactly: the
        // tool is named, and `protected_summary` — already computed from
        // the call's real argument keys, never its values — follows it.
        let label = display.as_deref().map_or_else(
            || format!("{}({protected_summary})", safe_tool_name(name)),
            ToolCallDisplay::invocation,
        );
        let detail = match status {
            ToolStatus::WaitingForApproval => format!("waiting for approval {label}"),
            ToolStatus::Running | ToolStatus::Unreported => label,
            ToolStatus::Ok => format!("ok {label}"),
            ToolStatus::Failed | ToolStatus::Denied => format!("failed {label}"),
        };
        if let Some(summary) = self.children.get_mut(child) {
            summary.detail = Some(detail);
        }
    }

    fn refresh_child_observed_detail(&mut self, child: &str, event: &RuntimeEvent) {
        if !matches!(
            event,
            RuntimeEvent::ProviderAttemptStarted { .. }
                | RuntimeEvent::TextDelta { .. }
                | RuntimeEvent::ExternalText { .. }
                | RuntimeEvent::ReasoningDelta { .. }
                | RuntimeEvent::ExternalReasoning { .. }
                | RuntimeEvent::HostedSearch { .. }
        ) {
            return;
        }
        if let Some(summary) = self.children.get_mut(child)
            && summary.state.is_running()
        {
            summary.detail = observed_activity(event);
        }
    }

    /// Replaces the coordinator's authoritative turn/token counts for every
    /// currently visible child.
    ///
    /// A wholesale replace on the same poll-on-redraw cadence as
    /// [`Self::set_inspected_detail`]: the coordinator is the counting
    /// authority, so this is the only path by which the panel's turn/token
    /// figures move at all.
    pub fn set_child_counts(&mut self, counts: BTreeMap<String, ChildCounts>) {
        self.child_counts = counts;
    }

    /// The coordinator's latest turn/token counts for one child, when the
    /// poll has answered for it.
    pub fn child_counts(&self, child: &str) -> Option<ChildCounts> {
        self.child_counts.get(child).copied()
    }

    /// Replaces live wake deadlines; historical tool results never arm tags.
    pub fn set_child_wait_deadlines(&mut self, deadlines: BTreeMap<String, u64>) {
        self.child_wait_deadlines = deadlines;
    }

    /// Current host-supplied wake time, only while the child is running.
    pub fn child_wait_deadline(&self, child: &str) -> Option<u64> {
        self.children
            .get(child)
            .filter(|summary| summary.state.is_running())?;
        self.child_wait_deadlines.get(child).copied()
    }

    /// Starts the linger countdown for a child that just finished cleanly.
    ///
    /// A child under inspection never retires out from under the reader; the
    /// countdown is armed again when they look away.
    pub(in crate::app) fn arm_child_dismissal(&mut self, child: &str) {
        if self.inspected_child.as_deref() == Some(child) {
            return;
        }
        if !self
            .children
            .get(child)
            .is_some_and(ChildSummary::retires_when_read)
        {
            return;
        }
        self.child_dismiss_at
            .insert(child.to_owned(), Instant::now() + COMPLETED_CHILD_LINGER);
    }

    /// Retires the panel rows whose linger window has closed.
    ///
    /// Returns whether anything left the screen, so the host can redraw once
    /// on the change instead of animating an idle panel.
    pub fn expire_child_rows(&mut self) -> bool {
        self.expire_child_rows_at(Instant::now())
    }

    pub(crate) fn expire_child_rows_at(&mut self, now: Instant) -> bool {
        let due: Vec<String> = self
            .child_dismiss_at
            .iter()
            .filter(|(_, at)| now >= **at)
            .map(|(child, _)| child.clone())
            .collect();
        for child in &due {
            self.child_dismiss_at.remove(child);
            self.retired_children.insert(child.clone());
        }
        !due.is_empty()
    }

    /// One child's retained transcript blocks, oldest first.
    pub fn child_blocks(&self, child: &str) -> &[Block] {
        self.child_conversations
            .get(child)
            .map_or(&[] as &[Block], |conversation| {
                conversation.transcript.blocks()
            })
    }

    /// Visible text from one child's newest live provider attempt.
    ///
    /// The same presentation-only speculative state [`Self::speculative_text`]
    /// exposes for the root, so the inspector can show a child mid-sentence
    /// exactly as the root timeline shows itself mid-sentence.
    pub fn child_speculative_text(&self, child: &str) -> Option<&str> {
        self.child_conversations
            .get(child)
            .and_then(|conversation| conversation.speculative.visible_text())
    }

    /// Children in the order the delegated-work panel lists them: live work
    /// first, settled children after, retired rows not at all.
    ///
    /// The panel draws this and [`Self::inspectable_children`] reads it, so a
    /// child can never sort one way and select another — or, worse, be
    /// selectable while invisible.
    pub fn visible_children(&self) -> Vec<(&str, &ChildSummary)> {
        let (live, settled): (Vec<_>, Vec<_>) = self
            .children
            .iter()
            .filter(|(child, _)| !self.retired_children.contains(*child))
            .partition(|(_, summary)| summary.is_live());
        live.into_iter()
            .chain(settled)
            .map(|(child, summary)| (child.as_str(), summary))
            .collect()
    }

    /// Children the inspector can reach with the keyboard, in panel order.
    ///
    /// Background shell tasks are not children and are skipped — they have no
    /// child session, log, or follow-up.
    pub fn inspectable_children(&self) -> Vec<&str> {
        self.visible_children()
            .into_iter()
            .map(|(child, _)| child)
            .collect()
    }

    /// Moves the inspector one row down the panel: the root timeline first,
    /// then each child. Stops at the last child rather than wrapping, so a
    /// held key settles somewhere predictable.
    ///
    /// Returns whether the selection moved.
    pub fn inspect_next_child(&mut self) -> bool {
        let children = self.inspectable_children();
        let next = match &self.inspected_child {
            None => children.first().map(|child| (*child).to_owned()),
            Some(current) => children
                .iter()
                .position(|child| child == current)
                .and_then(|index| children.get(index + 1))
                .map(|child| (*child).to_owned()),
        };
        match next {
            Some(child) => {
                self.inspect_child(child);
                true
            }
            None => false,
        }
    }

    /// Opens the read-only inspector on one child.
    pub fn inspect_child(&mut self, child: impl Into<String>) {
        let child = child.into();
        if self.inspected_child.as_deref() != Some(child.as_str()) {
            // The card belongs to the child it was polled for; carrying it
            // across a selection would report one child's turns under
            // another's name until the next redraw.
            self.inspected_detail = None;
            if let Some(left) = self.inspected_child.take() {
                self.child_viewports
                    .insert(left.clone(), self.conversation_viewport());
                self.arm_child_dismissal(&left);
            } else {
                self.root_viewport = Some(self.conversation_viewport());
            }
            let viewport = self.child_viewports.get(&child).copied();
            self.restore_conversation_viewport(viewport);
        }
        // Reading a row is the opposite of ignoring it: whatever countdown it
        // was under stops here and restarts when the reader moves on.
        self.child_dismiss_at.remove(child.as_str());
        self.inspected_child = Some(child);
    }

    /// The host's latest coordinator card for the inspected child.
    pub fn inspected_detail(&self) -> Option<&AgentSnapshot> {
        self.inspected_detail.as_ref()
    }

    /// Records the host's latest coordinator card for the inspected child.
    ///
    /// Ignored unless it names the child currently on screen: a poll that
    /// answered after the user moved on describes a view that is gone.
    pub fn set_inspected_detail(&mut self, child: &str, detail: Option<AgentSnapshot>) {
        if self.inspected_child.as_deref() == Some(child) {
            self.inspected_detail = detail;
        }
    }

    /// Moves the inspector one row up the panel, returning to the root
    /// timeline from the first child.
    ///
    /// Returns whether the selection moved.
    pub fn inspect_previous_child(&mut self) -> bool {
        let Some(current) = self.inspected_child.clone() else {
            return false;
        };
        let children = self.inspectable_children();
        match children
            .iter()
            .position(|child| *child == current)
            .and_then(|index| index.checked_sub(1))
            .and_then(|index| children.get(index))
            .map(|child| (*child).to_owned())
        {
            Some(previous) => self.inspect_child(previous),
            None => {
                self.leave_child_inspection();
            }
        }
        true
    }

    /// Leaves the child inspector for the root timeline.
    ///
    /// Returns whether a child was being inspected.
    pub fn leave_child_inspection(&mut self) -> bool {
        let left = self.inspected_child.take();
        self.inspected_detail = None;
        if let Some(left) = &left {
            self.child_viewports
                .insert(left.clone(), self.conversation_viewport());
            self.arm_child_dismissal(left);
            let viewport = self.root_viewport.take();
            self.restore_conversation_viewport(viewport);
        }
        left.is_some()
    }

    /// Delegated children whose panel clock is still ticking.
    pub fn live_child_count(&self) -> usize {
        self.child_clocks
            .values()
            .filter(|clock| clock.is_live())
            .count()
    }

    /// The child counterpart of [`Self::set_tool_display`].
    ///
    /// A child's events withhold argument values exactly as the root's do, so
    /// its rows need the same host-supplied projection. Enrichment arrives for
    /// a child that already has a row, so this must not resurrect a retired
    /// one: a projection landing just after a child settled is the host
    /// answering an earlier question, not new work.
    pub fn set_child_tool_display(&mut self, child: &str, call_id: &str, display: ToolCallDisplay) {
        if let Some(conversation) = self.child_conversations.get_mut(child) {
            conversation.transcript.set_tool_display(call_id, display);
        }
        // The panel detail mirrors whatever the reviewed projection now
        // says about the child's most recent tool row.
        self.refresh_child_tool_detail(child);
    }

    /// The child counterpart of [`Self::set_tool_result_preview`].
    pub fn set_child_tool_result_preview(
        &mut self,
        child: &str,
        call_id: &str,
        preview: impl AsRef<str>,
    ) {
        if let Some(conversation) = self.child_conversations.get_mut(child) {
            conversation
                .transcript
                .set_tool_result_preview(call_id, preview);
        }
    }

    /// One child's conversation, ready to be written to.
    ///
    /// Everything the client records about a child goes through here, which
    /// makes it the one honest place to say "this child is not finished being
    /// interesting": a retired row comes back, and a pending retirement is
    /// called off.
    pub(in crate::app) fn child_conversation_mut(&mut self, child: &str) -> &mut Conversation {
        self.child_dismiss_at.remove(child);
        self.retired_children.remove(child);
        self.child_conversations
            .entry(child.to_owned())
            .or_default()
    }

    /// Records one child lifecycle milestone, sourced to the phase it names.
    ///
    /// Lifecycle is the parent's knowledge — a child never narrates its own
    /// spawn — so these come from the parent stream even though everything
    /// else in the log comes from the child's.
    pub(in crate::app) fn push_child_notice(
        &mut self,
        child: &str,
        kind: smith_client::NoticeKind,
        text: impl Into<String>,
    ) {
        let conversation = self.child_conversation_mut(child);
        conversation.transcript.push_notice(kind, text);
    }

    /// Settles the child's still-open tool rows when the child itself is done.
    pub(in crate::app) fn settle_child_tool_calls(&mut self, child: &str) {
        if let Some(conversation) = self.child_conversations.get_mut(child) {
            conversation.as_mut().settle(ToolStatus::Unreported);
        }
    }

    /// Records the child's answer as the assistant prose it is.
    ///
    /// Only for a child the client never heard from directly: a live child
    /// streamed this answer into its own transcript already, and repeating the
    /// parent's copy beneath it would show the same reply twice.
    pub(in crate::app) fn push_child_answer(&mut self, child: &str, text: &str) {
        if self
            .child_conversations
            .get(child)
            .is_some_and(|conversation| conversation.live)
        {
            return;
        }
        let conversation = self.child_conversation_mut(child);
        conversation.transcript.push_text_delta(text);
        conversation.transcript.close_open();
    }

    /// Shows a child failure or refused operation in the child's own view.
    pub fn push_child_error(&mut self, child: &str, message: impl Into<String>) {
        let conversation = self.child_conversation_mut(child);
        conversation.transcript.push_error(message);
    }

    /// Folds one event from a child's own stream into that child's
    /// conversation.
    ///
    /// This is the same fold the root session gets, against a different
    /// transcript. Nothing here touches session status, the plan, or the turn
    /// clock: a child working is not the user's session working.
    pub fn apply_child(&mut self, child: &str, envelope: &EventEnvelope) {
        self.apply_child_at(child, envelope, Instant::now());
    }

    pub(crate) fn apply_child_at(&mut self, child: &str, envelope: &EventEnvelope, now: Instant) {
        let before_history = self
            .child_conversations
            .get(child)
            .is_some_and(|conversation| {
                conversation
                    .next_sequence
                    .is_some_and(|next| envelope.seq < next)
            });
        let usage = matches!(envelope.payload, RuntimeEvent::Usage { .. });
        if before_history && !usage {
            return;
        }
        if usage
            && self
                .child_conversations
                .get(child)
                .is_some_and(|conversation| {
                    conversation.history_loaded
                        && conversation
                            .usage_next_sequence
                            .is_some_and(|next| envelope.seq < next)
                })
        {
            return;
        }
        let conversation = if before_history {
            self.child_conversations
                .entry(child.to_owned())
                .or_default()
        } else {
            self.child_conversation_mut(child)
        };
        conversation.live = true;
        if !before_history && conversation.next_sequence.is_some() {
            conversation.next_sequence = Some(envelope.seq.saturating_add(1));
        }
        if usage {
            conversation.usage_next_sequence = Some(envelope.seq.saturating_add(1));
        }
        if !before_history && let Some(activity) = observed_activity(&envelope.payload) {
            conversation.progress = Some((activity, Some(now)));
            conversation.progress_sequence = Some(envelope.seq);
            conversation.last_activity_was_tool = is_tool_activity(&envelope.payload);
        }
        let already_restored = retain_hosted_search(conversation, envelope);
        let handled =
            !before_history && !already_restored && conversation.as_mut().apply(&envelope.payload);

        // The panel row answers "what is that agent doing right now" in one
        // line, using the same reviewed tool display projection the
        // transcript uses; see `refresh_child_tool_detail`.
        match &envelope.payload {
            RuntimeEvent::ModelProfileResolved {
                provider, model, ..
            } => {
                self.switch_child_usage_binding(
                    child,
                    smith_client::status::BindingUsage::new(
                        Some(provider.clone()),
                        model.as_str(),
                        None,
                    ),
                );
            }
            RuntimeEvent::ToolCallRequested { .. }
            | RuntimeEvent::ToolCallCompleted { .. }
            | RuntimeEvent::ExternalToolInvoked { .. }
            | RuntimeEvent::ExternalToolCompleted { .. } => {
                self.refresh_child_tool_detail(child);
            }
            // Delegated usage is accounted separately from the root's own
            // counters — see `usage-accounting`'s "Delegated usage is
            // accounted separately" — and only for what this live stream
            // actually reported, so a dormant recovered child (no stream,
            // no call here) contributes nothing.
            RuntimeEvent::Usage { record } => {
                if let Some(module) = record.provenance.purpose.as_deref().and_then(|purpose| {
                    purpose.strip_prefix(smith_runtime::module_model::MODULE_USAGE_PREFIX)
                }) {
                    let mut binding = self
                        .child_usage_bindings
                        .get(child)
                        .cloned()
                        .unwrap_or_else(|| {
                            smith_client::status::BindingUsage::new(
                                None,
                                format!("child {child}"),
                                None,
                            )
                        });
                    binding.totals.clear();
                    binding.synthetic_by_purpose.clear();
                    binding.reported = true;
                    binding.record(&record.delta, true);
                    let bindings = self.child_module_usage.entry(module.into()).or_default();
                    if let Some(existing) = bindings.iter_mut().find(|existing| {
                        existing.provider == binding.provider
                            && existing.model == binding.model
                            && existing.price == binding.price
                    }) {
                        existing.record(&record.delta, true);
                    } else {
                        bindings.push(binding);
                    }
                } else if let Some(purpose) = record.provenance.attempt_purpose
                    && purpose.is_synthetic_cache()
                {
                    self.status.record_synthetic_usage(purpose, &record.delta);
                } else {
                    if record.source == UsageSource::ProviderAttempt && record.delta.is_empty() {
                        self.child_usage_bindings
                            .entry(child.to_owned())
                            .or_insert_with(|| {
                                smith_client::status::BindingUsage::new(
                                    None,
                                    format!("child {child}"),
                                    None,
                                )
                            })
                            .record(&record.delta, false);
                    }
                    self.record_delegated_usage(
                        child,
                        &record.delta,
                        matches!(
                            record.source,
                            UsageSource::ProviderAttempt | UsageSource::ExternalAgent
                        ),
                    );
                }
            }
            _ => {}
        }
        if !before_history {
            self.refresh_child_observed_detail(child, &envelope.payload);
        }

        if handled && self.inspected_child.as_deref() == Some(child) && self.following {
            self.follow_newest();
        }
    }

    /// Folds one child's own provider-usage record into the delegated
    /// totals, counting the reporting child as a contributor exactly once.
    ///
    /// Mirrors [`Status::record_usage`](smith_client::status::Status::record_usage)'s
    /// own rule that an input-free record is not usable evidence: an
    /// output-only record says nothing about context consumption, so — like
    /// the root path — it contributes no counters and does not mark the
    /// child a contributor on its own.
    fn record_delegated_usage(&mut self, child: &str, delta: &UsageDelta, reported: bool) {
        if delta.input_tokens() == 0 {
            return;
        }
        self.delegated_contributors.insert(child.to_owned());
        self.child_usage_bindings
            .entry(child.to_owned())
            .or_insert_with(|| {
                smith_client::status::BindingUsage::new(None, format!("child {child}"), None)
            })
            .record(delta, reported);
        for kind in [
            CounterKind::InputUncached,
            CounterKind::InputCached,
            CounterKind::CacheWrite,
            CounterKind::Output,
            CounterKind::Reasoning,
        ] {
            let value = delta.get(kind);
            if value > 0 {
                *self.delegated_usage.entry(kind).or_insert(0) += value;
            }
        }
    }

    /// This session's whole usage: the root's own counters, plus whatever
    /// delegated children reported on their own streams this process
    /// observed, kept distinguishable per `usage-accounting`'s "Delegated
    /// usage is accounted separately" rather than blended into the root
    /// figures.
    pub fn session_usage(&self) -> SessionUsage {
        let mut usage = self.status.session_usage();
        usage.delegated_totals = self.delegated_usage.clone();
        usage.delegated_module_usage = self.child_module_usage.clone();
        usage.delegated_contributors =
            u32::try_from(self.delegated_contributors.len()).unwrap_or(u32::MAX);
        usage
            .bindings
            .extend(self.earlier_child_usage_bindings.iter().cloned());
        usage.bindings.extend(
            self.child_usage_bindings
                .values()
                .filter(|binding| !binding.totals.is_empty() || !binding.reported)
                .cloned(),
        );
        usage
    }

    /// Carries the reducer's spawn profile to the host's price resolver.
    pub fn child_profile(&self, child: &str) -> Option<&str> {
        self.children
            .get(child)
            .and_then(|summary| summary.profile.as_deref())
    }

    /// Freezes the child's own binding before its event stream is consumed.
    /// A repeated spawn/resume cannot reprice already observed counters.
    pub fn set_child_usage_binding(
        &mut self,
        child: &str,
        binding: Option<smith_client::status::BindingUsage>,
    ) {
        self.child_usage_bindings
            .entry(child.to_owned())
            .or_insert_with(|| {
                binding.unwrap_or_else(|| {
                    smith_client::status::BindingUsage::new(None, format!("child {child}"), None)
                })
            });
    }

    /// Advances a child's observed model while freezing its previous usage.
    pub fn switch_child_usage_binding(
        &mut self,
        child: &str,
        binding: smith_client::status::BindingUsage,
    ) {
        if let Some(previous) = self.child_usage_bindings.get_mut(child)
            && previous.provider == binding.provider
            && previous.model == binding.model
        {
            if previous.totals.is_empty() && previous.price.is_none() {
                previous.price = binding.price;
            }
            return;
        }
        if let Some(previous) = self.child_usage_bindings.insert(child.to_owned(), binding)
            && (!previous.totals.is_empty() || !previous.reported)
        {
            self.earlier_child_usage_bindings.push(previous);
        }
    }

    /// The profile a lifecycle transition that replaces a child's whole
    /// summary should carry forward, so only `ChildSpawned` — the one event
    /// that resolves it — ever changes it.
    pub(in crate::app) fn carried_child_profile(&self, child: &str) -> Option<String> {
        self.children
            .get(child)
            .and_then(|summary| summary.profile.clone())
    }

    /// Notes a live root tool call as a pending delegation spawn awaiting
    /// its child's identity, when the call's resolved display says it is
    /// one.
    ///
    /// `RuntimeEvent::ChildSpawned` carries no originating tool-call id, and
    /// Smith's runtime is never configured to emit raw tool arguments on the
    /// event stream, so the one place a live spawn call's action is actually
    /// known is the reviewed projection the host resolves from canonical,
    /// credential-redacted history. Queuing keys strictly on that resolved
    /// `label`/`target` — the same controlled vocabulary
    /// `is_redundant_tool_row` reads — never on the tool name's shape or a
    /// parsed free-text scan.
    ///
    /// This must only ever be called for the root's own event stream. It is
    /// called from exactly one place: `tui_driver::run_tui`'s root-events
    /// branch, right after the host resolves a live `ToolCallRequested`'s
    /// display — a branch of the host loop's `tokio::select!` that is
    /// structurally distinct from the child-events branch, which folds a
    /// child's own `agent`-shaped calls through
    /// [`Self::set_child_tool_display`] instead and never reaches this
    /// method. A child could not reach its own queue even if it tried:
    /// delegation forbids a child from spawning a grandchild in the first
    /// place.
    pub fn note_pending_spawn(&mut self, call_id: &str, display: &ToolCallDisplay) {
        if display.label() != "Agent" || display.target() != "spawn" {
            return;
        }
        let profile = display
            .qualifiers()
            .iter()
            .find_map(|qualifier| qualifier.strip_prefix("profile ").map(str::to_owned));
        self.pending_spawns.push_back(PendingSpawn {
            call_id: call_id.to_owned(),
            profile,
        });
    }
}

fn restore_observed_progress(conversation: &mut Conversation, event: &EventEnvelope) {
    if conversation
        .progress_sequence
        .is_some_and(|sequence| event.seq < sequence)
    {
        return;
    }
    let Some(activity) = observed_activity(&event.payload) else {
        return;
    };
    let observed = (event.timestamp != Timestamp::ZERO)
        .then(|| {
            let wall_now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            let age = wall_now.saturating_sub(Duration::from_millis(event.timestamp.as_millis()));
            Instant::now().checked_sub(age)
        })
        .flatten();
    conversation.progress = Some((activity, observed));
    conversation.progress_sequence = Some(event.seq);
    conversation.last_activity_was_tool = is_tool_activity(&event.payload);
}

fn is_tool_activity(event: &RuntimeEvent) -> bool {
    matches!(
        event,
        RuntimeEvent::ToolCallRequested { .. }
            | RuntimeEvent::ToolCallCompleted { .. }
            | RuntimeEvent::ExternalToolInvoked { .. }
            | RuntimeEvent::ExternalToolCompleted { .. }
    )
}

fn retain_hosted_search(conversation: &mut Conversation, envelope: &EventEnvelope) -> bool {
    if !matches!(envelope.payload, RuntimeEvent::HostedSearch { .. }) {
        return false;
    }
    if conversation.hosted.contains_key(&envelope.seq) {
        return true;
    }
    conversation
        .hosted
        .insert(envelope.seq, (conversation.history_len, envelope.clone()));
    false
}

fn observed_activity(event: &RuntimeEvent) -> Option<String> {
    let label = match event {
        RuntimeEvent::ProviderAttemptStarted { .. } => "provider request started",
        RuntimeEvent::TextDelta { .. } | RuntimeEvent::ExternalText { .. } => {
            "receiving assistant output"
        }
        RuntimeEvent::ReasoningDelta { .. } | RuntimeEvent::ExternalReasoning { .. } => {
            "receiving provider reasoning"
        }
        RuntimeEvent::HostedSearch { .. } => "provider web activity",
        RuntimeEvent::ProviderAttemptOutputCommitted { .. } => "provider output committed",
        RuntimeEvent::ProviderAttemptOutputDiscarded { .. } => "provider output discarded",
        RuntimeEvent::ProviderAttemptFinished { .. } => "provider attempt finished",
        RuntimeEvent::ToolCallRequested { name, .. }
        | RuntimeEvent::ExternalToolInvoked { name, .. } => {
            return Some(format!("tool requested {}", safe_tool_name(name)));
        }
        RuntimeEvent::ToolCallCompleted { name, .. } => {
            return Some(format!("tool completed {}", safe_tool_name(name)));
        }
        RuntimeEvent::ExternalToolCompleted { .. } => "tool completed",
        RuntimeEvent::TurnStarted | RuntimeEvent::InternalTurnStarted { .. } => "turn started",
        RuntimeEvent::TurnCompleted { .. } => "turn completed",
        RuntimeEvent::Error { .. } => "error reported",
        RuntimeEvent::SessionShutdown => "session ended",
        _ => return None,
    };
    Some(label.to_owned())
}

#[cfg(test)]
mod usage_binding_tests {
    use super::*;
    use agent_runtime_core::usage::{Provenance, UsageRecord};
    use smith_client::status::{BindingUsage, CostLabel, PriceReference, PriceTable, SessionCost};

    fn price(provider: &str, model: &str, input: u64) -> PriceReference {
        PriceReference {
            provider: provider.to_owned(),
            model: model.to_owned(),
            provenance: None,
            table: PriceTable {
                input: Some(input),
                output: None,
                cache_read: None,
                cache_write: None,
            },
        }
    }

    fn child_usage(app: &mut App, child: &str, tokens: u64) {
        let envelope = EventEnvelope::new(
            1,
            agent_runtime_core::ids::EventId::new("usage"),
            agent_runtime_core::ids::SessionId::new(child),
            None,
            agent_runtime_core::clock::Timestamp::ZERO,
            RuntimeEvent::Usage {
                record: UsageRecord {
                    source: UsageSource::ProviderAttempt,
                    provenance: Provenance::default(),
                    delta: UsageDelta::new().with(CounterKind::InputUncached, tokens),
                },
            },
        );
        app.apply_child(child, &envelope);
    }

    #[test]
    fn child_module_usage_keeps_module_attribution_and_child_rates() {
        let mut app = App::new("root", "project");
        let root_price = price("root-provider", "root", 1_000_000);
        let child_price = price("child-provider", "reviewer", 2_000_000);
        app.status.set_price(Some(root_price.clone()));
        app.set_child_usage_binding(
            "child",
            Some(BindingUsage::new(
                Some("child-provider".into()),
                "reviewer",
                Some(child_price),
            )),
        );
        let record = UsageRecord {
            source: UsageSource::SemanticSummary,
            provenance: Provenance {
                purpose: Some("module:review/module".into()),
                ..Provenance::default()
            },
            delta: UsageDelta::new().with(CounterKind::InputUncached, 10),
        };
        let event = EventEnvelope::new(
            1,
            agent_runtime_core::ids::EventId::new("usage"),
            agent_runtime_core::ids::SessionId::new("child"),
            None,
            agent_runtime_core::clock::Timestamp::ZERO,
            RuntimeEvent::Usage { record },
        );
        app.apply_child("child", &event);
        let mut usage = app.session_usage();
        usage.reconcile_module_records(&[]);
        assert_eq!(
            usage.module_totals()["review/module"][&CounterKind::InputUncached],
            10
        );
        assert_eq!(usage.merged_total_tokens(), 10);
        assert!(usage.delegated_totals.is_empty());
        assert_eq!(SessionCost::compute(&usage, &root_price).micro_usd, 20);
    }

    #[test]
    fn child_fallback_freezes_each_models_counters_and_prices() {
        let mut app = App::new("root", "project");
        let root = price("root-provider", "root", 2_000_000);
        app.status
            .switch_model(Some("root-provider".into()), "root");
        app.status.set_price(Some(root.clone()));
        app.status
            .record_usage(&UsageDelta::new().with(CounterKind::InputUncached, 1000));
        app.set_child_usage_binding(
            "child",
            Some(BindingUsage::new(
                Some("first".into()),
                "primary",
                Some(price("first", "primary", 10_000_000)),
            )),
        );
        child_usage(&mut app, "child", 100);
        let event = EventEnvelope::new(
            1,
            agent_runtime_core::ids::EventId::new("model"),
            agent_runtime_core::ids::SessionId::new("child"),
            None,
            agent_runtime_core::clock::Timestamp::ZERO,
            RuntimeEvent::ModelProfileResolved {
                provider: "backup".into(),
                model: agent_runtime_core::provider::ModelId::new("secondary"),
                profile: agent_runtime::registry::Fingerprint::of("backup"),
            },
        );
        app.apply_child("child", &event);
        app.switch_child_usage_binding(
            "child",
            BindingUsage::new(
                Some("backup".into()),
                "secondary",
                Some(price("backup", "secondary", 20_000_000)),
            ),
        );
        child_usage(&mut app, "child", 200);
        let usage = app.session_usage();
        assert_eq!(usage.delegated_contributors, 1);
        assert_eq!(
            usage
                .bindings
                .iter()
                .find(|binding| binding.model == "primary")
                .unwrap()
                .totals[&CounterKind::InputUncached],
            100
        );
        assert_eq!(
            usage
                .bindings
                .iter()
                .find(|binding| binding.model == "secondary")
                .unwrap()
                .totals[&CounterKind::InputUncached],
            200
        );
        assert_eq!(SessionCost::compute(&usage, &root).micro_usd, 7000);
    }

    #[test]
    fn a_child_uses_its_own_price_and_keeps_root_counters_separate() {
        let mut app = App::new("glm-5.3", "project");
        let root = price("zai", "glm-5.3", 2_000_000);
        app.status.switch_model(Some("zai".into()), "glm-5.3");
        app.status.set_price(Some(root.clone()));
        app.status
            .record_usage(&UsageDelta::new().with(CounterKind::InputUncached, 1_000));
        app.set_child_usage_binding(
            "child-1",
            Some(BindingUsage::new(
                Some("chatgpt".into()),
                "gpt-6.1-sol",
                Some(price("chatgpt", "gpt-6.1-sol", 10_000_000)),
            )),
        );
        child_usage(&mut app, "child-1", 2_000);
        // A later host observation cannot replace a running child's rates.
        app.set_child_usage_binding("child-1", None);
        child_usage(&mut app, "child-1", 1_000);
        let usage = app.session_usage();
        assert_eq!(usage.total_tokens(), 1_000);
        assert_eq!(usage.delegated_totals[&CounterKind::InputUncached], 3_000);
        assert_eq!(usage.delegated_contributors, 1);
        let cost = SessionCost::compute(&usage, &root);
        assert_eq!(cost.micro_usd, 32_000);
        assert_eq!(cost.label, CostLabel::Exact);
        assert_eq!(
            root.render_sources(&usage),
            "zai/glm-5.3 $0.002 · chatgpt/gpt-6.1-sol $0.030"
        );
    }

    #[test]
    fn an_unresolved_child_stays_unpriced_and_is_named() {
        let mut app = App::new("glm-5.3", "project");
        let root = price("zai", "glm-5.3", 2_000_000);
        app.status.switch_model(Some("zai".into()), "glm-5.3");
        app.status.set_price(Some(root.clone()));
        app.status
            .record_usage(&UsageDelta::new().with(CounterKind::InputUncached, 1_000));
        app.set_child_usage_binding("unresolved", None);
        child_usage(&mut app, "unresolved", 100_000);
        let usage = app.session_usage();
        let cost = SessionCost::compute(&usage, &root);
        assert_eq!(cost.micro_usd, 2_000);
        assert_eq!(cost.label, CostLabel::Estimated);
        assert_eq!(
            root.render_sources(&usage),
            "zai/glm-5.3 $0.002 · price unknown for child unresolved"
        );
        let mut app = App::new("unused", "project");
        child_usage(&mut app, "unresolved", 100);
        assert!(app.session_usage().cost_price(None).is_none());
    }

    #[test]
    fn harness_child_usage_omits_the_profile_provider_and_stays_unpriced() {
        let mut app = App::new("glm-5.3", "project");
        let root = price("zai", "glm-5.3", 2_000_000);
        app.status.switch_model(Some("zai".into()), "glm-5.3");
        app.status.set_price(Some(root.clone()));
        app.status
            .record_usage(&UsageDelta::new().with(CounterKind::InputUncached, 1_000));
        app.set_child_usage_binding(
            "child",
            Some(BindingUsage::new(
                Some("google".into()),
                "cli/claude-code/sonnet",
                Some(price("google", "cli/claude-code/sonnet", 10_000_000)),
            )),
        );
        child_usage(&mut app, "child", 100_000);
        let usage = app.session_usage();
        assert_eq!(usage.total_tokens(), 1_000);
        assert_eq!(usage.delegated_totals[&CounterKind::InputUncached], 100_000);
        let cost = SessionCost::compute(&usage, &root);
        assert_eq!(cost.micro_usd, 2_000);
        assert_eq!(cost.label, CostLabel::Estimated);
        assert_eq!(
            root.render_sources(&usage),
            "zai/glm-5.3 $0.002 · price unknown for cli/claude-code/sonnet"
        );
    }

    #[test]
    fn a_known_child_without_catalog_rates_is_named_without_root_rates() {
        let mut app = App::new("glm-5.3", "project");
        let root = price("zai", "glm-5.3", 2_000_000);
        app.status.switch_model(Some("zai".into()), "glm-5.3");
        app.status.set_price(Some(root.clone()));
        app.status
            .record_usage(&UsageDelta::new().with(CounterKind::InputUncached, 1_000));
        app.set_child_usage_binding(
            "child",
            Some(BindingUsage::new(
                Some("chatgpt".into()),
                "gpt-6.1-sol",
                None,
            )),
        );
        child_usage(&mut app, "child", 100_000);
        let usage = app.session_usage();
        assert_eq!(SessionCost::compute(&usage, &root).micro_usd, 2_000);
        assert_eq!(
            SessionCost::compute(&usage, &root).label,
            CostLabel::Estimated
        );
        assert_eq!(
            root.render_sources(&usage),
            "zai/glm-5.3 $0.002 · price unknown for chatgpt/gpt-6.1-sol"
        );
    }
}
