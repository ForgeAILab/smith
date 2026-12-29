use super::{
    AVAILABLE_ADAPTER_KINDS, ConfigReadiness, Context, Result, Selection, SetupContext, SetupMode,
    inspect,
};

pub(super) async fn setup_context(selection: Selection, mode: &SetupMode) -> Result<SetupContext> {
    let request = crate::config_command::request_catalog(crate::plugins::with_known_plugins(
        crate::config_command::project_request(selection.project.as_deref())?
            .with_known_modules(crate::modules::known_modules())
            .with_env(std::env::vars())
            .with_cli(selection.overrides()),
    )?)?;
    context_for_request(selection, mode, &request)
}

pub(super) fn context_for_request(
    mut selection: Selection,
    mode: &SetupMode,
    request: &super::ResolveRequest,
) -> Result<SetupContext> {
    let (layout, resolution) = match inspect(request) {
        ConfigReadiness::Ready(resolution) => (resolution.layout.clone(), Some(*resolution)),
        ConfigReadiness::Unconfigured(context) => (context.layout, None),
        // A broken model/profile must not prevent repairing an existing credential.
        ConfigReadiness::Invalid(_) if matches!(mode, SetupMode::Credential { .. }) => {
            (smith_config::resolve::discover(request)?, None)
        }
        ConfigReadiness::Invalid(error) => {
            return Err(anyhow::anyhow!("{error}"))
                .context("configuration is invalid; guided setup will not overwrite it");
        }
    };
    if matches!(mode, SetupMode::FirstRun) && resolution.is_some() {
        anyhow::bail!("Smith is already configured; run `smith setup` to add or change a choice");
    }
    let catalog = request
        .catalog
        .clone()
        .expect("host supplies a frozen catalog");
    let inventory = resolution
        .as_ref()
        .map(|resolution| {
            smith_config::inventory::local_inventory_with_catalog(
                resolution,
                AVAILABLE_ADAPTER_KINDS,
                Some(&catalog),
            )
        })
        .transpose()
        .map_err(|error| anyhow::anyhow!("{error}"))?
        .unwrap_or_default();
    if let SetupMode::Credential { provider } = mode {
        if !inventory
            .providers
            .iter()
            .any(|entry| entry.name == *provider)
            && smith_config::resolve::resolve_user_provider(&layout.user_dir, provider).is_err()
        {
            anyhow::bail!("provider `{provider}` is not configured");
        }
        // Prefer the actual configured pair even if it no longer appears in the catalog.
        selection.model = resolution
            .as_ref()
            .filter(|resolved| resolved.config.provider.name.value == *provider)
            .map(|resolved| resolved.config.model.value.clone())
            .or_else(|| {
                inventory
                    .models
                    .iter()
                    .find(|entry| {
                        entry.provider == *provider
                            && (!entry.profiles.is_empty() || entry.catalog_source.is_none())
                    })
                    .map(|entry| entry.model.clone())
            });
        selection.provider = Some(provider.clone());
    }
    let project = layout.workspace().to_path_buf();
    // Catalog refresh and post-commit preflight must use the same workspace.
    selection.project = Some(project.clone());
    Ok(SetupContext {
        selection,
        user_dir: layout.user_dir,
        project,
        inventory,
        catalog,
        discovery_attempted: Default::default(),
        unconfigured: resolution.is_none(),
    })
}
