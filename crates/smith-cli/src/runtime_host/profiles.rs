//! The session's other profiles, resolved before anything of theirs starts.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use smith_config::catalog::CatalogSnapshot;
use smith_config::model::ProfileUse;
use smith_config::resolve::{AdvisorTarget, Resolution, ResolvedAgent, resolve};
use smith_runtime::factory::{VisionProfileRequest, resolved_credential_env_vars};

use crate::cli::Selection;
use crate::config_command::resolution_request_with_catalog;
use crate::modules::process::ProcessHosting;
use crate::plugins::{ActivePlugins, PluginCatalog};

/// One profile child sessions may use.
pub(super) struct Child {
    pub(super) name: String,
    pub(super) resolution: Resolution,
    pub(super) vision_profile: Option<Box<VisionProfileRequest>>,
    /// Plugins this profile enables, which may differ from the main profile's.
    pub(super) plugins: ActivePlugins,
}

/// The main profile's advisor.
pub(super) struct Advisor {
    pub(super) resolution: Resolution,
    pub(super) plugins: ActivePlugins,
}

/// The plugins `resolution` enables, whose MCP servers Smith starts.
fn plugins(resolution: &Resolution, project: &Path) -> Result<ActivePlugins> {
    PluginCatalog::discover(&resolution.layout.user_dir)?.resolve(&resolution.config, project)
}

/// `selection` without what the user chose for the main binding.
///
/// The session `/think`–`/effort` override and `--effort` belong to the
/// binding they were chosen against. Forwarding them would make another
/// profile on a non-controllable binding abort startup.
fn own_binding(selection: &Selection) -> Selection {
    let mut selection = selection.clone();
    selection.provider = None;
    selection.model = None;
    selection.reasoning_enabled = None;
    selection.reasoning_effort = None;
    selection.context_window = None;
    selection.context_window_reset = false;
    selection.effort = None;
    selection.context_window_flag = None;
    selection
}

/// Resolves every profile a child session may select.
pub(super) fn children(
    selection: &Selection,
    agents: &ResolvedAgent,
    catalog: &Arc<CatalogSnapshot>,
    project: &Path,
) -> Result<Vec<Child>> {
    agents
        .profiles
        .values()
        .filter(|profile| profile.supports(ProfileUse::Child) && !profile.legacy)
        .map(|profile| {
            let mut child_selection = own_binding(selection);
            child_selection.profile = Some(profile.name.clone());
            let (_, request) =
                resolution_request_with_catalog(&child_selection, Some(catalog.clone()))?;
            let resolution = resolve(&request.clone().with_profile_use(ProfileUse::Child))
                .map_err(|error| anyhow::anyhow!("{error}"))
                .with_context(|| format!("resolving child profile `{}`", profile.name))?;
            let vision_profile = super::resolve_vision_profile(&resolution.config, request)?;
            Ok(Child {
                name: profile.name.clone(),
                plugins: plugins(&resolution, project)?,
                resolution,
                vision_profile,
            })
        })
        .collect()
}

/// Resolves the main profile's advisor, when it has one.
///
/// The advisor route selects its own profile or model; main-session overrides
/// were selected against the main binding, so the reviewer uses its own
/// reasoning and context limits.
pub(super) fn advisor(
    selection: &Selection,
    main: &Resolution,
    catalog: &Arc<CatalogSnapshot>,
    project: &Path,
) -> Result<Option<Advisor>> {
    let Some(advisor) = &main.config.agent.profile.advisor else {
        return Ok(None);
    };
    let mut advisor_selection = own_binding(selection);
    advisor_selection.profile = None;
    // A CLI target carries only a model. Preserve the resolved provider even
    // when it came solely from the main profile we just cleared.
    advisor_selection.provider = matches!(advisor.value, AdvisorTarget::InstalledAgent { .. })
        .then(|| main.config.provider.name.value.clone());
    advisor_selection.advisor = None;
    let (_, request) = resolution_request_with_catalog(&advisor_selection, Some(catalog.clone()))?;
    let resolution = resolve(&request.with_advisor_route(advisor.clone()))
        .map_err(|error| anyhow::anyhow!("{error}"))
        .with_context(|| format!("resolving advisor `{}`", advisor.value))?;
    Ok(Some(Advisor {
        plugins: plugins(&resolution, project)?,
        resolution,
    }))
}

/// Keeps the credentials of every resolved profile, and of the MCP servers its
/// plugins bring, out of extension processes. Extensions of the main session
/// and of child sessions get the same list.
pub(super) fn scrub(
    hosting: &mut ProcessHosting,
    main: (&Resolution, &ActivePlugins),
    children: &[Child],
    advisor: Option<&Advisor>,
) {
    let profiles = std::iter::once(main)
        .chain(
            children
                .iter()
                .map(|child| (&child.resolution, &child.plugins)),
        )
        .chain(advisor.map(|advisor| (&advisor.resolution, &advisor.plugins)));
    for (resolution, plugins) in profiles {
        let mut config = resolution.config.clone();
        config.mcp.servers.extend(plugins.mcp_servers());
        hosting.scrub(&resolved_credential_env_vars(&config));
    }
    for vision in children
        .iter()
        .filter_map(|child| child.vision_profile.as_ref())
    {
        hosting.scrub(&resolved_credential_env_vars(&vision.config));
    }
}
