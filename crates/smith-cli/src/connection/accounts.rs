//! ChatGPT account choices. Display hints never supply picker ids or write targets.
use super::{
    BTreeMap, BTreeSet, CHATGPT_CREDENTIAL, CHATGPT_ENDPOINT, CHATGPT_PROVIDER, ConfigFile,
    ConnectMode, CredentialRef, FlowOutcome, KIND_CHATGPT_RESPONSES, Path, ProviderSection,
    ResourceEntry, Result, ScreenContext, ScreenResult, ScreenSession, connect_mode_entries,
    existing_login_references, login_patch_section, prepare_user_config_edit,
};
use smith_config::auth_file::OwnerOnlyAuthFile;

pub(super) fn login_patch(mode: &ConnectMode) -> Result<(CredentialRef, ConfigFile)> {
    let (reference, section) = login_patch_section(
        mode,
        KIND_CHATGPT_RESPONSES,
        CHATGPT_ENDPOINT,
        CHATGPT_CREDENTIAL,
        "chatgpt",
    );
    let mut patch = ConfigFile::default();
    if !matches!(mode, ConnectMode::Renew { .. }) {
        patch.providers.insert(CHATGPT_PROVIDER.to_owned(), section);
    }
    Ok((CredentialRef::parse(&reference)?, patch))
}

pub(super) fn validate_references(existing: &[String]) -> Result<()> {
    let mut seen = BTreeSet::new();
    for reference in existing {
        let CredentialRef::AuthFile { entry } = CredentialRef::parse(reference)? else {
            anyhow::bail!("invalid ChatGPT login reference");
        };
        anyhow::ensure!(
            smith_config::setup::is_chatgpt_auth_entry(&entry)
                && reference == &format!("authfile:{entry}")
                && seen.insert(entry),
            "invalid or duplicate ChatGPT login reference"
        );
    }
    Ok(())
}

pub(super) fn check_roster(user_dir: &Path, expected: Option<&[String]>) -> Result<()> {
    anyhow::ensure!(
        existing_login_references(user_dir, CHATGPT_PROVIDER, KIND_CHATGPT_RESPONSES).as_deref()
            == expected,
        "ChatGPT logins changed; reopen /connect to review them"
    );
    Ok(())
}

pub(super) fn choices(count: usize) -> Vec<ResourceEntry> {
    let mut entries = connect_mode_entries(1);
    if count > 1 {
        entries.pop();
        entries.push(ResourceEntry::new(
            "renew",
            "Sign in again to one account",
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

fn named_rows(user_dir: &Path, existing: &[String]) -> Vec<ResourceEntry> {
    let mut rows = existing
        .iter()
        .enumerate()
        .map(|(i, reference)| ResourceEntry::new(i.to_string(), reference, ""))
        .collect::<Vec<_>>();
    crate::chatgpt_accounts::bind(user_dir, &mut rows);
    rows
}

pub(super) async fn select(
    user_dir: &Path,
    existing: &[String],
    keep: bool,
    session: &mut ScreenSession<'_>,
) -> Result<Option<String>> {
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
        .and_then(|i| existing.get(i).cloned()))
}

/// Keeping one existing login needs no OAuth flow and never rewrites its bundle.
pub(super) async fn keep_only(
    user_dir: &Path,
    existing: &[String],
    keep: &str,
    session: &mut ScreenSession<'_>,
) -> Result<FlowOutcome<Vec<String>>> {
    let saved = crate::chatgpt_accounts::bundles(user_dir, existing.iter().map(String::as_str))?;
    anyhow::ensure!(
        saved.contains_key(keep),
        "Cannot keep an unavailable login. Sign in to it again first."
    );
    let section = ProviderSection {
        credential: Some(keep.to_owned()),
        ..ProviderSection::default()
    };
    let edit = prepare_user_config_edit(
        user_dir,
        &ConfigFile {
            providers: BTreeMap::from([(CHATGPT_PROVIDER.to_owned(), section)]),
            ..ConfigFile::default()
        },
    )?;
    check_roster(user_dir, Some(existing))?;
    let candidate = edit.candidate_config()?;
    let mut remove = Vec::new();
    let mut preview = format!("Keep {keep}. Remove these ChatGPT logins from Smith?\n");
    for reference in existing.iter().filter(|r| r.as_str() != keep) {
        let slot = CredentialRef::parse(reference)?;
        preview.push_str(&format!("\n  {slot}"));
        if let Some(bundle) = saved.get(reference) {
            let label = bundle.local_account_label(&slot);
            preview.push_str(" · ");
            preview.push_str(label.for_terminal());
        }
        if candidate.providers.values().any(|p| {
            p.credential
                .iter()
                .chain(&p.credentials)
                .any(|configured| configured.trim() == reference)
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
        "Kept ChatGPT account {keep}."
    )]))
}
