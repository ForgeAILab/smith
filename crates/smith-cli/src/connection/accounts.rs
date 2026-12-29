//! ChatGPT account choices. Display hints never supply picker ids or write targets.
use smith_config::model::{AccountSection, valid_account_id};

use super::{
    BTreeMap, BTreeSet, CHATGPT_CREDENTIAL, CHATGPT_ENDPOINT, CHATGPT_PROVIDER, ConfigFile,
    CredentialRef, FlowOutcome, KIND_CHATGPT_RESPONSES, OwnerOnlyAuthFile, Path,
    PreparedConfigEdit, ProviderSection, ResourceEntry, Result, ScreenContext, ScreenResult,
    ScreenSession, connect_mode_entries, prepare_user_config_edit,
};

pub(super) type Roster = [(String, AccountSection)];

pub(super) enum Mode {
    First,
    Replace(usize),
    Add(String),
}

pub(super) struct Login {
    pub id: String,
    pub reference: CredentialRef,
    pub replace: bool,
    pub prepared: PreparedConfigEdit,
}

/// Only user declarations can own these logins. Never treat a malformed or
/// conflicting declaration as an empty pool to overwrite.
pub(super) fn roster(user_dir: &Path) -> Result<Vec<(String, AccountSection)>> {
    let file = prepare_user_config_edit(user_dir, &ConfigFile::default())?.candidate_config()?;
    let Some(section) = file.providers.get(CHATGPT_PROVIDER) else {
        return Ok(Vec::new());
    };
    anyhow::ensure!(
        section.kind.as_deref() == Some(KIND_CHATGPT_RESPONSES) && section.api_key.is_none(),
        "the chatgpt provider is not configured for ChatGPT logins"
    );
    let existing = section.account_entries();
    let mut seen = BTreeSet::new();
    for (_, account) in &existing {
        let CredentialRef::AuthFile { entry } = CredentialRef::parse(&account.credential)? else {
            anyhow::bail!("invalid ChatGPT login reference");
        };
        anyhow::ensure!(
            smith_config::setup::is_chatgpt_auth_entry(&entry)
                && account.credential == format!("authfile:{entry}")
                && seen.insert(entry),
            "invalid or duplicate ChatGPT login reference"
        );
    }
    Ok(existing)
}

fn check_roster(user_dir: &Path, expected: &Roster) -> Result<()> {
    anyhow::ensure!(
        roster(user_dir)?.as_slice() == expected,
        "ChatGPT logins changed; retry to review them"
    );
    Ok(())
}

/// The requested name is the auth-file entry. Reject collisions even if the
/// other login has been renamed, disconnected or has no usable bundle.
fn free_slot(user_dir: &Path, config: &ConfigFile, id: &str) -> Result<String> {
    anyhow::ensure!(
        smith_config::setup::is_chatgpt_auth_entry(id),
        "invalid or reserved ChatGPT login name"
    );
    let reference = format!("authfile:{id}");
    let declared = config
        .providers
        .values()
        .flat_map(ProviderSection::account_entries)
        .any(|(_, a)| a.credential == reference);
    anyhow::ensure!(
        !declared
            && (!user_dir.try_exists()?
                || OwnerOnlyAuthFile::new(user_dir)
                    .inspect(&[id.to_owned()])?
                    .is_empty()),
        "ChatGPT login entry {id} is already in use; choose another name"
    );
    Ok(reference)
}

/// Prepare before OAuth, so even an unrelated config change while the browser
/// is open is covered by the transaction's compare-before-commit guard.
pub(super) fn prepare_login(
    user_dir: &Path,
    existing: &Roster,
    mode: &Mode,
    mut patch: ConfigFile,
) -> Result<Login> {
    if existing.is_empty() {
        patch.providers.insert(
            CHATGPT_PROVIDER.to_owned(),
            ProviderSection {
                kind: Some(KIND_CHATGPT_RESPONSES.to_owned()),
                base_url: Some(CHATGPT_ENDPOINT.to_owned()),
                credential: matches!(mode, Mode::First).then(|| CHATGPT_CREDENTIAL.to_owned()),
                ..ProviderSection::default()
            },
        );
    }
    let mut prepared = prepare_user_config_edit(user_dir, &patch)?;
    check_roster(user_dir, existing)?;
    let (id, reference) = match mode {
        Mode::First => (CHATGPT_PROVIDER.to_owned(), CHATGPT_CREDENTIAL.to_owned()),
        Mode::Replace(index) => {
            let (id, account) = &existing[*index];
            (id.clone(), account.credential.clone())
        }
        Mode::Add(id) => {
            anyhow::ensure!(
                valid_account_id(id),
                "invalid ChatGPT account id; use a name like work or backup"
            );
            anyhow::ensure!(
                !existing.iter().any(|(name, _)| name == id),
                "ChatGPT account id already in use"
            );
            let reference = free_slot(user_dir, &prepared.candidate_config()?, id)?;
            prepared.add_account(CHATGPT_PROVIDER, id, &reference)?;
            (id.clone(), reference)
        }
    };
    Ok(Login {
        id,
        reference: CredentialRef::parse(&reference)?,
        replace: matches!(mode, Mode::Replace(_)),
        prepared,
    })
}

pub(super) fn choices(count: usize) -> Vec<ResourceEntry> {
    let mut entries = connect_mode_entries(1);
    if count > 1 {
        entries.pop();
        entries.push(ResourceEntry::new(
            "renew",
            "Replace one login",
            "choose a login · keep the others",
        ));
        entries.push(ResourceEntry::new(
            "keep",
            "Keep only one account",
            "choose which to keep · review removals before saving",
        ));
    }
    entries
}

fn named_rows(user_dir: &Path, existing: &Roster) -> Vec<ResourceEntry> {
    let saved = crate::chatgpt_accounts::bundles(
        user_dir,
        existing.iter().map(|(_, a)| a.credential.as_str()),
    )
    .unwrap_or_default();
    existing
        .iter()
        .enumerate()
        .map(|(index, (id, account))| {
            let reference = &account.credential;
            let identity = saved
                .get(reference)
                .and_then(|bundle| {
                    let slot = CredentialRef::parse(reference).ok()?;
                    Some(bundle.local_account_label(&slot).masked())
                })
                .unwrap_or_else(|| reference.clone());
            ResourceEntry::new(
                index.to_string(),
                format!("{id} · {identity}"),
                format!("reserve {}%", account.reserve_percent.unwrap_or(0)),
            )
        })
        .collect()
}

pub(super) async fn select(
    user_dir: &Path,
    existing: &Roster,
    keep: bool,
    session: &mut ScreenSession<'_>,
) -> Result<Option<usize>> {
    let title = if keep {
        "Which ChatGPT account should Smith keep?"
    } else {
        "Sign in again · choose a ChatGPT account"
    };
    let choice = crate::resources::pick_one(
        title,
        named_rows(user_dir, existing),
        "No ChatGPT accounts",
        session,
    )
    .await?;
    Ok(choice
        .and_then(|id| id.parse::<usize>().ok())
        .filter(|i| *i < existing.len()))
}

/// Keeping one existing login needs no OAuth flow and never rewrites its bundle.
pub(super) async fn keep_only(
    user_dir: &Path,
    existing: &Roster,
    index: usize,
    session: &mut ScreenSession<'_>,
) -> Result<FlowOutcome<Vec<String>>> {
    let (id, account) = &existing[index];
    let keep = &account.credential;
    let saved = crate::chatgpt_accounts::bundles(
        user_dir,
        existing.iter().map(|(_, a)| a.credential.as_str()),
    )?;
    anyhow::ensure!(
        saved.contains_key(keep),
        "Cannot keep an unavailable login. Sign in to it again first."
    );
    let mut edit = prepare_user_config_edit(user_dir, &ConfigFile::default())?;
    if edit
        .candidate_config()?
        .providers
        .get(CHATGPT_PROVIDER)
        .is_some_and(|p| !p.accounts.is_empty())
    {
        edit.keep_account(CHATGPT_PROVIDER, id)?;
    } else {
        let section = ProviderSection {
            credential: Some(keep.clone()),
            ..ProviderSection::default()
        };
        edit = prepare_user_config_edit(
            user_dir,
            &ConfigFile {
                providers: BTreeMap::from([(CHATGPT_PROVIDER.to_owned(), section)]),
                ..ConfigFile::default()
            },
        )?;
    }
    check_roster(user_dir, existing)?;
    let candidate = edit.candidate_config()?;
    let mut remove = Vec::new();
    let mut preview = format!("Keep {id} ({keep}). Remove these ChatGPT logins from Smith?\n");
    for (name, account) in existing.iter().filter(|(name, _)| name != id) {
        let reference = &account.credential;
        let slot = CredentialRef::parse(reference)?;
        preview.push_str(&format!("\n  {name} · {slot}"));
        if let Some(bundle) = saved.get(reference) {
            let label = bundle.local_account_label(&slot);
            preview.push_str(" · ");
            preview.push_str(&label.masked());
        }
        if candidate.providers.values().any(|p| {
            p.account_entries()
                .iter()
                .any(|(_, a)| a.credential.trim() == reference)
        }) {
            preview.push_str(" (shared credential retained)");
        } else if let CredentialRef::AuthFile { entry } = slot {
            remove.push(entry);
        }
    }
    drop(saved);
    preview.push_str("\n\nEnter confirms removal. Esc goes back without changes.");
    let mut review =
        crate::connection_review::ConnectionReview::new("Keep only one ChatGPT account", preview);
    match session
        .run(
            &mut review,
            ScreenContext {
                draw: None,
                input: "reviewing ChatGPT account removals",
            },
        )
        .await?
    {
        ScreenResult::Outcome(FlowOutcome::Completed(())) => {}
        ScreenResult::Outcome(FlowOutcome::Back) => return Ok(FlowOutcome::Back),
        ScreenResult::Outcome(FlowOutcome::Cancelled) | ScreenResult::InputEnded => {
            return Ok(FlowOutcome::Cancelled);
        }
        ScreenResult::Effect(never) | ScreenResult::Completed(never) => match never {},
    }
    let committed = edit.commit(true)?;
    if let Err(error) = OwnerOnlyAuthFile::new(user_dir).remove_entries(&remove) {
        committed.rollback()?;
        return Err(error.into());
    }
    committed.accept();
    Ok(FlowOutcome::Completed(vec![format!(
        "Kept ChatGPT account {id}."
    )]))
}
