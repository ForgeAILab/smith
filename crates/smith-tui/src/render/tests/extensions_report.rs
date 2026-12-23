use smith_client::extensions_report::{
    ExtensionProblem, ExtensionRow, ExtensionSourceKind, ExtensionStatus, ExtensionTier,
    ExtensionsReport, MAX_STDERR_TAIL_LINES,
};

use super::{App, LocalResult, Theme, transcript_lines};
use crate::theme::Tone;

fn row(id: &str, status: ExtensionStatus) -> ExtensionRow {
    ExtensionRow {
        id: id.into(),
        tier: ExtensionTier::Process,
        source: ExtensionSourceKind::UserLocal,
        description: format!("{id} description"),
        status,
        capabilities: Vec::new(),
        withheld_capabilities: Vec::new(),
        commands: Vec::new(),
        diagnostics: Vec::new(),
        stderr_tail: Vec::new(),
    }
}

fn report() -> ExtensionsReport {
    let mut active = row("review-mode", ExtensionStatus::Active);
    active.capabilities = vec!["session_notify".into()];
    active.withheld_capabilities = vec!["workspace_write".into()];
    active.commands = vec!["review-mode:on".into()];
    active.diagnostics = vec!["observer lagged by 3 events".into()];
    let mut untrusted = row("lint", ExtensionStatus::Untrusted);
    untrusted.source = ExtensionSourceKind::ProjectLocal;
    let mut failed = row("relay", ExtensionStatus::Failed("exited with status 1".into()));
    failed.source = ExtensionSourceKind::Plugin("relay-tools".into());
    failed.stderr_tail = (1..=20).map(|line| format!("stderr-{line:02}")).collect();
    let mut wasm = row("image-filter", ExtensionStatus::Active);
    wasm.tier = ExtensionTier::Wasm;
    ExtensionsReport {
        rows: vec![active, untrusted, failed, wasm],
        problems: vec![ExtensionProblem {
            name: "broken".into(),
            path: Some("/user/.smith/extensions/broken.ext.json".into()),
            reason: "manifest is not valid JSON".into(),
        }],
        runtime_label: Some("bun 1.2.3".into()),
        ignored_settings: vec!["extensions.lint.capabilities ← project config".into()],
    }
}

fn flat_text(app: &App, width: u16) -> String {
    transcript_lines(app, Theme::new().without_color(), width)
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn every_extension_state_renders_with_its_tier_grants_diagnostics_and_problems() {
    let result = LocalResult::Extensions(Box::new(report()));
    assert_eq!(result.title(), "extensions");
    let mut app = App::new("model", "project");
    app.show_local_report(result);
    assert!(app.overlay.is_none());
    for width in [44, 100, 180] {
        let text = flat_text(&app, width);
        for label in [
            "/extensions",
            "review-mode · [process] · active",
            "not sandboxed",
            "session_notify",
            "withheld by you workspace_write",
            "/review-mode:on",
            "observer lagged by 3 events",
            "lint · [process] · untrusted · review with `/extensions trust lint`",
            "project · .smith/extensions",
            "relay · [process] · failed · exited with status 1",
            "plugin relay-tools",
            "image-filter · [sandboxed] · active",
            "not loaded",
            "broken · manifest is not valid JSON",
            "bun 1.2.3",
            "extensions.lint.capabilities ← project config",
            "/extensions reload",
        ] {
            assert!(text.contains(label), "{width}: {label}\n{text}");
        }
    }
}

#[test]
fn a_failed_extension_shows_only_its_bounded_stderr_tail() {
    let mut app = App::new("model", "project");
    app.show_local_report(LocalResult::Extensions(Box::new(report())));
    let text = flat_text(&app, 100);
    let omitted = 20 - MAX_STDERR_TAIL_LINES;
    assert!(
        text.contains(&format!(
            "stderr (last {MAX_STDERR_TAIL_LINES} lines; {omitted} earlier lines in the session log)"
        )),
        "{text}"
    );
    for line in 1..=20 {
        let marker = format!("stderr-{line:02}");
        assert_eq!(text.contains(&marker), line > omitted, "{marker}\n{text}");
    }
}

#[test]
fn the_process_badge_warns_and_failures_use_the_danger_tone() {
    let theme = Theme::new();
    let mut app = App::new("model", "project");
    app.show_local_report(LocalResult::Extensions(Box::new(report())));
    let lines = transcript_lines(&app, theme, 120);
    let styled = |content: &str| {
        lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.contains(content))
            .map(|span| span.style)
    };
    let badges = lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .filter(|span| span.content == "[process]")
        .collect::<Vec<_>>();
    assert_eq!(badges.len(), 3);
    assert!(
        badges
            .iter()
            .all(|span| span.style == theme.style(Tone::Warning))
    );
    assert_eq!(styled("[sandboxed]"), Some(theme.style(Tone::Success)));
    assert_eq!(
        styled("failed · exited with status 1"),
        Some(theme.style(Tone::Danger))
    );
    assert_eq!(styled("stderr-20"), Some(theme.style(Tone::Danger)));
}

#[test]
fn an_empty_listing_says_where_extensions_live() {
    let mut app = App::new("model", "project");
    app.show_local_report(LocalResult::Extensions(Box::default()));
    let text = flat_text(&app, 100);
    assert!(text.contains("no extensions are installed"), "{text}");
    assert!(text.contains("~/.smith/extensions"), "{text}");
}

#[test]
fn help_lists_extension_commands_with_their_descriptions() {
    use smith_client::module_commands::ModuleCommandDescriptor;
    let help = crate::commands::help_in(
        &smith_client::file_commands::CommandCatalog::empty(),
        &[ModuleCommandDescriptor {
            qualified_name: "relay:ping".into(),
            module: "relay".into(),
            description: "Ping the relay".into(),
        }],
    );
    let mut app = App::new("model", "project");
    app.show_local_report(LocalResult::Help(Box::new(help)));
    for width in [44, 120] {
        let text = flat_text(&app, width);
        assert!(text.contains("Extension commands"), "{text}");
        assert!(text.contains("/relay:ping relay · Ping the relay"), "{text}");
    }
}
