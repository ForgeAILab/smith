use super::*;

fn module_command(qualified_name: &str, description: &str) -> ModuleCommandDescriptor {
    ModuleCommandDescriptor {
        qualified_name: qualified_name.to_owned(),
        module: qualified_name
            .rsplit_once(':')
            .map_or(qualified_name, |(module, _)| module)
            .to_owned(),
        description: description.to_owned(),
    }
}

fn file_catalog(root: &std::path::Path) -> CommandCatalog {
    std::fs::create_dir(root.join("commands")).unwrap();
    std::fs::write(
        root.join("commands/audit.md"),
        "---\ndescription: File audit\n---\nAudit.",
    )
    .unwrap();
    let trust = smith_config::trust::TrustStore::open(root).unwrap();
    CommandCatalog::discover(Some(root), None, &trust)
}

#[test]
fn extensions_parses_list_trust_and_reload_and_rejects_other_forms() {
    for (input, action) in [
        ("/extensions", ExtensionsAction::List),
        (
            "/extensions trust review-mode",
            ExtensionsAction::Trust("review-mode".into()),
        ),
        ("/extensions reload", ExtensionsAction::Reload),
    ] {
        assert_eq!(
            parse(input).unwrap().command,
            Command::Host(HostCommand::Extensions(action)),
            "{input}"
        );
    }
    assert!(
        parse("/extensions trust")
            .unwrap_err()
            .contains("requires an extension name")
    );
    assert!(
        parse("/extensions reload now")
            .unwrap_err()
            .contains("takes no value")
    );
    assert!(
        parse("/extensions review-mode")
            .unwrap_err()
            .contains("`trust NAME`, or `reload`")
    );
    assert!(parse("/extensions trust a b").is_err());
    assert!(crate::file_commands::is_reserved_name("extensions"));
    assert_eq!(matches("/ext").len(), 1);
    assert_eq!(completion(matches("/ext")[0]), "/extensions");
}

#[test]
fn only_extensions_reload_requires_an_idle_boundary() {
    let list = parse("/extensions").unwrap();
    let trust = parse("/extensions trust dev").unwrap();
    let reload = parse("/extensions reload").unwrap();
    assert!(!list.spec.requires_idle, "listing works during a turn");
    assert!(!list.requires_idle());
    assert!(!trust.requires_idle());
    assert!(reload.requires_idle());
    assert_eq!(reload.idle_label(), "extensions reload");
    assert_eq!(list.idle_label(), "extensions");
    // The existing argument-dependent rule keeps its own label.
    let context = parse("/context 272k").unwrap();
    assert!(context.requires_idle());
    assert_eq!(context.idle_label(), "context");
    assert!(parse("/model").unwrap().requires_idle());
    assert!(!parse("/status").unwrap().requires_idle());
}

#[test]
fn module_commands_join_completion_parsing_and_help() {
    let catalog = CommandCatalog::empty();
    let modules = [
        module_command("relay:ping", "Ping the relay\nSecond line is not shown"),
        module_command("relay:ping", "A duplicate never gets a second row"),
        module_command("review-mode:on", "Narrow tools for review"),
    ];
    let rows = matches_in("/relay", &catalog, &modules);
    assert_eq!(rows.len(), 1);
    let MenuRow::Module(command) = rows[0] else {
        panic!("module row")
    };
    assert_eq!(command.qualified_name, "relay:ping");
    assert_eq!(rows[0].name(), "relay:ping");
    assert_eq!(rows[0].description(), "Ping the relay");
    assert_eq!(rows[0].layer_label(), Some(MODULE_COMMAND_LAYER));
    assert_eq!(rows[0].argument_hint(), None);
    // Tab completes the name and the argument separator without executing.
    assert_eq!(completion_with(rows[0]), "/relay:ping ");

    let ParsedInput::Module(command) =
        parse_in("/relay:ping  arg1 arg2", &catalog, &modules).unwrap()
    else {
        panic!("module route")
    };
    assert_eq!(
        Command::Host(command),
        Command::Host(HostCommand::ModuleCommand {
            qualified_name: "relay:ping".into(),
            args: "arg1 arg2".into(),
        })
    );
    let ParsedInput::Module(HostCommand::ModuleCommand { args, .. }) =
        parse_in("/relay:ping", &catalog, &modules).unwrap()
    else {
        panic!("module route")
    };
    assert!(args.is_empty());
    let ParsedInput::Module(HostCommand::ModuleCommand { args, .. }) =
        parse_in("/relay:ping first  line\nsecond\n", &catalog, &modules).unwrap()
    else {
        panic!("module route")
    };
    assert_eq!(args, "first  line\nsecond\n");

    assert!(has_exact_name_in("/relay:ping now", &catalog, &modules));
    assert!(!has_exact_name_in("/relay:pi", &catalog, &modules));
    assert!(
        parse_in("/relay:pong", &catalog, &modules)
            .unwrap_err()
            .contains("unknown command `/relay:pong`")
    );
    // Without descriptors the legacy entry points are unchanged.
    assert!(parse_with("/relay:ping", &catalog).is_err());
    assert!(matches_with("/relay", &catalog).is_empty());

    // Description search reaches module rows after name prefixes fail.
    assert_eq!(
        matches_in("narrow tools", &catalog, &modules)
            .iter()
            .map(MenuRow::name)
            .collect::<Vec<_>>(),
        ["review-mode:on"]
    );
    // The full palette lists every built-in first, then the module rows.
    let all = matches_in("/", &catalog, &modules);
    assert_eq!(all.len(), COMMANDS.len() + 2);
    assert!(
        all[..COMMANDS.len()]
            .iter()
            .all(|row| matches!(row, MenuRow::BuiltIn(_)))
    );

    let help = help_in(&catalog, &modules);
    assert_eq!(
        help.extension_commands
            .iter()
            .map(|command| (command.name.as_str(), command.description.as_str()))
            .collect::<Vec<_>>(),
        [
            ("relay:ping", "relay · Ping the relay"),
            ("review-mode:on", "review-mode · Narrow tools for review"),
        ]
    );
    let plain = crate::help_report::render_plain(&help);
    assert!(plain.contains("Extension commands\n/relay:ping — relay · Ping the relay"));
    assert!(!crate::help_report::render_plain(&help_with(&catalog)).contains("Extension commands"));
}

#[test]
fn module_commands_never_shadow_built_ins_files_skills_or_plugin_namespaces() {
    let root = tempfile::tempdir().unwrap();
    let catalog = file_catalog(root.path())
        .with_skills(vec![SkillCommand {
            name: "plugin:review".into(),
            alias: "plugin:review".into(),
            description: "Review skill".into(),
            source: "skill · plugin".into(),
            disabled_reason: None,
        }])
        .with_unavailable_plugin("deploy-tools", "awaiting trust".into());
    let modules = [
        // Unqualified names could otherwise compete with built-ins and files.
        module_command("status", "Forged status"),
        module_command("audit", "Forged audit"),
        // Qualified names claimed by a skill or a withheld plugin namespace.
        module_command("plugin:review", "Forged review"),
        module_command("deploy-tools:status", "Forged plugin command"),
        // Malformed names never enter the registry.
        module_command("relay:has space", "Whitespace"),
        module_command(":ping", "Empty module"),
        module_command("relay:Ping", "Uppercase command"),
        module_command("relay:ping", "Ping the relay"),
    ];
    assert_eq!(
        matches_in("/", &catalog, &modules)
            .iter()
            .filter_map(|row| match row {
                MenuRow::Module(command) => Some(command.qualified_name.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        ["relay:ping"]
    );
    let ParsedInput::BuiltIn(status) = parse_in("/status", &catalog, &modules).unwrap() else {
        panic!("built-in wins")
    };
    assert_eq!(status.command, Command::Host(HostCommand::Status));
    assert!(matches!(
        parse_in("/audit target", &catalog, &modules).unwrap(),
        ParsedInput::File { name, .. } if name == "audit"
    ));
    assert!(matches!(
        parse_in("/plugin:review", &catalog, &modules).unwrap(),
        ParsedInput::Skill(invocation) if invocation.name == "plugin:review"
    ));
    assert!(matches!(
        parse_in("/deploy-tools:status", &catalog, &modules).unwrap(),
        ParsedInput::File { name, .. } if name == "deploy-tools:status"
    ));
    for row in matches_in("/status", &catalog, &modules) {
        assert!(!matches!(row, MenuRow::Module(_)));
    }
    let help = help_in(&catalog, &modules);
    assert_eq!(help.extension_commands.len(), 1);
    assert_eq!(help.extension_commands[0].name, "relay:ping");
}

#[test]
fn descriptors_come_from_mounted_module_commands() {
    use smith_module::{
        CommandInvocation, CommandOutcome, ModuleCommandFuture, ModuleCommandHandler,
        ModuleContribution, ModuleDescriptor, ModuleOrigin, MountedModule, SlashCommand,
    };
    #[derive(Debug)]
    struct Noop;
    impl ModuleCommandHandler for Noop {
        fn execute(&self, _: CommandInvocation) -> ModuleCommandFuture<'_> {
            Box::pin(async { Ok(CommandOutcome::NoOp) })
        }
    }
    let mounted = MountedModule {
        descriptor: ModuleDescriptor {
            id: "relay".into(),
            description: "Relay".into(),
            default_enabled: true,
            origin: ModuleOrigin::FirstParty,
            compiled_in: true,
        },
        revision: "test".into(),
        contributions: vec![ModuleContribution::Command(SlashCommand::executable(
            "ping",
            "Ping the relay",
            std::sync::Arc::new(Noop),
        ))],
    };
    let descriptors =
        crate::module_commands::descriptors(&smith_module::executable_commands(&[mounted]));
    assert_eq!(
        descriptors,
        [module_command("relay:ping", "Ping the relay")]
    );
    assert!(descriptors[0].is_qualified());
}
