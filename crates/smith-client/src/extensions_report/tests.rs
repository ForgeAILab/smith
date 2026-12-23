use super::*;
use crate::local_result::{LocalResult, LocalResultState};

fn row(id: &str, tier: ExtensionTier, status: ExtensionStatus) -> ExtensionRow {
    ExtensionRow {
        id: id.to_owned(),
        tier,
        source: ExtensionSourceKind::UserLocal,
        description: format!("{id} extension"),
        status,
        capabilities: Vec::new(),
        withheld_capabilities: Vec::new(),
        commands: Vec::new(),
        diagnostics: Vec::new(),
        stderr_tail: Vec::new(),
    }
}

#[test]
fn tiers_follow_module_origins_and_a_process_is_never_sandboxed() {
    use std::collections::BTreeSet;
    let process = ModuleOrigin::ProcessHost {
        plugin: "dev".into(),
        requested_capabilities: BTreeSet::new(),
        granted_capabilities: BTreeSet::new(),
        capability_details: Vec::new(),
        withheld_capabilities: Vec::new(),
    };
    let wasm = ModuleOrigin::Sandboxed {
        plugin: "dev".into(),
        requested_capabilities: BTreeSet::new(),
        granted_capabilities: BTreeSet::new(),
        capability_details: Vec::new(),
        withheld_capabilities: Vec::new(),
    };
    for (origin, tier) in [
        (process, ExtensionTier::Process),
        (wasm, ExtensionTier::Wasm),
        (ModuleOrigin::FirstParty, ExtensionTier::BuiltIn),
        (
            ModuleOrigin::ThirdParty {
                crate_name: "crate".into(),
            },
            ExtensionTier::ThirdParty,
        ),
    ] {
        assert_eq!(ExtensionTier::from_origin(&origin), tier);
    }
    assert_eq!(ExtensionTier::Process.label(), "process");
    assert!(ExtensionTier::Process.isolation().contains("not sandboxed"));
    assert_eq!(ExtensionTier::Wasm.label(), "sandboxed");

    let report = ExtensionsReport {
        rows: vec![row("dev", ExtensionTier::Process, ExtensionStatus::Active)],
        ..ExtensionsReport::default()
    };
    let plain = render_plain(&report);
    let header = plain.lines().next().unwrap();
    assert_eq!(header, "dev · process · active");
    assert!(
        !plain
            .lines()
            .any(|line| line.contains("sandboxed") && !line.contains("not sandboxed")),
        "{plain}"
    );
}

#[test]
fn statuses_follow_module_states_and_name_their_resolution() {
    use smith_module::ModuleBlockReason;
    for (state, status) in [
        (ModuleState::Mounted, ExtensionStatus::Active),
        (ModuleState::Off, ExtensionStatus::Off),
        (
            ModuleState::NotBuilt,
            ExtensionStatus::Inactive("not supported in this build".into()),
        ),
        (
            ModuleState::Failed {
                reason: "exited with status 1".into(),
            },
            ExtensionStatus::Failed("exited with status 1".into()),
        ),
        (
            ModuleState::Blocked {
                reason: ModuleBlockReason::Requirement("relay".into()),
            },
            ExtensionStatus::Inactive("requires relay".into()),
        ),
        (
            ModuleState::Inactive {
                reason: "no runtime".into(),
                setup_hint: None,
            },
            ExtensionStatus::Inactive("no runtime".into()),
        ),
    ] {
        assert_eq!(ExtensionStatus::from_module_state(&state), status);
    }
    let mut project = row("dev", ExtensionTier::Process, ExtensionStatus::Untrusted);
    project.source = ExtensionSourceKind::ProjectLocal;
    assert_eq!(
        project.status_label(),
        "untrusted · review with `/extensions trust dev`"
    );
    let mut plugin = row("dev", ExtensionTier::Process, ExtensionStatus::Changed);
    plugin.source = ExtensionSourceKind::Plugin("relay-tools".into());
    assert!(
        plugin
            .status_label()
            .contains("smith plugin update relay-tools")
    );
}

#[test]
fn stderr_tails_are_bounded_cleaned_and_count_omitted_lines() {
    let mut failed = row(
        "dev",
        ExtensionTier::Process,
        ExtensionStatus::Failed("exited with status 1".into()),
    );
    failed.stderr_tail = (1..=20).map(|line| format!("line {line}")).collect();
    failed.stderr_tail.push("\u{1b}[31mred\u{7}\tend".into());
    failed
        .stderr_tail
        .push("x".repeat(MAX_STDERR_LINE_CHARS + 10));
    let (omitted, lines) = failed.stderr_window();
    assert_eq!(omitted, 22 - MAX_STDERR_TAIL_LINES);
    assert_eq!(lines.len(), MAX_STDERR_TAIL_LINES);
    assert_eq!(lines[0], format!("line {}", omitted + 1));
    assert_eq!(lines[lines.len() - 2], "[31mred end");
    let long = lines.last().unwrap();
    assert_eq!(long.chars().count(), MAX_STDERR_LINE_CHARS);
    assert!(long.ends_with('…'));

    let plain = render_plain(&ExtensionsReport {
        rows: vec![failed],
        ..ExtensionsReport::default()
    });
    assert!(plain.contains("dev · process · failed · exited with status 1"));
    assert!(plain.contains("stderr (last 12 lines; 10 earlier lines in the session log):"));
    assert!(!plain.contains("line 10\n"), "{plain}");
    assert!(plain.contains("    line 20"));
    assert!(!plain.contains('\u{1b}'));
}

#[test]
fn full_report_lists_capabilities_commands_problems_and_settings() {
    let mut active = row(
        "review-mode",
        ExtensionTier::Process,
        ExtensionStatus::Active,
    );
    active.capabilities = vec!["model (4 calls per turn)".into(), "session_notify".into()];
    active.withheld_capabilities = vec!["workspace_write".into()];
    active.commands = vec!["review-mode:on".into(), "review-mode:off".into()];
    active.diagnostics = vec!["observer lagged\nby 3 events".into()];
    active.stderr_tail = vec!["ready".into()];
    let mut untrusted = row("lint", ExtensionTier::Process, ExtensionStatus::Untrusted);
    untrusted.source = ExtensionSourceKind::ProjectLocal;
    let report = ExtensionsReport {
        rows: vec![active, untrusted],
        problems: vec![
            ExtensionProblem {
                name: "broken".into(),
                path: Some("/user/.smith/extensions/broken.ext.json".into()),
                reason: "manifest is not valid JSON".into(),
            },
            ExtensionProblem {
                name: "orphan".into(),
                path: None,
                reason: "no entrypoint".into(),
            },
        ],
        runtime_label: Some("bun 1.2.3".into()),
        ignored_settings: vec!["extensions.lint.capabilities ← project config".into()],
    };
    let plain = render_plain(&report);
    for expected in [
        "review-mode · process · active",
        "  tier: subprocess with your OS access; not sandboxed",
        "  source: user · ~/.smith/extensions",
        "  capabilities: model (4 calls per turn), session_notify",
        "  withheld by you: workspace_write",
        "  commands: /review-mode:on, /review-mode:off",
        "  diagnostic: observer lagged by 3 events",
        "  stderr (last 1 line):\n    ready",
        "lint · process · untrusted · review with `/extensions trust lint`",
        "  source: project · .smith/extensions",
        "  capabilities: none",
        "not loaded\n  broken · manifest is not valid JSON · /user/.smith/extensions/broken.ext.json",
        "  orphan · no entrypoint",
        "script runtime: bun 1.2.3",
        "  extensions.lint.capabilities ← project config",
        GUIDANCE,
    ] {
        assert!(plain.contains(expected), "{expected}\n---\n{plain}");
    }
    let result = LocalResult::Extensions(Box::new(report));
    assert_eq!(result.title(), "extensions");
    assert_eq!(result.state(), LocalResultState::Info);
}

#[test]
fn an_empty_report_says_where_extensions_live() {
    let report = ExtensionsReport::default();
    let plain = render_plain(&report);
    assert!(plain.starts_with("no extensions are installed"));
    assert!(plain.contains("~/.smith/extensions"));
    assert_eq!(
        LocalResult::Extensions(Box::new(report)).state(),
        LocalResultState::Empty
    );
}
