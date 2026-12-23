//! Local process extensions: discovery, admission, trust, and composition.
//!
//! Two directories hold local extensions (see
//! [`smith_config::extensions`]):
//!
//! - `~/.smith/extensions/` is the **user** layer. An extension that requests
//!   no broker capability loads as soon as it is found. One that requests
//!   capabilities stays inert until the user confirms exactly that content
//!   with `/extensions trust NAME`, so a grant never widens silently.
//! - `<project>/.smith/extensions/` is the **project** layer. It is repository
//!   content, so every project extension stays inert, interactively and in
//!   `smith -p`, until its exact digest is trusted.
//!
//! When both layers hold an extension with the same name, the user layer
//! wins: the project extension is reported as shadowed and never runs, and
//! only one module carries the name, so `/<name>:<command>` stays
//! unambiguous.
//!
//! Admitted extensions compose into the same module composition as plugin
//! modules. Nothing here starts a process; [`crate::modules::process`] does,
//! and only in a session-start composition.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use smith_config::extensions::{
    LocalExtension, LocalExtensionCapabilities, LocalExtensionLaunch, LocalExtensionLayer,
    LocalExtensionLayout, LocalExtensionProblem, discover_local_extensions, launch_label,
    project_extension_executable, user_extensions_dir,
};
use smith_config::resolve::{
    KnownModule, Resolution, ResolvedConfig, ResolvedExtensions, ResolvedModule,
};
use smith_config::trust::{
    ContentDigest, Executable, ExecutableKind, TrustDecision, TrustStatus, TrustStore,
};
use smith_module::{ModuleComposition, ModuleReport};
use smith_plugin::ModuleCapabilities;

use crate::modules::ModuleSessions;
use crate::modules::process::{self, Gate, ProcessHosting, ProcessSource, ProcessTarget};

#[cfg(feature = "process-extensions")]
pub(crate) mod runner;

/// Provenance recorded for user-layer extensions in module evidence.
const USER_PROVENANCE: &str = "user-extensions";
/// Provenance recorded for project-layer extensions in module evidence.
const PROJECT_PROVENANCE: &str = "project-extensions";
/// Host-owned data directories of local extensions, under the user root.
const DATA_DIR: &str = "extension-data";

/// Whether, and why not, a discovered extension may run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Admission {
    /// May run: a user extension with no capabilities, or confirmed content.
    Admitted,
    /// No trust decision covers this content.
    Untrusted,
    /// The user refused this content.
    Denied,
    /// A decision exists for different content.
    Changed,
    /// A user extension with the same name wins; this one never runs.
    Shadowed,
    /// The name cannot be used as a module id here.
    Conflict(String),
    /// The trust store could not be read, so nothing is admitted.
    TrustUnavailable(String),
}

impl Admission {
    /// The refusal shown in listings and diagnostics, if any.
    pub(crate) fn refusal(&self, entry: &LocalEntry) -> Option<String> {
        let name = &entry.extension.name;
        let review = format!("review it with `/extensions trust {name}`");
        let subject = match entry.extension.layer {
            LocalExtensionLayer::User => "its requested capabilities are not confirmed",
            LocalExtensionLayer::Project => "project extensions run only after trust",
        };
        Some(match self {
            Self::Admitted => return None,
            Self::Untrusted => format!("untrusted · {subject}; {review}"),
            Self::Denied => format!("trust was refused for this content; {review}"),
            Self::Changed => format!("content changed since it was trusted; {review}"),
            Self::Shadowed => {
                format!("shadowed by the user extension `{name}`, which runs instead")
            }
            Self::Conflict(reason) | Self::TrustUnavailable(reason) => reason.clone(),
        })
    }
}

/// One discovered local extension and its admission.
#[derive(Debug, Clone)]
pub(crate) struct LocalEntry {
    pub(crate) extension: LocalExtension,
    /// Module id and command qualifier: the lowercased name.
    pub(crate) module_id: String,
    pub(crate) admission: Admission,
}

impl LocalEntry {
    /// Requested capabilities in the plugin module vocabulary.
    pub(crate) fn requested(&self) -> ModuleCapabilities {
        capabilities(&self.extension.capabilities)
    }

    /// Whether this entry is composed as a module (shadowed and conflicting
    /// entries never are, so module ids stay unique).
    pub(crate) fn composes(&self) -> bool {
        !matches!(self.admission, Admission::Shadowed | Admission::Conflict(_))
    }

    fn provenance(&self) -> &'static str {
        match self.extension.layer {
            LocalExtensionLayer::User => USER_PROVENANCE,
            LocalExtensionLayer::Project => PROJECT_PROVENANCE,
        }
    }

    /// Readable launch target, as review and listings show it.
    pub(crate) fn target_label(&self) -> String {
        match &self.extension.launch {
            LocalExtensionLaunch::Entry { relative, args, .. } => {
                launch_label(&format!("./{relative}"), args)
            }
            LocalExtensionLaunch::Command { command, args } => launch_label(command, args),
        }
    }

    pub(crate) fn description(&self) -> String {
        self.extension.description.clone().unwrap_or_else(|| {
            format!(
                "{} extension {}",
                self.extension.layer.as_str(),
                self.target_label()
            )
        })
    }
}

/// Local extensions found for one session, with their admissions.
#[derive(Debug, Clone, Default)]
pub(crate) struct LocalExtensions {
    pub(crate) entries: Vec<LocalEntry>,
    pub(crate) problems: Vec<LocalExtensionProblem>,
}

impl LocalExtensions {
    /// Discovers both layers and decides admission. Reads files and the trust
    /// store; never runs anything. `reserved` holds module ids that local
    /// names may not take.
    pub(crate) fn discover(user_root: &Path, project: &Path, reserved: &BTreeSet<String>) -> Self {
        let discovery = discover_local_extensions(user_root, Some(project));
        let trust = TrustStore::open(user_root).map_err(|error| error.message);
        let user_names = discovery
            .extensions
            .iter()
            .filter(|extension| extension.layer == LocalExtensionLayer::User)
            .map(|extension| extension.name.clone())
            .collect::<BTreeSet<_>>();
        let mut taken = BTreeMap::<String, String>::new();
        let mut entries = Vec::new();
        for extension in discovery.extensions {
            let module_id = local_module_id(&extension.name);
            let admission = if extension.layer == LocalExtensionLayer::Project
                && user_names.contains(&extension.name)
            {
                Admission::Shadowed
            } else if reserved.contains(&module_id) {
                Admission::Conflict(format!(
                    "the name `{}` is a built-in module id; rename the extension",
                    extension.name
                ))
            } else if let Some(other) = taken.get(&module_id) {
                Admission::Conflict(format!(
                    "`{}` and `{other}` differ only in case; rename one",
                    extension.name
                ))
            } else {
                taken.insert(module_id.clone(), extension.name.clone());
                admission(&extension, user_root, project, trust.as_ref())
            };
            entries.push(LocalEntry {
                extension,
                module_id,
                admission,
            });
        }
        Self {
            entries,
            problems: discovery.problems,
        }
    }

    /// Module ids of every composed local extension.
    pub(crate) fn module_ids(&self) -> BTreeSet<String> {
        self.entries
            .iter()
            .filter(|entry| entry.composes())
            .map(|entry| entry.module_id.clone())
            .collect()
    }

    /// Headless and terminal startup notices for extensions that will not run.
    pub(crate) fn diagnostics(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter_map(|entry| {
                entry.admission.refusal(entry).map(|reason| {
                    format!(
                        "{} extension `{}` withheld: {reason}",
                        entry.extension.layer.as_str(),
                        entry.extension.name
                    )
                })
            })
            .chain(self.problems.iter().map(|problem| {
                format!(
                    "{} extension `{}` not loaded: {}",
                    problem.layer.as_str(),
                    problem.name,
                    problem.reason
                )
            }))
            .collect()
    }

    /// Adds every composed extension to a module composition.
    pub(crate) fn compose(
        &self,
        settings: &ResolvedExtensions,
        module_switches: &BTreeMap<String, ResolvedModule>,
        hosting: &ProcessHosting,
        user_root: &Path,
        project: &Path,
        sessions: &ModuleSessions,
    ) -> (ModuleComposition, Vec<ModuleReport>) {
        let mut composition = ModuleComposition::default();
        let mut reports = Vec::new();
        for entry in self.entries.iter().filter(|entry| entry.composes()) {
            let restriction = settings
                .modules
                .get(&entry.extension.name)
                .or_else(|| settings.modules.get(&entry.module_id))
                // A restriction written in another case must not silently
                // leave the full grant in place.
                .or_else(|| {
                    settings
                        .modules
                        .iter()
                        .find(|(id, _)| id.eq_ignore_ascii_case(&entry.module_id))
                        .map(|(_, restriction)| restriction)
                });
            let requested = entry.requested();
            let granted = crate::plugins::wasm::narrow(requested.clone(), restriction);
            let switch = module_switches.get(&entry.module_id);
            let selected = switch.is_none_or(|module| module.enabled.value);
            let uses_default = switch.is_none_or(|module| {
                module.enabled.source.layer == smith_config::resolve::Layer::BuiltIn
            });
            let gate = match entry.admission.refusal(entry) {
                Some(reason) => Gate::Refused(reason),
                None if !selected => Gate::Off,
                None => Gate::Open,
            };
            let target = match &entry.extension.launch {
                LocalExtensionLaunch::Entry { path, args, .. } => ProcessTarget::Entry {
                    path: path.clone(),
                    args: args.clone(),
                },
                LocalExtensionLaunch::Command { command, args } => ProcessTarget::Command {
                    command: command.clone(),
                    args: args.clone(),
                },
            };
            let source = ProcessSource {
                provenance: entry.provenance().to_owned(),
                id: entry.module_id.clone(),
                description: entry.description(),
                revision: entry.extension.digest.as_hex().to_owned(),
                target,
                working_dir: entry.extension.root.clone(),
                requested,
                granted,
                restriction: restriction.cloned(),
                data_dir: data_dir(user_root, project, entry),
                recheck: recheck(user_root, project, entry),
            };
            reports.push(process::compose(
                &mut composition,
                source,
                gate,
                uses_default,
                hosting,
                user_root,
                sessions,
            ));
        }
        (composition, reports)
    }
}

/// Rediscovers `entry` before each start: an edited, removed, or no longer
/// trusted extension is refused until `/extensions reload` composes it again.
fn recheck(user_root: &Path, project: &Path, entry: &LocalEntry) -> process::Recheck {
    let (user_root, project) = (user_root.to_path_buf(), project.to_path_buf());
    let (layer, name) = (entry.extension.layer, entry.extension.name.clone());
    let digest = entry.extension.digest.clone();
    process::Recheck(Arc::new(move || {
        let local = LocalExtensions::discover(&user_root, &project, &reserved_module_ids());
        let current = local
            .entries
            .iter()
            .find(|current| current.extension.layer == layer && current.extension.name == name)
            .ok_or_else(|| format!("extension `{name}` was removed; run `/extensions reload`"))?;
        if current.extension.digest != digest {
            return Err(format!(
                "extension `{name}` changed since this session composed it; run `/extensions reload`"
            ));
        }
        current.admission.refusal(current).map_or(Ok(()), Err)
    }))
}

/// The module id of a local extension: its lowercased name, so commands read
/// `/<name>:<command>`.
pub(crate) fn local_module_id(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// Module ids local names may not take: every compiled-in or known
/// first-party module.
pub(crate) fn reserved_module_ids() -> BTreeSet<String> {
    let modules = crate::modules::composition();
    modules
        .compiled
        .iter()
        .map(|module| smith_module::Module::id(module.module.as_ref()).to_owned())
        .chain(modules.known.iter().map(|descriptor| descriptor.id.clone()))
        .collect()
}

/// Configuration entries for local extensions, so `modules.<name>.enabled`
/// can switch one off. Lists names only; nothing is digested or run.
pub(crate) fn known_modules(user_root: &Path, project: &Path) -> Vec<KnownModule> {
    let reserved = reserved_module_ids();
    let mut ids = BTreeSet::new();
    for dir in [
        user_extensions_dir(user_root),
        smith_config::extensions::project_extensions_dir(project),
    ] {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_name) = entry.file_name().into_string() else {
                continue;
            };
            if file_name.starts_with('.') || file_name.ends_with(".ext.json") {
                continue;
            }
            let name = if entry.path().is_dir() {
                file_name.as_str()
            } else {
                match file_name.rsplit_once('.') {
                    Some((stem, "ts" | "js" | "mjs")) if !stem.ends_with(".d") => stem,
                    _ => continue,
                }
            };
            let plain = !name.is_empty()
                && name.len() <= 64
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
            let id = local_module_id(name);
            if plain && !reserved.contains(&id) {
                ids.insert(id);
            }
        }
    }
    ids.into_iter()
        .map(|id| KnownModule {
            id,
            default_enabled: true,
            compiled_in: cfg!(feature = "process-extensions"),
            legacy_enabled_key: None,
        })
        .collect()
}

fn admission(
    extension: &LocalExtension,
    user_root: &Path,
    project: &Path,
    trust: Result<&TrustStore, &String>,
) -> Admission {
    if extension.layer == LocalExtensionLayer::User && extension.capabilities.is_empty() {
        return Admission::Admitted;
    }
    let trust = match trust {
        Ok(trust) => trust,
        Err(error) => {
            return Admission::TrustUnavailable(format!("extension trust is unreadable: {error}"));
        }
    };
    let (scope, executable) = trust_identity(extension, user_root, project);
    match trust.status(&scope, &executable) {
        Ok(TrustStatus::Trusted) => Admission::Admitted,
        Ok(TrustStatus::Untrusted) => Admission::Untrusted,
        Ok(TrustStatus::Denied) => Admission::Denied,
        Ok(TrustStatus::Changed) => Admission::Changed,
        Err(error) => {
            Admission::TrustUnavailable(format!("extension trust is unreadable: {}", error.message))
        }
    }
}

/// Where a decision about `extension` is recorded, and under which identity.
///
/// User decisions are keyed to the user's own extensions directory, so they
/// hold in every project; project decisions are keyed to the project.
fn trust_identity(
    extension: &LocalExtension,
    user_root: &Path,
    project: &Path,
) -> (PathBuf, Executable) {
    match extension.layer {
        LocalExtensionLayer::User => (
            user_extensions_dir(user_root),
            Executable::new(
                ExecutableKind::Extension,
                format!("user-ext:{}", extension.name),
                extension.digest.clone(),
            ),
        ),
        LocalExtensionLayer::Project => (
            project.to_path_buf(),
            project_extension_executable(&extension.name, &extension.digest),
        ),
    }
}

fn capabilities(local: &LocalExtensionCapabilities) -> ModuleCapabilities {
    ModuleCapabilities {
        network: local.network.clone(),
        data_egress: local.data_egress.clone(),
        workspace_read: local.workspace_read,
        workspace_write: local.workspace_write,
        plugin_data_read: local.plugin_data_read,
        plugin_data_write: local.plugin_data_write,
        session_history: local.session_history,
        model: local.model,
        session_notify: local.session_notify,
    }
}

fn data_dir(user_root: &Path, project: &Path, entry: &LocalEntry) -> PathBuf {
    let root = user_root.join(DATA_DIR);
    match entry.extension.layer {
        LocalExtensionLayer::User => root.join("user").join(&entry.module_id),
        LocalExtensionLayer::Project => {
            let project = project
                .canonicalize()
                .unwrap_or_else(|_| project.to_path_buf());
            let identity = ContentDigest::of(project.to_string_lossy().as_bytes());
            root.join("project")
                .join(&identity.as_hex()[..16])
                .join(&entry.module_id)
        }
    }
}

/// What `/extensions trust NAME` shows before recording a decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrustReview {
    pub(crate) name: String,
    pub(crate) content: String,
    pub(crate) digest: String,
}

/// Builds the trust review for `name`, or explains why none is needed.
pub(crate) fn trust_review(
    user_root: &Path,
    project: &Path,
    name: &str,
) -> Result<TrustReview, String> {
    let local = LocalExtensions::discover(user_root, project, &reserved_module_ids());
    let entry = reviewable(&local, name)?;
    let extension = &entry.extension;
    let requested = entry.requested().labels();
    // Everything after the digest is text the repository chose. The facts the
    // user decides on come before it, so nothing can push them off screen, and
    // the dialog marks wrapped rows, so nothing can pass for one of them.
    let path = |path: &Path| launch_label(&path.display().to_string(), &[]);
    let mut lines = vec![
        format!(
            "extension: {} · {} layer",
            extension.name,
            extension.layer.as_str()
        ),
        format!(
            "requested capabilities: {}",
            if requested.is_empty() {
                "none".to_owned()
            } else {
                requested.join(", ")
            }
        ),
        format!("digest: {}", extension.digest),
    ];
    if entry.admission == Admission::Changed {
        lines.push("content changed since the last decision".to_owned());
    }
    lines.extend([
        format!("starts: {}", entry.target_label()),
        format!("digest covers: {}", digest_coverage(extension)),
        format!("path: {}", path(&extension.root)),
    ]);
    if let Some(manifest) = &extension.manifest {
        lines.push(format!("manifest: {}", path(manifest)));
    }
    Ok(TrustReview {
        name: extension.name.clone(),
        content: lines.join("\n"),
        digest: extension.digest.as_hex().to_owned(),
    })
}

/// What the digest covers, and everything a later change could reach without
/// a new review.
fn digest_coverage(extension: &LocalExtension) -> String {
    const SHOWN: usize = 8;
    if extension.layout == LocalExtensionLayout::SingleFile {
        return "this script and its manifest, not files it imports".to_owned();
    }
    let mut text = "every file in this directory".to_owned();
    if !extension.undigested.is_empty() {
        let skipped = extension
            .undigested
            .iter()
            .take(SHOWN)
            .map(|path| launch_label(path, &[]))
            .collect::<Vec<_>>()
            .join(", ");
        text.push_str(&format!(", except {skipped}"));
        if extension.undigested.len() > SHOWN {
            text.push_str(&format!(" and {} more", extension.undigested.len() - SHOWN));
        }
    }
    text.push_str(match extension.launch {
        LocalExtensionLaunch::Entry { .. } => "; not files it loads from outside",
        LocalExtensionLaunch::Command { .. } => "; not the program or files outside it",
    });
    text
}

/// Records trust for exactly the reviewed content. Fails when the extension
/// changed after review, so a confirmation never covers unseen content.
pub(crate) fn record_trust(
    user_root: &Path,
    project: &Path,
    name: &str,
    digest: &str,
) -> Result<String, String> {
    let local = LocalExtensions::discover(user_root, project, &reserved_module_ids());
    let entry = reviewable(&local, name)?;
    if entry.extension.digest.as_hex() != digest {
        return Err(format!(
            "extension `{name}` changed during review; run `/extensions trust {name}` again"
        ));
    }
    let (scope, executable) = trust_identity(&entry.extension, user_root, project);
    TrustStore::open(user_root)
        .and_then(|mut trust| trust.record(&scope, &executable, TrustDecision::Allow))
        .map_err(|error| error.message)?;
    Ok(format!(
        "extension `{name}` trusted · it starts at the next idle boundary"
    ))
}

fn reviewable<'a>(local: &'a LocalExtensions, name: &str) -> Result<&'a LocalEntry, String> {
    let named = local
        .entries
        .iter()
        .filter(|entry| entry.extension.name == name)
        .collect::<Vec<_>>();
    // A project extension is what trust exists for; a user extension needs
    // review only when it requests capabilities.
    let entry = named
        .iter()
        .find(|entry| entry.extension.layer == LocalExtensionLayer::Project)
        .or_else(|| named.first())
        .copied()
        .ok_or_else(|| {
            if local.problems.iter().any(|problem| problem.name == name) {
                format!("extension `{name}` could not be read; run `/extensions` for the reason")
            } else {
                format!("no local extension is named `{name}`; run `/extensions` to list them")
            }
        })?;
    match &entry.admission {
        Admission::Shadowed => Err(format!(
            "the user extension `{name}` shadows the project extension of that name; rename one to trust the project extension"
        )),
        Admission::Conflict(reason) => Err(reason.clone()),
        _ if entry.extension.layer == LocalExtensionLayer::User
            && entry.extension.capabilities.is_empty() =>
        {
            Err(format!(
                "`{name}` is a user extension that requests no capabilities; it runs without trust"
            ))
        }
        _ => Ok(entry),
    }
}

/// Everything one composition knows about extensions, retained for
/// `/extensions`, trust, reload, and process shutdown.
#[derive(Debug, Clone, Default)]
pub(crate) struct ExtensionContext {
    user_root: PathBuf,
    project: PathBuf,
    local: LocalExtensions,
    ignored_settings: Vec<String>,
    /// Module switches in files that name nothing Smith knows here.
    unknown_modules: Vec<String>,
    runtime: Option<String>,
    sessions: ModuleSessions,
    reports: Vec<ModuleReport>,
}

impl ExtensionContext {
    pub(crate) fn new(
        user_root: &Path,
        project: &Path,
        local: LocalExtensions,
        settings: &ResolvedExtensions,
        sessions: &ModuleSessions,
        reports: Vec<ModuleReport>,
    ) -> Self {
        Self {
            user_root: user_root.to_path_buf(),
            project: project.to_path_buf(),
            local,
            ignored_settings: settings.ignored_settings.clone(),
            unknown_modules: Vec::new(),
            runtime: settings.runtime.as_ref().map(|value| value.value.clone()),
            sessions: sessions.clone(),
            reports,
        }
    }

    /// No local extensions: a host composed without discovery.
    pub(crate) fn empty(user_root: &Path, project: &Path) -> Arc<Self> {
        Arc::new(Self {
            user_root: user_root.to_path_buf(),
            project: project.to_path_buf(),
            ..Self::default()
        })
    }

    pub(crate) fn user_root(&self) -> &Path {
        &self.user_root
    }

    pub(crate) fn project(&self) -> &Path {
        &self.project
    }

    pub(crate) fn local(&self) -> &LocalExtensions {
        &self.local
    }

    /// What the user should know as a session starts: extensions that will not
    /// run, and module switches that do nothing. A mistyped switch leaves the
    /// module it meant to turn off running.
    pub(crate) fn startup_notices(&self) -> Vec<String> {
        let mut notices = self.local.diagnostics();
        notices.extend(self.unknown_modules.iter().cloned());
        notices
    }

    pub(crate) fn ignored_settings(&self) -> &[String] {
        &self.ignored_settings
    }

    pub(crate) fn configured_runtime(&self) -> Option<&str> {
        self.runtime.as_deref()
    }

    /// Composition-time states of local extensions, by module id.
    pub(crate) fn report(&self, id: &str) -> Option<&ModuleReport> {
        self.reports
            .iter()
            .find(|report| report.descriptor.id == id)
    }

    pub(crate) fn stderr_tail(&self, id: &str) -> Vec<String> {
        self.sessions.stderr_tail(id)
    }

    /// Gracefully stops every extension process this composition started.
    pub(crate) async fn shutdown(&self) {
        self.sessions.shutdown_processes().await;
    }
}

/// Plugin WASM and process modules plus local extensions for one profile.
pub(crate) fn composition(
    resolution: &Resolution,
    config: &ResolvedConfig,
    project: &Path,
    plugins: &crate::plugins::ActivePlugins,
    local: &LocalExtensions,
    sessions: &ModuleSessions,
    hosting: &ProcessHosting,
) -> anyhow::Result<(ModuleComposition, Vec<ModuleReport>)> {
    let mut composition = plugins.extension_modules(config, sessions, hosting)?;
    let (extensions, reports) = local.compose(
        &resolution.extensions,
        &config.modules,
        hosting,
        &resolution.layout.user_dir,
        project,
        sessions,
    );
    composition.compiled.extend(extensions.compiled);
    composition.known.extend(extensions.known);
    composition.enabled.extend(extensions.enabled);
    composition.settings.extend(extensions.settings);
    Ok((composition, reports))
}

/// Discovers local extensions, composes them with the plugin modules for the
/// session's own profile, and keeps what `/extensions` needs to know.
pub(crate) fn discover_and_compose(
    resolution: &Resolution,
    project: &Path,
    plugins: &crate::plugins::ActivePlugins,
    sessions: &ModuleSessions,
    hosting: &ProcessHosting,
) -> anyhow::Result<(ModuleComposition, Arc<ExtensionContext>)> {
    let user_root = &resolution.layout.user_dir;
    let local = LocalExtensions::discover(user_root, project, &reserved_module_ids());
    let (modules, reports) = composition(
        resolution,
        &resolution.config,
        project,
        plugins,
        &local,
        sessions,
        hosting,
    )?;
    let mut context = ExtensionContext::new(
        user_root,
        project,
        local,
        &resolution.extensions,
        sessions,
        reports,
    );
    context.unknown_modules = resolution
        .unknown_modules
        .iter()
        .map(ToString::to_string)
        .collect();
    Ok((modules, Arc::new(context)))
}

/// Withholds every process extension so a session whose reload failed can
/// start without them, and returns the notice saying so.
pub(crate) fn withhold_after_failure(sessions: &ModuleSessions, error: &anyhow::Error) -> String {
    sessions.withhold_processes(format!(
        "withheld after a failed extension reload: {error:#}"
    ));
    format!(
        "extensions reload failed · {error:#}; process extensions stay withheld until the next /extensions reload"
    )
}

/// The notice after an extension rebuild: what runs now and what waits.
pub(crate) fn rebuild_notice(
    context: &ExtensionContext,
    modules: &[ModuleReport],
    reload: bool,
) -> String {
    let processes = modules
        .iter()
        .filter(|module| {
            matches!(
                module.descriptor.origin,
                smith_module::ModuleOrigin::ProcessHost { .. }
            )
        })
        .collect::<Vec<_>>();
    let active = processes
        .iter()
        .filter(|module| module.current_state() == smith_module::ModuleState::Mounted)
        .count();
    let failed = processes
        .iter()
        .filter(|module| {
            matches!(
                module.current_state(),
                smith_module::ModuleState::Failed { .. }
            )
        })
        .count();
    let withheld = context
        .local()
        .entries
        .iter()
        .filter(|entry| entry.admission != Admission::Admitted)
        .count();
    let mut notice = format!(
        "extensions {} · {active} active",
        if reload { "reloaded" } else { "updated" }
    );
    if failed > 0 {
        notice.push_str(&format!(" · {failed} failed"));
    }
    if withheld > 0 {
        notice.push_str(&format!(" · {withheld} withheld"));
    }
    notice.push_str(" · /extensions for details");
    notice
}

#[cfg(test)]
pub(crate) mod tests;
