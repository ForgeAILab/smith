//! `[extensions]`: process-extension runner selection and user narrowing.
//!
//! Two spellings address one extension's restrictions, and both mean the same
//! thing:
//!
//! ```toml
//! [extensions]
//! runtime = "bun"
//!
//! [extensions.modules."review-mode"]
//! model = false
//!
//! [extensions.second-opinion]
//! model_max_calls_per_turn = 1
//! ```
//!
//! The file model accepts the table in every file and profile so that a
//! repository cannot make Smith refuse to start by writing it. Resolution
//! decides which layer may speak: only the user file's top-level table takes
//! effect, and everything else is ignored and reported.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

use crate::plugin_modules::{PluginModuleRestrictions, PluginModuleSection};

/// Process-extension settings under `[extensions]`.
///
/// Serialization always writes the canonical `[extensions.modules."<id>"]`
/// spelling, whichever spelling was read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ExtensionsSection {
    /// Preferred JavaScript/TypeScript runner: `"bun"`, `"node"`, `"deno"`, or
    /// an absolute executable path. Honored from user configuration only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    /// Per-extension capability narrowing and model limits, keyed by extension
    /// id. Honored from user configuration only; it never creates a grant.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub modules: PluginModuleRestrictions,
}

impl ExtensionsSection {
    /// Whether the section sets nothing.
    pub fn is_empty(&self) -> bool {
        self.runtime.is_none() && self.modules.is_empty()
    }
}

/// The keys `[extensions]` itself defines; every other key is an extension id.
const FIELDS: &[&str] = &["runtime", "modules"];

impl<'de> Deserialize<'de> for ExtensionsSection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;

        let table = BTreeMap::<String, toml::Value>::deserialize(deserializer)?;
        let mut section = Self::default();
        let mut inline = PluginModuleRestrictions::new();
        for (key, value) in table {
            match key.as_str() {
                "runtime" => {
                    section.runtime = Some(value.try_into::<String>().map_err(|error| {
                        D::Error::custom(format!("`extensions.runtime`: {}", error.message()))
                    })?);
                }
                "modules" => {
                    section.modules = value
                        .try_into::<PluginModuleRestrictions>()
                        .map_err(|error| D::Error::custom(error.message()))?;
                }
                _ if value.is_table() => {
                    let restriction = value
                        .try_into::<PluginModuleSection>()
                        .map_err(|error| D::Error::custom(error.message()))?;
                    inline.insert(key, restriction);
                }
                // A scalar beside `runtime` is a misspelled field, not an
                // extension id: report it the way serde reports unknown fields
                // so the loader can suggest the intended key.
                _ => return Err(D::Error::unknown_field(&key, FIELDS)),
            }
        }
        for (id, restriction) in inline {
            if section.modules.contains_key(&id) {
                return Err(D::Error::custom(format!(
                    "extension `{id}` is restricted in both `[extensions.{id}]` and \
                     `[extensions.modules.\"{id}\"]`; keep one"
                )));
            }
            section.modules.insert(id, restriction);
        }
        Ok(section)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_modules::ModuleEndpointRestriction;

    #[derive(Debug, Deserialize)]
    struct Wrapper {
        extensions: ExtensionsSection,
    }

    fn parse(text: &str) -> Result<ExtensionsSection, toml::de::Error> {
        toml::from_str::<Wrapper>(text).map(|wrapper| wrapper.extensions)
    }

    #[test]
    fn both_spellings_address_one_extension_map() {
        let section = parse(
            r#"
[extensions]
runtime = "bun"

[extensions.modules."review-mode"]
model = false
network = ["api.example.com"]

[extensions.second-opinion]
model_max_calls_per_turn = 1
session_history = false
"#,
        )
        .expect("valid section");
        assert_eq!(section.runtime.as_deref(), Some("bun"));
        assert_eq!(
            section
                .modules
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["review-mode", "second-opinion"]
        );
        let review = &section.modules["review-mode"];
        assert_eq!(review.model, Some(false));
        assert_eq!(
            review.network,
            Some(ModuleEndpointRestriction::Hosts(vec![
                "api.example.com".to_owned()
            ]))
        );
        let second = &section.modules["second-opinion"];
        assert_eq!(second.model_max_calls_per_turn, Some(1));
        assert_eq!(second.session_history, Some(false));
    }

    #[test]
    fn serialization_writes_the_canonical_spelling() {
        let section = parse("[extensions.quick]\nmodel = false\n").expect("valid section");
        let table = toml::Table::try_from(&section).expect("serializable");
        assert!(table.get("quick").is_none());
        assert!(
            table["modules"]["quick"]["model"]
                .as_bool()
                .is_some_and(|value| !value)
        );
        let round_trip: ExtensionsSection = table.try_into().expect("round trip");
        assert_eq!(round_trip, section);
    }

    #[test]
    fn a_misspelled_field_is_an_unknown_field() {
        let error = parse("[extensions]\nruntme = \"bun\"\n").expect_err("typo refused");
        assert!(
            error.message().starts_with("unknown field `runtme`"),
            "{}",
            error.message()
        );
    }

    #[test]
    fn a_misspelled_restriction_is_refused() {
        let error =
            parse("[extensions.quick]\nworkspace_reed = false\n").expect_err("typo refused");
        assert!(error.message().contains("workspace_reed"), "{error}");
        let error = parse("[extensions.modules.quick]\nmodle = false\n").expect_err("typo refused");
        assert!(error.message().contains("modle"), "{error}");
    }

    #[test]
    fn one_extension_in_both_spellings_is_ambiguous() {
        let error = parse(
            "[extensions.quick]\nmodel = false\n\n[extensions.modules.quick]\nmodel = false\n",
        )
        .expect_err("ambiguous");
        assert!(error.message().contains("both"), "{error}");
    }

    #[test]
    fn a_non_string_runtime_is_refused() {
        let error = parse("[extensions]\nruntime = 3\n").expect_err("wrong type");
        assert!(error.message().contains("extensions.runtime"), "{error}");
    }
}
