//! Composer, pending input, todos, hints, and identity footer.

use std::time::Duration;

use crate::app::{
    App, ChildCounts, ChildSummary, MAX_PENDING_PREVIEW_ENTRIES, Overlay, ProviderPhase,
    RunningTaskSummary,
};
use crate::status::{Activity, Confidence, TokenCount, render_elapsed};
use crate::theme::{Theme, Tone, glyph};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use smith_client::agent_report::turns_label;
use smith_client::status::ModuleStatusSeverity;
use smith_runtime::client::{PlanItemProjection, PlanItemStatus};
use unicode_width::UnicodeWidthStr;

/// Marks a model id as an installed CLI agent rather than a provider model.
///
/// Mirrors `smith_config::cli_agents::CLI_MODEL_PREFIX`; rendering reads the
/// id it is handed rather than resolving configuration to recognize one.
const CLI_MODEL_PREFIX: &str = "cli/";

use super::helpers::*;
use super::layout::*;
use super::reports;
use super::wrap::wrap_line_with_offsets;

pub(super) fn working_rows(app: &App) -> u16 {
    u16::from(app.is_busy())
}

pub(super) fn draw_working(frame: &mut Frame<'_>, area: Rect, app: &App, theme: Theme) {
    frame.render_widget(Paragraph::new(working_line(app, theme, area.width)), area);
}

pub(super) fn working_line(app: &App, theme: Theme, width: u16) -> Line<'static> {
    let retry = app.provider_retry();
    let label = retry
        .map(|retry| match retry.max_attempts {
            Some(max_attempts) => format!("Retrying {}/{max_attempts}", retry.next_attempt),
            None => "Waiting for the connection".to_owned(),
        })
        .unwrap_or_else(|| {
            if app.status.activity == Activity::Interrupting {
                "Interrupting".to_owned()
            } else if app.account_reports.summarizing() {
                "Summarizing earlier work".to_owned()
            } else {
                "Working".to_owned()
            }
        });
    let elapsed = app
        .turn_elapsed()
        .map(render_elapsed)
        .unwrap_or_else(|| "unknown".to_owned());
    let phase = match retry.and_then(|retry| retry.backoff_remaining) {
        Some(remaining) => format!(" · backoff {}", render_retry_backoff(remaining)),
        None if retry.is_some() => app
            .provider_phase()
            .map(|(phase, elapsed)| {
                let marker = match phase {
                    ProviderPhase::Sending => glyph::SENDING,
                    ProviderPhase::Thinking => "thinking",
                    ProviderPhase::Responding => glyph::RECEIVING,
                };
                format!(" · {marker} {}", render_elapsed(elapsed))
            })
            .unwrap_or_default(),
        None => String::new(),
    };
    let output = (app.turn_usage.output.confidence != Confidence::Unknown)
        .then(|| app.turn_usage.output.render());
    let mut extra = match app.live_child_count() {
        0 => String::new(),
        1 => " · 1 agent".to_owned(),
        count => format!(" · {count} agents"),
    };
    if let Some(detail) = app.work_detail_lines().first() {
        extra.push_str(&format!(" · {detail}"));
    }
    let prefix = format!("{} ", theme.spinner(app.tick));
    // Secondary detail yields first. Then shorten units and the key hint,
    // keeping the measured count and retry wording on the same single row.
    let mut body = String::new();
    'fit: for interrupt in ["esc to interrupt", "esc"] {
        for unit in [" tokens", ""] {
            for extra in [extra.as_str(), ""] {
                let flow = output
                    .as_ref()
                    .map(|tokens| format!(" · {} {tokens}{unit}", glyph::RECEIVING))
                    .unwrap_or_default();
                body = format!(
                    "{label}{} ({elapsed}{phase}{flow}{extra} · {interrupt})",
                    glyph::ELIDED
                );
                if prefix.width() + body.width() <= usize::from(width) {
                    break 'fit;
                }
            }
        }
    }
    if prefix.width() + body.width() > usize::from(width) {
        body = body.replace(" · ", "·");
    }
    if prefix.width() + body.width() > usize::from(width) {
        let suffix = "·esc)";
        body = format!(
            "{}{suffix}",
            clip_line(
                body.trim_end_matches(suffix).to_owned(),
                usize::from(width).saturating_sub(prefix.width() + suffix.width())
            ),
        );
    }
    Line::from(vec![
        Span::styled(prefix, theme.style(Tone::Dim)),
        Span::styled(body, theme.style(Tone::Dim)),
    ])
}

fn render_retry_backoff(remaining: Duration) -> String {
    let millis = remaining.as_millis();
    if millis < 1_000 {
        "<1s".to_owned()
    } else {
        format!("{}s", millis.saturating_add(999) / 1_000)
    }
}

pub(super) fn draw_composer(frame: &mut Frame<'_>, area: Rect, app: &App, theme: Theme) {
    let rule = Line::from(Span::styled(
        "─".repeat(usize::from(area.width)),
        theme.style(Tone::Dim),
    ));
    frame.render_widget(
        Paragraph::new(rule.clone()),
        Rect::new(area.x, area.y, area.width, 1),
    );
    frame.render_widget(
        Paragraph::new(rule),
        Rect::new(area.x, area.bottom().saturating_sub(1), area.width, 1),
    );
    let input_area = Rect::new(
        area.x,
        area.y.saturating_add(1),
        area.width,
        area.height.saturating_sub(2),
    );
    let (mut rows, cursor) = composer_content(app, theme, input_area.width);
    // A draft taller than the composer scrolls just far enough to keep the
    // cursor row in view, so typing past the last row stays visible.
    let offset = cursor.map_or(0, |(_, row)| {
        (row + 1).saturating_sub(usize::from(input_area.height))
    });
    rows.drain(..offset.min(rows.len()));

    frame.render_widget(Paragraph::new(rows), input_area);

    if app.overlay.is_none() || matches!(app.overlay, Some(Overlay::Palette { .. })) {
        // Saturating: a composer squeezed to no rows scrolls past the cursor.
        let (column, row) = cursor.map_or((MARKER_WIDTH, 0), |(column, row)| {
            (column, row.saturating_sub(offset))
        });
        let x = input_area.x + u16::try_from(column).unwrap_or(0);
        let y = input_area.y + u16::try_from(row).unwrap_or(0);
        if x < input_area.right() && y < input_area.bottom() {
            frame.set_cursor_position((x, y));
        }
    }
}

/// Columns the prompt marker and its trailing space take ahead of typed text.
const MARKER_WIDTH: usize = 2;

/// Shared wrapping and cursor mapping for both drawing and the height budget.
pub(super) fn composer_content(
    app: &App,
    theme: Theme,
    width: u16,
) -> (Vec<Line<'static>>, Option<(usize, usize)>) {
    let empty = app.composer.text().is_empty();
    // Each typed line is wrapped on its own so the cursor can be followed
    // through the wrap: the rows one line produces, and the column each row
    // starts at, are exactly what turns a position in the text into a cell.
    let (cursor_line, cursor_column) = app.composer.visible_cursor_position();
    let mut rows: Vec<Line<'static>> = Vec::new();
    let mut cursor = None;
    for (index, line) in app.composer.visible_text().split('\n').enumerate() {
        let marker = if index == 0 {
            if app.composer.is_bash_mode() {
                "!"
            } else {
                glyph::INPUT
            }
        } else {
            " "
        };
        let mut spans = vec![Span::styled(
            format!("{marker} "),
            theme.style(Tone::Default).add_modifier(Modifier::BOLD),
        )];
        if empty && index == 0 {
            spans.push(Span::styled(
                "Ask Smith to do anything",
                theme.style(Tone::Dim),
            ));
        } else {
            spans.extend(paste_placeholder_spans(line, app, theme));
        }
        let (mut wrapped, offsets) = wrap_line_with_offsets(&Line::from(spans), width);
        if index == cursor_line {
            // The marker column is part of the drawn line, so the cursor is
            // measured from the same left edge the wrap was.
            let column = if app.composer.is_bash_mode() && app.composer.cursor() == 0 {
                // Left/word movement can reach the stored delimiter. Show
                // that cursor on the prompt, distinct from the text start.
                0
            } else {
                cursor_column.saturating_add(MARKER_WIDTH)
            };
            let row = offsets
                .iter()
                .rposition(|start| *start <= column)
                .unwrap_or(0);
            let column = column.saturating_sub(offsets.get(row).copied().unwrap_or(0));
            if column >= usize::from(width) && row + 1 == wrapped.len() {
                // Leave a cursor cell after text that fills the last row.
                wrapped.push(Line::default());
                cursor = Some((0, rows.len().saturating_add(row + 1)));
            } else {
                cursor = Some((column, rows.len().saturating_add(row)));
            }
        }
        rows.extend(wrapped);
    }

    (rows, cursor)
}

/// The same key rows as `/help`, laid out in the anchored pane.
pub(super) fn shortcuts_lines(width: u16, theme: Theme) -> Vec<Line<'static>> {
    let keys = crate::commands::help_keys();
    let key_width = reports::label_width(keys.iter().map(|key| key.key.as_str()), width);
    let mut lines = reports::text("Shortcuts", width, theme.style(Tone::Heading));
    for key in keys {
        lines.extend(reports::field(
            Line::from(Span::styled(key.key, theme.style(Tone::Dim))),
            &key.description,
            theme.style(Tone::Default),
            key_width,
            width,
        ));
    }
    lines
}

pub(super) fn draw_shortcuts(frame: &mut Frame<'_>, area: Rect, scroll: usize, theme: Theme) {
    let mut lines = shortcuts_lines(area.width, theme);
    let total = lines.len().saturating_sub(1);
    let page = usize::from(area.height.saturating_sub(1));
    if total > page && page > 0 {
        let start = scroll.min(total - page);
        lines[0].push_span(Span::styled(
            format!(" · {}–{} of {total}", start + 1, start + page),
            theme.style(Tone::Dim),
        ));
        lines.drain(1..=start);
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// Splits one composer line so registered paste placeholders render accented,
/// making the collapsed chunk visually distinct from typed text.
pub(super) fn paste_placeholder_spans(line: &str, app: &App, theme: Theme) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut rest = line;
    loop {
        let earliest = app
            .attachment_placeholders()
            .filter_map(|placeholder| {
                rest.find(placeholder)
                    .map(|found| (found, placeholder.len()))
            })
            .min_by_key(|(found, _)| *found);
        match earliest {
            Some((found, length)) => {
                if found > 0 {
                    spans.push(Span::raw(rest[..found].to_owned()));
                }
                spans.push(Span::styled(
                    rest[found..found + length].to_owned(),
                    theme.style(Tone::Accent),
                ));
                rest = &rest[found + length..];
            }
            None => {
                if !rest.is_empty() {
                    spans.push(Span::raw(rest.to_owned()));
                }
                break;
            }
        }
    }
    spans
}

pub(super) fn draw_pending_input(frame: &mut Frame<'_>, area: Rect, app: &App, theme: Theme) {
    let sections = app.pending_input_previews();
    let mut lines = Vec::new();
    for section in &sections {
        let Some(first) = section.entries.first() else {
            continue;
        };
        let preview = first.split_whitespace().collect::<Vec<_>>().join(" ");
        lines.push(Line::from(vec![
            Span::styled(format!("  {}", section.label), theme.style(Tone::Heading)),
            Span::styled(" · process-local · ", theme.style(Tone::Dim)),
            Span::styled(preview, theme.style(Tone::Default)),
        ]));
    }
    for index in 1..MAX_PENDING_PREVIEW_ENTRIES {
        for section in &sections {
            if let Some(entry) = section.entries.get(index) {
                lines.push(Line::from(vec![
                    Span::styled("  › ", theme.style(Tone::Dim)),
                    Span::styled(
                        entry.split_whitespace().collect::<Vec<_>>().join(" "),
                        theme.style(Tone::Default),
                    ),
                ]));
            }
        }
    }
    for section in &sections {
        if section.overflow > 0 {
            lines.push(Line::from(Span::styled(
                format!(
                    "    +{} more {}",
                    section.overflow,
                    section.label.to_lowercase()
                ),
                theme.style(Tone::Dim),
            )));
        }
    }
    lines.truncate(usize::from(area.height));
    // Pending rows are fixed-height composer chrome. They clip horizontally
    // and never wrap into the composer or claim canonical transcript space.
    frame.render_widget(Paragraph::new(lines), area);
}

pub(super) fn draw_todos(frame: &mut Frame<'_>, area: Rect, app: &App, theme: Theme) {
    let Some(items) = app.plan.as_ref().and_then(|plan| plan.items.as_ref()) else {
        return;
    };
    // The pane retires once every item is completed and the turn is no
    // longer running, rather than pinning a finished list until the next
    // turn starts. `desired_todo_rows` in `layout.rs` reaches the same
    // verdict from the same two facts, so the reserved area and what this
    // function draws into it never disagree.
    if !app.is_busy()
        && items
            .iter()
            .all(|item| item.status == PlanItemStatus::Completed)
    {
        return;
    }
    let capacity = usize::from(area.height).saturating_sub(1);
    let open = items
        .iter()
        .filter(|item| item.status != PlanItemStatus::Completed);
    // `PlanItemProjection` carries no completion timestamp, so "most
    // recently completed" is read as the last completed item in authored
    // order — the only ordering the projection actually carries. This walk
    // also counts every completed item, so the collapsed row can report how
    // many sit behind the one it names.
    let mut completed_count = 0usize;
    let mut most_recently_completed = None;
    for item in items {
        if item.status == PlanItemStatus::Completed {
            completed_count += 1;
            most_recently_completed = Some(item);
        }
    }

    let mut lines = vec![Line::from(Span::styled(
        "  Todo",
        theme.style(Tone::Heading),
    ))];
    lines.extend(open.take(capacity).map(|item| todo_item_line(item, theme)));
    if let Some(item) = most_recently_completed {
        // Charged against the same capacity an open item would have used, so
        // the anchored row budget the collapsed row draws from is unchanged.
        if lines.len().saturating_sub(1) < capacity {
            lines.push(collapsed_todo_line(
                item,
                completed_count.saturating_sub(1),
                theme,
            ));
        }
    }
    // Todo rows are fixed-height composer chrome; long text clips instead of
    // wrapping and moving the input.
    frame.render_widget(Paragraph::new(lines), area);
}

/// One open (pending, in-progress, or cancelled) todo row.
///
/// A completed item reaches [`collapsed_todo_line`] instead, so the completed
/// arm here is unused today. It is kept total rather than `unreachable!`
/// anyway: this runs inside the draw path, and a panic there takes the whole
/// terminal session down mid-frame — a far worse outcome than one row drawn
/// the way it was drawn before the collapse existed.
fn todo_item_line(item: &PlanItemProjection, theme: Theme) -> Line<'static> {
    let (marker, tone) = match item.status {
        PlanItemStatus::Pending => ("[ ]", Tone::Default),
        PlanItemStatus::InProgress => ("[>]", Tone::Accent),
        PlanItemStatus::Cancelled => ("[-]", Tone::Dim),
        PlanItemStatus::Completed => ("[x]", Tone::Success),
    };
    let text = item.text.split_whitespace().collect::<Vec<_>>().join(" ");
    Line::from(vec![
        Span::styled(format!("  {marker} "), theme.style(tone)),
        Span::styled(
            if text.is_empty() {
                item.id.clone()
            } else {
                text
            },
            theme.style(tone),
        ),
    ])
}

/// The single collapsed row standing in for every completed item: the most
/// recently completed item's text, struck through and dim, naming how many
/// more are hidden behind it when more than one item is complete.
fn collapsed_todo_line(item: &PlanItemProjection, hidden: usize, theme: Theme) -> Line<'static> {
    let text = item.text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = if text.is_empty() {
        item.id.clone()
    } else {
        text
    };
    let struck = theme.style(Tone::Dim).add_modifier(Modifier::CROSSED_OUT);
    let mut spans = vec![
        Span::styled("  [x] ", theme.style(Tone::Dim)),
        Span::styled(text, struck),
    ];
    if hidden > 0 {
        spans.push(Span::styled(
            format!(" (+{hidden} done)"),
            theme.style(Tone::Dim),
        ));
    }
    Line::from(spans)
}

pub(super) fn overlay_hint(app: &App) -> Option<String> {
    match &app.overlay {
        Some(Overlay::Shortcuts) => None,
        Some(Overlay::Approval { .. }) => {
            let waiting = app.queued_prompt_count();
            let keys = "↑↓ or 1–3 choose · enter confirm · esc deny";
            Some(if waiting == 0 {
                keys.to_owned()
            } else {
                format!("{keys} · {waiting} queued")
            })
        }
        Some(Overlay::Questionnaire { state }) => {
            if state.is_discussing() {
                return Some("enter send message · esc back to question".to_owned());
            }
            let enter = if state.is_review() {
                "enter confirm"
            } else if state.has_review() {
                "enter select"
            } else {
                "enter submit"
            };
            let mut hint = format!("{enter} · ↑↓ choose");
            if state.has_review() {
                hint.push_str(" · ←→ switch");
            }
            hint.push_str(" · esc cancel");
            let queued = app.queued_prompt_count();
            if queued > 0 {
                hint.push_str(&format!(" · {queued} queued"));
            }
            Some(hint)
        }
        Some(Overlay::Palette { .. }) => None,
        Some(Overlay::ResourcePicker { picker, .. }) => Some(picker.footer().hint(u16::MAX)),
        Some(Overlay::HistorySearch { .. }) => {
            Some("ctrl+r older · enter use · esc cancel".to_owned())
        }
        Some(Overlay::Confirm(dialog)) => {
            // Rotation keeps its digits for the account numbers it prints.
            let choose = if dialog.rotation.is_some() {
                "↑↓ choose"
            } else {
                "↑↓ or 1–2 choose"
            };
            let mut hint = format!("{choose} · enter confirm · {}", dialog.hint);
            let queued = app.queued_prompt_count();
            if queued > 0 {
                hint.push_str(&format!(" · {queued} queued"));
            }
            Some(hint)
        }
        // The inspector is a read-only view, not an overlay, but it owns the
        // same keys the identity footer would otherwise explain: while it is
        // open, the hint row says how to leave it and how to reply to the
        // child being read.
        None => app
            .inspected_child
            .as_ref()
            .map(|child| format!("↑↓ agents · esc back to main · enter continues {child}")),
    }
}

pub(super) fn draw_hint(frame: &mut Frame<'_>, area: Rect, app: &App, theme: Theme) {
    if let Some(notice) = app.feedback_notice() {
        // Feedback replaces the left hints, retaining the current identity.
        let hint = notice.text.replace(['\r', '\n'], " ");
        if has_stacked_control_hint(app) && area.height > 1 {
            let [identity, controls] =
                Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
            draw_identity_footer(frame, identity, app, theme);
            draw_control_hint(frame, controls, &clip_hint_words(hint, area.width), theme);
        } else {
            draw_identity_footer_with_hint(frame, area, app, theme, hint);
        }
        return;
    }
    if let Some(hint) = overlay_hint(app) {
        // The shared footer prioritizes Enter and Escape at narrow widths;
        // the session host keeps those controls in its existing single hint row.
        let hint = match &app.overlay {
            Some(Overlay::ResourcePicker { picker, .. }) => picker.footer().hint(area.width),
            _ => hint,
        };
        if has_stacked_control_hint(app) && area.height > 1 {
            let [identity, controls] =
                Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
            draw_identity_footer(frame, identity, app, theme);
            draw_control_hint(frame, controls, &hint, theme);
        } else {
            draw_control_hint(frame, area, &hint, theme);
        }
        return;
    }

    draw_identity_footer(frame, area, app, theme);
}

fn clip_hint_words(text: String, width: u16) -> String {
    let budget = usize::from(width).saturating_sub(2);
    if text.width() <= budget {
        return text;
    }
    // Only clip once identity has yielded the entire row, and keep words whole.
    let mut hint = String::new();
    for word in text.split_whitespace() {
        let gap = usize::from(!hint.is_empty());
        if hint.width() + gap + word.width() + glyph::ELIDED.width() > budget {
            break;
        }
        if !hint.is_empty() {
            hint.push(' ');
        }
        hint.push_str(word);
    }
    if budget > 0 {
        hint.push_str(glyph::ELIDED);
    }
    hint
}

pub(super) fn draw_control_hint(frame: &mut Frame<'_>, area: Rect, hint: &str, theme: Theme) {
    frame.render_widget(
        Paragraph::new(Line::from(truncate(
            vec![
                Span::styled("  ", theme.style(Tone::Dim)),
                Span::styled(hint.to_owned(), theme.style(Tone::Dim)),
            ],
            area.width,
        ))),
        area,
    );
}

pub(super) fn draw_identity_footer(frame: &mut Frame<'_>, area: Rect, app: &App, theme: Theme) {
    if app.ctrl_c_exit_hint_active() {
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("  ", theme.style(Tone::Dim)),
                Span::styled("press Ctrl+C again to exit", theme.style(Tone::Warning)),
            ])),
            area,
        );
        return;
    }

    draw_identity_footer_with_hint(frame, area, app, theme, composer_hint(app, area.width));
}

pub(super) fn draw_identity_footer_with_hint(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &App,
    theme: Theme,
    hint: String,
) {
    // An installed CLI agent's id already names what runs the turn, and the
    // resolved provider only supplies model identity and limits -- nothing is
    // called through it. Prefixing it would read as though the turn went to
    // that provider.
    let mut model = match &app.status.provider {
        Some(provider) if !app.status.model.starts_with(CLI_MODEL_PREFIX) => {
            format!("{provider}/{}", app.status.model)
        }
        _ => app.status.model.clone(),
    };
    // Reserve room for profile and approval before fitting the model.
    let separator_width = glyph::SEPARATOR.width() + 2;
    let reserved = separator_width
        + app.status.agent.width()
        + app
            .status
            .approval_mode
            .as_ref()
            .map_or(0, |mode| separator_width + mode.width());
    let gap = usize::from(!hint.is_empty()) * 2;
    let available = usize::from(area.width).saturating_sub(2 + gap);
    let hint = if hint == "? for shortcuts" && hint.width() + model.width() + reserved > available {
        "? keys".to_owned()
    } else {
        hint
    };
    let budget = available.saturating_sub(hint.width());
    let model_budget = budget.saturating_sub(reserved);
    if model_budget > 0 && model.width() > model_budget {
        model = clip_line(app.status.model.clone(), model_budget);
    }
    let mut identity = vec![Span::styled(model, theme.style(Tone::StatusModel))];
    // Put usage ahead of optional details so it survives normal-width clipping.
    if let Some(usage) = app
        .status
        .account
        .as_ref()
        .and_then(|a| a.chatgpt_usage.as_ref())
    {
        push_segment(
            &mut identity,
            theme,
            Span::styled(usage.compact().to_owned(), theme.style(Tone::Dim)),
        );
    }
    push_segment(
        &mut identity,
        theme,
        Span::styled(app.status.agent.clone(), theme.style(Tone::Accent)),
    );
    if let Some(mode) = &app.status.approval_mode {
        push_segment(
            &mut identity,
            theme,
            Span::styled(mode.clone(), theme.style(Tone::Dim)),
        );
    }
    if let Some(window) = &app.status.context_window {
        push_segment(
            &mut identity,
            theme,
            Span::styled(window.clone(), theme.style(Tone::Dim)),
        );
    }
    if area.width >= 100
        && let Some(reasoning) = &app.status.reasoning_hint
    {
        push_segment(
            &mut identity,
            theme,
            Span::styled(reasoning.clone(), theme.style(Tone::Reasoning)),
        );
    }
    if app
        .status
        .account
        .as_ref()
        .is_some_and(|a| a.chatgpt_usage.is_none())
        && let Some(account) = app.status.render_account_footer()
    {
        push_segment(
            &mut identity,
            theme,
            Span::styled(account, theme.style(Tone::Dim)),
        );
    }
    if let Some(mcp) = app.status.mcp.render_footer() {
        push_segment(
            &mut identity,
            theme,
            Span::styled(
                mcp,
                theme.style(if app.status.mcp.failed > 0 {
                    Tone::Warning
                } else {
                    Tone::Dim
                }),
            ),
        );
    }
    if let Some(goal) = app.status.render_goal_footer() {
        push_segment(
            &mut identity,
            theme,
            Span::styled(goal, theme.style(Tone::Accent)),
        );
    }
    if let Some(tasks) = app.render_running_tasks_footer() {
        push_segment(
            &mut identity,
            theme,
            Span::styled(tasks, theme.style(Tone::Dim)),
        );
    }
    push_segment(
        &mut identity,
        theme,
        Span::styled(app.status.project.clone(), theme.style(Tone::StatusPath)),
    );
    let context = app.status.render_context_footer();
    push_segment(
        &mut identity,
        theme,
        Span::styled(
            context,
            theme.style(
                if app.status.context_plan.as_ref().is_some_and(|plan| {
                    plan.confidence == smith_runtime::client::EstimationConfidence::Exact
                }) {
                    Tone::Default
                } else {
                    Tone::Warning
                },
            ),
        ),
    );
    // No completed turn is distinct from a completed turn with missing evidence.
    let cache = app.status.cache_projection.latest_completed();
    let ch = cache.map_or_else(|| "–".to_owned(), |summary| summary.render_ch());
    push_segment(
        &mut identity,
        theme,
        Span::styled(
            format!("CH {ch}"),
            theme.style(if ch == "?" { Tone::Warning } else { Tone::Dim }),
        ),
    );
    if ch == "?" {
        let reason = if cache.is_some_and(|summary| summary.observed_read_tokens.is_none()) {
            " (provider did not report cache reads)"
        } else {
            " (prompt input not reported)"
        };
        // Keep the compact metric when the explanation cannot fit in full.
        identity.push(Span::styled(reason, theme.style(Tone::Dim)));
    }
    // Modules only use space beyond the complete built-in identity. If it
    // already needs truncation, no module may take the space it yields.
    let built_in_width: usize = identity.iter().map(|span| span.content.width()).sum();
    append_module_status(
        &mut identity,
        app,
        theme,
        budget.saturating_sub(built_in_width),
    );
    // Remove secondary identity from the right before touching the hint.
    // Even a model that cannot fit yields to actionable keys at 44 columns.
    let identity = truncate(identity, u16::try_from(budget).unwrap_or(u16::MAX));
    let identity_width: usize = identity.iter().map(|span| span.content.width()).sum();
    let hint = clip_hint_words(hint, area.width);
    let left_width = hint.width().saturating_add(2);
    let padding = usize::from(area.width).saturating_sub(left_width + identity_width);
    let mut spans = vec![Span::raw("  "), Span::styled(hint, theme.style(Tone::Dim))];
    spans.push(Span::raw(" ".repeat(padding)));
    spans.extend(identity);
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn append_module_status(
    spans: &mut Vec<Span<'static>>,
    app: &App,
    theme: Theme,
    mut budget: usize,
) {
    let separator_width = glyph::SEPARATOR.width() + 2;
    for item in &app.module_status {
        if budget <= separator_width {
            break;
        }
        let label = item.label.split_whitespace().collect::<Vec<_>>().join(" ");
        if label.is_empty() {
            continue;
        }
        let label = clip_line(label, budget - separator_width);
        budget -= separator_width + label.width();
        let tone = match item.severity {
            None | Some(ModuleStatusSeverity::Info) => Tone::Default,
            Some(ModuleStatusSeverity::Warning) => Tone::Warning,
            Some(ModuleStatusSeverity::Error) => Tone::Danger,
        };
        push_segment(spans, theme, Span::styled(label, theme.style(tone)));
    }
}

fn composer_hint(app: &App, width: u16) -> String {
    if matches!(app.overlay, Some(Overlay::Shortcuts)) {
        return if app.shortcuts_limit > 0 {
            "↑↓ scroll · PgUp/PgDn page · esc close"
        } else {
            "esc close"
        }
        .to_owned();
    }
    if matches!(app.overlay, Some(Overlay::ResourcePicker { .. })) {
        return String::new();
    }
    if app.composer.is_bash_mode() {
        return "bash mode".to_owned();
    }
    // The palette takes these keys, so steer/queue would mislead while busy.
    if app.is_busy() && matches!(app.overlay, Some(Overlay::Palette { .. })) {
        return "tab complete · enter run · esc close".to_owned();
    }
    if !app.following {
        let paused = "▼ following paused · Ctrl+L bottom";
        if app.is_busy() {
            for controls in [
                "enter to steer · tab to queue · esc to interrupt",
                "enter steer · tab queue · esc",
            ] {
                let hint = format!("{paused} · {controls}");
                if hint.width() + 2 <= usize::from(width) {
                    return hint;
                }
            }
            return "▼ ctrl+l bottom · enter · tab · esc".to_owned();
        }
        return paused.to_owned();
    }
    if app.is_busy() {
        let controls = "enter to steer · tab to queue · esc to interrupt";
        let queued = if app.has_editable_queued_turn() {
            " · alt+↑ edit queue"
        } else {
            ""
        };
        if controls.width() + queued.width() + 2 <= usize::from(width) {
            return format!("{controls}{queued}");
        }
        return "enter steer · tab queue · esc interrupt".to_owned();
    }
    if app.composer.is_empty() {
        "? for shortcuts".to_owned()
    } else if app.overlay.is_none() {
        // The one newline key every terminal reports; `?` lists the others.
        "ctrl+j for newline".to_owned()
    } else {
        String::new()
    }
}

// ---------------------------------------------------------------------------
// Delegated-agents panel
// ---------------------------------------------------------------------------

/// Maximum delegated-agent and background-task rows the panel shows before
/// eliding the rest.
pub(super) const MAX_VISIBLE_AGENTS: usize = 6;

/// Rows the agents panel wants: a spacer, the main row, one row per child
/// and running background task, and an elision row on overflow.
pub(super) fn desired_agents_rows(app: &App) -> u16 {
    let entries = app.visible_children().len() + app.running_tasks.len();
    if entries == 0 {
        return 0;
    }
    let rows = 2 + entries.min(MAX_VISIBLE_AGENTS) + usize::from(entries > MAX_VISIBLE_AGENTS);
    u16::try_from(rows).unwrap_or(u16::MAX)
}

/// Draws the delegated-work panel beneath the hint row.
///
/// One row per agent or background task the session knows about: marker,
/// identity, latest bounded activity, and a right-aligned clock. The `main`
/// row anchors the list so delegated work always reads relative to the
/// conversation the composer serves.
pub(super) fn draw_agents(frame: &mut Frame<'_>, area: Rect, app: &App, theme: Theme) {
    if area.height == 0 || (desired_agents_rows(app) == 0) {
        return;
    }
    let mut lines = vec![Line::default()];
    let main_current = app.inspected_child.is_none();
    let (marker, style) = if main_current {
        (
            glyph::AGENT_CURRENT,
            theme.style(Tone::Default).add_modifier(Modifier::BOLD),
        )
    } else {
        (glyph::AGENT_OTHER, theme.style(Tone::Dim))
    };
    lines.push(Line::from(Span::styled(format!("  {marker} main"), style)));
    // Live rows first: when the panel elides, a finished child gives way to
    // a child or task still working.
    let children = app.visible_children();
    let (live, settled): (Vec<_>, Vec<_>) =
        children.iter().partition(|(_, summary)| summary.is_live());
    let rows = live
        .iter()
        .map(|(child_id, summary)| agent_row(app, child_id, summary, area.width, theme))
        .chain(
            app.running_tasks
                .iter()
                .map(|task| task_row(app, task, area.width, theme)),
        )
        .chain(
            settled
                .iter()
                .map(|(child_id, summary)| agent_row(app, child_id, summary, area.width, theme)),
        );
    lines.extend(rows.take(MAX_VISIBLE_AGENTS));
    let hidden = (children.len() + app.running_tasks.len()).saturating_sub(MAX_VISIBLE_AGENTS);
    if hidden > 0 {
        lines.push(Line::from(Span::styled(
            format!("    {} {hidden} more", glyph::ELIDED),
            theme.style(Tone::Dim),
        )));
    }
    lines.truncate(usize::from(area.height));
    // Agent rows are fixed-height chrome; long text clips instead of
    // wrapping so the composer never moves.
    frame.render_widget(Paragraph::new(lines), area);
}

fn agent_row(
    app: &App,
    child_id: &str,
    summary: &ChildSummary,
    width: u16,
    theme: Theme,
) -> Line<'static> {
    let current = app.inspected_child.as_deref() == Some(child_id);
    let marker = if current {
        glyph::AGENT_CURRENT
    } else {
        glyph::AGENT_OTHER
    };
    // While a child works its detail IS the activity; once it settles, the
    // lifecycle label carries the outcome and the detail explains it.
    let mut activity = match &summary.detail {
        Some(detail) if matches!(summary.state, crate::app::ChildState::Running) => detail.clone(),
        Some(detail) => format!("{} {} {detail}", summary.state.label(), glyph::SEPARATOR),
        None => summary.state.label().into_owned(),
    };
    // Everything this row adds beyond the child's bare id lands in the
    // activity text, which clips first — never in `identity` — so a long
    // profile, projection, or count can never push the docked clock off
    // screen; see `child-agents`'s "Delegated-work panel reports
    // substantive child activity".
    if let Some(profile) = &summary.profile {
        activity = format!("{profile} {} {activity}", glyph::SEPARATOR);
    }
    if let Some(counts) = app.child_counts(child_id) {
        activity = format!(
            "{activity} {} {}",
            glyph::SEPARATOR,
            render_child_counts(counts)
        );
    }
    if let Some(deadline) = app.child_wait_deadline(child_id) {
        let seconds = deadline / 1_000 % 86_400;
        activity = format!(
            "monitor {:02}:{:02}:{:02}Z {} {activity}",
            seconds / 3_600,
            seconds / 60 % 60,
            seconds % 60,
            glyph::SEPARATOR
        );
    }
    // The selected row is already bold and marked; letting it keep its state
    // colour means the eye does not lose a failure by landing on it.
    let tone = summary.state.tone();
    let mut style = theme.style(tone);
    if current {
        style = style.add_modifier(Modifier::BOLD);
    }
    panel_row(
        marker,
        child_id,
        &activity,
        app.child_elapsed(child_id),
        style,
        width,
        theme,
    )
}

/// Coordinator-owned turn/token counts as a compact panel fragment.
///
/// Smith computes no count of its own here — `counts` already came from the
/// delegation coordinator on the host's poll-on-redraw; this only formats
/// what it was handed, the same unbounded-turn convention the transcript's
/// spawn enrichment uses.
fn render_child_counts(counts: ChildCounts) -> String {
    let turns = turns_label(
        counts.turns_used,
        (counts.max_turns != u32::MAX).then_some(counts.max_turns),
    );
    format!(
        "{turns} · {} tokens",
        TokenCount::reported(counts.tokens_used).render()
    )
}

/// One background shell task's panel row: its stable id and command hint.
fn task_row(app: &App, task: &RunningTaskSummary, width: u16, theme: Theme) -> Line<'static> {
    panel_row(
        glyph::AGENT_OTHER,
        &task.task_id,
        &task.command_hint,
        app.task_elapsed(&task.task_id),
        theme.style(Tone::Default),
        width,
        theme,
    )
}

/// Lays out one panel row with the clock docked at the right edge,
/// Claude-style; the activity clips first so a long result can never push
/// the time off screen.
fn panel_row(
    marker: &str,
    identity: &str,
    activity: &str,
    elapsed: Option<Duration>,
    style: Style,
    width: u16,
    theme: Theme,
) -> Line<'static> {
    let activity = activity.split_whitespace().collect::<Vec<_>>().join(" ");
    let clock = elapsed.map(render_elapsed).unwrap_or_default();
    let width = usize::from(width);
    let reserved = if clock.is_empty() {
        0
    } else {
        clock.width() + 2
    };
    let left = clip_line(
        format!("  {marker} {identity}  {activity}"),
        width.saturating_sub(reserved),
    );
    let mut spans = vec![Span::styled(left.clone(), style)];
    if !clock.is_empty() {
        let pad = width.saturating_sub(left.width() + clock.width());
        spans.push(Span::styled(
            format!("{}{clock}", " ".repeat(pad)),
            theme.style(Tone::Dim),
        ));
    }
    Line::from(spans)
}
