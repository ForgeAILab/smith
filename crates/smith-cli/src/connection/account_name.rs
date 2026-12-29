//! A login alias is local to Smith, not an email or an OAuth credential.
use std::convert::Infallible;

use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};
use ratatui::{Frame, layout::Rect, widgets::Paragraph};
use smith_config::model::valid_account_id;
use smith_tui::picker::{ScreenFooter, draw_inline_screen};
use smith_tui::{FlowOutcome, LineInput, Screen, ScreenEvent, Step, Theme};

use super::{Result, ScreenContext, ScreenResult, ScreenSession, accounts::Roster};

pub(super) async fn prompt(
    existing: &Roster,
    session: &mut ScreenSession<'_>,
) -> Result<FlowOutcome<String>> {
    let mut screen = AccountName {
        existing,
        input: LineInput::default(),
        error: None,
    };
    match session
        .run(
            &mut screen,
            ScreenContext {
                draw: Some("drawing the ChatGPT account name"),
                input: "reading the ChatGPT account name",
            },
        )
        .await?
    {
        ScreenResult::Outcome(outcome) => Ok(outcome),
        ScreenResult::InputEnded => Ok(FlowOutcome::Cancelled),
        ScreenResult::Effect(never) | ScreenResult::Completed(never) => match never {},
    }
}

struct AccountName<'a> {
    existing: &'a Roster,
    input: LineInput,
    error: Option<&'static str>,
}

impl AccountName<'_> {
    fn render(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        theme: Theme,
        footer: Option<ScreenFooter>,
    ) {
        let body = draw_inline_screen(
            frame,
            area,
            "Add ChatGPT account · Choose a name",
            3,
            footer,
            theme,
        );
        let (text, cursor) = self
            .input
            .viewport(usize::from(body.width.saturating_sub(4)));
        let hint = self.error.unwrap_or("Example: work or backup");
        frame.render_widget(Paragraph::new(format!("  › {text}\n\n  {hint}")), body);
        if body.height > 0 && body.width > 4 {
            frame.set_cursor_position((
                body.x + 4 + u16::try_from(cursor).unwrap_or_default(),
                body.y,
            ));
        }
    }
}

impl Screen for AccountName<'_> {
    type Outcome = FlowOutcome<String>;
    type Effect = Infallible;

    fn draw(&self, frame: &mut Frame<'_>, area: Rect, theme: Theme) {
        self.render(frame, area, theme, self.footer());
    }
    fn draw_embedded(&self, frame: &mut Frame<'_>, area: Rect, theme: Theme) {
        self.render(frame, area, theme, None);
    }
    fn content_height(&self, _: u16) -> u16 {
        5
    }
    fn footer(&self) -> Option<ScreenFooter> {
        Some(ScreenFooter::Field { back: true })
    }

    fn on_event(&mut self, event: ScreenEvent) -> Step<Self::Outcome, Self::Effect> {
        match event {
            ScreenEvent::Key(key) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Esc | KeyCode::BackTab => return Step::Outcome(FlowOutcome::Back),
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Step::Outcome(FlowOutcome::Cancelled);
                }
                KeyCode::Enter => {
                    let id = self.input.text();
                    self.error = Some(if !valid_account_id(id) {
                        "Use a name like work (1–48: a-z, 0-9, - or _)"
                    } else if self.existing.iter().any(|(name, _)| name == id) {
                        "Name already used. Pick another name."
                    } else {
                        return Step::Outcome(FlowOutcome::Completed(id.to_owned()));
                    });
                }
                _ => {
                    self.input.on_key(key);
                    self.error = None;
                }
            },
            ScreenEvent::Paste(text) => {
                self.input.paste(&text);
                self.error = None;
            }
            _ => {}
        }
        Step::Pending
    }
}
