//! Explicit plugin transactions: print the inspected snapshot before trusting it.

use std::io::{BufRead, IsTerminal};
use std::path::Path;

use anyhow::Result;
use smith_config::resolve::{ConfigReadiness, ResolveRequest, inspect, resolve_plugin_selection};
use smith_config::trust::{ExecutableKind, TrustDecision, TrustStore};
use smith_plugin::{PathVariables, PluginSource, PluginStore, PreparedPlugin, PreparedUpdate};

mod review;
pub(crate) use review::Review;
use smith_config::extensions::name_text;

use crate::cli::{MarketplaceAction, PluginAction};
use crate::plugins::{
    PluginCatalog, capability_parts, inventory_components, mcp_target, open_store, process_target,
    record_trust, source_label,
};

pub(crate) fn run(action: PluginAction) -> Result<()> {
    let project = std::env::current_dir()?;
    let request = ResolveRequest::new(&project)
        .with_env(std::env::vars())
        .with_known_modules(crate::modules::known_modules());
    let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let width = std::io::stdout()
        .is_terminal()
        .then(|| crossterm::terminal::size().map_or(80, |(columns, _)| usize::from(columns)));
    review_with(
        action,
        request,
        terminal,
        &mut std::io::stdin().lock(),
        &mut Review::new(&mut std::io::stdout().lock(), width),
    )
}

/// [`run`] for tests, with whole lines as output that is not a terminal gets.
#[cfg(test)]
pub(crate) fn run_with(
    action: PluginAction,
    request: ResolveRequest,
    terminal: bool,
    input: &mut impl BufRead,
    output: &mut impl std::io::Write,
) -> Result<()> {
    review_with(
        action,
        request,
        terminal,
        input,
        &mut Review::new(output, None),
    )
}

/// Runs one action. Errors quote manifests and paths too, and are printed
/// beside the review, so they leave here as one escaped line.
pub(crate) fn review_with(
    action: PluginAction,
    request: ResolveRequest,
    terminal: bool,
    input: &mut impl BufRead,
    output: &mut Review<'_>,
) -> Result<()> {
    perform(action, request, terminal, input, output).map_err(|error| {
        anyhow::anyhow!(smith_config::extensions::display_line(&format!(
            "{error:#}"
        )))
    })
}

fn perform(
    action: PluginAction,
    mut request: ResolveRequest,
    terminal: bool,
    input: &mut impl BufRead,
    output: &mut Review<'_>,
) -> Result<()> {
    let user_root = match &request.home_dir {
        Some(home) => home.join(".smith"),
        None => smith_config::credential::user_state_root()?,
    };
    let project = request.start_dir.canonicalize()?;
    let store = open_store(&user_root);
    match action {
        PluginAction::Add { source, yes } => {
            let prepared = store.prepare_install(&PluginSource::parse(&source)?, None)?;
            let name = &prepared.inventory().manifest.name;
            if store
                .list()?
                .iter()
                .any(|installed| installed.name == *name)
            {
                update(
                    &store,
                    &user_root,
                    &project,
                    store.prepare_replacement(prepared)?,
                    yes,
                    terminal,
                    input,
                    output,
                )?;
            } else {
                show_inventory(&store, &project, &prepared, output)?;
                if confirm("Install and trust? [y/N]", yes, terminal, input, output)? {
                    let installed = store.commit_install(prepared)?;
                    record_trust(
                        &user_root,
                        &installed.name,
                        &installed.digest,
                        TrustDecision::Allow,
                    )?;
                    output.line(&format!("Installed and trusted `{}`", installed.name))?;
                }
            }
        }
        PluginAction::List => {
            if request.catalog.is_none() {
                request = request.with_catalog(
                    smith_runtime::model_catalog::CatalogLoader::production(&user_root)?
                        .snapshot()?,
                );
            }

            let catalog = PluginCatalog::discover(&user_root)?;
            request.known_plugins = catalog.known_plugins();
            let report = match inspect(&request) {
                ConfigReadiness::Ready(resolution) => {
                    catalog.resolve(&resolution.config, &project)?.report(
                        &user_root,
                        &resolution.config.plugins,
                        &resolution.config.unknown_plugins,
                        &project,
                    )?
                }
                ConfigReadiness::Unconfigured(_) => {
                    let selection = resolve_plugin_selection(&request)?;
                    catalog.selection_report(
                        &selection.plugins,
                        &selection.unknown_plugins,
                        &project,
                    )?
                }
                ConfigReadiness::Invalid(error) => return Err(error.into()),
            };
            for line in smith_client::plugins_report::render_plain(&report).lines() {
                output.line(line)?;
            }
        }
        PluginAction::Update { name, yes } => {
            let names = match name {
                Some(name) => vec![name],
                None => store
                    .list()?
                    .into_iter()
                    .map(|installed| installed.name)
                    .collect(),
            };
            if names.is_empty() {
                output.line("no plugins are installed")?;
            }
            for name in names {
                update(
                    &store,
                    &user_root,
                    &project,
                    store.prepare_update(&name)?,
                    yes,
                    terminal,
                    input,
                    output,
                )?;
            }
        }
        PluginAction::Remove { name, delete_data } => {
            let mut trust = TrustStore::open(&user_root)?;
            let installed = store.remove(&name, delete_data)?;
            trust.forget_executable(
                &user_root.join("plugins"),
                ExecutableKind::Extension,
                &installed.name,
            )?;
            output.line(&format!(
                "Removed `{name}`; data {}",
                if delete_data { "deleted" } else { "kept" }
            ))?;
        }
        PluginAction::Marketplace(action) => marketplace(&store, action, output)?,
    }
    Ok(())
}

fn confirm(
    prompt: &str,
    yes: bool,
    terminal: bool,
    input: &mut impl BufRead,
    output: &mut Review<'_>,
) -> Result<bool> {
    if yes {
        return Ok(true);
    }
    anyhow::ensure!(
        terminal,
        "plugin installation and trust require a terminal confirmation; pass --yes to confirm the printed inventory without a terminal"
    );
    output.prompt(prompt)?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    let accepted = matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
    if !accepted {
        output.line("Cancelled; installed content and trust unchanged")?;
    }
    Ok(accepted)
}

fn show_inventory(
    store: &PluginStore,
    project: &Path,
    prepared: &PreparedPlugin,
    output: &mut Review<'_>,
) -> Result<()> {
    let inventory = prepared.inventory();
    let name = &inventory.manifest.name;
    let root = store.install_directory(name, &inventory.digest)?;
    let data = store.data_directory(name)?;
    output.line(&format!(
        "Plugin {name} · version {}",
        inventory
            .manifest
            .version
            .as_deref()
            .unwrap_or("unspecified")
    ))?;
    output.line(&format!("digest: {}", inventory.digest))?;
    output.line(&format!("source: {}", source_label(prepared.source())))?;
    output.line(&format!(
        "resolved commit: {}",
        prepared.resolved_commit().unwrap_or("none (local source)")
    ))?;
    let (mut loaded, not_loaded) = inventory_components(
        inventory,
        PathVariables {
            plugin_root: &root,
            plugin_data: &data,
            project_dir: project,
        },
    );
    // Code that runs comes first; a bundle may hold any number of skills.
    loaded.sort_by_key(|component| match component.kind.as_str() {
        smith_client::plugins_report::PROCESS_MODULE_KIND => 0,
        smith_client::plugins_report::SANDBOXED_MODULE_KIND => 1,
        "MCP server" => 2,
        _ => 3,
    });
    for (label, components) in [("will load", loaded), ("will not load", not_loaded)] {
        for component in components {
            output.line(&format!(
                "  {label}: {} {}{}",
                component.kind,
                component.name,
                component
                    .detail
                    .map_or_else(String::new, |detail| format!(" · {detail}"))
            ))?;
        }
    }
    Ok(())
}

/// One changed module: what is newly requested, then what starts, then the
/// complete old and new capabilities.
fn write_capability_change(
    output: &mut Review<'_>,
    tier: &str,
    name: &str,
    old: &[String],
    new: &[String],
    added: &[String],
    targets: Option<(String, String)>,
) -> Result<()> {
    let (summary, hosts) = capability_parts(added);
    output.line(&format!(
        "  changed {tier} module {name}: newly requested capabilities [{summary}] require confirmation"
    ))?;
    if let Some((old, new)) = targets {
        output.line(&format!("    old: {old}"))?;
        output.line(&format!("    new: {new}"))?;
    }
    for (label, labels) in [("old", old), ("new", new)] {
        let (summary, _) = capability_parts(labels);
        output.line(&format!("    {label}: capabilities [{summary}]"))?;
    }
    if !hosts.is_empty() {
        output.line(&format!("    new: hosts{hosts}"))?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn update(
    store: &PluginStore,
    user_root: &Path,
    project: &Path,
    update: PreparedUpdate,
    yes: bool,
    terminal: bool,
    input: &mut impl BufRead,
    output: &mut Review<'_>,
) -> Result<()> {
    let unchanged = update.installed.digest == update.prepared.inventory().digest;
    // An unchanged source can still restore locally edited files or explicitly
    // approve a bundle whose previous installation has no allow decision.
    if unchanged
        && !update.discards_local_changes
        && crate::plugins::trust_status(
            user_root,
            &update.installed.name,
            &update.installed.digest,
        )?
        .allows_execution()
    {
        output.line(&format!("{}: Already up to date", update.installed.name))?;
        return Ok(());
    }
    show_inventory(store, project, &update.prepared, output)?;
    if let Some(reason) = &update.previous_failure {
        output.line(&format!("Installed inventory unavailable: {reason}; the fetched inventory replaces it on confirmation."))?;
    }
    if update.discards_local_changes {
        output.line("Local edits to the installed plugin will be discarded on confirmation.")?;
    }
    let diff = &update.difference;
    for (kind, label, names) in [
        ("skill", "added", &diff.added_skills),
        ("skill", "removed", &diff.removed_skills),
        ("skill", "changed", &diff.changed_skills),
        ("command", "added", &diff.added_commands),
        ("command", "removed", &diff.removed_commands),
        ("command", "changed", &diff.changed_commands),
    ] {
        for name in names {
            output.line(&format!("  {label}: {kind} {name}"))?;
        }
    }
    for (label, modules) in [
        ("added", &diff.added_modules),
        ("removed", &diff.removed_modules),
    ] {
        for module in modules {
            let (summary, hosts) = capability_parts(&module.capabilities.labels());
            output.line(&format!(
                "  {label} sandboxed module {}: {summary}{hosts}",
                name_text(&module.id)
            ))?;
        }
    }
    for change in &diff.changed_modules {
        let added = change
            .new
            .capabilities
            .labels()
            .into_iter()
            .filter(|label| !change.old.capabilities.labels().contains(label))
            .collect::<Vec<_>>();
        write_capability_change(
            output,
            "sandboxed",
            &name_text(&change.name),
            &change.old.capabilities.labels(),
            &change.new.capabilities.labels(),
            &added,
            None,
        )?;
    }
    for (label, modules) in [
        ("added", &diff.added_process_modules),
        ("removed", &diff.removed_process_modules),
    ] {
        for module in modules {
            let (summary, hosts) = capability_parts(&module.capabilities.labels());
            output.line(&format!(
                "  {label} process module {}: requested: {summary} · {}{hosts}",
                name_text(&module.id),
                process_target(module)
            ))?;
        }
    }
    for change in &diff.changed_process_modules {
        let old = change.old.capabilities.labels();
        let added = change
            .new
            .capabilities
            .labels()
            .into_iter()
            .filter(|label| !old.contains(label))
            .collect::<Vec<_>>();
        write_capability_change(
            output,
            "process",
            &name_text(&change.name),
            &old,
            &change.new.capabilities.labels(),
            &added,
            Some((process_target(&change.old), process_target(&change.new))),
        )?;
    }
    let data = store.data_directory(&update.installed.name)?;
    let root =
        store.install_directory(&update.installed.name, &update.prepared.inventory().digest)?;
    let old_paths = PathVariables {
        plugin_root: &update.installed.install_directory,
        plugin_data: &data,
        project_dir: project,
    };
    let new_paths = PathVariables {
        plugin_root: &root,
        plugin_data: &data,
        project_dir: project,
    };
    for server in &diff.added_mcp_servers {
        output.line(&format!(
            "  added MCP {}: {}",
            name_text(&server.name),
            mcp_target(&server.resolve(new_paths))
        ))?;
    }
    for server in &diff.removed_mcp_servers {
        output.line(&format!(
            "  removed MCP {}: {}",
            name_text(&server.name),
            mcp_target(&server.resolve(old_paths))
        ))?;
    }
    for change in &diff.changed_mcp_servers {
        output.line(&format!("  changed MCP {}:", name_text(&change.name)))?;
        output.line(&format!(
            "    old: {}",
            mcp_target(&change.old.resolve(old_paths))
        ))?;
        output.line(&format!(
            "    new: {}",
            mcp_target(&change.new.resolve(new_paths))
        ))?;
    }
    for (label, components) in [
        ("added not loaded", &diff.added_not_loaded),
        ("removed not loaded", &diff.removed_not_loaded),
    ] {
        for component in components {
            output.line(&format!(
                "  {label}: {} {} · {}",
                component.kind,
                name_text(&component.name),
                component.reason
            ))?;
        }
    }
    output.line(&format!("old digest: {}", update.installed.digest))?;
    output.line(&format!(
        "new digest: {}",
        update.prepared.inventory().digest
    ))?;
    if confirm("Update and trust? [y/N]", yes, terminal, input, output)? {
        let installed = store.commit_update(update)?;
        record_trust(
            user_root,
            &installed.name,
            &installed.digest,
            TrustDecision::Allow,
        )?;
        output.line(&format!("Updated and trusted `{}`", installed.name))?;
    }
    Ok(())
}

fn marketplace(
    store: &PluginStore,
    action: MarketplaceAction,
    output: &mut Review<'_>,
) -> Result<()> {
    match action {
        MarketplaceAction::Add(source) => {
            let record = store.add_marketplace(&PluginSource::parse(&source)?)?;
            output.line(&format!(
                "Registered marketplace `{}` · {}",
                record.name,
                source_label(&record.source)
            ))?;
        }
        MarketplaceAction::List => {
            let records = store.list_marketplaces()?;
            if records.is_empty() {
                output.line("no marketplaces are registered")?;
            }
            for record in records {
                output.line(&format!(
                    "{} · {} · commit {}",
                    record.name,
                    source_label(&record.source),
                    record
                        .resolved_commit
                        .as_deref()
                        .unwrap_or("none (local source)")
                ))?;
                for plugin in store.marketplace(&record.name)?.plugins {
                    output.line(&format!("  {}", plugin.name))?;
                }
            }
        }
        MarketplaceAction::Update(name) => {
            let names = match name {
                Some(name) => vec![name],
                None => store
                    .list_marketplaces()?
                    .into_iter()
                    .map(|record| record.name)
                    .collect(),
            };
            for name in names {
                let record = store.update_marketplace(&name)?;
                output.line(&format!(
                    "Updated marketplace `{}` · {}",
                    record.name,
                    source_label(&record.source)
                ))?;
            }
        }
        MarketplaceAction::Remove(name) => {
            store.remove_marketplace(&name)?;
            output.line(&format!("Removed marketplace `{name}`"))?;
        }
    }
    Ok(())
}
