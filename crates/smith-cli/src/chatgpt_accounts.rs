//! Local presentation only. Read one snapshot, never resolve or refresh credentials.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};
use smith_config::auth_file::OwnerOnlyAuthFile;
use smith_config::credential::CredentialRef;
use smith_config::model::{ConfigFile, KIND_CHATGPT_RESPONSES};
use smith_config::setup::is_chatgpt_auth_entry;
use smith_runtime::chatgpt::{ChatGptAccountLabel, ChatGptTokenBundle};
use smith_tui::ResourceEntry;

fn inspect<'a>(
    user_dir: &Path,
    references: impl Iterator<Item = &'a str>,
) -> Result<BTreeMap<String, ChatGptAccountLabel>> {
    let entries = references
        .map(|reference| match CredentialRef::parse(reference) {
            Ok(CredentialRef::AuthFile { entry }) if is_chatgpt_auth_entry(&entry) => Ok(entry),
            _ => anyhow::bail!("invalid ChatGPT credential reference"),
        })
        .collect::<Result<Vec<_>>>()?;
    let snapshot = OwnerOnlyAuthFile::new(user_dir).inspect(&entries)?;
    Ok(snapshot
        .into_iter()
        .filter_map(|(entry, secret)| {
            let bundle = ChatGptTokenBundle::from_secret(&secret).ok()?;
            let reference = CredentialRef::AuthFile { entry };
            Some((
                reference.to_string(),
                bundle.local_account_label(&reference),
            ))
        })
        .collect())
}

/// Decorate only the interactive inventory, never the pool, footer or rotation events.
pub(super) fn bind(user_dir: &Path, single: Option<&str>, accounts: &mut Vec<ResourceEntry>) {
    if accounts.is_empty()
        && let Some(reference) = single
    {
        accounts.push(ResourceEntry::new("0", reference, "").active(true));
    }
    let Ok(labels) = inspect(user_dir, accounts.iter().map(|row| row.label.as_str())) else {
        return;
    };
    for row in accounts {
        row.chatgpt_account = labels.get(&row.label).cloned();
    }
}

/// `smith setup account` uses user declarations only. No project, model sync,
/// terminal session, provider preflight or keychain lookup is needed.
pub(super) fn print(user_dir: &Path, out: &mut impl Write) -> Result<()> {
    let config = match std::fs::read_to_string(user_dir.join("config.toml")) {
        Ok(text) => ConfigFile::parse(&text)
            .map_err(|_| anyhow::anyhow!("cannot parse Smith user config"))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => ConfigFile::default(),
        Err(error) => return Err(error).context("reading Smith user config"),
    };
    let mut references = Vec::new();
    for provider in config
        .providers
        .values()
        .filter(|p| p.kind.as_deref() == Some(KIND_CHATGPT_RESPONSES))
    {
        if provider.credentials.is_empty() {
            references.extend(provider.credential.as_deref());
        } else {
            references.extend(provider.credentials.iter().map(String::as_str));
        }
    }
    if references.is_empty() {
        writeln!(
            out,
            "No ChatGPT login configured. Use /connect chatgpt in Smith."
        )?;
        return Ok(());
    }
    let labels = inspect(user_dir, references.iter().copied())?;
    for (index, reference) in references.iter().enumerate() {
        write!(out, "{}. ChatGPT · ", index + 1)?;
        match labels.get(*reference) {
            Some(label) => writeln!(out, "{}", label.for_terminal())?,
            None => writeln!(out, "Login unavailable · {reference}")?,
        }
    }
    Ok(())
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
pub(crate) mod tests {
    use super::*;
    use agent_runtime_core::store::Secret;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde_json::json;
    use smith_config::auth_file::AuthFileBackend;

    pub(crate) fn fixture(email: &str, plan: &str) -> Secret {
        let payload = json!({
            "https://api.openai.com/profile": {"email": email},
            "https://api.openai.com/auth": {"chatgpt_plan_type": plan},
        });
        let bundle = json!({
            "schema": 1, "expires_at_ms": 1, "account_id": "opaque-fixture",
            "access_token": format!("e30.{}.fixture", URL_SAFE_NO_PAD.encode(payload.to_string())),
            "refresh_token": "refresh-fixture",
        });
        Secret::new(bundle.to_string())
    }

    fn store(user: &Path, entry: &str, email: &str, plan: &str) {
        OwnerOnlyAuthFile::new(user)
            .store(entry, &fixture(email, plan))
            .expect("store fixture");
    }

    fn screen(app: &smith_tui::App) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 48)).unwrap();
        terminal
            .draw(|frame| smith_tui::draw(frame, app, smith_tui::Theme::new()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        buffer.content.iter().map(|cell| cell.symbol()).collect()
    }

    #[test]
    fn setup_account_is_read_only_for_expired_pooled_logins() {
        let home = tempfile::tempdir().unwrap();
        let user = home.path().join(".smith");
        let mut out = Vec::new();
        print(&user, &mut out).unwrap();
        assert!(!user.exists());
        assert!(matches!(
            crate::cli::parse(["setup".into(), "account".into()]),
            Ok(crate::cli::Command::SetupAccount)
        ));
        assert!(crate::cli::parse(["setup".into(), "account".into(), "--json".into()]).is_err());
        store(&user, "chatgpt", "one@example.org", "");
        store(&user, "chatgpt-work", "two@example.org", "pro");
        store(&user, "chatgpt-3", "bad\u{1b}[2J@example.org", "team");
        std::fs::write(user.join("config.toml"), r#"
[providers.chatgpt]
kind = "chatgpt-responses"
credentials = ["authfile:chatgpt-work", "authfile:chatgpt", "authfile:chatgpt-3", "authfile:chatgpt-4"]
"#).unwrap();
        let auth = user.join("auth.json");
        let before = std::fs::metadata(&auth).unwrap().modified().unwrap();
        out.clear();
        print(&user, &mut out).unwrap();
        assert_eq!(
            std::fs::metadata(&auth).unwrap().modified().unwrap(),
            before
        );
        let expected = concat!(
            "1. ChatGPT · two@example.org · Pro\n",
            "2. ChatGPT · one@example.org\n",
            "3. ChatGPT · Signed in · email not available · authfile:chatgpt-3 · Team\n",
            "4. ChatGPT · Login unavailable · authfile:chatgpt-4\n",
        );
        assert!(out == expected.as_bytes());
    }

    pub(crate) const CANARY: &str = "private-local@example.org";

    pub(crate) async fn inspect_switched_pool(
        host: &smith_runtime::host::HostSession,
        home: &Path,
        project: &Path,
    ) -> smith_runtime::rotation::SharedPool {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        use smith_client::commands::HostCommand;
        use smith_runtime::rotation::SharedPool;

        let user = home.join(".smith");
        store(&user, "chatgpt", "first@example.org", "plus");
        store(&user, "chatgpt-2", CANARY, "pro");
        let pool = SharedPool::new(smith_runtime::pool::CredentialPool::new(
            "chatgpt",
            ["authfile:chatgpt".into(), "authfile:chatgpt-2".into()],
            None,
        ));
        let mut app = smith_tui::App::new("model", "project");
        app.set_accounts(crate::resources::account_entries(Some(&pool)));
        bind(&user, None, &mut app.resources.accounts);
        app.composer.replace("/account");
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let picker = screen(&app);
        assert!(picker.contains("first@example.org · Plus"));
        assert!(picker.contains("private-local@example.org · Pro"));
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        pool.write(|p| p.set_active(1));
        app.set_accounts(crate::resources::account_entries(Some(&pool)));
        app.status.account = crate::resources::account_status(Some(&pool));
        assert!(!screen(&app).contains(CANARY));
        let (_, skills) = crate::skills::SkillContext::compose(
            smith_runtime::skills::SmithSkillSources::new(),
            &user,
            project,
        )
        .unwrap();
        let commands =
            crate::local_command::file_commands::CommandContext::discover(home, project).unwrap();
        Box::pin(crate::local_command::handle_local_command(
            &mut app,
            host,
            project,
            None,
            &skills,
            &commands,
            HostCommand::Status,
        ))
        .await;
        let status = screen(&app);
        assert!(status.contains("private-local@example.org · Pro"));
        assert!(!status.contains("first@example.org"));
        assert!(!format!("{:?}", app.transcript.blocks()).contains(CANARY));
        let diagnostics = crate::local_command::diagnostics::report(&app, host, project);
        assert!(!smith_client::diagnostics_report::render_plain(&diagnostics).contains(CANARY));

        pool
    }

    #[test]
    fn single_login_is_visible_only_on_its_account_picker() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let home = tempfile::tempdir().unwrap();
        let user = home.path().join(".smith");
        store(&user, "chatgpt", "single@example.org", "plus");
        let mut app = smith_tui::App::new("model", "project");
        bind(&user, Some("authfile:chatgpt"), &mut app.resources.accounts);
        assert!(!screen(&app).contains("single@example.org"));
        assert!(!format!("{:?}", app.resources).contains("single@example.org"));
        app.composer.replace("/account");
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(screen(&app).contains("single@example.org · Plus"));
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!screen(&app).contains("single@example.org"));
    }
}
