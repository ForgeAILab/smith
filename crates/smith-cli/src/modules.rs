//! The explicit build catalog and resolved module composition.

#[cfg(any(
    feature = "module-harness-feedback",
    feature = "module-web",
    feature = "module-vision",
    feature = "module-image-generation",
    feature = "module-budget-notice",
    feature = "wasm-modules",
    feature = "process-extensions"
))]
use std::sync::Arc;

use smith_config::resolve::{KnownModule, ResolvedConfig};
#[cfg(any(
    not(feature = "module-harness-feedback"),
    not(feature = "module-web"),
    not(feature = "module-vision"),
    not(feature = "module-image-generation"),
    not(feature = "module-budget-notice")
))]
use smith_module::ModuleDescriptor;
use smith_module::{CompiledModule, ModuleComposition, ModuleOrigin, SettingValue};

/// The single compiled-in list, with one feature gate per first-party module.
fn compiled_modules() -> Vec<CompiledModule> {
    Vec::from([
        #[cfg(feature = "module-harness-feedback")]
        CompiledModule {
            module: Arc::new(smith_module_harness_feedback::HarnessFeedbackModule),
            origin: ModuleOrigin::FirstParty,
        },
        #[cfg(feature = "module-web")]
        CompiledModule {
            module: Arc::new(smith_module_web::WebModule),
            origin: ModuleOrigin::FirstParty,
        },
        #[cfg(feature = "module-vision")]
        CompiledModule {
            module: Arc::new(smith_module_vision::VisionModule),
            origin: ModuleOrigin::FirstParty,
        },
        #[cfg(feature = "module-image-generation")]
        CompiledModule {
            module: Arc::new(smith_module_image_generation::ImageGenerationModule),
            origin: ModuleOrigin::FirstParty,
        },
        #[cfg(feature = "module-budget-notice")]
        CompiledModule {
            module: Arc::new(smith_module_budget_notice::BudgetNoticeModule),
            origin: ModuleOrigin::FirstParty,
        },
    ])
}

pub(super) fn composition() -> ModuleComposition {
    let known = Vec::from([
        #[cfg(not(feature = "module-harness-feedback"))]
        ModuleDescriptor {
            id: "harness-feedback".into(),
            description: "Record local Smith feedback".into(),
            default_enabled: true,
            origin: ModuleOrigin::FirstParty,
            compiled_in: false,
        },
        #[cfg(not(feature = "module-web"))]
        ModuleDescriptor {
            id: "web".into(),
            description: "Fetch pages and search the web".into(),
            default_enabled: true,
            origin: ModuleOrigin::FirstParty,
            compiled_in: false,
        },
        #[cfg(not(feature = "module-vision"))]
        ModuleDescriptor {
            id: "vision".into(),
            description: "Ask a vision model about one image".into(),
            default_enabled: true,
            origin: ModuleOrigin::FirstParty,
            compiled_in: false,
        },
        #[cfg(not(feature = "module-image-generation"))]
        ModuleDescriptor {
            id: "image-generation".into(),
            description: "Generate and edit images through the active provider".into(),
            default_enabled: true,
            origin: ModuleOrigin::FirstParty,
            compiled_in: false,
        },
        #[cfg(not(feature = "module-budget-notice"))]
        ModuleDescriptor {
            id: "budget-notice".into(),
            description: "Warn when conversation context nears the summary boundary".into(),
            default_enabled: true,
            origin: ModuleOrigin::FirstParty,
            compiled_in: false,
        },
    ]);
    ModuleComposition::with_defaults(compiled_modules(), known)
}

/// Configuration metadata comes from the same catalog used for mounting.
pub(super) fn known_modules() -> Vec<KnownModule> {
    let modules = composition();
    modules
        .compiled
        .iter()
        .map(CompiledModule::descriptor)
        .chain(modules.known)
        .map(|descriptor| KnownModule {
            legacy_enabled_key: (descriptor.id == "image-generation")
                .then(|| "tools.image_generation.enabled".into()),
            id: descriptor.id,
            default_enabled: descriptor.default_enabled,
            compiled_in: descriptor.compiled_in,
        })
        .collect()
}

/// Project effective switches and feature settings into the mount input.
pub(super) fn composition_from_resolved_config(config: &ResolvedConfig) -> ModuleComposition {
    let mut modules = composition();
    modules.enabled = config
        .modules
        .iter()
        .filter(|(_, module)| module.enabled.value)
        .map(|(id, _)| id.clone())
        .collect();
    modules.settings.insert(
        "image-generation".into(),
        [
            (
                "model".into(),
                SettingValue::String(config.image_generation.model.value.clone()),
            ),
            (
                "quality".into(),
                SettingValue::String(config.image_generation.quality.value.clone()),
            ),
            (
                "size".into(),
                SettingValue::String(config.image_generation.size.value.clone()),
            ),
        ]
        .into(),
    );
    modules
}

mod switch;
pub(crate) use switch::{commit_switch, prepare_switch, switch_outcome};

#[cfg(test)]
pub(crate) mod tests;

#[cfg(any(feature = "wasm-modules", feature = "process-extensions"))]
type SessionHealthMap = std::collections::BTreeMap<String, Arc<smith_module::ModuleHealth>>;

pub(crate) mod process;

/// Session failure counters and loaded process modules, retained across
/// safe-boundary rebuilds of one session.
#[derive(Debug, Clone, Default)]
pub(crate) struct ModuleSessions {
    #[cfg(any(feature = "wasm-modules", feature = "process-extensions"))]
    health: Arc<std::sync::Mutex<SessionHealthMap>>,
    #[cfg(feature = "process-extensions")]
    processes: Arc<std::sync::Mutex<ProcessCache>>,
}

/// Load outcomes keyed by everything that shapes the process, each with its
/// module id.
#[cfg(feature = "process-extensions")]
type ProcessOutcome = Result<Arc<smith_process_host::ProcessModule>, String>;

#[cfg(feature = "process-extensions")]
#[derive(Debug, Default)]
struct ProcessCache {
    loaded: std::collections::BTreeMap<String, (String, ProcessOutcome)>,
    /// Why every process extension is withheld after a failed reload.
    withheld: Option<String>,
}

impl ModuleSessions {
    #[cfg(any(feature = "wasm-modules", feature = "process-extensions"))]
    fn health(&self, key: &str) -> Arc<smith_module::ModuleHealth> {
        self.health
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entry(key.to_owned())
            .or_default()
            .clone()
    }

    /// The cached outcome for `key`, or `load`'s. Loading runs extension code,
    /// so the lock is not held while it runs.
    #[cfg(feature = "process-extensions")]
    fn process_module(
        &self,
        id: &str,
        key: String,
        load: impl FnOnce() -> Result<Arc<smith_process_host::ProcessModule>, String>,
    ) -> ProcessOutcome {
        let cached = self
            .processes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .loaded
            .get(&key)
            .map(|(_, outcome)| outcome.clone());
        if let Some(outcome) = cached {
            return outcome;
        }
        let outcome = load();
        self.processes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .loaded
            .insert(key, (id.to_owned(), outcome.clone()));
        outcome
    }

    #[cfg(feature = "process-extensions")]
    fn processes_withheld(&self) -> Option<String> {
        self.processes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .withheld
            .clone()
    }

    #[cfg(feature = "process-extensions")]
    fn loaded_processes(&self) -> Vec<Arc<smith_process_host::ProcessModule>> {
        self.processes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .loaded
            .values()
            .filter_map(|(_, outcome)| outcome.as_ref().ok().cloned())
            .collect()
    }

    /// Withholds every process extension until the next reload, so a session
    /// whose reload failed can still start.
    pub(crate) fn withhold_processes(&self, reason: String) {
        #[cfg(feature = "process-extensions")]
        {
            self.processes
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .withheld = Some(reason);
        }
        #[cfg(not(feature = "process-extensions"))]
        let _ = reason;
    }

    /// Forgets loaded process modules, their failure counters, and any
    /// withholding, so the next composition discovers and starts every
    /// extension afresh. WASM health is untouched.
    pub(crate) fn forget_processes(&self) {
        #[cfg(feature = "process-extensions")]
        {
            let mut cache = self
                .processes
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            cache.loaded.clear();
            cache.withheld = None;
            self.health
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .retain(|key, _| !key.starts_with(process::HEALTH_PREFIX));
        }
    }

    /// Gracefully stops every running process of every loaded module.
    pub(crate) async fn shutdown_processes(&self) {
        #[cfg(feature = "process-extensions")]
        for module in self.loaded_processes() {
            module.shutdown().await;
        }
    }

    /// The redacted stderr tail of a live process of module `id`.
    pub(crate) fn stderr_tail(&self, id: &str) -> Vec<String> {
        #[cfg(feature = "process-extensions")]
        {
            let modules = self
                .processes
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .loaded
                .values()
                .filter(|(module, _)| module == id)
                .filter_map(|(_, outcome)| outcome.as_ref().ok().cloned())
                .collect::<Vec<_>>();
            modules
                .iter()
                .map(|module| module.stderr_tail())
                .find(|tail| !tail.is_empty())
                .unwrap_or_default()
        }
        #[cfg(not(feature = "process-extensions"))]
        {
            let _ = id;
            Vec::new()
        }
    }
}

pub(crate) struct PluginModules {
    pub(crate) composition: ModuleComposition,
    pub(crate) reports: Vec<smith_module::ModuleReport>,
}

pub(crate) fn plugin_composition(
    entries: &[crate::plugins::PluginEntry],
    user_root: &std::path::Path,
    switches: &std::collections::BTreeMap<String, smith_config::resolve::ResolvedPlugin>,
    module_switches: &std::collections::BTreeMap<String, smith_config::resolve::ResolvedModule>,
    sessions: &ModuleSessions,
    hosting: &process::ProcessHosting,
) -> anyhow::Result<PluginModules> {
    let mut composition = ModuleComposition::default();
    let mut reports = Vec::new();
    #[cfg(feature = "wasm-modules")]
    let mut pending = Vec::new();
    #[cfg(feature = "wasm-modules")]
    let engine = std::sync::OnceLock::new();
    for entry in entries {
        let Some(inventory) = &entry.inventory else {
            continue;
        };
        for component in &inventory.modules {
            let restriction = switches
                .get(&entry.installed.name)
                .and_then(|plugin| smith_plugin::lookup_module(&plugin.modules, &component.id));
            // Only the digest-verified install record supplies grants. User
            // settings intersect that authority; no other layer can add to it.
            let confirmed =
                smith_plugin::lookup_module(&entry.installed.module_grants, &component.id)
                    .cloned()
                    .unwrap_or_default();
            let granted = crate::plugins::wasm::narrow(confirmed, restriction);
            let requested_labels = component.capabilities.labels();
            let labels = granted.labels();
            let origin = ModuleOrigin::Sandboxed {
                plugin: entry.installed.name.clone(),
                requested_capabilities: capability_categories(&component.capabilities),
                granted_capabilities: capability_categories(&granted),
                capability_details: labels.clone(),
                withheld_capabilities: requested_labels
                    .into_iter()
                    .filter(|label| !labels.contains(label))
                    .collect(),
            };
            let selected = smith_plugin::lookup_module(module_switches, &component.id)
                .is_none_or(|module| module.enabled.value);
            if selected {
                composition.enabled.insert(component.id.clone());
            }
            #[cfg(not(feature = "wasm-modules"))]
            {
                let _ = (user_root, sessions);
                let descriptor = smith_module::ModuleDescriptor {
                    id: component.id.clone(),
                    description: format!("{} ({})", component.wasm, entry.installed.name),
                    default_enabled: true,
                    origin,
                    compiled_in: false,
                };
                reports.push(smith_module::ModuleReport {
                    descriptor: descriptor.clone(),
                    state: smith_module::ModuleState::NotBuilt,
                    health: None,
                });
                composition.known.push(descriptor);
            }
            #[cfg(feature = "wasm-modules")]
            {
                let health = sessions.health(&format!("{}/{}", component.id, inventory.digest));
                let loaded = (|| -> Result<Arc<smith_wasm_host::WasmModule>, String> {
                    if !selected {
                        return Err("module is off".into());
                    }
                    if entry.status != crate::plugins::PluginStatus::On {
                        return Err(format!("plugin is {:?}", entry.status));
                    }
                    // Every module is recorded at install, so a missing record
                    // means the id scheme changed underneath it. Running it
                    // ungranted would look like the user withheld everything.
                    if smith_plugin::lookup_module(&entry.installed.module_grants, &component.id)
                        .is_none()
                    {
                        return Err(
                            "installed under an older module id; install the plugin again".into(),
                        );
                    }
                    let smith_plugin::InstalledState::Unchanged(current) =
                        crate::plugins::open_store(user_root)
                            .load(&entry.installed.name)
                            .map_err(|error| error.to_string())?
                    else {
                        return Err("plugin content changed; confirm the plugin again".into());
                    };
                    if current.digest != inventory.digest {
                        return Err("plugin changed during discovery".into());
                    }
                    let bytes = std::fs::read(&component.path)
                        .map_err(|_| "module bytes unavailable".to_owned())?;
                    if smith_config::trust::ContentDigest::of(&bytes) != component.digest {
                        return Err("module bytes changed since confirmation".into());
                    }
                    // Re-inspect after reading executable bytes to detect a concurrent
                    // replacement of the manifest or component during discovery.
                    if smith_plugin::inspect(&inventory.root, &entry.installed.name)
                        .map_err(|error| error.to_string())?
                        .digest
                        != inventory.digest
                    {
                        return Err("plugin changed while reading module bytes".into());
                    }
                    smith_wasm_host::WasmModule::load(
                        engine
                            .get_or_init(smith_wasm_host::WasmEngine::new)
                            .as_ref()
                            .map_err(ToString::to_string)?
                            .clone(),
                        bytes,
                        smith_wasm_host::WasmModuleConfig {
                            plugin_name: entry.installed.name.clone(),
                            module_id: component.id.clone(),
                            requested_capabilities: host_grants(&component.capabilities),
                            granted_capabilities: host_grants(&granted),
                            host_state_dir: user_root.into(),
                            data_dir: crate::plugins::open_store(user_root)
                                .data_directory(&entry.installed.name)
                                .map_err(|error| error.to_string())?,
                            cache_dir: user_root.join(smith_wasm_host::COMPONENT_CACHE_DIRECTORY),
                            limits: smith_wasm_host::WasmLimits {
                                model_max_output_tokens: restriction
                                    .and_then(|rule| rule.model_max_output_tokens)
                                    .unwrap_or(4096)
                                    .min(4096),
                                model_max_calls_per_turn: restriction
                                    .and_then(|rule| rule.model_max_calls_per_turn)
                                    .unwrap_or(4)
                                    .min(4),
                                ..smith_wasm_host::WasmLimits::default()
                            },
                            session_health: health.clone(),
                            reserved_tool_names: smith_tools::all()
                                .iter()
                                .map(|tool| tool.spec().name)
                                .collect(),
                        },
                    )
                    .map_err(|error| error.to_string())
                })();
                let plugin_off = entry.status == crate::plugins::PluginStatus::Off;
                if plugin_off {
                    composition.enabled.remove(&component.id);
                }
                let (inner, failure) = match loaded {
                    Ok(module) => (Some(module), None),
                    Err(reason) => (None, Some(reason)),
                };
                let declared_default = inner
                    .as_ref()
                    .is_none_or(|module| smith_module::Module::default_enabled(module.as_ref()));
                let uses_default = smith_plugin::lookup_module(module_switches, &component.id)
                    .is_none_or(|module| {
                        module.enabled.source.layer == smith_config::resolve::Layer::BuiltIn
                    });
                if uses_default && !declared_default {
                    composition.enabled.remove(&component.id);
                }
                let selected = composition.enabled.contains(&component.id);
                let state = if plugin_off || !selected {
                    smith_module::ModuleState::Off
                } else if let Some(reason) = &failure {
                    smith_module::ModuleState::Failed {
                        reason: reason.clone(),
                    }
                } else {
                    smith_module::ModuleState::Inactive {
                        reason: "available; mounted when the session starts".into(),
                        setup_hint: None,
                    }
                };
                let requirements = inner.as_ref().map_or_else(Vec::new, |module| {
                    smith_module::Module::requirement_ids(module.as_ref())
                });
                let guest_id = inner
                    .as_ref()
                    .map(|module| smith_module::Module::id(module.as_ref()).to_owned());
                pending.push((
                    origin,
                    PluginWasmModule {
                        id: component.id.clone(),
                        description: format!("{} ({})", component.wasm, entry.installed.name),
                        revision: inventory.digest.as_hex().into(),
                        inner,
                        failure,
                        health,
                        requirements,
                        guest_id,
                        plugin: entry.installed.name.clone(),
                        default_enabled: declared_default,
                    },
                    state,
                ));
            }
        }
        for component in &inventory.process_modules {
            reports.push(plugin_process_module(
                &mut composition,
                entry,
                inventory,
                component,
                user_root,
                switches,
                module_switches,
                sessions,
                hosting,
            ));
        }
    }
    #[cfg(feature = "wasm-modules")]
    {
        let mut aliases = std::collections::BTreeMap::new();
        let mut duplicates = std::collections::BTreeSet::new();
        for (_, module, _) in &pending {
            if let Some(guest_id) = &module.guest_id
                && aliases
                    .insert((module.plugin.clone(), guest_id.clone()), module.id.clone())
                    .is_some()
            {
                duplicates.insert((module.plugin.clone(), guest_id.clone()));
            }
        }
        for (origin, mut module, mut state) in pending {
            module.requirements = module
                .requirements
                .into_iter()
                .map(|id| {
                    aliases
                        .get(&(module.plugin.clone(), id.clone()))
                        .cloned()
                        .unwrap_or(id)
                })
                .collect();
            if module
                .guest_id
                .as_ref()
                .is_some_and(|id| duplicates.contains(&(module.plugin.clone(), id.clone())))
            {
                let reason = "duplicate guest module id in plugin".to_owned();
                module.failure = Some(reason.clone());
                state = smith_module::ModuleState::Failed { reason };
            }
            let health = module.health.clone();
            let compiled = CompiledModule {
                origin,
                module: Arc::new(module),
            };
            reports.push(smith_module::ModuleReport {
                descriptor: compiled.descriptor(),
                state,
                health: Some(health),
            });
            composition.compiled.push(compiled);
        }
    }
    Ok(PluginModules {
        composition,
        reports,
    })
}

/// The composition entry of one process extension. Entries are built only in
/// this file, so it stays the one place that decides what a session composes.
#[cfg(feature = "process-extensions")]
fn external_entry(
    origin: smith_module::ModuleOrigin,
    module: Arc<dyn smith_module::Module>,
) -> smith_module::CompiledModule {
    smith_module::CompiledModule { origin, module }
}

/// A plugin `process` module, verified against its confirmed install before
/// a spawning composition may start it.
#[allow(clippy::too_many_arguments)]
fn plugin_process_module(
    composition: &mut ModuleComposition,
    entry: &crate::plugins::PluginEntry,
    inventory: &smith_plugin::PluginInventory,
    component: &smith_plugin::ProcessModuleComponent,
    user_root: &std::path::Path,
    switches: &std::collections::BTreeMap<String, smith_config::resolve::ResolvedPlugin>,
    module_switches: &std::collections::BTreeMap<String, smith_config::resolve::ResolvedModule>,
    sessions: &ModuleSessions,
    hosting: &process::ProcessHosting,
) -> smith_module::ModuleReport {
    let restriction = switches
        .get(&entry.installed.name)
        .and_then(|plugin| smith_plugin::lookup_module(&plugin.modules, &component.id));
    // Only the digest-verified install record supplies grants; user settings
    // intersect that authority and no other layer can add to it.
    let confirmed = smith_plugin::lookup_module(&entry.installed.module_grants, &component.id)
        .cloned()
        .unwrap_or_default();
    let granted = crate::plugins::wasm::narrow(confirmed, restriction);
    let switch = smith_plugin::lookup_module(module_switches, &component.id);
    let selected = switch.is_none_or(|module| module.enabled.value);
    let uses_default = switch
        .is_none_or(|module| module.enabled.source.layer == smith_config::resolve::Layer::BuiltIn);
    let target = match &component.kind {
        smith_plugin::ProcessEntryKind::Entry { path, args, .. } => process::ProcessTarget::Entry {
            path: path.clone(),
            args: args.clone(),
        },
        smith_plugin::ProcessEntryKind::Command { command, args } => {
            process::ProcessTarget::Command {
                command: command.clone(),
                args: args.clone(),
            }
        }
    };
    let data_dir = crate::plugins::open_store(user_root).data_directory(&entry.installed.name);
    let gate = if entry.status == crate::plugins::PluginStatus::Off || !selected {
        process::Gate::Off
    } else if entry.status != crate::plugins::PluginStatus::On {
        process::Gate::Refused(format!("plugin is {:?}", entry.status))
    } else if hosting.spawn == process::Spawn::Never {
        process::Gate::Open
    } else {
        match verify_process_install(entry, inventory, component, user_root).and_then(|()| {
            data_dir
                .as_ref()
                .map(|_| ())
                .map_err(|error| error.to_string())
        }) {
            Ok(()) => process::Gate::Open,
            Err(reason) => process::Gate::Refused(reason),
        }
    };
    let recheck = {
        let (entry, inventory, component) = (entry.clone(), inventory.clone(), component.clone());
        let user_root = user_root.to_path_buf();
        process::Recheck(std::sync::Arc::new(move || {
            verify_process_install(&entry, &inventory, &component, &user_root)?;
            crate::plugins::trust_status(&user_root, &entry.installed.name, &inventory.digest)
                .map_err(|error| error.to_string())?
                .allows_execution()
                .then_some(())
                .ok_or_else(|| "plugin trust changed; confirm the plugin again".to_owned())
        }))
    };
    let source = process::ProcessSource {
        provenance: entry.installed.name.clone(),
        id: component.id.clone(),
        description: format!("{} ({})", component.target_label(), entry.installed.name),
        revision: inventory.digest.as_hex().into(),
        target,
        working_dir: inventory.root.clone(),
        requested: component.capabilities.clone(),
        granted,
        restriction: restriction.cloned(),
        data_dir: data_dir.unwrap_or_default(),
        recheck,
    };
    process::compose(
        composition,
        source,
        gate,
        uses_default,
        hosting,
        user_root,
        sessions,
    )
}

/// The confirmed install still holds exactly the inspected content.
fn verify_process_install(
    entry: &crate::plugins::PluginEntry,
    inventory: &smith_plugin::PluginInventory,
    component: &smith_plugin::ProcessModuleComponent,
    user_root: &std::path::Path,
) -> Result<(), String> {
    // Every module is recorded at install, so a missing record means the id
    // scheme changed underneath it; running it ungranted would look like the
    // user withheld everything.
    if smith_plugin::lookup_module(&entry.installed.module_grants, &component.id).is_none() {
        return Err("installed under an older module id; install the plugin again".into());
    }
    let smith_plugin::InstalledState::Unchanged(current) = crate::plugins::open_store(user_root)
        .load(&entry.installed.name)
        .map_err(|error| error.to_string())?
    else {
        return Err("plugin content changed; confirm the plugin again".into());
    };
    if current.digest != inventory.digest {
        return Err("plugin changed during discovery".into());
    }
    if let smith_plugin::ProcessEntryKind::Entry { path, digest, .. } = &component.kind {
        let bytes = std::fs::read(path).map_err(|_| "process entry unavailable".to_owned())?;
        if &smith_config::trust::ContentDigest::of(&bytes) != digest {
            return Err("process entry changed since confirmation".into());
        }
    }
    if smith_plugin::inspect(&inventory.root, &entry.installed.name)
        .map_err(|error| error.to_string())?
        .digest
        != inventory.digest
    {
        return Err("plugin changed while verifying the process module".into());
    }
    Ok(())
}

fn capability_categories(
    caps: &smith_plugin::ModuleCapabilities,
) -> std::collections::BTreeSet<smith_module::ModuleCapability> {
    use smith_module::ModuleCapability as C;
    [
        (caps.workspace_read, C::WorkspaceRead),
        (caps.workspace_write, C::WorkspaceWrite),
        (caps.plugin_data_read || caps.session_history, C::HostRead),
        (caps.plugin_data_write, C::HostWrite),
        (!caps.network.is_empty(), C::Network),
        (!caps.data_egress.is_empty(), C::DataEgress),
        (caps.model, C::Model),
        (caps.session_notify, C::SessionNotify),
    ]
    .into_iter()
    .filter_map(|(enabled, capability)| enabled.then_some(capability))
    .collect()
}

/// The broker grant type both hosts share.
#[cfg(feature = "wasm-modules")]
type HostGrant = smith_wasm_host::CapabilityGrant;
#[cfg(all(feature = "process-extensions", not(feature = "wasm-modules")))]
type HostGrant = smith_process_host::CapabilityGrant;

#[cfg(any(feature = "wasm-modules", feature = "process-extensions"))]
fn host_grants(caps: &smith_plugin::ModuleCapabilities) -> Vec<HostGrant> {
    use smith_module::ModuleCapability as C;
    let mut grants = Vec::new();
    for (enabled, capability, root) in [
        (caps.workspace_read, C::WorkspaceRead, "workspace"),
        (caps.workspace_write, C::WorkspaceWrite, "workspace"),
        (caps.plugin_data_read, C::HostRead, "plugin-data"),
        (caps.plugin_data_write, C::HostWrite, "plugin-data"),
        (caps.session_history, C::HostRead, "session-history"),
    ] {
        if enabled {
            grants.push(HostGrant {
                capability,
                roots: vec![root.into()],
                hosts: vec![],
                allow_http: false,
            });
        }
    }
    for (enabled, capability) in [
        (caps.model, C::Model),
        (caps.session_notify, C::SessionNotify),
    ] {
        if enabled {
            grants.push(HostGrant {
                capability,
                roots: vec![],
                hosts: vec![],
                allow_http: false,
            });
        }
    }
    for (capability, hosts) in [
        (C::Network, &caps.network),
        (C::DataEgress, &caps.data_egress),
    ] {
        for host in hosts {
            grants.push(HostGrant {
                capability,
                roots: vec![],
                hosts: vec![host.clone()],
                allow_http: host.starts_with("http://"),
            });
        }
    }
    grants
}

#[cfg(feature = "wasm-modules")]
#[derive(Debug)]
struct PluginWasmModule {
    id: String,
    description: String,
    revision: String,
    inner: Option<Arc<smith_wasm_host::WasmModule>>,
    failure: Option<String>,
    health: Arc<smith_module::ModuleHealth>,
    requirements: Vec<String>,
    guest_id: Option<String>,
    plugin: String,
    default_enabled: bool,
}
#[cfg(feature = "wasm-modules")]
impl smith_module::Module for PluginWasmModule {
    fn id(&self) -> &str {
        &self.id
    }
    fn revision(&self) -> &str {
        &self.revision
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn default_enabled(&self) -> bool {
        self.default_enabled
    }
    fn requirement_ids(&self) -> Vec<String> {
        self.requirements.clone()
    }
    fn session_health(&self) -> Option<Arc<smith_module::ModuleHealth>> {
        Some(self.health.clone())
    }
    fn mount(
        &self,
        context: &smith_module::ModuleContext,
    ) -> Result<smith_module::Mounted, smith_module::ModuleError> {
        if let Some(reason) = self
            .health
            .failure()
            .filter(|_| !context.is_child_session)
            .or_else(|| self.failure.clone())
        {
            return Err(smith_module::ModuleError(reason));
        }
        self.inner
            .as_ref()
            .ok_or_else(|| smith_module::ModuleError("module unavailable".into()))?
            .mount(context)
    }
}
