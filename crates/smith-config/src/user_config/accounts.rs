//! Edit only the chosen provider's login declaration. Account ids are aliases;
//! changing one never changes the credential reference or its position.
use toml_edit::{TableLike, Value, value};

use super::{
    ConfigChange, ConfigFile, CredentialRef, DocumentMut, Item, Path, PreparedConfigEdit, Table,
    UserConfigEditError, prepare_user_config_edit, validate_safe_references,
};
use crate::model::{AccountSection, valid_account_id};
use UserConfigEditError::{InvalidAccount, InvalidCandidate};

type Roster = Vec<(String, AccountSection)>;

/// Rename an existing id and/or set its reserve in the user layer. The caller
/// has already resolved any one-based position or credential selector to `id`.
pub fn edit_account(
    user_dir: &Path,
    provider: &str,
    id: &str,
    rename: Option<&str>,
    reserve: Option<u8>,
) -> Result<(), UserConfigEditError> {
    if reserve.is_some_and(|percent| percent > 100) {
        return Err(InvalidAccount("reserve_percent must be between 0 and 100"));
    }
    let mut edit = prepare_user_config_edit(user_dir, &ConfigFile::default())?;
    edit.update_accounts(provider, |accounts, roster| {
        let index = roster
            .iter()
            .position(|(name, _)| name == id)
            .ok_or(InvalidAccount("account not found in user configuration"))?;
        if let Some(new) = rename.filter(|new| *new != id) {
            check_new_id(roster, new)?;
            rename_key(accounts, &roster[index..], new)?;
            roster[index].0 = new.to_owned();
        }
        if let Some(percent) = reserve {
            let account = accounts
                .get_mut(roster[index].0.as_str())
                .and_then(Item::as_table_like_mut)
                .ok_or(InvalidCandidate)?;
            let mut replacement = Value::from(i64::from(percent));
            if let Some(previous) = account
                .get_mut("reserve_percent")
                .and_then(Item::as_value_mut)
            {
                *replacement.decor_mut() = previous.decor().clone();
                *previous = replacement;
            } else {
                account.insert("reserve_percent", Item::Value(replacement));
            }
            roster[index].1.reserve_percent = Some(percent);
        }
        Ok(())
    })?;
    edit.commit(true)?.accept();
    Ok(())
}

impl PreparedConfigEdit {
    /// Append one new login to the same transaction as the rest of setup.
    pub fn add_account(
        &mut self,
        provider: &str,
        id: &str,
        reference: &str,
    ) -> Result<(), UserConfigEditError> {
        if CredentialRef::parse(reference).is_err() {
            return Err(UserConfigEditError::UnsafeCredential {
                provider: provider.to_owned(),
            });
        }
        self.update_accounts(provider, |accounts, roster| {
            check_new_id(roster, id)?;
            if roster
                .iter()
                .any(|(_, entry)| entry.credential == reference)
            {
                return Err(InvalidAccount("this login slot is already configured"));
            }
            insert_login(
                accounts.as_table_like_mut().ok_or(InvalidCandidate)?,
                id,
                reference,
            );
            roster.push((
                id.to_owned(),
                AccountSection {
                    credential: reference.to_owned(),
                    reserve_percent: None,
                },
            ));
            Ok(())
        })?;
        self.changes.push(ConfigChange {
            key: format!("providers.{provider}.accounts.{id}.credential"),
            previous: None,
            proposed: reference.to_owned(),
        });
        Ok(())
    }

    /// For an explicitly reviewed keep-only operation, retain the named
    /// account's id, reference and reserve rather than reverting it to legacy.
    pub fn keep_account(&mut self, provider: &str, id: &str) -> Result<(), UserConfigEditError> {
        self.update_accounts(provider, |accounts, roster| {
            let accounts = accounts.as_table_like_mut().ok_or(InvalidCandidate)?;
            if !accounts.contains_key(id) {
                return Err(InvalidAccount("account not found in user configuration"));
            }
            roster.retain(|(name, _)| {
                if name == id {
                    return true;
                }
                accounts.remove(name);
                false
            });
            Ok(())
        })
    }

    fn update_accounts(
        &mut self,
        provider: &str,
        change: impl FnOnce(&mut Item, &mut Roster) -> Result<(), UserConfigEditError>,
    ) -> Result<(), UserConfigEditError> {
        let file = self.candidate_config()?;
        let section = file
            .providers
            .get(provider)
            .ok_or(InvalidAccount("provider not found in user configuration"))?;
        if section.api_key.is_some() {
            return Err(InvalidAccount("cannot add a login over an inline API key"));
        }
        let mut roster = section.account_entries();
        let before = roster.clone();
        let source = std::str::from_utf8(&self.candidate).map_err(|_| InvalidCandidate)?;
        let mut document = source
            .parse::<DocumentMut>()
            .map_err(|_| InvalidCandidate)?;
        let table = document
            .get_mut("providers")
            .and_then(Item::as_table_like_mut)
            .and_then(|providers| providers.get_mut(provider))
            .and_then(Item::as_table_like_mut)
            .ok_or(InvalidCandidate)?;
        if !table.contains_key("accounts") {
            migrate_legacy(table, &roster)?;
        }
        let accounts = table.get_mut("accounts").ok_or(InvalidCandidate)?;
        change(accounts, &mut roster)?;
        if before.len() > 1 && roster.len() == 1 {
            table.remove("rotate_at_percent");
        }
        // A renamed alias may already be pinned by profiles in this file.
        // Leave numeric pins, reference pins and other providers untouched.
        if before.len() == roster.len()
            && let Some(((old, _), (new, _))) = before.iter().zip(&roster).find(|(a, b)| a.0 != b.0)
            && let Some(profiles) = document
                .get_mut("profiles")
                .and_then(Item::as_table_like_mut)
        {
            for (_, item) in profiles.iter_mut() {
                if let Some(profile) = item.as_table_like_mut()
                    && profile.get("provider").and_then(Item::as_str) == Some(provider)
                    && let Some(pin) = profile.get_mut("account").and_then(Item::as_value_mut)
                    && pin.as_str() == Some(old)
                {
                    let mut replacement = Value::from(new.as_str());
                    *replacement.decor_mut() = pin.decor().clone();
                    *pin = replacement;
                }
            }
        }
        let text = super::layout::render(source, &document)?;
        let candidate = ConfigFile::parse(&text).map_err(|_| InvalidCandidate)?;
        validate_safe_references(&candidate)?;
        if candidate.providers.get(provider).map(|p| &p.accounts) != Some(&roster) {
            return Err(InvalidCandidate);
        }
        self.candidate = text.into_bytes();
        Ok(())
    }
}

fn check_new_id(roster: &[(String, AccountSection)], id: &str) -> Result<(), UserConfigEditError> {
    if !valid_account_id(id) {
        return Err(InvalidAccount(
            "use a short, non-numeric account id with letters, digits, hyphens or underscores",
        ));
    }
    if roster.iter().any(|(name, _)| name == id) {
        return Err(InvalidAccount("account id already in use"));
    }
    Ok(())
}

// Moving just the renamed key to the end would change positions in inline
// tables. Reinsert the suffix in order, keeping key and value decorations.
fn rename_key(
    accounts: &mut Item,
    suffix: &[(String, AccountSection)],
    new: &str,
) -> Result<(), UserConfigEditError> {
    for (index, (name, _)) in suffix.iter().enumerate() {
        let renamed = |key: toml_edit::Key| {
            if index == 0 {
                toml_edit::Key::new(new)
                    .with_leaf_decor(key.leaf_decor().clone())
                    .with_dotted_decor(key.dotted_decor().clone())
            } else {
                key
            }
        };
        // TableLike::entry_format drops the original key spelling on inline tables.
        match accounts {
            Item::Table(table) => {
                let (key, item) = table.remove_entry(name).ok_or(InvalidCandidate)?;
                table.insert_formatted(&renamed(key), item);
            }
            Item::Value(Value::InlineTable(table)) => {
                let (key, value) = table.remove_entry(name).ok_or(InvalidCandidate)?;
                table.insert_formatted(&renamed(key), value);
            }
            _ => return Err(InvalidCandidate),
        }
    }
    Ok(())
}

fn insert_login(accounts: &mut dyn TableLike, id: &str, reference: &str) {
    let mut entry = Table::new();
    entry.insert("credential", value(reference));
    accounts.insert(id, Item::Table(entry));
}

/// Carry the comments attached to the old key, array elements and closing
/// bracket to the new account table when the legacy declaration is removed.
fn migrate_legacy(
    provider: &mut dyn TableLike,
    roster: &[(String, AccountSection)],
) -> Result<(), UserConfigEditError> {
    let mut comments = String::new();
    for key in ["credential", "credentials"] {
        let Some(old) = provider.get(key).and_then(Item::as_value) else {
            continue;
        };
        let mut collect = |raw: &toml_edit::RawString| {
            for line in raw
                .as_str()
                .unwrap_or_default()
                .lines()
                .filter(|line| line.trim_start().starts_with('#'))
            {
                comments.push_str(line);
                comments.push('\n');
            }
        };
        if let Some(prefix) = provider.key(key).and_then(|k| k.leaf_decor().prefix()) {
            collect(prefix);
        }
        if let Some(array) = old.as_array() {
            for member in array {
                if let Some(prefix) = member.decor().prefix() {
                    collect(prefix);
                }
                if let Some(suffix) = member.decor().suffix() {
                    collect(suffix);
                }
            }
            collect(array.trailing());
        }
        if let Some(suffix) = old.decor().suffix() {
            collect(suffix);
        }
        provider.remove(key);
    }
    let mut accounts = Table::new();
    if !comments.is_empty() {
        accounts.decor_mut().set_prefix(comments);
    } else {
        accounts.set_implicit(true);
    }
    for (name, account) in roster {
        if !valid_account_id(name) || accounts.contains_key(name) {
            return Err(InvalidAccount(
                "legacy login ids must be valid and distinct to migrate",
            ));
        }
        insert_login(&mut accounts, name, &account.credential);
    }
    provider.insert("accounts", Item::Table(accounts));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn adding_and_renaming_legacy_logins_preserves_order_policy_and_comments() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.toml");
        fs::write(
            &path,
            r#"# my settings
[providers.chatgpt]
kind = "chatgpt-responses"
# order matters
credentials = [
  "authfile:chatgpt-work", # primary
  "authfile:chatgpt-2", # backup
] # logins
rotate_at_percent = 91 # before the limit
[providers.other]
credential = "env:OTHER" # unrelated
"#,
        )
        .unwrap();
        let mut edit = prepare_user_config_edit(root.path(), &ConfigFile::default()).unwrap();
        edit.add_account("chatgpt", "aux", "authfile:chatgpt-aux")
            .unwrap();
        assert!(!edit.preview().contains("# primary"));
        edit.commit(false).unwrap().accept();
        edit_account(
            root.path(),
            "chatgpt",
            "chatgpt-work",
            Some("main"),
            Some(17),
        )
        .unwrap();
        let text = fs::read_to_string(&path).unwrap();
        for comment in [
            "# my settings",
            "# order matters",
            "# primary",
            "# backup",
            "# logins",
            "# before the limit",
            "# unrelated",
        ] {
            assert!(text.contains(comment), "{text}");
        }
        let config = ConfigFile::parse(&text).unwrap();
        let provider = &config.providers["chatgpt"];
        assert!(provider.credentials.is_empty());
        assert_eq!(provider.rotate_at_percent, Some(91));
        assert_eq!(
            provider
                .accounts
                .iter()
                .map(|(id, a)| (id.as_str(), a.credential.as_str(), a.reserve_percent))
                .collect::<Vec<_>>(),
            [
                ("main", "authfile:chatgpt-work", Some(17)),
                ("chatgpt-2", "authfile:chatgpt-2", None),
                ("aux", "authfile:chatgpt-aux", None)
            ]
        );
        for (rename, reserve) in [(Some("aux"), None), (Some("1"), None), (None, Some(101))] {
            assert!(edit_account(root.path(), "chatgpt", "main", rename, reserve).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn reserve_on_a_single_legacy_login_does_not_change_its_reference_or_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "[providers.chatgpt]\nkind = 'chatgpt-responses'\ncredential = 'authfile:chatgpt' # shared login\n").unwrap();
        edit_account(dir.path(), "chatgpt", "chatgpt", None, Some(15)).unwrap();
        let text = fs::read_to_string(path).unwrap();
        assert!(text.contains("# shared login"));
        let file = ConfigFile::parse(&text).unwrap();
        let section = &file.providers["chatgpt"];
        assert!(section.credential.is_none());
        assert_eq!(section.accounts[0].0, "chatgpt");
        assert_eq!(section.accounts[0].1.credential, "authfile:chatgpt");
        assert_eq!(section.accounts[0].1.reserve_percent, Some(15));
    }

    #[test]
    fn named_account_edits_keep_inline_and_table_comments_in_place() {
        for declaration in [
            "[providers.chatgpt]\naccounts={ first={credential='authfile:work', reserve_percent=30}, 'last' = {credential='authfile:other'} } # 次\n",
            "[providers.chatgpt.accounts]\r\nfirst={credential='authfile:work', reserve_percent=30}\r\n\r\n'last'  = {credential='authfile:other'} # 次\r\n",
            "[providers.chatgpt.accounts.first] # named\ncredential = 'authfile:work'\nreserve_percent = 30 # reserve\n[providers.chatgpt.accounts.last]\ncredential = 'authfile:chatgpt-2'\n",
            "[providers.chatgpt.accounts]\n# named\nfirst = { credential = 'authfile:work', reserve_percent = 30 } # reserve\nlast = { credential = 'authfile:chatgpt-2' }\n",
        ] {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("config.toml");
            let declaration = format!(
                "{declaration}[profiles.test]\nprovider=\"chatgpt\"\naccount=\"first\" # pin\n"
            );
            fs::write(&path, &declaration).unwrap();
            edit_account(root.path(), "chatgpt", "first", Some("office"), Some(0)).unwrap();
            let text = fs::read_to_string(&path).unwrap();
            assert_eq!(
                text,
                declaration.replace("first", "office").replace("30", "0")
            );
        }
    }
}
