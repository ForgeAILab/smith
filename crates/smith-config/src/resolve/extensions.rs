//! User-only process-extension settings: the preferred runner and
//! per-extension capability narrowing.
//!
//! Both follow the rule `[plugins.<name>.modules]` follows: a repository and a
//! profile may write the table, but only the user file's top-level table takes
//! effect. Anything else is ignored and reported, never merged, so a project
//! cannot widen a grant, raise a model limit, or point Smith at a different
//! runner executable.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::model::PluginModuleRestrictions;

use super::load::quote_segment;
use super::provenance::{Entry, Layer, Provenance, SettingValue, Source, Sourced};
use super::provider::unquote_segment;
use super::types::{ConfigError, ResolvedExtensions};

/// The runner setting's key.
const RUNTIME: &str = "extensions.runtime";
/// The per-extension restriction table's key.
const MODULES: &str = "extensions.modules";
/// Runner names Smith resolves from `PATH` itself.
const NAMED_RUNTIMES: &[&str] = &["bun", "node", "deno"];
/// Longest accepted runner path, in bytes.
const MAX_RUNTIME_PATH: usize = 4096;

/// The default, and highest accepted, output ceiling for one brokered model call.
pub const EXTENSION_MODEL_MAX_OUTPUT_TOKENS: u32 = 4096;
/// The default, and highest accepted, number of brokered model calls per turn.
pub const EXTENSION_MODEL_MAX_CALLS_PER_TURN: u32 = 4;

/// Whether a flattening prefix is `[extensions.modules]` at the top level or
/// inside one profile. Anchored by position so a plugin named `extensions`
/// (`plugins.extensions.modules`) is not mistaken for it.
pub(super) fn is_modules_table(prefix: &[String]) -> bool {
    match prefix {
        [extensions, modules] => extensions == "extensions" && modules == "modules",
        [profiles, _, extensions, modules] => {
            profiles == "profiles" && extensions == "extensions" && modules == "modules"
        }
        _ => false,
    }
}

/// Whether `key` addresses `setting` at the top level or inside exactly one
/// profile, as `profiles.<name>.<setting>`.
fn addresses(key: &str, setting: &str) -> bool {
    key == setting
        || key
            .strip_prefix("profiles.")
            .and_then(|rest| rest.strip_suffix(setting))
            .and_then(|rest| rest.strip_suffix('.'))
            .is_some_and(|name| !name.is_empty() && quote_segment(&unquote_segment(name)) == name)
}

/// Every layer's entry for `key`, lowest precedence first.
fn entries(provenance: &Provenance, key: &str) -> Result<Vec<Entry>, ConfigError> {
    let explanation = provenance.explain(key)?;
    Ok(explanation
        .overridden
        .into_iter()
        .rev()
        .chain(std::iter::once(Entry {
            value: explanation.value,
            source: explanation.source,
        }))
        .collect())
}

/// Whether an entry is the user file's own top-level value for `setting`.
fn user_owned(entry: &Entry, key: &str, setting: &str) -> bool {
    entry.source.layer == Layer::UserFile && key == setting && entry.source.key == setting
}

/// Ignored settings, one line per written location.
///
/// A selected profile's value is seen twice — once under its own key and once
/// projected onto the active key — so lines are keyed by where they were
/// written, and the projected wording (which names the selected profile) wins.
#[derive(Default)]
struct Ignored(BTreeMap<(Option<PathBuf>, String), String>);

impl Ignored {
    fn push(&mut self, source: &Source, why: &str) {
        let identity = (source.file.clone(), source.key.clone());
        let line = format!("{source} ignored: {why}");
        if source.layer == Layer::Profile || !self.0.contains_key(&identity) {
            self.0.insert(identity, line);
        }
    }

    fn push_line(&mut self, key: String, line: String) {
        self.0.insert((None, key), line);
    }

    fn into_lines(self) -> Vec<String> {
        let mut lines: Vec<String> = self.0.into_values().collect();
        lines.sort();
        lines.dedup();
        lines
    }
}

/// Resolves `[extensions]` from a run's provenance.
///
/// # Errors
///
/// Fails only for the user file's own value: a runner that is neither a known
/// name nor an absolute path, or a restriction table that cannot be read.
/// Values from any other layer are ignored and reported in
/// [`ResolvedExtensions::ignored_settings`] without being validated, so a
/// repository cannot make Smith refuse to start through this table.
pub fn resolve_extensions(provenance: &Provenance) -> Result<ResolvedExtensions, ConfigError> {
    let mut ignored = Ignored::default();
    let runtime = resolve_runtime(provenance, &mut ignored)?;
    let modules = resolve_modules(provenance, &mut ignored)?;
    Ok(ResolvedExtensions {
        runtime,
        modules,
        ignored_settings: ignored.into_lines(),
    })
}

fn keys_for<'a>(provenance: &'a Provenance, setting: &'a str) -> Vec<String> {
    provenance
        .keys()
        .filter(|key| addresses(key, setting))
        .map(str::to_owned)
        .collect()
}

fn resolve_runtime(
    provenance: &Provenance,
    ignored: &mut Ignored,
) -> Result<Option<Sourced<String>>, ConfigError> {
    let mut runtime = None;
    for key in keys_for(provenance, RUNTIME) {
        for entry in entries(provenance, &key)? {
            if !user_owned(&entry, &key, RUNTIME) {
                ignored.push(
                    &entry.source,
                    "the extension runtime may only be set in the global user `[extensions]` table",
                );
                continue;
            }
            let SettingValue::Text(text) = &entry.value else {
                return Err(ConfigError::InvalidValue {
                    source: entry.source.clone(),
                    message: "`extensions.runtime` must be a string".to_owned(),
                });
            };
            validate_runtime(text, &entry.source)?;
            runtime = Some(Sourced::new(text.clone(), entry.source.clone()));
        }
    }
    Ok(runtime)
}

fn validate_runtime(runtime: &str, source: &Source) -> Result<(), ConfigError> {
    let invalid = |message: String| ConfigError::InvalidValue {
        source: source.clone(),
        message,
    };
    if NAMED_RUNTIMES.contains(&runtime) {
        return Ok(());
    }
    if runtime.len() > MAX_RUNTIME_PATH
        || runtime
            .bytes()
            .any(|byte| matches!(byte, b'\0' | b'\n' | b'\r'))
    {
        return Err(invalid(format!(
            "an extension runtime path must be at most {MAX_RUNTIME_PATH} bytes without NUL or newlines"
        )));
    }
    if !Path::new(runtime).is_absolute() {
        return Err(invalid(format!(
            "`{runtime}` is not a known runtime; use `bun`, `node`, `deno`, or an absolute executable path"
        )));
    }
    Ok(())
}

fn resolve_modules(
    provenance: &Provenance,
    ignored: &mut Ignored,
) -> Result<PluginModuleRestrictions, ConfigError> {
    let mut modules = PluginModuleRestrictions::new();
    for key in keys_for(provenance, MODULES) {
        for entry in entries(provenance, &key)? {
            match (&entry.value, user_owned(&entry, &key, MODULES)) {
                (SettingValue::Text(text), true) => {
                    modules =
                        serde_json::from_str(text).map_err(|error| ConfigError::InvalidValue {
                            source: entry.source.clone(),
                            message: error.to_string(),
                        })?;
                }
                _ => ignored.push(
                    &entry.source,
                    "extension capabilities may only be narrowed in the global user `[extensions]` table",
                ),
            }
        }
    }
    for (id, restriction) in &mut modules {
        for (field, limit, maximum) in [
            (
                "model_max_output_tokens",
                &mut restriction.model_max_output_tokens,
                EXTENSION_MODEL_MAX_OUTPUT_TOKENS,
            ),
            (
                "model_max_calls_per_turn",
                &mut restriction.model_max_calls_per_turn,
                EXTENSION_MODEL_MAX_CALLS_PER_TURN,
            ),
        ] {
            if limit.is_some_and(|value| value > maximum) {
                *limit = None;
                let key = format!("{MODULES}.{}.{field}", quote_segment(id));
                let line = format!("{key} ignored: may only lower the default of {maximum}");
                ignored.push_line(key, line);
            }
        }
    }
    Ok(modules)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_owned()).collect()
    }

    #[test]
    fn modules_tables_are_anchored_by_position() {
        assert!(is_modules_table(&owned(&["extensions", "modules"])));
        assert!(is_modules_table(&owned(&[
            "profiles",
            "work",
            "extensions",
            "modules"
        ])));
        assert!(!is_modules_table(&owned(&[
            "plugins",
            "extensions",
            "modules"
        ])));
        assert!(!is_modules_table(&owned(&[
            "profiles",
            "work",
            "plugins",
            "extensions",
            "modules"
        ])));
    }

    #[test]
    fn settings_are_addressed_at_top_level_or_in_one_profile() {
        assert!(addresses("extensions.runtime", RUNTIME));
        assert!(addresses("profiles.work.extensions.runtime", RUNTIME));
        assert!(addresses("profiles.\"a.b\".extensions.modules", MODULES));
        assert!(!addresses(
            "profiles.work.plugins.extensions.modules",
            MODULES
        ));
        assert!(!addresses("plugins.extensions.modules", MODULES));
        assert!(!addresses("profiles..extensions.runtime", RUNTIME));
    }

    #[test]
    fn runner_names_and_absolute_paths_are_accepted() {
        let source = Source::built_in(RUNTIME);
        for runtime in ["bun", "node", "deno", "/opt/homebrew/bin/bun"] {
            validate_runtime(runtime, &source).expect(runtime);
        }
        for runtime in ["python", "./bun", "bin/node", "/bin/node\n"] {
            validate_runtime(runtime, &source).expect_err(runtime);
        }
    }
}
