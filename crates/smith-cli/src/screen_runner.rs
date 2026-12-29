//! One event loop for standalone screens and screens borrowing an idle session.

use std::cell::Cell;
use std::convert::Infallible;
use std::future::{Future, Pending, pending};
use std::time::Duration;

use anyhow::{Context, Result};
use crossterm::event::{Event as TermEvent, EventStream, KeyCode, KeyEventKind, KeyModifiers};
use futures_util::StreamExt;
use smith_tui::{App, Screen, ScreenEvent, Step, Theme};
use tokio::time::Interval;

use crate::terminal::{self, Terminal};

/// Resolves presentation flags once so standalone and session surfaces agree.
pub(crate) fn theme_from_flags(no_color: bool, no_motion: bool) -> Theme {
    let mut theme = Theme::from_env();
    if no_color {
        theme = theme.without_color();
    }
    if no_motion {
        theme = theme.without_motion();
    }
    theme
}

/// Retains the existing error wording at each screen's input and draw boundary.
#[derive(Clone, Copy)]
pub(crate) struct ScreenContext {
    /// Preserve screen-specific draw failures without adding wording to generic pickers.
    pub(crate) draw: Option<&'static str>,
    /// Identify the existing input boundary when the event reader fails.
    pub(crate) input: &'static str,
}

/// Distinguishes screen steps, external completion, and input ending for callers.
pub(crate) enum ScreenResult<Outcome, Effect, Completion = Infallible> {
    /// Pass a selection or cancellation back to its owning flow.
    Outcome(Outcome),
    /// Return work without giving up the terminal or event reader.
    Effect(Effect),
    /// Pass through the raced future's output, including its own error type.
    Completed(Completion),
    /// Let each flow retain its existing behavior when terminal input ends.
    InputEnded,
}

/// Record cancellation without abandoning a transaction halfway through enrollment.
#[derive(Default)]
pub(crate) struct EffectCancellation(Cell<bool>);

impl EffectCancellation {
    pub(crate) fn requested(&self) -> bool {
        self.0.get()
    }
    fn request(&self) {
        self.0.set(true);
    }
}

/// Borrows an interactive reader or owns a standalone one, so screen steps cannot
/// replace the reader used by the surrounding session.
pub(crate) type TerminalEvents =
    dyn futures_util::Stream<Item = std::io::Result<TermEvent>> + Unpin + Send;

/// Constructs readers in one place; interactive callers retain theirs across
/// host rebuilds and lend it to embedded screens instead of restarting input.
/// Every screen and the session read keys with the same legacy aliases.
pub(crate) fn terminal_events() -> Box<TerminalEvents> {
    Box::new(EventStream::new().map(|event| event.map(crate::terminal::legacy_key_aliases)))
}

/// Keeps a single event reader and terminal guard alive across a chain of screens.
pub(crate) struct ScreenSession<'a> {
    surface: Surface<'a>,
    events: Box<dyn futures_util::Stream<Item = std::io::Result<TermEvent>> + Unpin + Send + 'a>,
    tick: Option<Interval>,
    theme: Theme,
    /// Cell diffs are safe within a step; a new key needs whole text on both surfaces.
    last_drawn_key: Option<u64>,
}

enum Surface<'a> {
    Standalone(Terminal),
    Embedded {
        terminal: &'a mut Terminal,
        app: &'a mut App,
    },
    #[cfg(test)]
    Testing {
        terminal: &'a mut ratatui::Terminal<ratatui::backend::TestBackend>,
        app: Option<&'a mut App>,
        copied: Option<String>,
        repaints: usize,
    },
}

impl Surface<'_> {
    fn app(&mut self) -> Option<&mut App> {
        match self {
            Self::Standalone(_) => None,
            Self::Embedded { app, .. } => Some(app),
            #[cfg(test)]
            Self::Testing { app, .. } => app.as_deref_mut(),
        }
    }
}

impl ScreenSession<'static> {
    /// Enters once; the terminal guard also restores on errors, cancellation, or panic.
    pub(crate) fn enter(no_color: bool, no_motion: bool) -> Result<Self> {
        let terminal = terminal::enter(terminal::Mode::Standalone)?;
        Ok(Self::new(
            Surface::Standalone(terminal),
            terminal_events(),
            no_color,
            no_motion,
        ))
    }
}

impl<'a> ScreenSession<'a> {
    #[cfg(test)]
    pub(crate) fn testing(
        terminal: &'a mut ratatui::Terminal<ratatui::backend::TestBackend>,
        events: impl futures_util::Stream<Item = std::io::Result<TermEvent>> + Unpin + Send + 'a,
    ) -> Self {
        Self::new(
            Surface::Testing {
                terminal,
                app: None,
                repaints: 0,
                copied: None,
            },
            Box::new(events),
            true,
            true,
        )
    }

    /// Borrows the idle session's terminal and backdrop without changing terminal modes.
    pub(crate) fn embedded(
        terminal: &'a mut Terminal,
        app: &'a mut App,
        events: &'a mut TerminalEvents,
        no_color: bool,
        no_motion: bool,
    ) -> Self {
        Self::new(
            Surface::Embedded { terminal, app },
            Box::new(events),
            no_color,
            no_motion,
        )
    }

    fn new(
        surface: Surface<'a>,
        events: Box<
            dyn futures_util::Stream<Item = std::io::Result<TermEvent>> + Unpin + Send + 'a,
        >,
        no_color: bool,
        no_motion: bool,
    ) -> Self {
        Self {
            surface,
            events,
            tick: None,
            theme: theme_from_flags(no_color, no_motion),
            last_drawn_key: None,
        }
    }

    /// Draws an effect's busy state without accepting input during external work.
    pub(crate) fn draw<S: Screen>(&mut self, screen: &S) -> std::io::Result<()> {
        self.draw_frame(screen, false).map(|_| ())
    }

    /// Use the pane that was actually drawn to decide whether it can accept input.
    fn draw_frame<S: Screen>(&mut self, screen: &S, copy: bool) -> std::io::Result<bool> {
        let key = screen.step_key();
        if self.last_drawn_key != Some(key) {
            if let Some(app) = self.surface.app() {
                app.selection = None;
            }
            match &mut self.surface {
                Surface::Standalone(terminal) => terminal.repaint()?,
                Surface::Embedded { terminal, .. } => terminal.repaint()?,
                #[cfg(test)]
                Surface::Testing {
                    terminal, repaints, ..
                } => {
                    use ratatui::backend::Backend;
                    terminal
                        .backend_mut()
                        .clear()
                        .map_err(|never| -> std::io::Error { match never {} })?;
                    **terminal = ratatui::Terminal::new(terminal.backend().clone())
                        .map_err(|never| -> std::io::Error { match never {} })?;
                    terminal::invalidate_previous_frame(terminal);
                    *repaints += 1;
                }
            }
        }
        let theme = self.theme;
        let mut selected = None;
        let mut visible = true;
        let mut draw = |frame: &mut ratatui::Frame<'_>, app: Option<&App>| {
            if let Some(app) = app {
                visible =
                    !smith_tui::render::draw_with_screen(frame, app, screen, theme).is_empty();
                if copy {
                    selected = smith_tui::selected_text(frame, app);
                }
            } else {
                screen.draw(frame, frame.area(), theme);
            }
        };
        match &mut self.surface {
            Surface::Standalone(terminal) => {
                terminal.draw(|frame| draw(frame, None))?;
            }
            Surface::Embedded { terminal, app } => {
                terminal.draw(|frame| draw(frame, Some(app)))?;
                if let Some(text) = selected {
                    crate::submission::copy_selection_to_clipboard(app, &text);
                }
            }
            #[cfg(test)]
            Surface::Testing {
                terminal,
                app,
                copied,
                ..
            } => {
                terminal.draw(|frame| draw(frame, app.as_deref())).unwrap();
                if selected.is_some() {
                    *copied = selected;
                }
            }
        }
        self.last_drawn_key = Some(key);
        Ok(visible)
    }

    /// Runs an input-only screen without requiring a dummy completion future at call sites.
    pub(crate) async fn run<S: Screen>(
        &mut self,
        screen: &mut S,
        context: ScreenContext,
    ) -> Result<ScreenResult<S::Outcome, S::Effect>> {
        self.run_screen(screen, None::<Pending<Infallible>>, context)
            .await
    }

    /// Keep drawing while effects finish or unwind; cancellation is handed to the
    /// effect instead of dropping it between enrollment and configuration publication.
    pub(crate) async fn wait_effect<S: Screen, F: Future>(
        &mut self,
        screen: &S,
        completion: F,
        cancellation: &EffectCancellation,
        context: ScreenContext,
    ) -> Result<F::Output> {
        if matches!(self.surface, Surface::Standalone(_)) {
            // Standalone setup leaves input queued while effects run, so keys
            // for the next field or collision review are not discarded as busy input.
            return Ok(completion.await);
        }
        let mut working = Working(screen, cancellation);
        tokio::pin!(completion);
        match self
            .run_screen(&mut working, Some(&mut completion), context)
            .await
        {
            Ok(ScreenResult::Completed(result)) => Ok(result),
            Ok(ScreenResult::Outcome(never) | ScreenResult::Effect(never)) => match never {},
            Ok(ScreenResult::InputEnded) => {
                cancellation.request();
                Ok(completion.await)
            }
            Err(error) => {
                cancellation.request();
                let _ = completion.await;
                Err(error)
            }
        }
    }

    /// Yields outcomes or effects with the terminal entered, optionally racing external work.
    pub(crate) async fn run_screen<S, F>(
        &mut self,
        screen: &mut S,
        completion: Option<F>,
        context: ScreenContext,
    ) -> Result<ScreenResult<S::Outcome, S::Effect, F::Output>>
    where
        S: Screen,
        F: Future,
    {
        // A new run can use the same key as the preceding screen value in a
        // chain; its first frame still needs to write the complete surface.
        self.last_drawn_key = None;
        self.tick = screen.tick_interval().map(tokio::time::interval);
        let completion = async {
            match completion {
                Some(completion) => completion.await,
                None => pending().await,
            }
        };
        tokio::pin!(completion);
        let mut copy = false;
        loop {
            let draw = self.draw_frame(screen, copy);
            copy = false;
            let visible = match context.draw {
                Some(message) => draw.context(message)?,
                None => draw?,
            };
            let event = tokio::select! {
                result = &mut completion => return Ok(ScreenResult::Completed(result)),
                event = self.events.next() => {
                    let Some(event) = event else {
                        return Ok(ScreenResult::InputEnded);
                    };
                    match event.context(context.input)? {
                        TermEvent::Mouse(mouse) if visible => {
                            // Only borrow chat's left-button selection, not transcript scrolling.
                            use crossterm::event::MouseEventKind::{Down, Drag, Up};
                            if matches!(mouse.kind, Down(_) | Drag(_) | Up(_))
                                && let Some(app) = self.surface.app()
                            {
                                copy = matches!(app.on_mouse(mouse), smith_tui::MouseOutcome::CopySelection);
                            }
                            continue;
                        }
                        TermEvent::Key(key) if visible || (key.code == KeyCode::Char('c')
                            && key.modifiers.contains(KeyModifiers::CONTROL)) => ScreenEvent::Key(key),
                        TermEvent::Paste(text) if visible => ScreenEvent::Paste(text),
                        TermEvent::Resize(width, height) => ScreenEvent::Resize(width, height),
                        _ => continue,
                    }
                }
                _ = async {
                    match &mut self.tick {
                        Some(tick) => { tick.tick().await; }
                        None => pending().await,
                    }
                } => ScreenEvent::Tick,
            };
            if !matches!(event, ScreenEvent::Tick)
                && let Some(app) = self.surface.app()
            {
                app.selection = None;
            }
            match screen.on_event(event) {
                Step::Pending => {}
                Step::Outcome(outcome) => return Ok(ScreenResult::Outcome(outcome)),
                Step::Effect(effect) => return Ok(ScreenResult::Effect(effect)),
            }
        }
    }

    /// Leaves the alternate screen before a flow's existing normal-screen output.
    pub(crate) fn restore(&mut self) -> Result<()> {
        match &mut self.surface {
            Surface::Standalone(terminal) => terminal.restore(),
            Surface::Embedded { .. } => Ok(()),
            #[cfg(test)]
            Surface::Testing { .. } => Ok(()),
        }
    }

    /// Preserve standalone output after restoration; embedded login was reviewed on screen.
    pub(crate) fn login_messages(&self, preview: String, mut messages: Vec<String>) -> Vec<String> {
        if matches!(self.surface, Surface::Standalone(_)) {
            messages.insert(0, preview);
        }
        messages
    }

    /// Preserves explicit restore failures as well as the result of a standalone flow.
    pub(crate) fn finish<T>(mut self, result: Result<T>, context: &str) -> Result<T> {
        self.restore().with_context(|| context.to_owned())?;
        result
    }
}

struct Working<'a, S>(&'a S, &'a EffectCancellation);

impl<S: Screen> Screen for Working<'_, S> {
    type Outcome = Infallible;
    type Effect = Infallible;
    fn step_key(&self) -> u64 {
        self.0.step_key()
    }
    fn draw(&self, frame: &mut ratatui::Frame<'_>, area: ratatui::layout::Rect, theme: Theme) {
        self.0.draw(frame, area, theme);
    }
    fn draw_embedded(
        &self,
        frame: &mut ratatui::Frame<'_>,
        area: ratatui::layout::Rect,
        theme: Theme,
    ) {
        self.0.draw_embedded(frame, area, theme);
    }
    fn content_height(&self, width: u16) -> u16 {
        self.0.content_height(width)
    }
    fn footer(&self) -> Option<smith_tui::picker::ScreenFooter> {
        Some(smith_tui::picker::ScreenFooter::Busy { back: false })
    }
    fn on_event(&mut self, event: ScreenEvent) -> Step<Self::Outcome, Self::Effect> {
        if let ScreenEvent::Key(key) = event
            && key.kind != KeyEventKind::Release
            && (key.code == KeyCode::Esc
                || (key.code == KeyCode::Char('c')
                    && key.modifiers.contains(KeyModifiers::CONTROL)))
        {
            self.1.request();
        }
        Step::Pending
    }
    fn tick_interval(&self) -> Option<Duration> {
        Some(Duration::from_millis(250))
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use smith_tui::setup::{SetupApp, SetupMode};
    use smith_tui::{App, FlowOutcome, Screen, ScreenEvent, Step, Theme};

    use super::{ScreenContext, ScreenResult, ScreenSession, Surface};

    fn input(
        codes: Vec<KeyEvent>,
    ) -> Box<dyn futures_util::Stream<Item = std::io::Result<Event>> + Unpin + Send> {
        Box::new(futures_util::stream::iter(
            codes.into_iter().map(|key| Ok(Event::Key(key))),
        ))
    }

    fn screen_text(terminal: &ratatui::Terminal<ratatui::backend::TestBackend>) -> String {
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[derive(Default)]
    struct ChangingScreen {
        step: u64,
        updates: usize,
    }

    impl Screen for ChangingScreen {
        type Outcome = ();
        type Effect = std::convert::Infallible;

        fn step_key(&self) -> u64 {
            self.step
        }

        fn draw(&self, frame: &mut ratatui::Frame<'_>, area: ratatui::layout::Rect, _theme: Theme) {
            frame.render_widget(
                ratatui::widgets::Paragraph::new(format!(
                    "step {} update {}",
                    self.step, self.updates
                )),
                area,
            );
        }

        fn on_event(&mut self, event: ScreenEvent) -> Step<Self::Outcome, Self::Effect> {
            if matches!(event, ScreenEvent::Key(key) if key.code == KeyCode::Tab) {
                self.step += 1;
            }
            self.updates += 1;
            Step::Pending
        }
    }

    fn repaints(session: &ScreenSession<'_>) -> usize {
        match session.surface {
            Surface::Testing { repaints, .. } => repaints,
            _ => panic!("test surface"),
        }
    }

    #[tokio::test]
    async fn hidden_connection_screen_ignores_typing_and_paste() {
        let mut app = App::new("model", "project");
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(39, 16)).expect("terminal");
        let events = [
            Ok(Event::Key(KeyEvent::new(
                KeyCode::Enter,
                KeyModifiers::NONE,
            ))),
            Ok(Event::Paste("hidden".into())),
        ];
        let mut session = ScreenSession::new(
            Surface::Testing {
                terminal: &mut terminal,
                app: Some(&mut app),
                copied: None,
                repaints: 0,
            },
            Box::new(futures_util::stream::iter(events)),
            true,
            true,
        );
        let mut screen = ChangingScreen::default();
        let context = ScreenContext {
            draw: None,
            input: "test input",
        };
        assert!(matches!(
            session.run(&mut screen, context).await.unwrap(),
            ScreenResult::InputEnded
        ));
        assert_eq!(screen.updates, 0);
    }

    #[tokio::test]
    async fn step_boundaries_repaint_once_on_both_surfaces_and_new_runs() {
        let mut app = App::new("gpt-5.3", "~/work/api");
        app.transcript.push_user("retained transcript");
        app.composer.insert_str("retained draft");
        for embedded in [false, true] {
            let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 32))
                .expect("terminal");
            let mut session = ScreenSession {
                surface: Surface::Testing {
                    terminal: &mut terminal,
                    app: embedded.then_some(&mut app),
                    repaints: 0,
                    copied: None,
                },
                events: input(Vec::new()),
                tick: None,
                theme: Theme::new().without_color().without_motion(),
                last_drawn_key: None,
            };
            let mut screen = ChangingScreen::default();
            session.draw(&screen).expect("first frame");
            assert_eq!(repaints(&session), 1);
            for expected in [1, 2] {
                for event in [
                    ScreenEvent::Tick,
                    ScreenEvent::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)),
                    ScreenEvent::Resize(100, 32),
                ] {
                    screen.on_event(event);
                    session.draw(&screen).expect("within step");
                    assert_eq!(repaints(&session), expected);
                }
                screen.on_event(ScreenEvent::Key(KeyEvent::new(
                    KeyCode::Tab,
                    KeyModifiers::NONE,
                )));
                session.draw(&screen).expect("new step");
                session.draw(&screen).expect("same step");
                assert_eq!(repaints(&session), expected + 1);
            }
            if let Surface::Testing { terminal, .. } = &session.surface {
                let text = screen_text(terminal);
                assert!(text.contains("step 2 update 8"), "{text}");
                if embedded {
                    assert!(text.contains("retained transcript"), "{text}");
                    assert!(text.contains("retained draft"), "{text}");
                }
            }
            let context = ScreenContext {
                draw: None,
                input: "test input",
            };
            let mut next_screen = ChangingScreen {
                step: screen.step,
                updates: 0,
            };
            assert!(matches!(
                session
                    .run(&mut next_screen, context)
                    .await
                    .expect("next screen"),
                ScreenResult::InputEnded
            ));
            assert_eq!(repaints(&session), 4, "same key in a new screen run");
            session.draw(&next_screen).expect("same step after run");
            assert_eq!(repaints(&session), 4);
        }
    }

    #[tokio::test]
    async fn embedded_runner_keeps_the_backdrop_through_credentials_and_cancel() {
        for (width, height, draft) in [
            (44, 16, ""),
            (44, 16, "retained draft"),
            (100, 32, ""),
            (100, 32, "retained draft"),
        ] {
            let mut app = App::new("gpt-5.3", "~/work/api");
            app.transcript.push_user("retained transcript");
            app.composer.insert_str(draft);
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
                    .expect("terminal");
            let mut setup = SetupApp::new(
                SetupMode::Credential {
                    provider: "openrouter".into(),
                },
                Vec::new(),
                Vec::new(),
                crate::setup::glm_quick_start(),
                Vec::new(),
                crate::setup::setup_prompts(),
            )
            .with_title("Connect OpenRouter");
            let context = ScreenContext {
                draw: None,
                input: "test input",
            };
            {
                let mut session = ScreenSession {
                    surface: Surface::Testing {
                        terminal: &mut terminal,
                        app: Some(&mut app),
                        repaints: 0,
                        copied: None,
                    },
                    events: input(vec![
                        KeyEvent::new(KeyCode::Char('4'), KeyModifiers::NONE),
                        KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE),
                    ]),
                    tick: None,
                    theme: Theme::new().without_color().without_motion(),
                    last_drawn_key: None,
                };
                assert!(matches!(
                    session
                        .run(&mut setup, context)
                        .await
                        .expect("credential field"),
                    ScreenResult::InputEnded
                ));
                if let Surface::Testing { terminal, .. } = &session.surface {
                    let text = screen_text(terminal);
                    for expected in [
                        "retained transcript",
                        "Connect OpenRouter",
                        "enter continue",
                    ] {
                        assert!(text.contains(expected), "{text}");
                    }
                    assert!(!text.contains("Smith setup"), "{text}");
                    assert!(text.contains(draft), "{text}");
                    assert!(!text.contains("? for shortcuts"), "{text}");
                    assert!(text.lines().any(|row| row.starts_with("› ?")), "{text}");
                    let hint = text.lines().last().expect("hint row");
                    assert!(hint.starts_with("  enter continue · esc back"), "{text}");
                    assert!(
                        text.lines()
                            .nth(usize::from(height) - 2)
                            .expect("lower rule")
                            .starts_with('─'),
                        "step keys share the identity row below the composer: {text}"
                    );
                    if width == 100 {
                        assert!(hint.contains("gpt-5.3"), "{text}");
                    }
                }
                session.events = input(vec![
                    KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                    KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                ]);
                assert!(matches!(
                    session.run(&mut setup, context).await.expect("cancel"),
                    ScreenResult::Outcome(())
                ));
                session.restore().expect("borrowed restore is inert");
            }
            assert_eq!(app.composer.text(), draft);
            assert!(app.overlay.is_none());
            assert_eq!(app.transcript.blocks().len(), 1);
        }
    }

    #[tokio::test]
    async fn embedded_drag_copies_setup_text_and_only_the_visible_key_mask() {
        use crossterm::event::{MouseButton::Left, MouseEvent, MouseEventKind::*};
        let mut app = App::new("gpt-5.3", "project");
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 32)).unwrap();
        let mut setup = SetupApp::new(
            SetupMode::Credential {
                provider: "router".into(),
            },
            vec![],
            vec![],
            crate::setup::glm_quick_start(),
            vec![],
            crate::setup::setup_prompts(),
        )
        .with_title("Connect router");
        let mouse = |kind, column, row| {
            Event::Mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers: KeyModifiers::NONE,
            })
        };
        let events = [
            Event::Key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE)),
            Event::Paste("test-key".into()),
            mouse(Down(Left), 0, 0),
            mouse(Drag(Left), 90, 29),
            mouse(Up(Left), 99, 31),
        ];
        let mut session = ScreenSession::new(
            Surface::Testing {
                terminal: &mut terminal,
                app: Some(&mut app),
                copied: None,
                repaints: 0,
            },
            Box::new(futures_util::stream::iter(events.map(Ok))),
            true,
            true,
        );
        session
            .run(
                &mut setup,
                ScreenContext {
                    draw: None,
                    input: "test",
                },
            )
            .await
            .unwrap();
        let Surface::Testing {
            copied: Some(text),
            terminal,
            ..
        } = &session.surface
        else {
            panic!("no clipboard write")
        };
        assert!(text.contains("Connect router"), "{text}");
        assert!(text.contains("••••••••"), "{text}");
        assert!(!text.contains("test-key"));
        let mask = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .find(|cell| cell.symbol() == "•")
            .unwrap();
        assert!(
            mask.modifier
                .contains(session.theme.selection().add_modifier)
        );
    }

    #[tokio::test]
    async fn embedded_xai_escape_drops_the_poll_future() {
        let mut app = App::new("gpt-5.3", "~/work/api");
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(44, 16)).expect("terminal");
        let mut session = ScreenSession {
            surface: Surface::Testing {
                terminal: &mut terminal,
                app: Some(&mut app),
                repaints: 0,
                copied: None,
            },
            events: input(vec![KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)]),
            tick: None,
            theme: Theme::new().without_color().without_motion(),
            last_drawn_key: None,
        };
        let mut progress =
            crate::xai::login_progress("ABCD-1234", "https://auth.x.ai/activate", true, true);
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        struct Guard(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let guard = Guard(dropped.clone());
        let completion = async move {
            let _guard = guard;
            std::future::pending::<()>().await
        };
        assert!(matches!(
            session
                .run_screen(
                    &mut progress,
                    Some(completion),
                    ScreenContext {
                        draw: None,
                        input: "test input"
                    }
                )
                .await
                .expect("progress"),
            ScreenResult::Outcome(FlowOutcome::Cancelled)
        ));
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
        if let Surface::Testing { terminal, .. } = &session.surface {
            let text = screen_text(terminal);
            for expected in [
                "Connect xAI",
                "ABCD-1234",
                "https://auth.x.ai",
                "Waiting for xAI",
                "esc cancel",
            ] {
                assert!(text.contains(expected), "{text}");
            }
        }
    }
}

#[cfg(test)]
mod input_handoff_tests {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use futures_util::StreamExt;
    use smith_tui::{App, FlowOutcome, Screen, ScreenEvent, Step, Theme};

    use super::{ScreenContext, ScreenResult, ScreenSession, Surface};

    struct ConnectionComplete;

    impl Screen for ConnectionComplete {
        type Outcome = FlowOutcome<()>;
        type Effect = std::convert::Infallible;

        fn draw(&self, _: &mut ratatui::Frame<'_>, _: ratatui::layout::Rect, _: Theme) {}

        fn on_event(&mut self, event: ScreenEvent) -> Step<Self::Outcome, Self::Effect> {
            match event {
                ScreenEvent::Key(key) if key.code == KeyCode::Enter => {
                    Step::Outcome(FlowOutcome::Completed(()))
                }
                _ => Step::Pending,
            }
        }
    }

    #[tokio::test]
    async fn embedded_screen_completion_leaves_following_input_for_the_session() {
        let mut app = App::new("example-model", "project");
        app.composer.insert_str("existing draft ");
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 32)).expect("terminal");
        let events = std::iter::once(KeyCode::Enter)
            .chain("typed after connect".chars().map(KeyCode::Char))
            .map(|code| Ok(Event::Key(KeyEvent::new(code, KeyModifiers::NONE))));
        let mut input = futures_util::stream::iter(events);
        {
            let mut session = ScreenSession::new(
                Surface::Testing {
                    terminal: &mut terminal,
                    app: Some(&mut app),
                    repaints: 0,
                    copied: None,
                },
                Box::new(&mut input),
                true,
                true,
            );
            assert!(matches!(
                session
                    .run(
                        &mut ConnectionComplete,
                        ScreenContext {
                            draw: None,
                            input: "scripted input"
                        },
                    )
                    .await
                    .expect("connection completion"),
                ScreenResult::Outcome(FlowOutcome::Completed(()))
            ));
        }
        app.rebind_host();
        while let Some(event) = input.next().await {
            let Event::Key(key) = event.expect("following input") else {
                panic!("scripted key");
            };
            assert!(app.on_key(key).is_none());
        }
        assert_eq!(app.composer.text(), "existing draft typed after connect");
    }
}
