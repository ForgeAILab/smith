//! Short-lived input snapshot. Never include parsed configuration in diagnostics.
use super::{BTreeMap, ConfigError, Layer, Loaded, Path, PathBuf, ResolveRequest, read_file};
use std::sync::{Arc, Mutex};

type Files = BTreeMap<(PathBuf, Layer), Loaded>;

/// Reads directly by default. A host can opt into sharing parsed files for one start.
#[derive(Default, Clone)]
pub struct ConfigFiles(Option<Arc<Mutex<Files>>>);

impl std::fmt::Debug for ConfigFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ConfigFiles(..)")
    }
}
impl PartialEq for ConfigFiles {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}
impl Eq for ConfigFiles {}

impl ResolveRequest {
    pub(in crate::resolve) fn files(&self) -> ConfigFiles {
        if self.user_config_override.is_some() {
            ConfigFiles::default()
        } else {
            self.file_cache.clone()
        }
    }
}

impl ConfigFiles {
    /// A new empty cache. Drop all handles when host preparation ends.
    pub fn cached() -> Self {
        Self(Some(Arc::default()))
    }

    pub(in crate::resolve) fn load(
        &self,
        path: &Path,
        layer: Layer,
    ) -> Result<Loaded, ConfigError> {
        let Some(files) = &self.0 else {
            return read_file(path, layer);
        };
        let mut files = files.lock().expect("config cache poisoned");
        let key = key(path, layer);
        if let Some(loaded) = files.get(&key) {
            return Ok(loaded.clone());
        }
        let loaded = read_file(path, layer)?;
        files.insert(key, loaded.clone());
        Ok(loaded)
    }

    /// User-owned names for model discovery after user policy has been validated.
    pub fn cached_provider_names(&self, path: &Path) -> Option<Vec<String>> {
        let files = self.0.as_ref()?.lock().expect("config cache poisoned");
        Some(
            files
                .get(&key(path, Layer::UserFile))?
                .file
                .providers
                .keys()
                .cloned()
                .collect(),
        )
    }
}

/// One file has one entry, however its path is spelled: a start names the
/// same file through a symlink and through its real path (`/var` and
/// `/private/var` on macOS).
fn key(path: &Path, layer: Layer) -> (PathBuf, Layer) {
    (
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned()),
        layer,
    )
}
