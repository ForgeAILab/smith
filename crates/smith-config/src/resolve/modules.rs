//! Module switches and legacy aliases over the ordinary contribution ledger.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::model::{ConfigFile, ModuleSection};

use super::load::{env_name, join_key, source_for};
use super::provenance::{Contribution, Layer, Overrides, Provenance, SettingValue, Source};
use super::provider::{nearest, required_flag};
use super::types::{ConfigError, KnownModule, ResolvedModule, UnknownModule};

pub(super) fn enabled_key(id: &str) -> String {
    join_key(&["modules", id, "enabled"])
}

fn matches_id(module: &KnownModule, id: &str) -> bool {
    module.id == id || module.legacy_enabled_key.as_deref() == Some(enabled_key(id).as_str())
}

fn known_ids(known: &[KnownModule]) -> Vec<String> {
    let mut ids: Vec<String> = known.iter().map(|module| module.id.clone()).collect();
    ids.sort();
    ids.dedup();
    ids
}

pub(super) fn unknown_module(id: &str, source: Source, known: &[KnownModule]) -> ConfigError {
    ConfigError::UnknownModule {
        id: id.to_owned(),
        source,
        known_ids: known_ids(known),
    }
}

/// Collects ids in a file that name no known module.
///
/// A file outlives what it names: a project's extension is unknown in every
/// other project that reads the same user file, and in its own project once it
/// is removed. Such a switch does nothing, so it is reported and never stops
/// Smith from starting. Ids typed for one run are still refused.
pub(super) fn report_file_modules(
    file: &ConfigFile,
    layer: Layer,
    path: &Path,
    known: &[KnownModule],
    out: &mut Vec<UnknownModule>,
) {
    let mut report = |modules: &BTreeMap<String, ModuleSection>, prefix: &[&str]| {
        for id in modules.keys() {
            if !known.iter().any(|module| matches_id(module, id)) {
                let mut parts = prefix.to_vec();
                parts.extend(["modules", id.as_str()]);
                out.push(UnknownModule {
                    id: id.to_owned(),
                    source: source_for(layer, Some(path), join_key(&parts)),
                    known_ids: known_ids(known),
                    suggestions: nearest(id, known.iter().map(|module| module.id.as_str())),
                });
            }
        }
    };
    report(&file.modules, &[]);
    for (name, profile) in &file.profiles {
        report(&profile.modules, &["profiles", name]);
    }
}

pub(super) fn validate_overrides(
    overrides: &Overrides,
    layer: Layer,
    known: &[KnownModule],
) -> Result<(), ConfigError> {
    for id in overrides.modules.keys() {
        if !known.iter().any(|module| matches_id(module, id)) {
            let key = enabled_key(id);
            let source = if layer == Layer::SessionOverride {
                Source::session(key)
            } else {
                Source::flag(key)
            };
            return Err(unknown_module(id, source, known));
        }
    }
    Ok(())
}

pub(super) fn defaults(known: &[KnownModule]) -> Vec<Contribution> {
    known
        .iter()
        .filter(|module| module.legacy_enabled_key.is_none())
        .map(|module| {
            let key = enabled_key(&module.id);
            Contribution {
                source: Source::built_in(&key),
                key,
                value: SettingValue::Flag(module.default_enabled),
            }
        })
        .collect()
}

/// Preserve a ported switch's computed default before mirroring its history.
pub(super) fn legacy_defaults(provenance: &mut Provenance, known: &[KnownModule]) {
    for module in known {
        let Some(alias) = &module.legacy_enabled_key else {
            continue;
        };
        let key = enabled_key(&module.id);
        if provenance.explain(&key).is_ok_and(|explanation| {
            explanation.source.layer == Layer::BuiltIn
                || explanation
                    .overridden
                    .iter()
                    .any(|entry| entry.source.layer == Layer::BuiltIn)
        }) {
            continue;
        }
        let default = provenance.winner(alias).cloned();
        provenance.prepend(Contribution {
            key: key.clone(),
            value: default
                .as_ref()
                .map_or(SettingValue::Flag(module.default_enabled), |entry| {
                    entry.value.clone()
                }),
            source: default.map_or_else(|| Source::built_in(key), |entry| entry.source),
        });
    }
}

/// Canonicalize before profiles are lifted so alternate spellings in different
/// files follow file precedence, while two spellings in one file must agree.
/// Source keys stay untouched, including their profile prefix.
pub(super) fn normalize_aliases(
    out: &mut [Contribution],
    known: &[KnownModule],
) -> Result<(), ConfigError> {
    for contribution in out.iter_mut() {
        if contribution.key == "agent.read_only_network_modules"
            && let SettingValue::List(ids) = &mut contribution.value
        {
            for id in ids {
                if let Some(module) = known.iter().find(|module| matches_id(module, id)) {
                    *id = module.id.clone();
                }
            }
        }
    }
    let mut seen: BTreeMap<(Layer, Option<PathBuf>, String), (&SettingValue, Source)> =
        BTreeMap::new();
    for contribution in out.iter() {
        let Some(canonical) = canonical_key(&contribution.key, known) else {
            continue;
        };
        let identity = (
            contribution.source.layer,
            contribution.source.file.clone(),
            canonical,
        );
        if let Some((previous, source)) = seen.get(&identity) {
            if *previous != &contribution.value {
                return Err(ConfigError::Ambiguous {
                    key: identity.2,
                    sources: vec![source.clone(), contribution.source.clone()],
                });
            }
        } else {
            seen.insert(identity, (&contribution.value, contribution.source.clone()));
        }
    }
    for contribution in out {
        if let Some(canonical) = canonical_key(&contribution.key, known) {
            contribution.key = canonical;
        }
    }
    Ok(())
}

fn canonical_key(key: &str, known: &[KnownModule]) -> Option<String> {
    for module in known {
        let canonical = enabled_key(&module.id);
        for spelling in
            std::iter::once(canonical.as_str()).chain(module.legacy_enabled_key.as_deref())
        {
            if key == spelling {
                return Some(canonical);
            }
            if let Some(prefix) = key.strip_suffix(&format!(".{spelling}")) {
                return Some(format!("{prefix}.{canonical}"));
            }
        }
    }
    None
}

pub(super) fn setting_for_module_env(name: &str, known: &[KnownModule]) -> Option<String> {
    known
        .iter()
        .find(|module| {
            env_name(&enabled_key(&module.id)) == name
                || module
                    .legacy_enabled_key
                    .as_ref()
                    .is_some_and(|key| env_name(key) == name)
        })
        .map(|module| enabled_key(&module.id))
}

/// Both lookups expose the same history, not merely the same final boolean.
pub(super) fn mirror_aliases(provenance: &mut Provenance, known: &[KnownModule]) {
    for module in known {
        if let Some(alias) = &module.legacy_enabled_key {
            provenance.mirror(&enabled_key(&module.id), alias);
        }
    }
}

pub(super) fn extract_modules(
    provenance: &Provenance,
    known: &[KnownModule],
) -> Result<BTreeMap<String, ResolvedModule>, ConfigError> {
    known
        .iter()
        .map(|module| {
            Ok((
                module.id.clone(),
                ResolvedModule {
                    enabled: required_flag(provenance, &enabled_key(&module.id))?,
                    compiled_in: module.compiled_in,
                },
            ))
        })
        .collect()
}
