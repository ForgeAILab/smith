//! One start (including secondary profile and model authority checks). Tokio
//! scopes this to the future, not the executor thread or spawned workers.
use crate::plugins::PluginCatalog;
use smith_config::resolve::ConfigFiles;
use std::cell::OnceCell;
use std::path::Path;

tokio::task_local! {
    static INPUTS: (ConfigFiles, OnceCell<PluginCatalog>);
}

pub(super) async fn scope<T>(start: impl Future<Output = T>) -> T {
    INPUTS
        .scope((ConfigFiles::cached(), OnceCell::new()), start)
        .await
}

pub(crate) fn files() -> ConfigFiles {
    INPUTS
        .try_with(|(files, _)| files.clone())
        .unwrap_or_default()
}

pub(crate) fn plugins(root: &Path) -> anyhow::Result<PluginCatalog> {
    INPUTS
        .try_with(|(_, cell)| {
            // All profiles in one start use the same user store. The home
            // path may have been canonicalized since the first request.
            if let Some(catalog) = cell.get() {
                return Ok(catalog.clone());
            }
            let catalog = PluginCatalog::discover(root)?;
            let _ = cell.set(catalog.clone());
            Ok(catalog)
        })
        .unwrap_or_else(|_| PluginCatalog::discover(root))
}
