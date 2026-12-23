//! Process-extension composition shared by plugin `process` modules and local
//! extensions.
//!
//! Loading a process module runs the extension's code with the user's OS
//! authority, so only a session-start composition ([`Spawn::Allowed`]) ever
//! loads one, and only after the caller has established trust and enablement.
//! Listings and preflight compose placeholders that never start anything.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use smith_config::model::PluginModuleSection;
#[cfg(not(feature = "process-extensions"))]
use smith_module::ModuleDescriptor;
use smith_module::{ModuleComposition, ModuleOrigin, ModuleReport, ModuleState};
use smith_plugin::ModuleCapabilities;

use super::ModuleSessions;

/// Whether a composition may start extension processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spawn {
    /// Session start: trusted, enabled extensions load and mount.
    Allowed,
    /// Listings, reports, and preflight: nothing runs.
    Never,
}

/// Session facts every process module in one composition shares.
// A build without the process host lists modules but never launches them.
#[cfg_attr(not(feature = "process-extensions"), allow(dead_code))]
#[derive(Debug, Clone)]
pub(crate) struct ProcessHosting {
    pub(crate) spawn: Spawn,
    /// User-configured JavaScript runtime (`[extensions] runtime`).
    pub(crate) runtime: Option<String>,
    /// Every credential variable Smith resolves for this session, whichever
    /// profile uses it, removed from every extension process.
    pub(crate) scrubbed_env_vars: Vec<String>,
}

impl ProcessHosting {
    /// Composition for listings: process modules appear, nothing starts.
    pub(crate) fn listing() -> Self {
        Self {
            spawn: Spawn::Never,
            runtime: None,
            scrubbed_env_vars: Vec::new(),
        }
    }

    /// Composition for a starting session. Name every further profile the
    /// session can use through [`Self::scrub`] before anything starts.
    pub(crate) fn session(
        config: &smith_config::resolve::ResolvedConfig,
        settings: &smith_config::resolve::ResolvedExtensions,
    ) -> Self {
        let mut hosting = Self {
            spawn: Spawn::Allowed,
            runtime: settings.runtime.as_ref().map(|value| value.value.clone()),
            scrubbed_env_vars: Vec::new(),
        };
        hosting.scrub(&smith_runtime::factory::resolved_credential_env_vars(
            config,
        ));
        hosting
    }

    /// Adds credential variables no extension process may inherit.
    pub(crate) fn scrub(&mut self, variables: &[String]) {
        self.scrubbed_env_vars.extend(variables.iter().cloned());
        self.scrubbed_env_vars.sort();
        self.scrubbed_env_vars.dedup();
    }
}

/// How a process module starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProcessTarget {
    /// A confined script; JavaScript and TypeScript run through the SDK runner.
    Entry { path: PathBuf, args: Vec<String> },
    /// An explicit executable resolved from the user's environment.
    Command { command: String, args: Vec<String> },
}

/// Whether `path` is a JavaScript or TypeScript entry the SDK runner can load.
pub(crate) fn is_script(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["ts", "mts", "cts", "js", "mjs", "cjs"]
                .contains(&extension.to_ascii_lowercase().as_str())
        })
}

/// Rechecks, right before any start of the process (discovery, every mount
/// including child sessions, and restarts after a crash), that the content
/// and trust admitted at composition still hold.
#[cfg_attr(not(feature = "process-extensions"), allow(dead_code))]
#[derive(Clone)]
pub(crate) struct Recheck(pub(crate) Arc<dyn Fn() -> Result<(), String> + Send + Sync>);

impl std::fmt::Debug for Recheck {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Recheck")
    }
}

/// One admitted process module, before anything runs.
#[cfg_attr(not(feature = "process-extensions"), allow(dead_code))]
#[derive(Debug, Clone)]
pub(crate) struct ProcessSource {
    /// Provenance recorded in module evidence; a protocol identifier.
    pub(crate) provenance: String,
    /// Configuration id; also the qualifier of the module's commands.
    pub(crate) id: String,
    /// Listing description.
    pub(crate) description: String,
    /// Content identity used as the module revision.
    pub(crate) revision: String,
    pub(crate) target: ProcessTarget,
    pub(crate) working_dir: PathBuf,
    /// Manifest requests, before user narrowing.
    pub(crate) requested: ModuleCapabilities,
    /// Confirmed authority after user narrowing.
    pub(crate) granted: ModuleCapabilities,
    /// User restriction, for model limits.
    pub(crate) restriction: Option<PluginModuleSection>,
    /// Host-owned data directory behind the `plugin-data` alias.
    pub(crate) data_dir: PathBuf,
    pub(crate) recheck: Recheck,
}

impl ProcessSource {
    pub(crate) fn origin(&self) -> ModuleOrigin {
        let requested = self.requested.labels();
        let details = self.granted.labels();
        ModuleOrigin::ProcessHost {
            plugin: self.provenance.clone(),
            requested_capabilities: super::capability_categories(&self.requested),
            granted_capabilities: super::capability_categories(&self.granted),
            withheld_capabilities: requested
                .into_iter()
                .filter(|label| !details.contains(label))
                .collect(),
            capability_details: details,
        }
    }

    /// Model output ceiling: the user may only lower the default of 4096.
    #[cfg_attr(not(feature = "process-extensions"), allow(dead_code))]
    pub(crate) fn model_max_output_tokens(&self) -> u32 {
        self.restriction
            .as_ref()
            .and_then(|rule| rule.model_max_output_tokens)
            .unwrap_or(4096)
            .min(4096)
    }

    /// Model calls per turn: the user may only lower the default of 4.
    #[cfg_attr(not(feature = "process-extensions"), allow(dead_code))]
    pub(crate) fn model_max_calls_per_turn(&self) -> u32 {
        self.restriction
            .as_ref()
            .and_then(|rule| rule.model_max_calls_per_turn)
            .unwrap_or(4)
            .min(4)
    }
}

/// Selection and admission decided by the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Gate {
    /// Enabled, trusted, and verified: may run in a spawning composition.
    Open,
    /// Switched off by configuration or its plugin.
    Off,
    /// Present but refused, with the reason shown in listings.
    Refused(String),
}

/// Adds one process module to `composition` and returns its report.
///
/// `uses_default` says no configuration layer chose the module's switch, so
/// an extension that declares itself off by default stays off.
pub(crate) fn compose(
    composition: &mut ModuleComposition,
    source: ProcessSource,
    gate: Gate,
    uses_default: bool,
    hosting: &ProcessHosting,
    user_root: &Path,
    sessions: &ModuleSessions,
) -> ModuleReport {
    let origin = source.origin();
    if gate == Gate::Open {
        composition.enabled.insert(source.id.clone());
    } else {
        composition.enabled.remove(&source.id);
    }
    #[cfg(not(feature = "process-extensions"))]
    {
        let _ = (hosting, user_root, sessions, uses_default);
        let descriptor = ModuleDescriptor {
            id: source.id.clone(),
            description: source.description.clone(),
            default_enabled: true,
            origin,
            compiled_in: false,
        };
        composition.known.push(descriptor.clone());
        ModuleReport {
            descriptor,
            state: match gate {
                Gate::Off => ModuleState::Off,
                Gate::Open | Gate::Refused(_) => ModuleState::NotBuilt,
            },
            health: None,
        }
    }
    #[cfg(feature = "process-extensions")]
    {
        let health = sessions.health(&format!("{HEALTH_PREFIX}{}/{}", source.id, source.revision));
        let (inner, failure, mut state) = match gate {
            Gate::Off => (None, None, ModuleState::Off),
            Gate::Refused(reason) => (None, Some(reason.clone()), ModuleState::Failed { reason }),
            Gate::Open if hosting.spawn == Spawn::Never => (
                None,
                None,
                ModuleState::Inactive {
                    reason: STARTS_WITH_SESSION.into(),
                    setup_hint: None,
                },
            ),
            Gate::Open => match host::load(&source, hosting, user_root, sessions, health.clone()) {
                Ok(module) => (
                    Some(module),
                    None,
                    ModuleState::Inactive {
                        reason: STARTS_WITH_SESSION.into(),
                        setup_hint: None,
                    },
                ),
                Err(reason) => (None, Some(reason.clone()), ModuleState::Failed { reason }),
            },
        };
        let declared_default = inner
            .as_ref()
            .is_none_or(|module| smith_module::Module::default_enabled(module.as_ref()));
        if uses_default && !declared_default {
            composition.enabled.remove(&source.id);
            state = ModuleState::Off;
        }
        let requirements = inner.as_ref().map_or_else(Vec::new, |module| {
            smith_module::Module::requirement_ids(module.as_ref())
        });
        let compiled = super::external_entry(
            origin,
            Arc::new(host::ProcessExtension {
                id: source.id,
                description: source.description,
                revision: source.revision,
                inner,
                failure,
                health: health.clone(),
                requirements,
                default_enabled: declared_default,
            }),
        );
        let report = ModuleReport {
            descriptor: compiled.descriptor(),
            state,
            health: Some(health),
        };
        composition.compiled.push(compiled);
        report
    }
}

/// Prefix of process-extension keys in the session health map.
#[cfg(feature = "process-extensions")]
pub(crate) const HEALTH_PREFIX: &str = "process/";

#[cfg(feature = "process-extensions")]
const STARTS_WITH_SESSION: &str = "available; started when the session starts";

#[cfg(feature = "process-extensions")]
pub(crate) mod host {
    //! Loading through `smith-process-host`; compiled only with the feature.
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use smith_process_host::{BrokerLimits, ProcessModule, ProcessModuleConfig};

    use super::{ModuleSessions, ProcessHosting, ProcessSource, ProcessTarget};

    /// Loads (or reuses) the process module for `source`. Discovery starts the
    /// extension once, so callers have already established trust.
    pub(crate) fn load(
        source: &ProcessSource,
        hosting: &ProcessHosting,
        user_root: &Path,
        sessions: &ModuleSessions,
        health: Arc<smith_module::ModuleHealth>,
    ) -> Result<Arc<ProcessModule>, String> {
        if let Some(reason) = sessions.processes_withheld() {
            return Err(reason);
        }
        if !smith_process_host::valid_module_id(&source.id) {
            return Err(format!(
                "module id `{}` cannot run as a process: use 1..={} bytes of [a-z0-9._/-]",
                source.id,
                smith_process_host::MAX_MODULE_ID_BYTES
            ));
        }
        let (program, args) = launch(source, hosting, user_root)?;
        let config = ProcessModuleConfig {
            plugin_name: source.provenance.clone(),
            module_id: source.id.clone(),
            program,
            args,
            working_dir: Some(source.working_dir.clone()),
            env: BTreeMap::new(),
            scrubbed_env_vars: hosting.scrubbed_env_vars.clone(),
            // A unit-test executable cannot dispatch the private watchdog command.
            watchdog_executable: if cfg!(test) {
                None
            } else {
                Some(std::env::current_exe().map_err(|error| {
                    format!("Smith's own executable, which supervises extensions, was not found: {error}")
                })?)
            },
            requested_capabilities: crate::modules::host_grants(&source.requested),
            granted_capabilities: crate::modules::host_grants(&source.granted),
            host_state_dir: user_root.to_path_buf(),
            data_dir: source.data_dir.clone(),
            limits: BrokerLimits {
                model_max_output_tokens: source.model_max_output_tokens(),
                model_max_calls_per_turn: source.model_max_calls_per_turn(),
                ..BrokerLimits::default()
            },
            session_health: health,
            reserved_tool_names: smith_tools::all()
                .iter()
                .map(|tool| tool.spec().name)
                .collect::<BTreeSet<_>>(),
            launch_guard: Some(source.recheck.0.clone()),
        };
        // Everything that shapes the running process or its authority keys the
        // cache, so a changed file, grant, or limit always loads afresh.
        let key = format!(
            "{}\0{}\0{}\0{:?}\0{:?}\0{:?}\0{:?}\0{}\0{}",
            source.id,
            source.revision,
            config.program.display(),
            config.args,
            config.granted_capabilities,
            config.working_dir,
            config.scrubbed_env_vars,
            config.limits.model_max_output_tokens,
            config.limits.model_max_calls_per_turn,
        );
        sessions.process_module(&source.id, key, || {
            ProcessModule::load(config).map_err(|error| error.to_string())
        })
    }

    fn launch(
        source: &ProcessSource,
        hosting: &ProcessHosting,
        user_root: &Path,
    ) -> Result<(PathBuf, Vec<String>), String> {
        match &source.target {
            ProcessTarget::Entry { path, args } if super::is_script(path) => {
                let runtime = smith_process_host::resolve_js_runtime(hosting.runtime.as_deref())
                    .map_err(|error| error.to_string())?;
                let runner = crate::extensions::runner::path(user_root)?;
                let (program, mut command) =
                    smith_process_host::js_runtime_command(&runtime, &runner, path)
                        .map_err(|error| error.to_string())?;
                command.extend(args.iter().cloned());
                Ok((program, command))
            }
            ProcessTarget::Entry { path, args } => Ok((path.clone(), args.clone())),
            ProcessTarget::Command { command, args } => Ok((PathBuf::from(command), args.clone())),
        }
    }

    /// The composed module: a loaded process module, or the reason none runs.
    #[derive(Debug)]
    pub(crate) struct ProcessExtension {
        pub(crate) id: String,
        pub(crate) description: String,
        pub(crate) revision: String,
        pub(crate) inner: Option<Arc<ProcessModule>>,
        pub(crate) failure: Option<String>,
        pub(crate) health: Arc<smith_module::ModuleHealth>,
        pub(crate) requirements: Vec<String>,
        pub(crate) default_enabled: bool,
    }

    impl smith_module::Module for ProcessExtension {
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
            match &self.inner {
                Some(module) => module.mount(context),
                // A listing composition never starts a process.
                None => Ok(smith_module::Mounted::Inactive {
                    reason: super::STARTS_WITH_SESSION.into(),
                    setup_hint: None,
                }),
            }
        }
    }
}
