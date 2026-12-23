//! Shared bundle inventory and installed-state reports.

use std::collections::BTreeMap;

use smith_client::plugins_report::{
    PluginComponent, PluginRow, PluginState, PluginsReport, UnknownPluginRow,
};
use smith_config::extensions::{display_text, name_text};
use smith_config::resolve::{ResolvedPlugin, UnknownPlugin};
use smith_config::trust::TrustStatus;
use smith_plugin::{McpDeclaration, PathVariables, PluginInventory, PluginSource};

use super::{ActivePlugins, PluginCatalog, PluginStatus, open_store};

pub(crate) fn source_label(source: &PluginSource) -> String {
    match source {
        PluginSource::Local { path } => path.display().to_string(),
        PluginSource::Git {
            url,
            reference,
            subdirectory,
        } => format!(
            "{url}{}{}",
            reference
                .as_ref()
                .map_or_else(String::new, |reference| format!("#{reference}")),
            subdirectory
                .as_ref()
                .map_or_else(String::new, |path| format!(" ({path})"))
        ),
        PluginSource::Marketplace {
            plugin,
            marketplace,
        } => format!("{plugin}@{marketplace}"),
    }
}

pub(crate) fn mcp_target(server: &McpDeclaration) -> String {
    server.url.clone().unwrap_or_else(|| {
        std::iter::once(server.command.as_deref().unwrap_or(""))
            .chain(server.args.iter().map(String::as_str))
            .map(|part| serde_json::to_string(part).expect("string is JSON encodable"))
            .collect::<Vec<_>>()
            .join(" ")
    })
}

/// `[process] <launch target>`: the tier badge and exactly what starts.
pub(crate) fn process_target(module: &smith_plugin::ProcessModuleComponent) -> String {
    let label = module.target_label();
    format!(
        "[process] {}",
        label.strip_prefix("process ").unwrap_or(&label)
    )
}

/// Capabilities in plain words, or `none`, and their host lists as further
/// ` · ` parts, to be shown after everything else.
pub(crate) fn capability_parts(labels: &[String]) -> (String, String) {
    let text = smith_config::extensions::capability_text(labels);
    let hosts = text
        .hosts
        .iter()
        .map(|hosts| format!(" · {hosts}"))
        .collect();
    (text.summary, hosts)
}

/// `<facts> · <target> · <hosts>` for one executable module.
fn module_detail(facts: &str, labels: &[String], target: &str) -> String {
    let (summary, hosts) = capability_parts(labels);
    format!("{facts}: {summary} · {target}{hosts}")
}

pub(crate) fn inventory_components(
    inventory: &PluginInventory,
    paths: PathVariables<'_>,
) -> (Vec<PluginComponent>, Vec<PluginComponent>) {
    let commands = smith_client::file_commands::CommandCatalog::empty().with_plugin(
        inventory,
        PathVariables {
            plugin_root: &inventory.root,
            ..paths
        },
    );
    let mut loaded = inventory
        .skills
        .iter()
        .map(|skill| PluginComponent {
            kind: "skill".into(),
            name: skill.name.clone(),
            detail: None,
        })
        .chain(
            inventory
                .commands
                .iter()
                .filter(|command| commands.resolve(&command.name).is_some())
                .map(|command| PluginComponent {
                    kind: "command".into(),
                    name: command.name.clone(),
                    detail: None,
                }),
        )
        .collect::<Vec<_>>();
    loaded.extend(inventory.modules.iter().map(|module| PluginComponent {
        kind: smith_client::plugins_report::SANDBOXED_MODULE_KIND.into(),
        name: module.id.clone(),
        detail: Some(module_detail(
            "requested",
            &module.capabilities.labels(),
            &module.wasm,
        )),
    }));
    // A subprocess runs with the user's OS access; the review says so and
    // names exactly what starts and what it asks the broker for.
    loaded.extend(
        inventory
            .process_modules
            .iter()
            .map(|module| PluginComponent {
                kind: smith_client::plugins_report::PROCESS_MODULE_KIND.into(),
                name: module.id.clone(),
                detail: Some(module_detail(
                    "not sandboxed · requested",
                    &module.capabilities.labels(),
                    &process_target(module),
                )),
            }),
    );
    let mut not_loaded = inventory
        .not_loaded
        .iter()
        .map(|component| PluginComponent {
            kind: component.kind.clone(),
            name: component.name.clone(),
            detail: Some(if component.kind == "hooks" {
                format!("will not run · {}", component.reason)
            } else {
                component.reason.clone()
            }),
        })
        .collect::<Vec<_>>();
    for problem in commands.problems() {
        if inventory
            .commands
            .iter()
            .any(|command| command.name == problem.name)
        {
            not_loaded.push(PluginComponent {
                kind: "command".into(),
                name: problem.name.clone(),
                detail: Some(problem.reason.clone()),
            });
        }
    }
    for server in inventory.resolved_mcp(paths) {
        let section = smith_config::model::McpServerSection {
            command: server.command.clone(),
            args: server.args.clone(),
            env: server.env.clone(),
            url: server.url.clone(),
            headers: server.headers.clone(),
            ..smith_config::model::McpServerSection::default()
        };
        let source =
            smith_config::resolve::Source::built_in(format!("plugin {}", inventory.manifest.name));
        match smith_config::mcp::resolve_plugin_server(&server.name, &section, source) {
            Ok(_) => loaded.push(PluginComponent {
                kind: "MCP server".into(),
                name: server.name.clone(),
                detail: Some(mcp_target(&server)),
            }),
            Err(error) => not_loaded.push(PluginComponent {
                kind: "MCP server".into(),
                name: server.name,
                detail: Some(error.to_string()),
            }),
        }
    }
    // The terminal's own report draws these without the command's line guard.
    for component in loaded.iter_mut().chain(&mut not_loaded) {
        component.name = name_text(&component.name);
        component.detail = component.detail.as_deref().map(display_text);
    }
    (loaded, not_loaded)
}

impl PluginCatalog {
    pub(crate) fn selection_report(
        mut self,
        switches: &BTreeMap<String, ResolvedPlugin>,
        unknown: &[UnknownPlugin],
        project: &std::path::Path,
    ) -> anyhow::Result<PluginsReport> {
        for entry in &mut self.entries {
            if entry.status == PluginStatus::On
                && switches
                    .get(&entry.installed.name)
                    .is_some_and(|plugin| !plugin.enabled.value)
            {
                entry.status = PluginStatus::Off;
            }
        }
        ActivePlugins {
            entries: self.entries,
            user_root: self.user_root.clone(),
            module_switches: BTreeMap::new(),
            active: Vec::new(),
        }
        .report(&self.user_root, switches, unknown, project)
    }
}

impl ActivePlugins {
    pub(crate) fn report(
        &self,
        user_root: &std::path::Path,
        switches: &BTreeMap<String, ResolvedPlugin>,
        unknown: &[UnknownPlugin],
        project: &std::path::Path,
    ) -> anyhow::Result<PluginsReport> {
        let mut rows = Vec::new();
        for entry in &self.entries {
            let state = match &entry.status {
                PluginStatus::On => PluginState::On,
                PluginStatus::Off => PluginState::Off,
                PluginStatus::Changed => PluginState::Changed,
                PluginStatus::Untrusted(TrustStatus::Denied) => {
                    PluginState::Untrusted("approval denied".into())
                }
                PluginStatus::Untrusted(_) => {
                    PluginState::Untrusted("needs approval; run `smith plugin add`".into())
                }
                PluginStatus::Failed(reason) => PluginState::Failed(display_text(reason)),
            };
            let (mut loaded, mut not_loaded) = match &entry.inventory {
                Some(inventory) => {
                    let data = open_store(user_root).data_directory(&entry.installed.name)?;
                    inventory_components(
                        inventory,
                        PathVariables {
                            plugin_root: &entry.installed.install_directory,
                            plugin_data: &data,
                            project_dir: project,
                        },
                    )
                }
                None => (Vec::new(), Vec::new()),
            };
            if let Some(plugin) = switches.get(&entry.installed.name) {
                not_loaded.extend(plugin.ignored_module_settings.iter().map(|reason| {
                    PluginComponent {
                        kind: "configuration".into(),
                        name: entry.installed.name.clone(),
                        detail: Some(reason.clone()),
                    }
                }));
            }
            for component in loaded.iter_mut().filter(|component| {
                component.kind == smith_client::plugins_report::SANDBOXED_MODULE_KIND
            }) {
                if let Some(inventory) = &entry.inventory {
                    let module = inventory
                        .modules
                        .iter()
                        .find(|module| module.id == component.name)
                        .expect("module inventory");
                    let restriction = switches.get(&entry.installed.name).and_then(|plugin| {
                        smith_plugin::lookup_module(&plugin.modules, &module.id)
                    });
                    let grant = super::wasm::narrow(
                        smith_plugin::lookup_module(&entry.installed.module_grants, &module.id)
                            .cloned()
                            .unwrap_or_default(),
                        restriction,
                    );
                    let labels = grant.labels();
                    let withheld = module
                        .capabilities
                        .labels()
                        .into_iter()
                        .filter(|label| !labels.contains(label))
                        .collect::<Vec<_>>();
                    component.detail = Some(format!(
                        "{} · granted: {}{}{}",
                        module.wasm,
                        labels.join(", "),
                        if withheld.is_empty() {
                            String::new()
                        } else {
                            format!(" · withheld by the user: {}", withheld.join(", "))
                        },
                        if cfg!(feature = "wasm-modules") {
                            ""
                        } else {
                            " · not supported in this build"
                        }
                    ));
                }
            }
            for component in loaded.iter_mut().filter(|component| {
                component.kind == smith_client::plugins_report::PROCESS_MODULE_KIND
            }) {
                if let Some(module) = entry.inventory.as_ref().and_then(|inventory| {
                    inventory
                        .process_modules
                        .iter()
                        .find(|module| module.id == component.name)
                }) {
                    let restriction = switches.get(&entry.installed.name).and_then(|plugin| {
                        smith_plugin::lookup_module(&plugin.modules, &module.id)
                    });
                    let grant = super::wasm::narrow(
                        smith_plugin::lookup_module(&entry.installed.module_grants, &module.id)
                            .cloned()
                            .unwrap_or_default(),
                        restriction,
                    );
                    let labels = grant.labels();
                    let withheld = module
                        .capabilities
                        .labels()
                        .into_iter()
                        .filter(|label| !labels.contains(label))
                        .collect::<Vec<_>>();
                    component.detail = Some(format!(
                        "{} · granted: {}{}{}",
                        process_target(module),
                        {
                            let (summary, hosts) = capability_parts(&labels);
                            format!("{summary}{hosts}")
                        },
                        if withheld.is_empty() {
                            String::new()
                        } else {
                            format!(" · withheld by the user: {}", withheld.join(", "))
                        },
                        if cfg!(feature = "process-extensions") {
                            ""
                        } else {
                            " · not supported in this build"
                        }
                    ));
                }
            }
            if state != PluginState::On {
                not_loaded.extend(loaded.drain(..).map(|mut component| {
                    if smith_client::plugins_report::is_module_kind(&component.kind) {
                        component.detail = Some(format!(
                            "{} · {}",
                            component.detail.as_deref().unwrap_or_default(),
                            state.label()
                        ));
                    } else {
                        component.detail = Some(state.label());
                    }
                    component
                }));
            }
            rows.push(PluginRow {
                name: entry.installed.name.clone(),
                state,
                source: display_text(&source_label(&entry.installed.source)),
                version: entry.installed.version.as_deref().map(display_text),
                resolved_commit: entry.installed.resolved_commit.clone(),
                digest: entry.installed.digest.to_string(),
                enabled_source: switches.get(&entry.installed.name).map_or_else(
                    || "manifest default".into(),
                    |plugin| plugin.enabled.source.to_string(),
                ),
                loaded,
                not_loaded,
            });
        }
        let mut report = PluginsReport {
            rows,
            unknown: unknown
                .iter()
                .map(|unknown| UnknownPluginRow {
                    name: unknown.name.clone(),
                    source: unknown.source.to_string(),
                })
                .collect(),
        };
        let modules = crate::modules::plugin_composition(
            &self.entries,
            user_root,
            switches,
            &self.module_switches,
            &crate::modules::ModuleSessions::default(),
            &crate::modules::process::ProcessHosting::listing(),
        )?;
        smith_client::plugins_report::apply_module_states(&mut report, &modules.reports);
        Ok(report)
    }
}
