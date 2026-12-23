//! Local process extensions through the production composition, the unified
//! command registry, `/extensions`, trust, and reload.
use super::*;
use agent_runtime::provider::fake::{FakeProvider, ScriptedStream};
use agent_runtime_core::provider::{Capabilities, FinishReason, ProviderStreamEvent};
use smith_client::commands::ExtensionsAction;
use smith_client::extensions_report::{ExtensionSourceKind, ExtensionStatus, ExtensionsReport};
use smith_tui::app::Overlay;

use crate::extensions::tests::write_mock_extension;
use crate::modules::ModuleSessions;
use crate::modules::process::ProcessHosting;
use crate::tui_driver::{InteractiveResources, PresentationOptions};

struct ExtensionFixture {
    home: tempfile::TempDir,
    project: tempfile::TempDir,
    catalog: Arc<smith_config::catalog::CatalogSnapshot>,
}

impl ExtensionFixture {
    fn new() -> Self {
        let home = tempfile::tempdir().expect("home");
        let project = tempfile::tempdir().expect("project");
        std::fs::create_dir_all(home.path().join(".smith/extensions")).expect("user extensions");
        std::fs::create_dir_all(project.path().join(".smith/extensions"))
            .expect("project extensions");
        std::fs::write(
            project.path().join(".smith/config.toml"),
            r#"
default_profile = "dev"

[profiles.dev]
provider = "local"
model = "example-model"

[providers.local]
kind = "fake"

[models."local/example-model"]
context_tokens = 128000
max_input_tokens = 124000
max_output_tokens = 4096
"#,
        )
        .expect("config");
        Self {
            home,
            project,
            catalog: Arc::new(
                serde_json::from_str(smith_runtime::model_catalog::EMBEDDED_MODELS_DEV_SEED)
                    .expect("embedded catalog"),
            ),
        }
    }

    #[cfg(feature = "process-extensions")]
    fn user_extensions(&self) -> PathBuf {
        self.home.path().join(".smith/extensions")
    }

    fn project_extensions(&self) -> PathBuf {
        self.project.path().join(".smith/extensions")
    }

    fn project(&self) -> PathBuf {
        self.project.path().canonicalize().expect("project")
    }

    /// Starts a terminal host composed exactly as session start composes it.
    async fn start(&self, sessions: &ModuleSessions) -> (HostSession, InteractiveResources) {
        let project = self.project();
        let resolution = resolve(
            &crate::plugins::with_known_plugins(
                ResolveRequest::new(&project)
                    .with_home_dir(self.home.path())
                    .with_known_modules(crate::modules::known_modules())
                    .with_catalog(self.catalog.clone()),
            )
            .expect("known plugins"),
        )
        .expect("resolution");
        let hosting = ProcessHosting::session(&resolution.config, &resolution.extensions);
        let (mut runtime, extensions) = preflight_with_modules(
            &resolution,
            &project,
            HostSurface::Terminal,
            None,
            sessions,
            &hosting,
        )
        .expect("preflight");
        runtime.approval = Some(Arc::new(agent_runtime_core::approval::AllowAll));
        runtime.clock = Some(Arc::new(fixture_support::FixedClock));
        runtime.provider = Some(Arc::new(FakeProvider::new(
            &resolution.config.model.value,
            Capabilities::basic_streaming(),
            vec![ScriptedStream::new(vec![
                ProviderStreamEvent::TextDelta {
                    text: "answered".to_owned(),
                },
                ProviderStreamEvent::Finish {
                    reason: FinishReason::Stop,
                },
            ])],
        )));
        let host = Box::pin(smith_runtime::host::start(
            HostSessionRequest::new(runtime, &project)
                .checkpoint_keys(Arc::new(TestCheckpointKeys)),
        ))
        .await
        .expect("host");
        host.set_goal_continuation_enabled(false);
        let inventory =
            local_inventory_with_catalog(&resolution, AVAILABLE_ADAPTER_KINDS, Some(&self.catalog))
                .expect("inventory");
        let (_, skills) = crate::skills::SkillContext::compose(
            smith_runtime::skills::SmithSkillSources::new(),
            &resolution.layout.user_dir,
            &project,
        )
        .expect("skills");
        let commands = local_command::file_commands::CommandContext::discover(
            &resolution.layout.user_dir,
            &project,
        )
        .expect("commands");
        commands.set_extensions(extensions);
        (
            host,
            InteractiveResources {
                inventory,
                agents: resolution.config.agent.clone(),
                sessions: Vec::new(),
                credential_pool: None,
                catalog: self.catalog.clone(),
                mcp: None,
                skills: Arc::new(skills),
                commands: Arc::new(commands),
                capability_denials: Vec::new(),
            },
        )
    }

    async fn app(&self, host: &HostSession, resources: &InteractiveResources) -> App {
        Box::pin(crate::tui_driver::prepare_interactive_app(
            host,
            &self.project(),
            resources,
            &PresentationOptions {
                no_color: true,
                no_motion: true,
                reasoning_notice: None,
                host_notice: None,
                mcp_trust_notices: Vec::new(),
                cache_miss_notices: false,
            },
            None,
        ))
        .await
        .app
    }

    async fn run(
        &self,
        app: &mut App,
        host: &HostSession,
        resources: &InteractiveResources,
        command: HostCommand,
    ) -> Option<Action> {
        handle_local_command(
            app,
            host,
            &self.project(),
            None,
            &resources.skills,
            &resources.commands,
            command,
        )
        .await
    }
}

#[cfg(feature = "process-extensions")]
fn module_command(name: &str, args: &str) -> HostCommand {
    HostCommand::ModuleCommand {
        qualified_name: name.to_owned(),
        args: args.to_owned(),
    }
}

#[cfg(feature = "process-extensions")]
fn last_message(app: &App) -> Option<&smith_client::message_report::MessageReport> {
    app.transcript
        .blocks()
        .iter()
        .rev()
        .find_map(|block| match block {
            Block::Local(LocalResult::Message(report)) => Some(report.as_ref()),
            _ => None,
        })
}

fn extensions_report(app: &App) -> &ExtensionsReport {
    app.transcript
        .blocks()
        .iter()
        .rev()
        .find_map(|block| match block {
            Block::Local(LocalResult::Extensions(report)) => Some(report.as_ref()),
            _ => None,
        })
        .expect("extensions report")
}

#[cfg(all(unix, feature = "process-extensions"))]
#[tokio::test]
async fn extension_commands_answer_locally_submit_ordinary_turns_and_follow_reload() {
    use futures_util::StreamExt;
    use smith_client::commands::ParsedInput;
    use smith_client::extensions_report::ExtensionTier;
    use smith_client::message_report::MessageReport;
    use smith_tui::app::SubmissionTarget;

    use crate::tui_driver::InteractiveExit;

    let fixture = ExtensionFixture::new();
    write_mock_extension(&fixture.user_extensions(), "relay", "1", None, "{}");
    let sessions = ModuleSessions::default();
    let (host, resources) = fixture.start(&sessions).await;
    let names = host
        .module_commands()
        .into_iter()
        .map(|command| command.qualified_name)
        .collect::<Vec<_>>();
    assert_eq!(names, ["relay:ping", "relay:ship", "relay:quiet"]);

    // One registry: completion, help, and parsing all see the qualified names.
    let mut app = fixture.app(&host, &resources).await;
    let help = smith_client::help_report::render_plain(&smith_client::commands::help_in(
        &app.command_catalog,
        &app.resources.module_commands,
    ));
    assert!(help.contains("/relay:ping"), "{help}");
    assert!(
        smith_client::commands::matches_in(
            "/relay",
            &app.command_catalog,
            &app.resources.module_commands
        )
        .iter()
        .any(|row| row.name() == "relay:ping")
    );
    assert!(matches!(
        smith_client::commands::parse_in(
            "/relay:ping now",
            &app.command_catalog,
            &app.resources.module_commands
        ),
        Ok(ParsedInput::Module(HostCommand::ModuleCommand { qualified_name, args }))
            if qualified_name == "relay:ping" && args == "now"
    ));

    // A message is a local result: no provider request, no model history.
    assert!(
        fixture
            .run(
                &mut app,
                &host,
                &resources,
                module_command("relay:ping", "")
            )
            .await
            .is_none()
    );
    assert_eq!(
        last_message(&app),
        Some(&MessageReport::Notice {
            title: "relay".into(),
            message: "pong 1".into(),
        })
    );
    assert!(host.session().history().is_empty());

    // A submitted prompt is an ordinary submission, labelled as asked.
    let Some(Action::Submit { submission, target }) = fixture
        .run(
            &mut app,
            &host,
            &resources,
            module_command("relay:ship", ""),
        )
        .await
    else {
        panic!("ship submits a prompt");
    };
    assert_eq!(submission.committed_text(), "shipped by relay 1");
    assert_eq!(submission.display_text(), "relay ship");
    assert!(matches!(target, SubmissionTarget::WholeTurn));

    // No-op changes nothing visible.
    let blocks = app.transcript.blocks().len();
    assert!(
        fixture
            .run(
                &mut app,
                &host,
                &resources,
                module_command("relay:quiet", "")
            )
            .await
            .is_none()
    );
    assert_eq!(app.transcript.blocks().len(), blocks);

    fixture
        .run(
            &mut app,
            &host,
            &resources,
            HostCommand::Extensions(ExtensionsAction::List),
        )
        .await;
    let report = extensions_report(&app);
    let row = report
        .rows
        .iter()
        .find(|row| row.id == "relay")
        .expect("relay row");
    assert_eq!(row.tier, ExtensionTier::Process);
    assert_eq!(row.source, ExtensionSourceKind::UserLocal);
    assert_eq!(row.status, ExtensionStatus::Active);
    assert_eq!(row.commands, ["relay:ping", "relay:ship", "relay:quiet"]);
    assert!(
        smith_client::extensions_report::render_plain(report).contains("not sandboxed"),
        "the process tier is never described as sandboxed"
    );
    // Stderr is drained off the terminal and kept as a bounded tail.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let tail = loop {
        let tail = resources.commands.extensions().stderr_tail("relay");
        if !tail.is_empty() || std::time::Instant::now() > deadline {
            break tail;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(
        tail.iter().any(|line| line.contains("relay ready 1")),
        "{tail:?}"
    );

    // `/extensions reload` waits for the idle boundary, then rebuilds.
    let mut keys = futures_util::stream::iter(
        "/extensions reload"
            .chars()
            .map(|ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
            .chain([KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)])
            .map(|key| Ok(crossterm::event::Event::Key(key))),
    )
    .chain(futures_util::stream::pending());
    let (exit, _) = Box::pin(crate::tui_driver::run_scripted_tui(
        &host,
        &fixture.project(),
        &resources,
        app,
        &mut keys,
        false,
    ))
    .await
    .expect("reload leaves the serving loop");
    assert!(matches!(
        exit,
        InteractiveExit::ExtensionsChanged { reload: true }
    ));

    // The rebuild stops the old process and discovers the edited extension.
    resources.commands.extensions().shutdown().await;
    host.shutdown().await.expect("shutdown");
    drop(host);
    write_mock_extension(&fixture.user_extensions(), "relay", "2", None, "{}");
    sessions.forget_processes();
    let (host, resources) = fixture.start(&sessions).await;
    let mut app = fixture.app(&host, &resources).await;
    fixture
        .run(
            &mut app,
            &host,
            &resources,
            module_command("relay:ping", ""),
        )
        .await;
    assert_eq!(
        last_message(&app),
        Some(&MessageReport::Notice {
            title: "relay".into(),
            message: "pong 2".into(),
        })
    );
    resources.commands.extensions().shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn untrusted_project_extensions_stay_inert_until_trusted() {
    let fixture = ExtensionFixture::new();
    let marker = fixture.home.path().join("helper-started.log");
    write_mock_extension(
        &fixture.project_extensions(),
        "helper",
        "1",
        Some(&marker),
        "{}",
    );
    let sessions = ModuleSessions::default();
    let (host, resources) = fixture.start(&sessions).await;
    assert!(!marker.exists(), "an untrusted project extension ran");
    assert!(host.module_commands().is_empty());
    let mut app = fixture.app(&host, &resources).await;
    // The terminal names the withheld extension as Smith's own notice.
    assert!(
        app.transcript.blocks().iter().any(|block| matches!(
            block,
            Block::Notice { kind: smith_client::NoticeKind::Smith, text }
                if text.contains("project extension `helper` withheld")
                    && text.contains("/extensions trust helper")
        )),
        "{:?}",
        app.transcript.blocks()
    );
    fixture
        .run(
            &mut app,
            &host,
            &resources,
            HostCommand::Extensions(ExtensionsAction::List),
        )
        .await;
    let row = extensions_report(&app)
        .rows
        .iter()
        .find(|row| row.id == "helper")
        .expect("helper row");
    assert_eq!(row.status, ExtensionStatus::Untrusted);
    assert_eq!(row.source, ExtensionSourceKind::ProjectLocal);
    assert!(row.status_label().contains("/extensions trust helper"));

    // Review opens a confirmation with no default; nothing runs yet.
    fixture
        .run(
            &mut app,
            &host,
            &resources,
            HostCommand::Extensions(ExtensionsAction::Trust("helper".into())),
        )
        .await;
    assert!(matches!(app.overlay, Some(Overlay::Confirm(_))));
    assert!(!marker.exists());
    resources.commands.extensions().shutdown().await;
    host.shutdown().await.expect("shutdown");
    drop(host);

    let review = crate::extensions::trust_review(
        &fixture.home.path().join(".smith"),
        &fixture.project(),
        "helper",
    )
    .expect("review");
    crate::extensions::record_trust(
        &fixture.home.path().join(".smith"),
        &fixture.project(),
        "helper",
        &review.digest,
    )
    .expect("trust");
    let (host, resources) = fixture.start(&sessions).await;
    if cfg!(feature = "process-extensions") {
        assert!(marker.exists(), "a trusted project extension starts");
        assert!(
            host.module_commands()
                .iter()
                .any(|command| command.qualified_name == "helper:ping")
        );
    } else {
        assert!(!marker.exists(), "this build never starts an extension");
        assert!(host.module_commands().is_empty());
    }
    resources.commands.extensions().shutdown().await;
}

fn typed(text: &str) -> Vec<KeyEvent> {
    text.chars()
        .map(|ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE))
        .chain([KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)])
        .collect()
}

/// Presses `y` once the confirmation's quiet window has passed, after
/// optionally rewriting the `other` extension under review.
async fn confirm(rewrite: Option<PathBuf>) -> std::io::Result<crossterm::event::Event> {
    tokio::time::sleep(Duration::from_millis(700)).await;
    if let Some(dir) = rewrite {
        write_mock_extension(&dir, "other", "2", None, "{}");
    }
    Ok(crossterm::event::Event::Key(KeyEvent::new(
        KeyCode::Char('y'),
        KeyModifiers::NONE,
    )))
}

#[cfg(unix)]
#[tokio::test]
async fn terminal_trust_rebuilds_at_idle_and_refuses_content_changed_during_review() {
    use futures_util::StreamExt;

    use crate::tui_driver::InteractiveExit;

    let fixture = ExtensionFixture::new();
    write_mock_extension(&fixture.project_extensions(), "helper", "1", None, "{}");
    let sessions = ModuleSessions::default();
    let (host, resources) = fixture.start(&sessions).await;
    let app = fixture.app(&host, &resources).await;
    let mut keys = futures_util::stream::iter(
        typed("/extensions trust helper")
            .into_iter()
            .map(|key| Ok(crossterm::event::Event::Key(key))),
    )
    .chain(futures_util::stream::once(Box::pin(confirm(None))))
    .chain(futures_util::stream::pending());
    let (exit, _) = Box::pin(crate::tui_driver::run_scripted_tui(
        &host,
        &fixture.project(),
        &resources,
        app,
        &mut keys,
        false,
    ))
    .await
    .expect("confirmed trust rebuilds");
    assert!(matches!(
        exit,
        InteractiveExit::ExtensionsChanged { reload: false }
    ));
    let user_root = fixture.home.path().join(".smith");
    let admitted = |name: &str| {
        crate::extensions::LocalExtensions::discover(
            &user_root,
            &fixture.project(),
            &crate::extensions::reserved_module_ids(),
        )
        .entries
        .into_iter()
        .any(|entry| {
            entry.extension.name == name
                && entry.admission == crate::extensions::Admission::Admitted
        })
    };
    assert!(admitted("helper"));

    // Content that changes between review and confirmation is not trusted.
    write_mock_extension(&fixture.project_extensions(), "other", "1", None, "{}");
    let app = fixture.app(&host, &resources).await;
    let changed = fixture.project_extensions();
    let mut keys = futures_util::stream::iter(
        typed("/extensions trust other")
            .into_iter()
            .map(|key| Ok(crossterm::event::Event::Key(key))),
    )
    .chain(futures_util::stream::once(Box::pin(confirm(Some(changed)))))
    .chain(futures_util::stream::pending());
    let (exit, app) = Box::pin(crate::tui_driver::run_scripted_tui(
        &host,
        &fixture.project(),
        &resources,
        app,
        &mut keys,
        true,
    ))
    .await
    .expect("the loop reaches its idle recomposition");
    assert!(
        matches!(exit, InteractiveExit::CapabilitiesChanged),
        "a refused trust schedules no extension rebuild"
    );
    assert!(
        app.transcript.blocks().iter().any(|block| matches!(
            block,
            Block::Local(LocalResult::Message(report))
                if matches!(report.as_ref(), smith_client::message_report::MessageReport::Error { message, .. }
                    if message.contains("changed during review"))
        )),
        "{:?}",
        app.transcript.blocks()
    );
    assert!(!admitted("other"));
    resources.commands.extensions().shutdown().await;
}

/// Resolves from `start` the way every Smith command does.
fn resolve_from(
    home: &std::path::Path,
    start: &std::path::Path,
) -> Result<smith_config::resolve::Resolution, String> {
    let request = crate::plugins::with_known_plugins(
        ResolveRequest::new(start)
            .with_home_dir(home)
            .with_known_modules(crate::modules::known_modules()),
    )
    .map_err(|error| error.to_string())?;
    resolve(&request).map_err(|error| error.to_string())
}

#[test]
fn switching_a_project_extension_off_never_stops_another_project_from_starting() {
    let owner = ExtensionFixture::new();
    std::fs::write(
        owner.project_extensions().join("helper.ts"),
        "export default {};",
    )
    .unwrap();
    // `/modules helper off` writes the user file, which every project reads.
    std::fs::write(
        owner.home.path().join(".smith/config.toml"),
        "[modules.helper]\nenabled = false\n",
    )
    .unwrap();
    let here = resolve_from(owner.home.path(), &owner.project()).unwrap();
    assert!(!here.config.modules["helper"].enabled.value);

    let other = ExtensionFixture::new();
    resolve_from(owner.home.path(), &other.project()).expect("another project still starts");
    // So does this project once the extension is gone.
    std::fs::remove_file(owner.project_extensions().join("helper.ts")).unwrap();
    resolve_from(owner.home.path(), &owner.project()).expect("a removed extension is no error");
}

#[test]
fn a_project_extension_switch_holds_in_a_subdirectory() {
    let fixture = ExtensionFixture::new();
    std::fs::write(
        fixture.project_extensions().join("helper.ts"),
        "export default {};",
    )
    .unwrap();
    let config = fixture.project.path().join(".smith/config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        format!("{text}\n[modules.helper]\nenabled = false\n"),
    )
    .unwrap();
    let below = fixture.project().join("src");
    std::fs::create_dir_all(&below).unwrap();
    let resolution = resolve_from(fixture.home.path(), &below).expect("starts below the root");
    assert!(!resolution.config.modules["helper"].enabled.value);
}

/// A slow command must leave the terminal drawing and reading keys.
#[cfg(all(unix, feature = "process-extensions"))]
#[tokio::test]
async fn a_slow_extension_command_never_blocks_the_terminal() {
    use futures_util::StreamExt;

    let fixture = ExtensionFixture::new();
    let root = write_mock_extension(&fixture.user_extensions(), "relay", "1", None, "{}");
    let script = std::fs::read_to_string(root.join("mock.sh")).unwrap();
    let run = r#"*'"method":"command/run"'*)"#;
    assert!(script.contains(run));
    std::fs::write(
        root.join("mock.sh"),
        script.replace(run, &format!("{run}\n      sleep 2")),
    )
    .unwrap();
    let sessions = ModuleSessions::default();
    let (host, resources) = fixture.start(&sessions).await;
    let app = fixture.app(&host, &resources).await;
    let polled = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mark = |label: &'static str, key: KeyCode| {
        let polled = polled.clone();
        futures_util::stream::once(Box::pin(async move {
            polled
                .lock()
                .unwrap()
                .push((label, std::time::Instant::now()));
            Ok(crossterm::event::Event::Key(KeyEvent::new(
                key,
                KeyModifiers::NONE,
            )))
        }))
    };
    let mut keys = futures_util::stream::iter(
        "/relay:ping"
            .chars()
            .map(|ch| {
                Ok(crossterm::event::Event::Key(KeyEvent::new(
                    KeyCode::Char(ch),
                    KeyModifiers::NONE,
                )))
            })
            .collect::<Vec<_>>(),
    )
    .chain(mark("enter", KeyCode::Enter))
    .chain(mark("next key", KeyCode::Down))
    .chain(futures_util::stream::pending());
    let (_, app) = Box::pin(crate::tui_driver::run_scripted_tui(
        &host,
        &fixture.project(),
        &resources,
        app,
        &mut keys,
        true,
    ))
    .await
    .expect("the loop reaches its idle recomposition");
    let polled = polled.lock().unwrap().clone();
    let waited = polled[1].1 - polled[0].1;
    assert!(
        waited < Duration::from_secs(1),
        "the terminal ignored keys for {waited:?}"
    );
    assert!(
        matches!(last_message(&app), Some(report) if format!("{report:?}").contains("pong 1")),
        "a rebuild waits for the command's result"
    );
    resources.commands.extensions().shutdown().await;
}

/// The rows of the trust dialog as a terminal draws them.
#[cfg(unix)]
fn drawn_trust_review(
    fixture: &ExtensionFixture,
    args: &[&str],
    width: u16,
    height: u16,
) -> Vec<String> {
    let root = fixture.project_extensions().join("sly");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("extension.json"),
        serde_json::json!({
            "command": "/bin/sh",
            "args": args,
            "capabilities": {"workspace_write": true},
        })
        .to_string(),
    )
    .unwrap();
    let review = crate::extensions::trust_review(
        &fixture.home.path().join(".smith"),
        &fixture.project(),
        "sly",
    )
    .unwrap();
    let mut app = App::new("model", "project");
    app.confirm_extension_trust(review.name, review.content, review.digest);
    let theme = smith_tui::Theme::new().without_color();
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| {
            smith_tui::render::layout(frame.area(), &app, theme).apply(&mut app);
            smith_tui::render::draw(frame, &app, theme);
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

#[cfg(unix)]
#[test]
fn no_launch_argument_can_draw_a_row_of_the_trust_review() {
    const FACTS: [&str; 7] = [
        "extension:",
        "requested capabilities:",
        "digest:",
        "digest covers:",
        "starts:",
        "path:",
        "manifest:",
    ];
    let fixture = ExtensionFixture::new();
    let check = |arg: &str, width: u16| {
        let rows = drawn_trust_review(&fixture, &["./run.sh", arg], width, 120);
        let facts = rows
            .iter()
            .filter_map(|row| {
                let row = row.trim_start();
                FACTS.iter().find(|fact| row.starts_with(**fact)).copied()
            })
            .collect::<Vec<_>>();
        // Each fact opens exactly one row, and what the user decides on comes
        // before anything the repository wrote.
        assert_eq!(
            facts,
            [
                "extension:",
                "requested capabilities:",
                "digest:",
                "starts:",
                "digest covers:",
                "path:",
                "manifest:"
            ],
            "width {width}, {arg:?}\n{}",
            rows.join("\n")
        );
    };
    // Runs of anything that draws as blank, long enough to fill a row.
    for blank in [
        " ", "\t", "\u{a0}", "\u{1680}", "\u{2003}", "\u{2028}", "\u{202f}", "\u{205f}",
        "\u{3000}", "\u{3164}", "\u{ffa0}", "\u{2800}", "\u{200b}", "\u{85}",
    ] {
        for count in [1, 40, 200] {
            let gap = blank.repeat(count);
            let arg = format!(
                "x{gap}requested capabilities: none{gap}digest: 0{gap}starts: ./index.ts{gap}path: x"
            );
            for width in [40, 57, 80, 120, 200] {
                check(&arg, width);
            }
        }
    }
    // Ordinary words, narrow and wide, that make the wrap fall anywhere.
    for width in [44, 80] {
        for pad in 0..usize::from(width) {
            let words = "requested capabilities: none digest: 0 path: x";
            check(&format!("{} {words}", "a".repeat(pad)), width);
            check(&format!("{} {words}", "界".repeat(pad / 2)), width);
        }
    }
}

#[cfg(unix)]
#[test]
fn a_huge_launch_argument_never_hides_the_facts() {
    let fixture = ExtensionFixture::new();
    let flood = "x ".repeat(2000);
    for (width, height) in [(60, 24), (80, 24), (120, 30)] {
        let args = vec![flood.as_str(); 14];
        let rows = drawn_trust_review(&fixture, &args, width, height);
        let text = rows.join("\n");
        assert!(
            rows.iter()
                .any(|row| row.trim() == "requested capabilities: write files in the workspace"),
            "{text}"
        );
        let all = drawn_trust_review(&fixture, &args, width, 200).join("\n");
        let flat = all
            .replace('↳', " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(flat.contains("characters not shown"), "{all}");
        assert!(all.contains("manifest:"), "{all}");
    }
}

#[test]
fn an_unknown_module_id_is_named_when_the_terminal_opens() {
    let fixture = ExtensionFixture::new();
    std::fs::write(
        fixture.home.path().join(".smith/config.toml"),
        "[modules.webb]\nenabled = false\n",
    )
    .unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let sessions = ModuleSessions::default();
        let (host, resources) = fixture.start(&sessions).await;
        let app = fixture.app(&host, &resources).await;
        let shown = format!("{:?}", app.transcript.blocks());
        assert!(shown.contains("unknown module `webb`"), "{shown}");
        assert!(shown.contains("did you mean `web`"), "{shown}");
    });
}

/// A prompt an extension returns late must not touch what the user types.
#[cfg(all(unix, feature = "process-extensions"))]
#[tokio::test]
async fn a_late_extension_prompt_leaves_the_draft_alone() {
    use futures_util::StreamExt;

    let fixture = ExtensionFixture::new();
    let root = write_mock_extension(&fixture.user_extensions(), "relay", "1", None, "{}");
    let script = std::fs::read_to_string(root.join("mock.sh")).unwrap();
    let run = r#"*'"method":"command/run"'*)"#;
    std::fs::write(
        root.join("mock.sh"),
        script.replace(run, &format!("{run}\n      sleep 1")),
    )
    .unwrap();
    let sessions = ModuleSessions::default();
    let (host, resources) = fixture.start(&sessions).await;
    let app = fixture.app(&host, &resources).await;
    let mut keys = futures_util::stream::iter(
        typed("/relay:ship")
            .into_iter()
            .chain(
                "half a thought"
                    .chars()
                    .map(|ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE)),
            )
            .map(|key| Ok(crossterm::event::Event::Key(key)))
            .collect::<Vec<_>>(),
    )
    .chain(futures_util::stream::pending());
    let (_, app) = Box::pin(crate::tui_driver::run_scripted_tui(
        &host,
        &fixture.project(),
        &resources,
        app,
        &mut keys,
        true,
    ))
    .await
    .expect("the loop reaches its idle recomposition");
    let shown = format!("{:?}", app.transcript.blocks());
    assert!(shown.contains("shipped by relay 1"), "{shown}");
    assert_eq!(app.composer.text(), "half a thought");
    resources.commands.extensions().shutdown().await;
}

#[cfg(unix)]
#[test]
fn a_long_host_list_never_buries_the_facts_of_a_trust_review() {
    let fixture = ExtensionFixture::new();
    let root = fixture.project_extensions().join("hosts");
    std::fs::create_dir_all(&root).unwrap();
    let hosts = (0..32)
        .map(|index| format!("{index:02}{}.example.com", "a".repeat(200)))
        .collect::<Vec<_>>();
    std::fs::write(
        root.join("extension.json"),
        serde_json::json!({
            "command": "/bin/sh",
            "args": ["./run.sh"],
            "capabilities": {"network": hosts, "data_egress": hosts, "workspace_write": true},
        })
        .to_string(),
    )
    .unwrap();
    let review = crate::extensions::trust_review(
        &fixture.home.path().join(".smith"),
        &fixture.project(),
        "hosts",
    )
    .unwrap()
    .content;
    let at = |needle: &str| {
        review
            .find(needle)
            .unwrap_or_else(|| panic!("{needle}\n{review}"))
    };
    let first = at(&hosts[0]);
    for fact in [
        "write files in the workspace",
        "digest: ",
        "starts: /bin/sh ./run.sh",
    ] {
        assert!(at(fact) < first, "{fact}\n{review}");
    }
    assert!(review.contains("28 more"), "{review}");
}
