//! Account names are aliases, not credential storage keys.
use super::*;
use serde::de::{MapAccess, Visitor};

/// One named login in declaration order.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AccountSection {
    /// Existing credential location. Renaming does not move the secret.
    pub credential: String,
    /// Percentage left for other programs, in every window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserve_percent: Option<u8>,
}

/// Short, unambiguous terminal-safe names. Numbers select positions.
pub fn valid_account_id(id: &str) -> bool {
    (1..=48).contains(&id.len())
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && !id.bytes().all(|b| b.is_ascii_digit())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Resolve a one-based number, an alias, or the original reference.
pub fn account_position<'a>(
    entries: impl IntoIterator<Item = (&'a str, &'a str)>,
    selector: &str,
) -> Option<usize> {
    let number = selector.parse::<usize>().ok();
    entries
        .into_iter()
        .enumerate()
        .find_map(|(i, (id, reference))| {
            (selector == id || selector == reference || number == Some(i + 1)).then_some(i)
        })
}

impl ProviderSection {
    /// Named and legacy spellings in the same order as the user's file.
    pub fn account_entries(&self) -> Vec<(String, AccountSection)> {
        if !self.accounts.is_empty() {
            return self.accounts.clone();
        }
        self.credential
            .iter()
            .chain(&self.credentials)
            .map(|reference| {
                (
                    reference
                        .strip_prefix("authfile:")
                        .unwrap_or(reference)
                        .to_owned(),
                    AccountSection {
                        credential: reference.clone(),
                        reserve_percent: None,
                    },
                )
            })
            .collect()
    }
}

pub(super) fn serialize<S: serde::Serializer>(
    accounts: &[(String, AccountSection)],
    s: S,
) -> Result<S::Ok, S::Error> {
    s.collect_map(accounts.iter().map(|(id, entry)| (id, entry)))
}

pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<(String, AccountSection)>, D::Error> {
    struct Ordered;
    impl<'de> Visitor<'de> for Ordered {
        type Value = Vec<(String, AccountSection)>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("named accounts")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut entries = Vec::new();
            while let Some((id, account)) = map.next_entry::<String, AccountSection>()? {
                if !valid_account_id(&id) || account.reserve_percent.is_some_and(|p| p > 100) {
                    return Err(serde::de::Error::custom(
                        "expected a short account id and reserve_percent between 0 and 100",
                    ));
                }
                entries.push((id, account));
            }
            Ok(entries)
        }
    }
    d.deserialize_map(Ordered)
}

pub(super) fn selector<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Selector {
        Position(usize),
        Name(String),
    }
    Ok(Some(match Selector::deserialize(d)? {
        Selector::Position(n) => n.to_string(),
        Selector::Name(name) => name,
    }))
}
