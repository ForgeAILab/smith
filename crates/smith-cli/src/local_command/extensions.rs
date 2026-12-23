//! `/extensions` listings and trust review, and executable module commands.

use smith_client::commands::ExtensionsAction;
use smith_client::extensions_report::{
    ExtensionProblem, ExtensionRow, ExtensionSourceKind, ExtensionStatus, ExtensionTier,
    ExtensionsReport,
};
use smith_client::local_result::LocalResult;
use smith_client::message_report::MessageReport;
use smith_config::extensions::LocalExtensionLayer;
use smith_module::{CommandMessageState, CommandOutcome, ModuleOrigin, ModuleReport, ModuleState};
use smith_runtime::host::HostSession;
use smith_tui::app::{Action, App, PreparedSubmission};

use super::CommandReport;
use crate::extensions::{Admission, ExtensionContext, LocalEntry};

const TITLE: &str = "extensions";

pub(super) fn command(
    host: &HostSession,
    context: &ExtensionContext,
    action: ExtensionsAction,
) -> CommandReport {
    match action {
        ExtensionsAction::List => {
            CommandReport::Show(LocalResult::Extensions(Box::new(report(host, context))))
        }
        ExtensionsAction::Trust(name) => {
            match crate::extensions::trust_review(context.user_root(), context.project(), &name) {
                Ok(review) => CommandReport::ExtensionTrust {
                    name: review.name,
                    content: review.content,
                    digest: review.digest,
                },
                Err(message) => error(message),
            }
        }
        // The interactive loop turns a reload into a safe-boundary rebuild
        // before a command reaches the host.
        ExtensionsAction::Reload => error(
            "`/extensions reload` applies at the interactive session's idle boundary".to_owned(),
        ),
    }
}

fn error(message: String) -> CommandReport {
    CommandReport::Show(LocalResult::Message(Box::new(MessageReport::Error {
        title: TITLE.to_owned(),
        message,
    })))
}

/// Every local extension and plugin WASM or process module, with live state.
pub(crate) fn report(host: &HostSession, context: &ExtensionContext) -> ExtensionsReport {
    let modules = host.runtime().module_report();
    let commands = host.module_commands();
    let commands_of = |id: &str| {
        commands
            .iter()
            .filter(|command| command.module == id)
            .map(|command| command.qualified_name.clone())
            .collect::<Vec<_>>()
    };
    let local = context.local();
    let local_ids = local.module_ids();
    let mut rows = local
        .entries
        .iter()
        .map(|entry| {
            let live = entry
                .composes()
                .then(|| {
                    modules
                        .iter()
                        .find(|module| module.descriptor.id == entry.module_id)
                })
                .flatten()
                .or_else(|| {
                    entry
                        .composes()
                        .then(|| context.report(&entry.module_id))
                        .flatten()
                });
            local_row(entry, live, commands_of(&entry.module_id), context)
        })
        .collect::<Vec<_>>();
    rows.extend(
        modules
            .iter()
            .filter(|module| !local_ids.contains(&module.descriptor.id))
            .filter_map(|module| plugin_row(module, commands_of(&module.descriptor.id), context)),
    );
    rows.sort_by(|left, right| left.id.cmp(&right.id));
    let scripts = local.entries.iter().any(|entry| {
        matches!(
            &entry.extension.launch,
            smith_config::extensions::LocalExtensionLaunch::Entry { path, .. }
                if crate::modules::process::is_script(path)
        )
    }) || rows.iter().any(|row| {
        row.tier == ExtensionTier::Process
            && !matches!(
                row.source,
                ExtensionSourceKind::UserLocal | ExtensionSourceKind::ProjectLocal
            )
    });
    ExtensionsReport {
        rows,
        problems: local
            .problems
            .iter()
            .map(|problem| ExtensionProblem {
                name: format!("{} · {}", problem.name, problem.layer.as_str()),
                path: Some(smith_config::extensions::display_text(
                    &problem.path.display().to_string(),
                )),
                reason: problem.reason.clone(),
            })
            .collect(),
        runtime_label: scripts.then(|| runtime_label(context.configured_runtime())),
        ignored_settings: context.ignored_settings().to_vec(),
    }
}

fn local_row(
    entry: &LocalEntry,
    live: Option<&ModuleReport>,
    commands: Vec<String>,
    context: &ExtensionContext,
) -> ExtensionRow {
    let requested = entry.requested().labels();
    let mut diagnostics = Vec::new();
    let status = match &entry.admission {
        Admission::Untrusted | Admission::Denied => ExtensionStatus::Untrusted,
        Admission::Changed => ExtensionStatus::Changed,
        Admission::Shadowed => ExtensionStatus::Inactive(
            entry
                .admission
                .refusal(entry)
                .unwrap_or_else(|| "shadowed".to_owned()),
        ),
        Admission::Conflict(reason) | Admission::TrustUnavailable(reason) => {
            ExtensionStatus::Failed(reason.clone())
        }
        Admission::Admitted => live.map_or_else(
            || ExtensionStatus::Inactive("not composed in this session".to_owned()),
            |module| status_of(&module.current_state()),
        ),
    };
    let (capabilities, withheld) = match (&entry.admission, live.map(|m| &m.descriptor.origin)) {
        (
            Admission::Admitted,
            Some(ModuleOrigin::ProcessHost {
                capability_details,
                withheld_capabilities,
                ..
            }),
        ) => (capability_details.clone(), withheld_capabilities.clone()),
        _ => {
            if !requested.is_empty() {
                diagnostics.push(format!("requests: {}", requested.join(", ")));
            }
            (Vec::new(), Vec::new())
        }
    };
    if entry.admission == Admission::Admitted {
        diagnostics.extend(health_diagnostics(live));
    }
    if entry.extension.layer == LocalExtensionLayer::Project
        && entry.admission == Admission::Admitted
    {
        diagnostics.push(format!(
            "trusted digest {}",
            &entry.extension.digest.as_hex()[..16]
        ));
    }
    ExtensionRow {
        id: entry.extension.name.clone(),
        tier: ExtensionTier::Process,
        source: match entry.extension.layer {
            LocalExtensionLayer::User => ExtensionSourceKind::UserLocal,
            LocalExtensionLayer::Project => ExtensionSourceKind::ProjectLocal,
        },
        description: entry.description(),
        status,
        capabilities,
        withheld_capabilities: withheld,
        commands,
        diagnostics,
        stderr_tail: context.stderr_tail(&entry.module_id),
    }
}

fn plugin_row(
    module: &ModuleReport,
    commands: Vec<String>,
    context: &ExtensionContext,
) -> Option<ExtensionRow> {
    let (plugin, details, withheld) = match &module.descriptor.origin {
        ModuleOrigin::ProcessHost {
            plugin,
            capability_details,
            withheld_capabilities,
            ..
        }
        | ModuleOrigin::Sandboxed {
            plugin,
            capability_details,
            withheld_capabilities,
            ..
        } => (plugin, capability_details, withheld_capabilities),
        ModuleOrigin::FirstParty | ModuleOrigin::ThirdParty { .. } => return None,
    };
    let tier = ExtensionTier::from_origin(&module.descriptor.origin);
    Some(ExtensionRow {
        id: module.descriptor.id.clone(),
        tier,
        source: ExtensionSourceKind::Plugin(plugin.clone()),
        description: module.descriptor.description.clone(),
        status: status_of(&module.current_state()),
        capabilities: details.clone(),
        withheld_capabilities: withheld.clone(),
        commands,
        diagnostics: health_diagnostics(Some(module)),
        stderr_tail: if tier == ExtensionTier::Process {
            context.stderr_tail(&module.descriptor.id)
        } else {
            Vec::new()
        },
    })
}

/// Contribution and health diagnostics the session recorded for a module.
fn health_diagnostics(module: Option<&ModuleReport>) -> Vec<String> {
    module
        .and_then(|module| module.health.as_ref())
        .map(|health| health.contribution_diagnostics())
        .unwrap_or_default()
}

fn status_of(state: &ModuleState) -> ExtensionStatus {
    ExtensionStatus::from_module_state(state)
}

/// The script runtime local and plugin TypeScript extensions run under.
fn runtime_label(configured: Option<&str>) -> String {
    #[cfg(feature = "process-extensions")]
    {
        match smith_process_host::resolve_js_runtime(configured) {
            Ok(path) => {
                let name = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default();
                format!("{name} · {}", path.display())
            }
            Err(error) => format!("unavailable · {error}"),
        }
    }
    #[cfg(not(feature = "process-extensions"))]
    {
        let _ = configured;
        "process extensions are not supported in this build".to_owned()
    }
}

/// One finished `/<module>:<command>`: its qualified name and outcome.
pub(crate) type FinishedCommand = (
    String,
    Result<CommandOutcome, agent_runtime_core::error::RuntimeError>,
);

/// Runs `/<module>:<command>` for an interactive session, without the app, so
/// the terminal loop can keep running beside it.
pub(crate) async fn execute(
    host: &HostSession,
    qualified_name: String,
    args: String,
) -> FinishedCommand {
    let outcome = host.run_module_command(&qualified_name, &args, true).await;
    (qualified_name, outcome)
}

/// Presents a finished command. A `Message` renders as a local result that
/// never enters model history; a `SubmitPrompt` returns the ordinary submission
/// action, so approvals and limits apply.
pub(crate) fn present(app: &mut App, finished: FinishedCommand) -> Option<Action> {
    match finished {
        (
            qualified_name,
            Ok(CommandOutcome::SubmitPrompt {
                text,
                display_label,
            }),
        ) => Some(
            app.submit_beside_draft(PreparedSubmission::from_file_command(
                display_label.unwrap_or_else(|| format!("/{qualified_name}")),
                text,
            )),
        ),
        (_, Ok(CommandOutcome::NoOp)) => None,
        (qualified_name, outcome) => {
            app.show_local_report(message_result(&qualified_name, outcome));
            None
        }
    }
}

/// The local result for a `Message` outcome or a failed command.
pub(crate) fn message_result(
    qualified_name: &str,
    outcome: Result<CommandOutcome, agent_runtime_core::error::RuntimeError>,
) -> LocalResult {
    let report = match outcome {
        Ok(CommandOutcome::Message { title, body, state }) => match state {
            CommandMessageState::Info => MessageReport::Notice {
                title,
                message: body,
            },
            CommandMessageState::Empty => MessageReport::Empty {
                title,
                message: body,
            },
            CommandMessageState::Error => MessageReport::Error {
                title,
                message: body,
            },
        },
        Ok(CommandOutcome::NoOp | CommandOutcome::SubmitPrompt { .. }) => MessageReport::Empty {
            title: qualified_name.to_owned(),
            message: String::new(),
        },
        Err(error) => MessageReport::Error {
            title: qualified_name.to_owned(),
            message: error.to_string(),
        },
    };
    LocalResult::Message(Box::new(report))
}
