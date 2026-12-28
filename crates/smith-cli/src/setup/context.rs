use super::{
    AVAILABLE_ADAPTER_KINDS, ConfigReadiness, Context, Result, Selection, SetupContext, SetupMode,
    inspect,
};

pub(super) async fn setup_context(
    mut selection: Selection,
    mode: &SetupMode,
) -> Result<SetupContext> {
    let request = crate::config_command::request_catalog(crate::plugins::with_known_plugins(
        crate::config_command::project_request(selection.project.as_deref())?
            .with_known_modules(crate::modules::known_modules())
            .with_env(std::env::vars())
            .with_cli(selection.overrides()),
    )?)?;
    let (layout, resolution) = match inspect(&request) {
        ConfigReadiness::Ready(resolution) => (resolution.layout.clone(), Some(*resolution)),
        ConfigReadiness::Unconfigured(context) => (context.layout, None),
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
        let provider_entry = inventory
            .providers
            .iter()
            .find(|entry| entry.name == *provider)
            .ok_or_else(|| anyhow::anyhow!("provider `{provider}` is not configured"))?;
        if !provider_entry.selectable {
            anyhow::bail!(
                "provider `{provider}` has no selectable model to preflight; finish its endpoint \
                 and model setup first"
            );
        }
        let model = inventory
            .models
            .iter()
            .find(|entry| entry.provider == *provider && entry.active)
            .or_else(|| {
                inventory
                    .models
                    .iter()
                    .find(|entry| entry.provider == *provider)
            })
            .expect("a selectable provider has at least one selectable model");
        selection.provider = Some(provider.clone());
        selection.model = Some(model.model.clone());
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
