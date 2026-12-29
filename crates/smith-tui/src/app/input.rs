//! Keyboard, mouse, composer history, exit, and scrolling transitions.

use std::time::Instant;

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use smith_client::NoticeKind;
use smith_host::approval::PromptScope;

use crate::commands;
use crate::line_input::{LineEdit, LineInput, line_edit};
use crate::questionnaire::QuestionnaireResolution;
use crate::references::{ComposerReference, parse_references};
use crate::selection::Selection;
use crate::status::Activity;

use super::state::*;

/// Keys that put a newline in a draft instead of submitting it.
///
/// Ctrl+J is the raw line feed, which every terminal sends and reports the
/// same way, so it is the newline key that always works. Shift+Enter and
/// Alt+Enter need a terminal that tells them apart from Enter: one with the
/// kitty keyboard protocol on, or one that sends Option as Meta.
fn inserts_newline(key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Enter => key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT),
        KeyCode::Char('j') => key.modifiers == KeyModifiers::CONTROL,
        _ => false,
    }
}

/// What the host loop must do after a mouse event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseOutcome {
    /// Nothing changed on screen.
    Ignored,
    /// Visible state changed; redraw.
    Redraw,
    /// A drag finished. The host reads the highlighted text out of the frame
    /// buffer and puts it on the clipboard — `App` performs no I/O and cannot
    /// see the rendered frame, so it can only ask.
    CopySelection,
}

impl App {
    /// Handles a mouse event, reporting what the host must do next.
    ///
    /// Smith owns pointer selection here because enabling wheel reporting takes
    /// native terminal selection away; see [`crate::selection`]. Only the left
    /// button and the wheel are consumed.
    pub fn on_mouse(&mut self, mouse: MouseEvent) -> MouseOutcome {
        // Selection is screen-space, so it stays available under the palette
        // (which draws inline) but not under a modal that owns the surface.
        let selectable = matches!(self.overlay, None | Some(Overlay::Palette { .. }));
        let scrollable = selectable || matches!(self.overlay, Some(Overlay::Approval { .. }));
        match mouse.kind {
            MouseEventKind::ScrollUp if scrollable => {
                // Scrolling slides the text under a highlight that addresses
                // fixed cells, so the selection cannot survive it.
                self.selection = None;
                self.scroll_up(MOUSE_SCROLL_LINES);
                MouseOutcome::Redraw
            }
            MouseEventKind::ScrollDown if scrollable => {
                self.selection = None;
                self.scroll_down(MOUSE_SCROLL_LINES);
                MouseOutcome::Redraw
            }
            MouseEventKind::Down(MouseButton::Left) => {
                // A press always clears the previous highlight, so a bare click
                // is how the user dismisses one.
                self.selection = Some(Selection::begin(mouse.column, mouse.row));
                MouseOutcome::Redraw
            }
            MouseEventKind::Drag(MouseButton::Left) => match &mut self.selection {
                Some(selection) if selection.dragging() => {
                    selection.drag_to(mouse.column, mouse.row);
                    MouseOutcome::Redraw
                }
                // A drag whose press we never saw (the button went down before
                // Smith owned the mouse) has no anchor to grow from.
                _ => MouseOutcome::Ignored,
            },
            MouseEventKind::Up(MouseButton::Left) => match &mut self.selection {
                Some(selection) if selection.dragging() => {
                    // The release position is authoritative, not just the last
                    // drag report: a quick flick can land `Up` well past the
                    // final `Drag` the terminal bothered to send, and reading
                    // only the drags would copy short — or, with none sent at
                    // all, copy nothing.
                    selection.drag_to(mouse.column, mouse.row);
                    selection.finish();
                    if selection.is_empty() {
                        // A click that never moved: dismiss, do not copy.
                        self.selection = None;
                        MouseOutcome::Redraw
                    } else {
                        MouseOutcome::CopySelection
                    }
                }
                _ => MouseOutcome::Ignored,
            },
            _ => MouseOutcome::Ignored,
        }
    }

    /// Handles a key press, returning an action for the host loop.
    pub fn on_key(&mut self, key: KeyEvent) -> Option<Action> {
        let action = self.reduce_key(key);
        if !matches!(action, Some(Action::Quit | Action::Reconfigure(_))) {
            self.present_next_prompt();
        }
        action
    }

    pub(super) fn reduce_key(&mut self, key: KeyEvent) -> Option<Action> {
        // Terminals that report both press and release would otherwise act on
        // every keystroke twice.
        if key.kind == KeyEventKind::Release {
            return None;
        }
        self.clear_feedback();

        let closing_shortcuts = matches!(self.overlay, Some(Overlay::Shortcuts));
        if closing_shortcuts {
            if key.modifiers.is_empty()
                && matches!(
                    key.code,
                    KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown
                )
            {
                self.last_ctrl_c = None;
                self.selection = None;
                let offset = self.shortcuts_scroll;
                self.shortcuts_scroll = match key.code {
                    KeyCode::Up => offset.saturating_sub(1),
                    KeyCode::Down => offset.saturating_add(1),
                    KeyCode::PageUp => offset.saturating_sub(self.shortcuts_page),
                    _ => offset.saturating_add(self.shortcuts_page),
                }
                .min(self.shortcuts_limit);
                return None;
            }
            self.overlay = None;
            if key.code == KeyCode::Esc {
                self.last_ctrl_c = None;
                return None;
            }
            // All other closing keys keep their normal meaning, including
            // Ctrl+C, Tab, and a literal second question mark.
        }

        let ignore_prompt_key = matches!(
            self.overlay,
            Some(Overlay::Approval { .. } | Overlay::Confirm(_) | Overlay::Questionnaire { .. })
        ) && self.prompt_input_guard.ignore_key();

        // Ctrl+C is checked before overlays: two consecutive presses must
        // always be able to leave, even while a prompt owns input.
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return self.on_ctrl_c();
        }
        self.last_ctrl_c = None;
        if key.code == KeyCode::Char('o') && key.modifiers == KeyModifiers::CONTROL {
            self.toggle_work_details();
            return None;
        }
        if key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('l') | KeyCode::End)
            && matches!(
                self.overlay,
                None | Some(Overlay::Palette { .. } | Overlay::Approval { .. })
            )
        {
            self.selection = None;
            self.follow_newest();
            return None;
        }
        // Navigation never resolves a prompt. It remains available during the
        // quiet window, after the guard has seen and accounted for the key.
        if matches!(self.overlay, Some(Overlay::Approval { .. })) {
            match key.code {
                KeyCode::PageUp => self.scroll_up(10),
                KeyCode::PageDown => self.scroll_down(10),
                // Up/Down choose; Shift moves through the evidence instead.
                KeyCode::Up if key.modifiers.contains(KeyModifiers::SHIFT) => {
                    self.approval_scroll = self.approval_scroll.saturating_sub(1);
                }
                KeyCode::Down if key.modifiers.contains(KeyModifiers::SHIFT) => {
                    self.approval_scroll = self
                        .approval_scroll
                        .saturating_add(1)
                        .min(self.approval_scroll_limit);
                }
                KeyCode::Home | KeyCode::End => {
                    self.selection = None;
                    return self.on_scroll_key(key);
                }
                KeyCode::Up => self.approval_choice = self.approval_choice.saturating_sub(1),
                KeyCode::Down => self.approval_choice = (self.approval_choice + 1).min(2),
                _ => {
                    if ignore_prompt_key {
                        return None;
                    }
                    return self.on_approval_key(key);
                }
            }
            self.selection = None;
            return None;
        }
        if matches!(self.overlay, Some(Overlay::Confirm(_))) {
            return self.on_confirm_key(key, ignore_prompt_key);
        }
        if ignore_prompt_key {
            return None;
        }

        match &self.overlay {
            Some(Overlay::Approval { .. }) => return self.on_approval_key(key),
            Some(Overlay::Questionnaire { .. }) => return self.on_questionnaire_key(key),
            Some(Overlay::Palette { .. }) => return self.on_palette_key(key),
            Some(Overlay::ResourcePicker { .. }) => {
                return self.on_resource_picker_key(key);
            }
            Some(Overlay::HistorySearch { .. }) => return self.on_history_search_key(key),
            Some(Overlay::Confirm(_)) => unreachable!("confirmations are handled above"),
            Some(Overlay::Shortcuts) | None => {}
        }

        match (key.code, key.modifiers) {
            (KeyCode::Tab, _) if self.is_busy() && !self.composer.is_blank() => {
                self.queue_current_ordinary_submission()
            }
            // At the empty idle point of action, Tab cycles only the
            // configured main-agent profiles. Overlay-specific Tab behavior was
            // handled above and a non-empty draft is never changed.
            (KeyCode::Tab, _) if !self.is_busy() && self.composer.is_empty() => {
                self.cycle_agent_profile(false)
            }
            (KeyCode::BackTab, _) if !self.is_busy() && self.composer.is_empty() => {
                self.cycle_agent_profile(true)
            }
            (KeyCode::Tab | KeyCode::BackTab, _) => None,
            (KeyCode::Char('p'), KeyModifiers::CONTROL) => {
                let original = self.composer.text().to_owned();
                if !self.composer.text().starts_with('/') {
                    self.composer.replace("/");
                }
                self.open_overlay(Overlay::Palette {
                    selected: 0,
                    error: None,
                    restore_on_escape: Some(original),
                });
                None
            }
            (KeyCode::Char('r'), KeyModifiers::CONTROL) => {
                self.open_history_search();
                None
            }
            // The host decides whether a foreground shell call exists to
            // adopt; the app has no runtime visibility to gate this itself,
            // and always emitting the action keeps the mapping trivial and
            // testable without a live host.
            (KeyCode::Char('b'), KeyModifiers::CONTROL) => Some(Action::BackgroundShell),
            (KeyCode::Char('?'), modifiers)
                if !closing_shortcuts
                    && self.composer.is_empty()
                    && (modifiers == KeyModifiers::NONE || modifiers == KeyModifiers::SHIFT) =>
            {
                self.selection = None;
                self.open_overlay(Overlay::Shortcuts);
                None
            }
            (KeyCode::Esc, _) => self.on_escape(),
            (KeyCode::PageUp, _) => {
                self.scroll_up(10);
                None
            }
            (KeyCode::PageDown, _) => {
                self.scroll_down(10);
                None
            }
            (KeyCode::Up, modifiers) if modifiers.contains(KeyModifiers::ALT) => {
                self.edit_newest_queued_submission();
                None
            }
            // Draft lines own the arrows until their edge. Beyond that, keep
            // the existing history and delegated-agent navigation order.
            (KeyCode::Up, _) => {
                let ranges = self
                    .composer
                    .registered_ranges(self.attachment_placeholders());
                if !self.composer.move_up_over(&ranges) && !self.inspect_previous_child() {
                    self.composer.recall_previous();
                }
                None
            }
            (KeyCode::Down, _) => {
                let ranges = self
                    .composer
                    .registered_ranges(self.attachment_placeholders());
                if !self.composer.move_down_over(&ranges) && !self.composer.recall_next() {
                    self.inspect_next_child();
                }
                None
            }
            (KeyCode::Home | KeyCode::End, _) if self.composer.is_empty() => {
                self.on_scroll_key(key)
            }
            _ => self.on_composer_key(key),
        }
    }

    pub(super) fn on_confirm_key(&mut self, key: KeyEvent, ignore_key: bool) -> Option<Action> {
        let Some(Overlay::Confirm(dialog)) = &mut self.overlay else {
            return None;
        };
        match key.code {
            KeyCode::Up if key.modifiers.contains(KeyModifiers::SHIFT) => {
                dialog.scroll = dialog.scroll.saturating_sub(1);
            }
            KeyCode::Down if key.modifiers.contains(KeyModifiers::SHIFT) => {
                dialog.scroll = dialog.scroll.saturating_add(1).min(dialog.scroll_limit);
            }
            KeyCode::Up => {
                dialog.choice = if dialog.extra.is_some() {
                    dialog.choice.saturating_sub(1)
                } else {
                    0
                }
            }
            KeyCode::Down => {
                dialog.choice = if dialog.extra.is_some() {
                    (dialog.choice + 1).min(2)
                } else {
                    1
                }
            }
            KeyCode::PageUp => dialog.scroll = dialog.scroll.saturating_sub(10),
            KeyCode::PageDown => {
                dialog.scroll = dialog.scroll.saturating_add(10).min(dialog.scroll_limit)
            }
            _ => {
                if ignore_key {
                    return None;
                }
                if dialog.extra.is_some()
                    && let KeyCode::Char(digit @ '1'..='3') = key.code
                {
                    dialog.choice = digit.to_digit(10)? as usize - 1;
                    return None;
                }
                if dialog.extra.is_some() && key.code == KeyCode::Enter && dialog.choice == 2 {
                    let Some(Overlay::Confirm(mut dialog)) = self.overlay.take() else {
                        return None;
                    };
                    let (_, outcome) = dialog.extra.take()?;
                    return match *outcome {
                        ConfirmOutcome::Action(action) => Some(action),
                        _ => None,
                    };
                }
                let (accept, offered) = match key.code {
                    KeyCode::Enter => (dialog.choice == 0, (dialog.choice == 0).then_some(0)),
                    KeyCode::Char('y') => (true, Some(0)),
                    KeyCode::Char('n') | KeyCode::Esc => (false, None),
                    KeyCode::Char('1') if dialog.rotation.is_none() => (true, Some(0)),
                    KeyCode::Char('2') if dialog.rotation.is_none() => (false, None),
                    // Retain the account numbers already printed by rotation.
                    KeyCode::Char(digit @ '1'..='9') if dialog.rotation.is_some() => {
                        let position = digit.to_digit(10)? as usize - 1;
                        let index = dialog
                            .rotation
                            .as_ref()?
                            .request()
                            .eligible
                            .iter()
                            .position(|member| member.position == position)?;
                        (true, Some(index))
                    }
                    _ => return None,
                };
                let Some(Overlay::Confirm(dialog)) = self.overlay.take() else {
                    return None;
                };
                let outcome = if accept {
                    *dialog.accept
                } else {
                    *dialog.cancel
                };
                return match outcome {
                    ConfirmOutcome::Action(action) => {
                        match &action {
                            Action::StartAgent { .. }
                            | Action::FollowUpAgent { .. }
                            | Action::ResumeAgent { .. } => {
                                self.composer.clear();
                            }
                            _ => {}
                        }
                        Some(action)
                    }
                    ConfirmOutcome::Dismiss => None,
                    ConfirmOutcome::SwitchAccount | ConfirmOutcome::StayAccount => {
                        if let Some(prompt) = dialog.rotation {
                            self.answer_rotation(*prompt, if accept { offered } else { None });
                        }
                        None
                    }
                };
            }
        }
        self.selection = None;
        None
    }

    /// Consumes the owned responder and records the account decision.
    fn answer_rotation(
        &mut self,
        prompt: smith_host::rotation::RotationPrompt,
        offered: Option<usize>,
    ) {
        let request = prompt.request().clone();
        let outgoing = request.outgoing.label.clone();
        match offered.and_then(|index| request.eligible.get(index)) {
            Some(member) => {
                let notice = crate::accounts::switch_notice(&outgoing, &member.label, false);
                prompt.switch_to(member.position);
                self.transcript.push_notice(NoticeKind::Account, &notice);
            }
            None => {
                let notice = crate::accounts::declined_notice(
                    &outgoing,
                    request.outgoing_resets_at_ms,
                    crate::accounts::now_ms(),
                );
                prompt.decline();
                self.transcript.push_notice(NoticeKind::Account, &notice);
            }
        }
    }

    /// Honor double Ctrl+C behind a size warning without changing drafts or prompts.
    pub fn on_hidden_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            if self.ctrl_c_exit_hint_active() {
                self.request_exit();
            } else {
                self.last_ctrl_c = Some(Instant::now());
            }
        } else {
            self.last_ctrl_c = None;
        }
    }

    pub(super) fn on_ctrl_c(&mut self) -> Option<Action> {
        let now = Instant::now();
        let second_press = self
            .last_ctrl_c
            .is_some_and(|previous| now.duration_since(previous) < FORCE_QUIT_WINDOW);

        if second_press {
            return self.request_exit();
        }

        self.last_ctrl_c = Some(now);
        if matches!(
            self.overlay,
            Some(
                Overlay::Palette { .. }
                    | Overlay::ResourcePicker { .. }
                    | Overlay::HistorySearch { .. }
            )
        ) {
            match self.overlay.take() {
                Some(Overlay::Palette {
                    restore_on_escape: Some(original),
                    ..
                })
                | Some(Overlay::ResourcePicker {
                    restore_on_escape: original,
                    ..
                })
                | Some(Overlay::HistorySearch { original, .. }) => self.composer.replace(original),
                _ => {}
            }
        }
        self.composer.stash_for_recall();
        None
    }

    pub(super) fn open_history_search(&mut self) {
        self.open_overlay(Overlay::HistorySearch {
            original: self.composer.text().to_owned(),
            query: LineInput::default(),
            selected: None,
            matched: None,
        });
    }

    pub(super) fn on_history_search_key(&mut self, key: KeyEvent) -> Option<Action> {
        match (key.code, key.modifiers) {
            (KeyCode::Esc, _) => {
                if let Some(Overlay::HistorySearch { original, .. }) = self.overlay.take() {
                    self.composer.replace(original);
                }
            }
            (KeyCode::Enter, _) => {
                let matched = match &self.overlay {
                    Some(Overlay::HistorySearch { matched, .. }) => matched.clone(),
                    _ => None,
                };
                if let Some(matched) = matched {
                    self.overlay = None;
                    self.composer.replace(matched);
                }
            }
            (KeyCode::Char('r'), KeyModifiers::CONTROL) => {
                self.refresh_history_search(true);
            }
            _ => {
                if let Some(Overlay::HistorySearch { query, .. }) = &mut self.overlay {
                    query.on_key(key);
                }
                self.refresh_history_search(false);
            }
        }
        None
    }

    pub(super) fn refresh_history_search(&mut self, cycle: bool) {
        let (query, after) = match &self.overlay {
            Some(Overlay::HistorySearch {
                query, selected, ..
            }) => (query.clone(), cycle.then_some(*selected).flatten()),
            _ => return,
        };
        let found = self.composer.search_history(query.text(), after);
        if let Some(Overlay::HistorySearch {
            selected, matched, ..
        }) = &mut self.overlay
        {
            (*selected, *matched) =
                found.map_or((None, None), |(index, entry)| (Some(index), Some(entry)));
        }
    }

    /// Captures live work and cancels prompts before leaving the terminal.
    pub fn request_exit(&mut self) -> Option<Action> {
        self.stopped_work = self.live_work_summary();
        self.cancel_pending_prompts();
        self.should_quit = true;
        Some(Action::Quit)
    }

    fn live_work_summary(&self) -> Option<String> {
        let mut work = Vec::new();
        if self.is_busy() {
            work.push("the running turn".to_owned());
        }
        for (count, label) in [
            (self.pending_approval_count(), "approval"),
            (self.pending_questionnaire_count(), "questionnaire"),
        ] {
            if count > 0 {
                work.push(format!(
                    "{count} {label}{}",
                    if count == 1 { "" } else { "s" }
                ));
            }
        }
        work.extend(
            self.running_tasks
                .iter()
                .map(|task| format!("background task {}", task.task_id)),
        );
        work.extend(
            self.children
                .iter()
                .filter(|(_, child)| child.is_live())
                .map(|(id, _)| format!("child {id}")),
        );
        (!work.is_empty()).then(|| work.join(", "))
    }

    pub(super) fn cancel_pending_prompts(&mut self) {
        if self.overlay.as_ref().is_some_and(Overlay::is_prompt) {
            match self.overlay.take() {
                Some(Overlay::Approval { prompt, .. }) => prompt.cancel(),
                Some(Overlay::Questionnaire { state }) => {
                    self.resolve_questionnaire(state, QuestionnaireResolution::Cancelled);
                }
                Some(Overlay::Confirm(_)) => {}
                _ => unreachable!("only prompts are cancelled"),
            }
        }
        while let Some(prompt) = self.pending_prompts.pop_front() {
            match prompt {
                PendingPrompt::Approval(prompt, _) => prompt.cancel(),
                PendingPrompt::Questionnaire(state) => {
                    self.resolve_questionnaire(state, QuestionnaireResolution::Cancelled);
                }
                PendingPrompt::Confirm(_) => {}
            }
        }
    }

    pub(super) fn on_escape(&mut self) -> Option<Action> {
        // Leaving a read-only view is the cheapest thing Esc can mean, so it
        // goes first: a user reading a child's log must not interrupt the root
        // turn by pressing Esc to get back.
        if self.leave_child_inspection() {
            return None;
        }
        if self.is_busy() {
            self.pending_input.interrupt_for_steer = !self.pending_input.accepted_steers.is_empty();
            self.status.activity = Activity::Interrupting;
            return Some(Action::Interrupt);
        }
        if !self.composer.is_empty() {
            self.composer.clear();
        }
        None
    }

    pub(super) fn on_approval_key(&mut self, key: KeyEvent) -> Option<Action> {
        // The prompt input guard has already swallowed a stray Enter arriving
        // from the composer, so Enter here answers the highlighted row.
        let choice = match key.code {
            KeyCode::Enter => self.approval_choice,
            KeyCode::Char('1' | 'y') => 0,
            KeyCode::Char('2' | 'a') => 1,
            KeyCode::Char('3' | 'n') | KeyCode::Esc => 2,
            _ => return None,
        };
        match choice {
            0 => self.answer_approval(Some(PromptScope::Once)),
            1 => self.answer_approval(Some(PromptScope::Session)),
            _ => self.answer_approval(None),
        }
        None
    }

    pub(super) fn on_questionnaire_key(&mut self, key: KeyEvent) -> Option<Action> {
        let resolution = match &mut self.overlay {
            Some(Overlay::Questionnaire { state }) => state.on_key(key),
            _ => None,
        };
        if let Some(resolution) = resolution
            && let Some(Overlay::Questionnaire { state }) = self.overlay.take()
        {
            let discussion = match &resolution {
                QuestionnaireResolution::Discuss(text) => Some(text.clone()),
                _ => None,
            };
            self.resolve_questionnaire(state, resolution);
            self.present_next_prompt();
            if let Some(text) = discussion {
                let prompt =
                    format!("Before choosing an answer, I want to discuss your question: {text}");
                let target = if self.is_busy() {
                    SubmissionTarget::Steer {
                        expected_turn: self.live_turn.active_turn.clone(),
                    }
                } else {
                    SubmissionTarget::WholeTurn
                };
                return Some(Action::Submit {
                    submission: PreparedSubmission::from_file_command(text, prompt),
                    target,
                });
            }
        }
        None
    }

    pub(super) fn on_palette_key(&mut self, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Esc => {
                if let Some(Overlay::Palette {
                    restore_on_escape, ..
                }) = self.overlay.take()
                    && let Some(original) = restore_on_escape
                {
                    self.composer.replace(original);
                }
                None
            }
            KeyCode::Backspace => {
                self.composer_backspace_over_attachment();
                self.refresh_palette_after_edit();
                None
            }
            KeyCode::Tab | KeyCode::Down => {
                let count =
                    commands::matches_with(self.composer.text(), &self.command_catalog).len();
                if count > 0
                    && let Some(Overlay::Palette { selected, .. }) = &mut self.overlay
                {
                    // Tab completes the highlighted entry — the same one Enter
                    // acts on — while Down only moves the highlight.
                    if key.code == KeyCode::Tab {
                        let command =
                            commands::matches_with(self.composer.text(), &self.command_catalog)
                                [*selected % count];
                        self.composer.replace(commands::completion_with(command));
                        self.overlay = None;
                    } else {
                        *selected = (*selected + 1) % count;
                    }
                }
                None
            }
            KeyCode::BackTab | KeyCode::Up => {
                let matches = commands::matches_with(self.composer.text(), &self.command_catalog);
                if !matches.is_empty()
                    && let Some(Overlay::Palette { selected, .. }) = &mut self.overlay
                {
                    *selected = selected.checked_sub(1).unwrap_or(matches.len() - 1);
                }
                None
            }
            // A newline key edits a slash draft as it edits any other draft;
            // only a plain Enter runs the command.
            KeyCode::Enter if inserts_newline(key) => {
                let action = self.on_composer_key(key);
                self.refresh_palette_after_edit();
                action
            }
            KeyCode::Enter => {
                if self.composer.text().starts_with("//") {
                    self.overlay = None;
                    return self.on_composer_key(key);
                }
                let matches = commands::matches_with(self.composer.text(), &self.command_catalog);
                let selected = match &self.overlay {
                    Some(Overlay::Palette { selected, .. }) => *selected,
                    _ => return None,
                };
                let input = self.composer.text().to_owned();
                match commands::parse_with(&input, &self.command_catalog) {
                    Ok(command) => self.dispatch_parsed_input(command),
                    Err(message)
                        if !commands::has_exact_name_with(&input, &self.command_catalog) =>
                    {
                        let Some(command) = matches.get(selected).copied() else {
                            if let Some(Overlay::Palette { error, .. }) = &mut self.overlay {
                                *error = Some(message);
                            }
                            return None;
                        };
                        let completed = commands::completion_with(command);
                        match commands::parse_with(&completed, &self.command_catalog) {
                            Ok(command) => {
                                // Tab's argument separator does not belong in accepted history.
                                let completed = completed.trim_end().to_owned();
                                // Dispatch the selected command as the text
                                // the user chose, so accepted history records
                                // `/status` or `/effort`, rather than the
                                // search query. If an idle guard or a direct
                                // resource validation rejects it, restore the
                                // original query so the draft remains intact.
                                let original = input.clone();
                                self.composer.replace(completed.clone());
                                let action = self.dispatch_parsed_input(command);
                                if self.composer.text() == completed {
                                    self.composer.replace(original);
                                } else if let Some(Overlay::ResourcePicker {
                                    restore_on_escape,
                                    ..
                                }) = &mut self.overlay
                                {
                                    *restore_on_escape = original;
                                }
                                action
                            }
                            Err(completion_error) => {
                                if let Some(Overlay::Palette { error, .. }) = &mut self.overlay {
                                    *error = Some(completion_error);
                                }
                                None
                            }
                        }
                    }
                    Err(message) => {
                        if let Some(Overlay::Palette { error, .. }) = &mut self.overlay {
                            *error = Some(message);
                        }
                        None
                    }
                }
            }
            KeyCode::Char(character)
                if !key.modifiers.intersects(
                    KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                ) =>
            {
                self.composer.insert(character);
                self.refresh_palette_after_edit();
                None
            }
            _ => {
                let action = self.on_composer_key(key);
                self.refresh_palette_after_edit();
                action
            }
        }
    }

    fn refresh_palette_after_edit(&mut self) {
        if !self.composer.text().starts_with('/') {
            self.overlay = None;
        } else if let Some(Overlay::Palette {
            selected, error, ..
        }) = &mut self.overlay
        {
            *selected = 0;
            *error = None;
        }
    }

    pub(super) fn on_composer_key(&mut self, key: KeyEvent) -> Option<Action> {
        let ranges = self
            .composer
            .registered_ranges(self.attachment_placeholders());
        if let Some(edit) = line_edit(key).filter(|edit| !matches!(edit, LineEdit::Insert(_))) {
            match key.code {
                KeyCode::Home => self.composer.move_to_start(),
                KeyCode::End => self.composer.move_to_end(),
                _ => self.composer.edit_line(edit, &ranges),
            }
            return None;
        }
        match (key.code, key.modifiers) {
            _ if inserts_newline(key) => {
                self.composer.insert('\n');
                None
            }
            (KeyCode::Enter, _) => {
                if self.composer.cursor() > 0
                    && self.composer.text().chars().nth(self.composer.cursor() - 1) == Some('\\')
                {
                    self.composer.backspace();
                    self.composer.insert('\n');
                    return None;
                }
                if self.composer.is_blank() {
                    return None;
                }
                let text = self.composer.text().trim().to_owned();
                // While a child is inspected, an ordinary submission addresses
                // that child: the user is reading its log, and sending the
                // root a message from there would answer the wrong agent. A
                // local command, a shell shortcut, and an explicit `@` target
                // still mean exactly what they say.
                let text = match &self.inspected_child {
                    Some(child)
                        if !text.starts_with('/')
                            && !text.starts_with('!')
                            && !text.starts_with('@') =>
                    {
                        format!("@{child} {text}")
                    }
                    _ => text,
                };
                match self.prepare_ordinary_submission(&text) {
                    Ok(Some(submission)) => {
                        return Some(self.submit_prepared(submission));
                    }
                    Ok(None) => {}
                    Err(error) => {
                        self.transcript.push_error(error);
                        return None;
                    }
                }
                // One leading marker is an explicit local prepared shell
                // action. Keep the draft on validation failure so no command
                // disappears before it has been accepted.
                if let Some(command) = text.strip_prefix('!') {
                    let command = command.trim();
                    if command.is_empty() {
                        self.transcript
                            .push_error("a shell shortcut requires a command after `!`");
                        return None;
                    }
                    let command = command.to_owned();
                    self.composer.record_current();
                    self.composer.clear();
                    self.transcript.push_shell_shortcut(&command);
                    self.follow_newest();
                    return Some(Action::RunShell {
                        command: self.expand_pasted(&command),
                    });
                }
                // `/…` is a local command and never reaches the provider.
                if text.starts_with('/') {
                    self.follow_newest();
                    return match commands::parse_with(self.composer.text(), &self.command_catalog) {
                        Ok(command) => self.dispatch_parsed_input(command),
                        Err(error) => {
                            self.transcript.push_error(error);
                            None
                        }
                    };
                }
                let files = self
                    .resources
                    .files
                    .iter()
                    .filter_map(|entry| entry.id.strip_prefix("file:"))
                    .map(str::to_owned)
                    .collect();
                let agents = self
                    .resources
                    .child_agents
                    .iter()
                    .filter(|entry| entry.disabled_reason.is_none())
                    .filter_map(|entry| entry.id.strip_prefix("agent:"))
                    .map(str::to_owned)
                    .chain(self.children.keys().cloned())
                    .collect();
                let parsed = match parse_references(&text, &files, &agents) {
                    Ok(parsed) => parsed,
                    Err(error) => {
                        self.transcript.push_error(error);
                        return None;
                    }
                };
                let attached_files = parsed
                    .references
                    .iter()
                    .filter_map(|reference| match reference {
                        ComposerReference::File(path) => Some(path.clone()),
                        ComposerReference::Agent(_) => None,
                    })
                    .collect::<Vec<_>>();
                let referenced_agents = parsed
                    .references
                    .iter()
                    .filter_map(|reference| match reference {
                        ComposerReference::Agent(agent) => Some(agent.clone()),
                        ComposerReference::File(_) => None,
                    })
                    .collect::<Vec<_>>();
                if let Some(agent) = referenced_agents.first() {
                    let trimmed = parsed.text.trim_start();
                    let plain = format!("@{agent}");
                    let typed = format!("@agent:{agent}");
                    let task = trimmed
                        .strip_prefix(&typed)
                        .or_else(|| trimmed.strip_prefix(&plain));
                    let Some(task) = task else {
                        self.transcript.push_error(
                            "a child-enabled profile or existing child must be the first token, for example `@review inspect the diff` or `@child-1 check that edge case`",
                        );
                        return None;
                    };
                    if referenced_agents.len() != 1 || !attached_files.is_empty() {
                        self.transcript.push_error(
                            "one explicit child profile must be submitted without file attachments",
                        );
                        return None;
                    }
                    let task = task.trim();
                    if task.is_empty() {
                        self.transcript.push_error(format!(
                            "`@{agent}` requires a bounded task after the child identity"
                        ));
                        return None;
                    }
                    if let Some(existing) = self.children.get(agent).cloned() {
                        if !existing.state.accepts_follow_up() {
                            // The error goes to the root transcript, which the
                            // inspector is covering, so it also has to be
                            // visible where the user typed: the panel row and
                            // the child's own view carry the same state.
                            self.transcript.push_error(format!(
                                "`{agent}` is {}; it cannot accept a follow-up{}",
                                existing.state.label(),
                                if existing.state.is_resumable() {
                                    ", and `/agent resume <id>` continues its exact checkpoint"
                                } else {
                                    ""
                                }
                            ));
                            self.push_child_error(
                                agent,
                                format!("follow-up refused while {}", existing.state.label()),
                            );
                            return None;
                        }
                        let model = match &self.status.provider {
                            Some(provider) => format!("{provider}/{}", self.status.model),
                            None => self.status.model.clone(),
                        };
                        self.composer.record_current();
                        let operation = if existing.state.is_running() {
                            "message the running task; start a new follow-up turn if it finishes first"
                        } else {
                            "new follow-up turn"
                        };
                        let content = format!(
                            "child: {agent}\noperation: {operation}\ncontinuity: reuse prior child history and cumulative limits\nprovider/model: {model}\nprovider spend: yes\ncheckpoint replay: no"
                        );
                        self.confirm_child(
                            "existing child follow-up",
                            "send follow-up and spend provider tokens",
                            "y send follow-up · n/esc cancel",
                            content,
                            Action::FollowUpAgent {
                                child_id: agent.clone(),
                                task: self.expand_pasted(task),
                            },
                        );
                        return None;
                    }
                    let profile_detail = self
                        .resources
                        .child_agents
                        .iter()
                        .find(|entry| entry.id.strip_prefix("agent:") == Some(agent.as_str()))
                        .map_or("read-only child profile", |entry| entry.detail.as_str());
                    self.composer.record_current();
                    let content = format!(
                        "profile: {agent}\nconfiguration: {profile_detail}\nworkspace: read-only\nturn limit: 1\nprovider spend: yes\nresult: bounded child summary"
                    );
                    self.confirm_child(
                        "read-only child agent",
                        "start child and spend provider tokens",
                        "y start read-only child · n/esc cancel",
                        content,
                        Action::StartAgent {
                            preset: agent.clone(),
                            task: self.expand_pasted(task),
                        },
                    );
                    return None;
                }
                unreachable!("ordinary input without a child reference was prepared above")
            }
            (KeyCode::Char(ch), m) if m == KeyModifiers::NONE || m == KeyModifiers::SHIFT => {
                if ch == '@' && self.composer_at_token_boundary() {
                    let restore = self.composer.text().to_owned();
                    self.open_target_picker(ResourceTarget::Reference, restore);
                    return None;
                }
                self.composer.insert(ch);
                if self.composer.text().starts_with('/') {
                    self.open_overlay(Overlay::Palette {
                        selected: 0,
                        error: None,
                        restore_on_escape: None,
                    });
                }
                None
            }
            _ => None,
        }
    }

    pub(super) fn composer_at_token_boundary(&self) -> bool {
        let cursor = self.composer.cursor();
        cursor == 0
            || self
                .composer
                .text()
                .chars()
                .nth(cursor.saturating_sub(1))
                .is_some_and(|character| {
                    character.is_whitespace()
                        || matches!(character, '(' | '[' | '{' | ',' | ';' | ':')
                })
    }

    pub(super) fn accept_composer_input(&mut self) {
        self.composer.record_current();
        self.composer.clear();
    }

    pub(super) fn on_scroll_key(&mut self, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Home => self.scroll_up(usize::MAX),
            KeyCode::End => self.follow_newest(),
            _ => {}
        }
        None
    }

    /// Scrolls up, which pauses following.
    pub fn scroll_up(&mut self, lines: usize) {
        if lines == 0 {
            return;
        }
        self.scroll_to_block = None;
        if self.scroll_limit == 0 {
            return;
        }
        self.scroll_back = self
            .scroll_back
            .saturating_add(lines)
            .min(self.scroll_limit);
        self.following = self.scroll_back == 0;
    }

    /// Scrolls down, resuming following at the bottom unless reading a result.
    pub fn scroll_down(&mut self, lines: usize) {
        if lines == 0 {
            return;
        }
        self.scroll_to_block = None;
        self.scroll_back = self
            .scroll_back
            .min(self.scroll_limit)
            .saturating_sub(lines);
        if self.scroll_back == 0 && self.result_scroll_revision.is_none() {
            self.following = true;
        }
    }

    /// Jumps to newest output and resumes following.
    pub fn follow_newest(&mut self) {
        self.scroll_to_block = None;
        self.result_scroll_revision = None;
        self.scroll_back = 0;
        self.following = true;
    }

    pub(crate) fn output_after_result(&self) -> bool {
        self.result_scroll_revision
            .is_some_and(|revision| self.transcript.append_revision() != revision)
    }

    /// Synchronizes scroll state with the viewport computed by the renderer.
    ///
    /// Keeping the visible offset stable while paused prevents streaming output
    /// or a resize from pulling the reader toward the newest content.
    #[cfg(test)]
    pub(crate) fn sync_scroll_limit(&mut self, limit: usize) {
        if self.following {
            self.scroll_limit = limit;
            self.scroll_back = 0;
            return;
        }

        let visible_offset = self
            .scroll_limit
            .saturating_sub(self.scroll_back.min(self.scroll_limit));
        self.scroll_limit = limit;
        if limit == 0 && self.result_scroll_revision.is_none() {
            self.follow_newest();
            return;
        }

        self.scroll_back = limit.saturating_sub(visible_offset.min(limit));
        if self.scroll_back == 0 && self.result_scroll_revision.is_none() {
            self.following = true;
        }
    }
}
