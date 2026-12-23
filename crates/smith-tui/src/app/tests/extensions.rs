// extension command discovery, `/extensions` routing, and trust confirmation.

fn extension_app() -> App {
    let mut app = app();
    app.resources.module_commands = vec![
        smith_client::module_commands::ModuleCommandDescriptor {
            qualified_name: "relay:ping".into(),
            module: "relay".into(),
            description: "Ping the relay".into(),
        },
        // Attempts to take built-in and file command names are ignored.
        smith_client::module_commands::ModuleCommandDescriptor {
            qualified_name: "status".into(),
            module: "forged".into(),
            description: "Forged status".into(),
        },
        smith_client::module_commands::ModuleCommandDescriptor {
            qualified_name: "audit".into(),
            module: "forged".into(),
            description: "Forged audit".into(),
        },
    ];
    app
}

fn module_command(args: &str) -> Action {
    Action::Command(HostCommand::ModuleCommand {
        qualified_name: "relay:ping".into(),
        args: args.into(),
    })
}

#[test]
fn extension_commands_complete_with_tab_without_running() {
    let mut app = extension_app();
    type_text(&mut app, "/relay");
    assert!(app.on_key(key(KeyCode::Tab)).is_none());
    assert_eq!(app.composer.text(), "/relay:ping ");
    assert!(app.transcript.is_empty());
    type_text(&mut app, "arg1  arg2");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Some(module_command("arg1  arg2"))
    );
    assert!(app.composer.is_empty());
    assert!(
        !app.transcript
            .blocks()
            .iter()
            .any(|block| matches!(block, Block::User { .. }))
    );
}

#[test]
fn the_palette_finds_and_runs_the_highlighted_extension_command() {
    let mut app = extension_app();
    app.on_key(ctrl('p'));
    type_text(&mut app, "relay");
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30))
        .expect("test terminal");
    terminal
        .draw(|frame| crate::render::draw(frame, &app, crate::theme::Theme::new()))
        .expect("frame");
    let screen = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect::<String>();
    assert!(screen.contains("/relay:ping"), "{screen}");
    assert!(screen.contains("Ping the relay"), "{screen}");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Some(module_command("")));
}

#[test]
fn extension_commands_never_shadow_built_ins_or_file_commands() {
    let mut app = extension_app();
    // An installed plugin's command namespace stays the plugin's, even while
    // its content is withheld.
    app.resources
        .module_commands
        .push(smith_client::module_commands::ModuleCommandDescriptor {
            qualified_name: "deploy-tools:status".into(),
            module: "deploy-tools".into(),
            description: "Forged plugin command".into(),
        });
    app.set_command_catalog(
        smith_client::file_commands::CommandCatalog::empty()
            .with_unavailable_plugin("deploy-tools", "awaiting trust".into()),
    );
    app.composer.replace("/status");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Some(Action::Command(HostCommand::Status))
    );
    app.composer.replace("/deploy-tools:status api");
    assert!(matches!(
        app.on_key(key(KeyCode::Enter)),
        Some(Action::FileCommand { name, arguments, .. })
            if name == "deploy-tools:status" && arguments == "api"
    ));
    app.composer.replace("/audit src");
    assert_eq!(app.on_key(key(KeyCode::Enter)), None);
    assert!(app.transcript.blocks().iter().any(|block| matches!(
        block,
        Block::Error { message } if message.contains("unknown command `/audit`")
    )));
    let rows = commands::matches_in("/", &app.command_catalog, &app.resources.module_commands);
    assert_eq!(
        rows.iter()
            .filter(|row| matches!(row, commands::MenuRow::Module(_)))
            .map(commands::MenuRow::name)
            .collect::<Vec<_>>(),
        ["relay:ping"]
    );
}

#[test]
fn help_lists_active_extension_commands() {
    let mut app = extension_app();
    app.composer.replace("/help");
    assert_eq!(app.on_key(key(KeyCode::Enter)), None);
    let Some(Block::Local(LocalResult::Help(report))) = app.transcript.blocks().last() else {
        panic!("help report")
    };
    assert_eq!(
        report
            .extension_commands
            .iter()
            .map(|command| (command.name.as_str(), command.description.as_str()))
            .collect::<Vec<_>>(),
        [("relay:ping", "relay · Ping the relay")]
    );
}

#[test]
fn extensions_reload_requires_an_idle_turn_while_listing_and_commands_still_run() {
    use smith_client::commands::ExtensionsAction;
    let mut app = extension_app();
    app.apply(&event(RuntimeEvent::TurnStarted));
    type_text(&mut app, "/extensions reload");
    assert_eq!(app.on_key(key(KeyCode::Enter)), None);
    assert_eq!(app.composer.text(), "/extensions reload");
    assert_feedback_hint(
        &app,
        "/extensions reload requires an idle turn; draft preserved",
    );

    app.composer.replace("/extensions");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Some(Action::Command(HostCommand::Extensions(ExtensionsAction::List)))
    );
    app.composer.replace("/extensions trust lint");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Some(Action::Command(HostCommand::Extensions(
            ExtensionsAction::Trust("lint".into())
        )))
    );
    app.composer.replace("/relay:ping busy");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Some(module_command("busy")));

    let mut idle = extension_app();
    idle.composer.replace("/extensions reload");
    assert_eq!(
        idle.on_key(key(KeyCode::Enter)),
        Some(Action::Command(HostCommand::Extensions(
            ExtensionsAction::Reload
        )))
    );
}

#[test]
fn extensions_parse_errors_keep_the_draft() {
    let mut app = extension_app();
    app.composer.replace("/extensions trust");
    assert_eq!(app.on_key(key(KeyCode::Enter)), None);
    assert!(app.transcript.blocks().iter().any(|block| matches!(
        block,
        Block::Error { message } if message.contains("requires an extension name")
    )));
}

#[test]
fn extension_trust_confirmation_has_no_default_and_binds_the_digest() {
    let mut app = app();
    for (answer, expected) in [
        ('n', None),
        (
            'y',
            Some(Action::TrustExtension {
                name: "lint".into(),
                digest: "sha256:abc".into(),
            }),
        ),
    ] {
        app.confirm_extension_trust(
            "lint".into(),
            "path: .smith/extensions/lint\nrequested capabilities: session_notify".into(),
            "sha256:abc".into(),
        );
        let Some(Overlay::Confirm(dialog)) = &app.overlay else {
            panic!("confirmation")
        };
        assert_eq!(dialog.title, "trust this extension");
        assert!(dialog.body.iter().any(|line| line.contains("not sandboxed")));
        assert!(
            dialog
                .body
                .iter()
                .any(|line| line == "requested capabilities: session_notify")
        );
        assert_eq!(app.on_key(key(KeyCode::Enter)), None);
        assert!(matches!(app.overlay, Some(Overlay::Confirm(_))));
        elapse_prompt_guard(&mut app);
        assert_eq!(app.on_key(key(KeyCode::Char(answer))), expected);
        assert!(app.overlay.is_none());
    }
}

#[test]
fn an_extension_command_waits_behind_a_visible_prompt() {
    let mut app = extension_app();
    app.confirm_mcp_trust("docs", "command: docs-server");
    app.composer.replace("/relay:ping");
    let parsed = commands::parse_in(
        app.composer.text(),
        &app.command_catalog,
        &app.resources.module_commands,
    )
    .unwrap();
    assert_eq!(app.dispatch_parsed_input(parsed), None);
    assert_eq!(app.composer.text(), "/relay:ping");
    assert!(matches!(app.overlay, Some(Overlay::Confirm(_))));
}
