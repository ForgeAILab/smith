//! Manual preferences and temporary quota swaps are separate. Both are keyed
//! by reference, so reordering or renaming logins never redirects a choice.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use agent_runtime_core::error::{ErrorKind, RuntimeError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::private_storage::{ensure_private_directory, read_private, write_private_atomically};

/// The file, beneath the user state root, holding remembered accounts.
const ACCOUNTS_FILE: &str = "accounts.json";

/// The largest accounts file Smith will read.
///
/// The content is a short map of provider names to references; anything
/// approaching this size is corruption or someone else's file, and reading it
/// into memory would be the wrong response either way.
const MAX_ACCOUNTS_BYTES: usize = 64 * 1024;

/// The on-disk shape, versioned so a later format can be recognized rather
/// than misread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AccountsFile {
    /// Schema revision of this file.
    #[serde(default = "current_revision")]
    revision: u32,
    /// Provider name → the credential reference last active for it.
    #[serde(default)]
    active: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    swaps: BTreeMap<String, Swap>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    plans: Vec<Spent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Spent {
    provider: String,
    login: String,
    until_ms: u64,
    #[serde(default)]
    marks: Vec<String>,
}

/// Stable identity for a key with no credential reference. Never use the key
/// itself as a map key, account label or persistence value.
pub fn inline_login(secret: &agent_runtime_core::store::Secret) -> String {
    format!(
        "inline:{}",
        agent_runtime::registry::hex_digest(&Sha256::digest(secret.expose()))
    )
}

fn live(until: u64, now: u64) -> bool {
    until > now && until - now <= 8 * 86_400_000
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Swap {
    main: String,
    reference: String,
    until_ms: u64,
    #[serde(default)]
    reserve: bool,
}

fn current_revision() -> u32 {
    1
}

/// Written by hand rather than derived: a derived `Default` would zero the
/// revision, so a store that had never read a file would write revision 0 and
/// then refuse to read its own file back.
impl Default for AccountsFile {
    fn default() -> Self {
        Self {
            revision: current_revision(),
            active: BTreeMap::new(),
            swaps: BTreeMap::new(),
            plans: Vec::new(),
        }
    }
}

/// Remembered active accounts, one per provider.
#[derive(Debug, Clone)]
pub struct ActiveAccounts {
    path: PathBuf,
    file: AccountsFile,
}

impl ActiveAccounts {
    /// Loads remembered accounts from beneath `user_state`.
    ///
    /// A missing file is an empty memory, not an error: the first run of a
    /// pooled provider has nothing to remember yet. An *unreadable* or
    /// malformed file is also treated as empty rather than fatal — the worst
    /// case is starting on the declared first account, which is exactly what a
    /// user with no history gets, and refusing to start a session over a
    /// corrupted preference file would be a wildly disproportionate response.
    pub async fn load(user_state: impl AsRef<Path>) -> Self {
        let path = user_state.as_ref().join(ACCOUNTS_FILE);
        let file = match read_private(&path).await {
            Ok(Some(bytes)) if bytes.len() <= MAX_ACCOUNTS_BYTES => {
                serde_json::from_slice::<AccountsFile>(&bytes)
                    .ok()
                    .filter(|file| file.revision == current_revision())
                    .unwrap_or_default()
            }
            _ => AccountsFile::default(),
        };
        Self { path, file }
    }

    /// An in-memory store that persists nowhere, for tests and direct
    /// embedders that own their own state.
    pub fn ephemeral() -> Self {
        Self {
            path: PathBuf::new(),
            file: AccountsFile::default(),
        }
    }

    /// The reference last active for `provider`, if one is remembered.
    pub fn active(&self, provider: &str) -> Option<&str> {
        self.file.active.get(provider).map(String::as_str)
    }

    /// Records `reference` as the active account for `provider`.
    ///
    /// Returns whether anything changed, so a caller can skip a write when the
    /// session simply started on the account it was already using.
    pub fn remember(&mut self, provider: &str, reference: &str) -> bool {
        if self.file.swaps.remove(provider).is_none()
            && self.file.active.get(provider).map(String::as_str) == Some(reference)
        {
            return false;
        }
        self.file
            .active
            .insert(provider.to_owned(), reference.to_owned());
        true
    }

    /// Resolves the remembered account for `provider` to a position in `pool`.
    ///
    /// Returns `None` when nothing is remembered, or when the remembered
    /// reference is no longer declared — a pool the user edited since. Both
    /// cases fall back to the declared first member, which is the same place a
    /// first-ever run starts.
    pub fn position_in(&self, provider: &str, pool: &[String]) -> Option<usize> {
        let remembered = self.active(provider)?;
        pool.iter().position(|reference| reference == remembered)
    }

    /// Effective position, and expiry if this is a temporary substitution.
    pub fn current(&self, provider: &str, refs: &[String], now: u64) -> (usize, Option<u64>) {
        let main = self.position_in(provider, refs).unwrap_or_default();
        if let Some(swap) = self.file.swaps.get(provider)
            && swap.until_ms > now
            && refs.get(main) == Some(&swap.main)
            && let Some(pos) = refs.iter().position(|r| r == &swap.reference)
        {
            return (pos, Some(swap.until_ms));
        }
        (main, None)
    }

    pub(crate) async fn reload(&self) -> Self {
        match self.path.parent() {
            Some(dir) => Self::load(dir).await,
            None => self.clone(),
        }
    }

    /// Serialize read/modify/write across running sessions. Never replace a
    /// newer manual choice with a preference captured at session startup.
    pub async fn choose(&mut self, provider: &str, reference: &str) -> Result<(), RuntimeError> {
        let _lock = self.lock().await?;
        *self = self.reload().await;
        self.remember(provider, reference);
        self.save().await
    }

    async fn lock(&self) -> Result<Option<crate::private_storage::PrivateFileLock>, RuntimeError> {
        if self.path.as_os_str().is_empty() {
            return Ok(None);
        }
        crate::private_storage::acquire_private_lock(&self.path.with_extension("lock"))
            .await
            .map(Some)
    }

    pub(crate) fn reserved(&self, provider: &str) -> bool {
        self.file.swaps.get(provider).is_some_and(|s| s.reserve)
    }

    pub(crate) async fn swap(
        &self,
        provider: &str,
        main: String,
        reference: String,
        until_ms: u64,
        reserve: bool,
    ) -> Result<(), RuntimeError> {
        let _lock = self.lock().await?;
        let mut latest = self.reload().await;
        if latest.active(provider) != self.active(provider) {
            return Ok(());
        }
        latest.file.swaps.insert(
            provider.into(),
            Swap {
                main,
                reference,
                until_ms,
                reserve,
            },
        );
        latest.save().await
    }

    /// True when the login the route would start on has a live plan record.
    pub fn spent(&self, provider: &smith_config::resolve::ResolvedProvider, now: u64) -> bool {
        self.login_reset(provider, now, false).is_some()
    }

    pub(crate) fn login_reset(
        &self,
        provider: &smith_config::resolve::ResolvedProvider,
        now: u64,
        rotate: bool,
    ) -> Option<(String, u64)> {
        let name = &provider.name.value;
        if !self.file.plans.iter().any(|p| p.provider == *name) {
            return None;
        }
        let pool = crate::pool::CredentialPool::configured(provider, Some(self), now);
        if rotate
            && !pool.pinned
            && pool.mode != crate::pool::RotationMode::Off
            && pool.eligible_others(now).iter().any(|m| {
                self.used_until(name, &pool.members()[m.position].reference, now)
                    .is_none()
            })
        {
            return None;
        }
        let login = provider
            .api_key
            .as_ref()
            .map(|k| inline_login(&k.value))
            .or_else(|| pool.active().map(|m| m.reference.clone()))?;
        let at = self.used_until(name, &login, now)?;
        Some((login, at))
    }

    /// A known plan reset, independent of the selected model and pool order.
    pub fn used_until(&self, provider: &str, login: &str, now: u64) -> Option<u64> {
        self.file
            .plans
            .iter()
            .find(|p| p.provider == provider && p.login == login && live(p.until_ms, now))
            .map(|p| p.until_ms)
    }

    // Never write a stale snapshot over another process's choice or swap.
    async fn edit_plans(
        &self,
        now: u64,
        edit: impl FnOnce(&mut Vec<Spent>) -> bool,
    ) -> Result<bool, RuntimeError> {
        let _lock = self.lock().await?;
        let mut latest = self.reload().await;
        let plans = &mut latest.file.plans;
        plans.retain(|p| live(p.until_ms, now));
        if !edit(plans) {
            return Ok(false);
        }
        latest.save().await?;
        Ok(true)
    }

    pub(crate) async fn set_reset(
        &self,
        provider: &str,
        login: &str,
        reset: Option<u64>,
        now: u64,
    ) -> Result<(), RuntimeError> {
        self.edit_plans(now, |plans| {
            let current = plans
                .iter()
                .position(|p| p.provider == provider && p.login == login);
            if let Some(until_ms) = reset.filter(|&at| live(at, now)) {
                if let Some(i) = current {
                    plans[i].until_ms = until_ms;
                } else {
                    plans.push(Spent {
                        provider: provider.into(),
                        login: login.into(),
                        until_ms,
                        marks: Vec::new(),
                    });
                }
            } else if let Some(i) = current {
                plans.swap_remove(i);
            } else {
                return false;
            }
            true
        })
        .await
        .map(|_| ())
    }

    pub(crate) fn probed(&self, provider: &str, login: &str, session: &str, model: &str) -> bool {
        let hash = Sha256::digest(format!("{session}\0model:{model}"));
        let tag = agent_runtime::registry::hex_digest(&hash[..12]);
        self.file
            .plans
            .iter()
            .any(|p| p.provider == provider && p.login == login && p.marks.contains(&tag))
    }

    // Notice and explicit-probe claims must survive `--resume` too. Keep only
    // opaque, bounded session tags for the lifetime of the limit.
    pub(crate) async fn claim(
        &self,
        provider: &str,
        login: &str,
        now: u64,
        session: &str,
        action: &str,
    ) -> bool {
        let hash = Sha256::digest(format!("{session}\0{action}"));
        let tag = agent_runtime::registry::hex_digest(&hash[..12]);
        self.edit_plans(now, |plans| {
            let Some(plan) = plans
                .iter_mut()
                .find(|p| p.provider == provider && p.login == login)
            else {
                return false;
            };
            if plan.marks.contains(&tag) {
                return false;
            }
            if plan.marks.len() >= 256 {
                plan.marks.remove(0);
            }
            plan.marks.push(tag);
            true
        })
        .await
        .unwrap_or(true)
    }

    /// Writes the remembered accounts, owner-only and atomically.
    ///
    /// A store built by [`ActiveAccounts::ephemeral`] writes nothing.
    pub async fn save(&self) -> Result<(), RuntimeError> {
        if self.path.as_os_str().is_empty() {
            return Ok(());
        }
        let Some(directory) = self.path.parent() else {
            return Ok(());
        };
        ensure_private_directory(directory).await?;
        let bytes = serde_json::to_vec_pretty(&self.file).map_err(|error| {
            RuntimeError::new(
                ErrorKind::Serialization,
                format!("the remembered accounts could not be encoded: {error}"),
            )
        })?;
        if bytes.len() > MAX_ACCOUNTS_BYTES {
            return Err(RuntimeError::config(
                "remembered accounts exceed the file size limit",
            ));
        }
        write_private_atomically(&self.path, &bytes).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn plan_survives_resume_but_not_a_key_change_reset_or_success() {
        use agent_runtime_core::store::Secret;
        let dir = tempfile::tempdir().unwrap();
        let state = ActiveAccounts::load(dir.path()).await;
        let login = inline_login(&Secret::new("my-private-key"));
        let mut other = state.clone();
        other.choose("other", "env:SECOND").await.unwrap();
        state.set_reset("zai", &login, Some(100), 10).await.unwrap();
        assert!(state.claim("zai", &login, 10, "session", "notice").await);
        let resumed = state.reload().await;
        assert!(!resumed.claim("zai", &login, 10, "session", "notice").await);
        assert!(resumed.claim("zai", &login, 10, "other", "notice").await);
        assert_eq!(resumed.active("other"), Some("env:SECOND"));
        assert_eq!(resumed.used_until("zai", &login, 99), Some(100));
        assert_eq!(resumed.used_until("zai", &login, 100), None);
        assert_eq!(resumed.used_until("other", &login, 99), None);
        assert_eq!(
            resumed.used_until("zai", &inline_login(&Secret::new("new")), 99),
            None
        );
        assert!(
            !std::fs::read_to_string(&resumed.path)
                .unwrap()
                .contains("my-private-key")
        );
        state.set_reset("zai", &login, None, 99).await.unwrap();
        assert_eq!(state.reload().await.used_until("zai", &login, 99), None);
    }

    fn pool() -> Vec<String> {
        vec![
            "keychain:smith/personal".to_owned(),
            "keychain:smith/work".to_owned(),
        ]
    }

    #[tokio::test]
    async fn nothing_is_remembered_before_a_first_choice() {
        let store = ActiveAccounts::ephemeral();
        assert_eq!(store.active("acme"), None);
        // No memory falls back to the declared first member.
        assert_eq!(store.position_in("acme", &pool()), None);
    }

    #[tokio::test]
    async fn a_remembered_reference_resolves_to_its_position() {
        let mut store = ActiveAccounts::ephemeral();
        assert!(store.remember("acme", "keychain:smith/work"));
        assert_eq!(store.position_in("acme", &pool()), Some(1));
    }

    #[tokio::test]
    async fn remembering_the_same_account_twice_reports_no_change() {
        let mut store = ActiveAccounts::ephemeral();
        assert!(store.remember("acme", "keychain:smith/work"));
        // The caller uses this to skip a pointless write on every session.
        assert!(!store.remember("acme", "keychain:smith/work"));
        assert!(store.remember("acme", "keychain:smith/personal"));
    }

    #[tokio::test]
    async fn a_reordered_pool_keeps_the_same_account_rather_than_the_same_slot() {
        let mut store = ActiveAccounts::ephemeral();
        store.remember("acme", "keychain:smith/work");

        // The user adds an account at the top of the list.
        let reordered = vec![
            "keychain:smith/new".to_owned(),
            "keychain:smith/personal".to_owned(),
            "keychain:smith/work".to_owned(),
        ];
        // Position 1 now means a different account; the reference does not.
        assert_eq!(store.position_in("acme", &reordered), Some(2));
    }

    #[tokio::test]
    async fn a_removed_account_is_forgotten_rather_than_guessed() {
        let mut store = ActiveAccounts::ephemeral();
        store.remember("acme", "keychain:smith/retired");
        assert_eq!(store.position_in("acme", &pool()), None);
    }

    #[tokio::test]
    async fn accounts_are_scoped_per_provider() {
        let mut store = ActiveAccounts::ephemeral();
        store.remember("acme", "keychain:smith/work");
        store.remember("other", "keychain:smith/personal");
        assert_eq!(store.active("acme"), Some("keychain:smith/work"));
        assert_eq!(store.active("other"), Some("keychain:smith/personal"));
    }

    #[tokio::test]
    async fn a_saved_choice_survives_a_reload() {
        let root = tempfile::tempdir().expect("a user state root");

        let mut store = ActiveAccounts::load(root.path()).await;
        store.remember("acme", "keychain:smith/work");
        store.save().await.expect("the accounts file was written");

        let reloaded = ActiveAccounts::load(root.path()).await;
        assert_eq!(reloaded.active("acme"), Some("keychain:smith/work"));
        assert_eq!(reloaded.position_in("acme", &pool()), Some(1));
    }

    #[tokio::test]
    async fn a_missing_file_loads_as_an_empty_memory() {
        let root = tempfile::tempdir().expect("a user state root");
        let store = ActiveAccounts::load(root.path()).await;
        assert_eq!(store.active("acme"), None);
    }

    #[tokio::test]
    async fn a_corrupt_file_loads_as_empty_rather_than_failing_the_session() {
        let root = tempfile::tempdir().expect("a user state root");
        std::fs::write(root.path().join(ACCOUNTS_FILE), b"{not json").expect("a corrupt file");

        // Starting on the declared first account is the same outcome a new
        // user gets; refusing to start would be wildly disproportionate.
        let store = ActiveAccounts::load(root.path()).await;
        assert_eq!(store.active("acme"), None);
    }

    #[tokio::test]
    async fn a_future_revision_is_not_misread_as_this_one() {
        let root = tempfile::tempdir().expect("a user state root");
        std::fs::write(
            root.path().join(ACCOUNTS_FILE),
            br#"{"revision":99,"active":{"acme":"keychain:smith/work"}}"#,
        )
        .expect("a newer file");

        let store = ActiveAccounts::load(root.path()).await;
        assert_eq!(store.active("acme"), None);
    }

    #[tokio::test]
    async fn an_ephemeral_store_writes_nothing() {
        let mut store = ActiveAccounts::ephemeral();
        store.remember("acme", "keychain:smith/work");
        store.save().await.expect("an ephemeral save is a no-op");
    }
}
