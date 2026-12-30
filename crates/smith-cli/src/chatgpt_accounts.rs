//! Local login management. Listing never resolves or refreshes credentials.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};
use smith_client::account_usage::AccountUsage;
use smith_config::auth_file::OwnerOnlyAuthFile;
use smith_config::credential::CredentialRef;
use smith_config::model::{ConfigFile, KIND_CHATGPT_RESPONSES};
use smith_config::setup::is_chatgpt_auth_entry;
use smith_runtime::chatgpt::{ChatGptAccountLabel, ChatGptTokenBundle};
use smith_tui::ResourceEntry;

pub(super) fn bundles<'a>(
    user_dir: &Path,
    references: impl Iterator<Item = &'a str>,
) -> Result<BTreeMap<String, ChatGptTokenBundle>> {
    let entries = references
        .map(|reference| match CredentialRef::parse(reference) {
            Ok(CredentialRef::AuthFile { entry })
                if is_chatgpt_auth_entry(&entry) && reference == reference.trim() =>
            {
                Ok(entry)
            }
            _ => anyhow::bail!("invalid ChatGPT credential reference"),
        })
        .collect::<Result<Vec<_>>>()?;
    let snapshot = OwnerOnlyAuthFile::new(user_dir).inspect(&entries)?;
    Ok(snapshot
        .into_iter()
        .filter_map(|(entry, secret)| {
            let bundle = ChatGptTokenBundle::from_secret(&secret).ok()?;
            let reference = CredentialRef::AuthFile { entry };
            Some((reference.to_string(), bundle))
        })
        .collect())
}

/// Bind labels once per inventory, not each time a meter changes.
pub(super) fn bind(user_dir: &Path, accounts: &mut [ResourceEntry]) {
    let Ok(saved) = bundles(
        user_dir,
        accounts
            .iter()
            .map(|row| row.account_reference.as_deref().unwrap_or(&row.label)),
    ) else {
        return;
    };
    for row in accounts {
        let reference = row.account_reference.as_deref().unwrap_or(&row.label);
        row.chatgpt_account = saved.get(reference).and_then(|bundle| {
            Some(bundle.local_account_label(&CredentialRef::parse(reference).ok()?))
        });
    }
}

/// All local surfaces share this formatting. The pool's generic percentage
/// is intentionally removed, including from searchable row descriptions.
pub(super) fn decorate(
    row: &mut ResourceEntry,
    reading: &smith_runtime::chatgpt::UsageReading,
    now: u64,
) {
    if !row.description.starts_with("reserve ") {
        row.description.clear();
    }
    row.chatgpt_account = row
        .chatgpt_account
        .take()
        .map(|label| label.with_usage_plan(reading));
    row.chatgpt_usage = Some(AccountUsage::new(reading, now));
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    List,
    Use(String),
    Add(String),
    Reserve(String, u8),
    Rename(String, String),
}

impl Action {
    pub(crate) fn parse(words: &[&str]) -> Option<Self> {
        Some(match words {
            ["use", id] => Self::Use((*id).into()),
            ["add", id] => Self::Add((*id).into()),
            ["reserve", id, percent] => {
                Self::Reserve((*id).into(), percent.parse().ok().filter(|p| *p <= 100)?)
            }
            ["rename", id, new_id] => Self::Rename((*id).into(), (*new_id).into()),
            _ => return None,
        })
    }
}

/// Use user declarations only. No project, model sync or provider preflight.
pub(super) async fn run(action: Action, user_dir: &Path, out: &mut impl Write) -> Result<()> {
    use smith_config::{model::account_position, user_config::edit_account};
    use smith_runtime::pool_state::ActiveAccounts;
    if let Action::Add(id) = action {
        return crate::connection::add_account(user_dir, &id).await;
    }
    let config = match std::fs::read_to_string(user_dir.join("config.toml")) {
        Ok(text) => ConfigFile::parse(&text)
            .map_err(|_| anyhow::anyhow!("cannot parse Smith user config"))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => ConfigFile::default(),
        Err(error) => return Err(error).context("reading Smith user config"),
    };
    let mut state = ActiveAccounts::load(user_dir).await;
    let mut listed = false;
    let mut choices = Vec::new();
    for (name, provider) in &config.providers {
        if action == Action::List {
            let now = smith_client::time_display::now_ms();
            let mut logins = provider
                .account_entries()
                .into_iter()
                .map(|(_, a)| a.credential)
                .collect::<Vec<_>>();
            if let Some(key) = &provider.api_key {
                logins.push(smith_runtime::pool_state::inline_login(&key.to_secret()));
            }
            for (index, login) in logins.iter().enumerate() {
                if let Some(at) = state.used_until(name, login, now) {
                    let account = if logins.len() > 1 {
                        format!(" account {}", index + 1)
                    } else {
                        String::new()
                    };
                    writeln!(
                        out,
                        "{name}{account} is used up until {}.",
                        smith_client::time_display::local_timestamp(at)
                    )?;
                    listed = true;
                }
            }
        }
        if provider.kind.as_deref() != Some(KIND_CHATGPT_RESPONSES) {
            continue;
        }
        let entries = provider.account_entries();
        let refs = entries
            .iter()
            .map(|(_, a)| a.credential.clone())
            .collect::<Vec<_>>();
        let saved = bundles(user_dir, refs.iter().map(String::as_str))?;
        let selector = match &action {
            Action::List => None,
            Action::Use(id) | Action::Rename(id, _) | Action::Reserve(id, _) => Some(id),
            Action::Add(_) => unreachable!(),
        };
        if let Some(selector) = selector
            && let Some(pos) = account_position(
                entries
                    .iter()
                    .map(|(id, a)| (id.as_str(), a.credential.as_str())),
                selector,
            )
        {
            let (id, a) = &entries[pos];
            match &action {
                Action::Use(_) => state.choose(name, &a.credential).await?,
                Action::Rename(_, new_id) => {
                    edit_account(user_dir, name, id, Some(new_id), None)?;
                }
                Action::Reserve(_, percent) => {
                    edit_account(user_dir, name, id, None, Some(*percent))?;
                }
                _ => unreachable!(),
            }
            writeln!(out, "Updated ChatGPT account {id}.")?;
            return Ok(());
        }
        let now = smith_client::time_display::now_ms();
        let (active, until) = state.current(name, &refs, now);
        for (index, (id, account)) in entries.iter().enumerate() {
            let reference = &account.credential;
            let label = saved.get(reference).map(|b| {
                b.local_account_label(
                    &CredentialRef::parse(reference).expect("validated reference"),
                )
            });
            let number = index + 1;
            if selector.is_some() {
                choices.push(format!(
                    "{number}. {id} {}",
                    label
                        .as_ref()
                        .map_or_else(|| "unavailable".into(), ChatGptAccountLabel::masked)
                ));
                continue;
            }
            listed = true;
            write!(
                out,
                "{number}. ChatGPT · {id} · reserve {}%",
                account.reserve_percent.unwrap_or(0)
            )?;
            if index == active {
                write!(out, " · in use")?;
                if let Some(until) = until {
                    write!(
                        out,
                        " until {}",
                        smith_client::time_display::local_timestamp(until)
                    )?;
                }
            }
            write!(out, " · ")?;
            if let Some(label) = label {
                let reading = saved[reference].inspect_usage().await;
                write_login(out, label, reading.as_ref(), now)?;
            } else {
                writeln!(out, "Login unavailable")?;
            }
        }
    }
    if !choices.is_empty() {
        anyhow::bail!("Unknown ChatGPT account. Choose {}", choices.join(", "));
    }
    if !listed {
        anyhow::ensure!(
            action == Action::List,
            "No ChatGPT login configured. Use smith setup account add main."
        );
        writeln!(
            out,
            "No ChatGPT login configured. Use smith setup account add main."
        )?;
    }
    Ok(())
}

fn write_login(
    out: &mut impl Write,
    label: ChatGptAccountLabel,
    reading: Option<&smith_runtime::chatgpt::UsageReading>,
    now: u64,
) -> Result<()> {
    if let Some(reading) = reading {
        writeln!(out, "{}", label.with_usage_plan(reading).masked())?;
        for line in AccountUsage::new(reading, now).lines() {
            writeln!(out, "   {line}")?;
        }
    } else {
        writeln!(out, "{}", label.masked())?;
        writeln!(
            out,
            "   usage unavailable until the next session (expired token)"
        )?;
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
        buffer
            .content
            .chunks(100)
            .map(|row| {
                row.iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[tokio::test]
    async fn setup_account_shows_only_current_plan_resets() {
        let home = tempfile::tempdir().unwrap();
        let user = home.path();
        let now = smith_client::time_display::now_ms();
        std::fs::write(
            user.join("config.toml"),
            r#"[providers.zai]
kind="openai-compatible"
credentials=["env:FIRST", "env:SECOND"]
"#,
        )
        .unwrap();
        std::fs::write(
            user.join("accounts.json"),
            serde_json::json!({"plans":[
                {"provider":"zai", "login":"env:FIRST", "until_ms": now-1},
                {"provider":"zai", "login":"env:SECOND", "until_ms": now+60_000}
            ]})
            .to_string(),
        )
        .unwrap();
        let mut out = Vec::new();
        run(Action::List, user, &mut out).await.unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!(
                "zai account 2 is used up until {}.\n",
                smith_client::time_display::local_timestamp(now + 60_000)
            )
        );
    }

    #[tokio::test]
    async fn setup_account_is_read_only_for_expired_pooled_logins() {
        let home = tempfile::tempdir().unwrap();
        let user = home.path().join(".smith");
        let mut out = Vec::new();
        run(Action::List, &user, &mut out).await.unwrap();
        assert!(!user.exists());
        assert!(matches!(
            crate::cli::parse(["setup".into(), "account".into()]),
            Ok(crate::cli::Command::SetupAccount(Action::List))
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
        run(Action::List, &user, &mut out).await.unwrap();
        assert_eq!(
            std::fs::metadata(&auth).unwrap().modified().unwrap(),
            before
        );
        let expected = concat!(
            "1. ChatGPT · chatgpt-work · reserve 0% · in use · t***@example.org · Pro\n",
            "   usage unavailable until the next session (expired token)\n",
            "2. ChatGPT · chatgpt · reserve 0% · o***@example.org\n",
            "   usage unavailable until the next session (expired token)\n",
            "3. ChatGPT · chatgpt-3 · reserve 0% · Signed in · email not available · authfile:chatgpt-3 · Team\n",
            "   usage unavailable until the next session (expired token)\n",
            "4. ChatGPT · chatgpt-4 · reserve 0% · Login unavailable\n",
        );
        assert!(out == expected.as_bytes());
    }

    #[tokio::test]
    async fn setup_edits_and_pins_refer_to_the_same_named_accounts() {
        use crate::cli::{Command, parse};
        use smith_runtime::pool_state::ActiveAccounts;
        let tmp = tempfile::tempdir().unwrap();
        let user = tmp.path().join(".smith");
        store(&user, "chatgpt", CANARY, "pro");
        store(&user, "chatgpt-2", "other@example.org", "team");
        std::fs::write(
            user.join("config.toml"),
            r#"[providers.chatgpt]
kind="chatgpt-responses"
[providers.chatgpt.accounts.main]
credential="authfile:chatgpt" # existing
[providers.chatgpt.accounts.backup]
credential="authfile:chatgpt-2"
"#,
        )
        .unwrap();
        for args in [
            "reserve main 10",
            "use backup",
            "rename 2 work",
            "use authfile:chatgpt-2",
        ] {
            let Command::SetupAccount(action) = parse(
                ["setup", "account"]
                    .into_iter()
                    .chain(args.split_whitespace())
                    .map(Into::into),
            )
            .unwrap() else {
                panic!()
            };
            run(action, &user, &mut Vec::new()).await.unwrap();
        }
        let mut out = Vec::new();
        run(Action::List, &user, &mut out).await.unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("1. ChatGPT · main · reserve 10%"));
        assert!(text.contains("2. ChatGPT · work · reserve 0% · in use"));
        let error = run(Action::Use(CANARY.into()), &user, &mut Vec::new())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("1. main p***@example.org")
                && error.contains("2. work")
                && !error.contains(CANARY)
        );
        for words in ["--account main", "--account main -p hi"] {
            let Command::Run(args) = parse(words.split_whitespace().map(Into::into)).unwrap()
            else {
                panic!()
            };
            assert_eq!(args.selection.overrides().account.as_deref(), Some("main"));
        }
        assert_eq!(
            ActiveAccounts::load(&user).await.active("chatgpt"),
            Some("authfile:chatgpt-2")
        );
    }

    fn reading() -> smith_runtime::chatgpt::UsageReading {
        smith_runtime::chatgpt::UsageReading::from_payload(br#"{
            "plan_type":"business",
            "rate_limit":{
              "primary_window":{"used_percent":24,"limit_window_seconds":18000,"reset_after_seconds":7500},
              "secondary_window":{"used_percent":11,"limit_window_seconds":604800,"reset_after_seconds":604800}
            }
        }"#, NOW).unwrap()
    }

    const NOW: u64 = 1_798_459_200_000;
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
        app.set_accounts(crate::resources::account_entries(Some(&pool), None));
        bind(&user, &mut app.resources.accounts);
        app.composer.replace("/account");
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let picker = screen(&app);
        assert!(picker.contains("f***@example.org · Plus"));
        assert!(picker.contains("p***@example.org · Pro"));
        let mut rows = app.resources.accounts.clone();
        decorate(&mut rows[0], &Default::default(), NOW);
        decorate(&mut rows[1], &reading(), NOW);
        app.set_accounts(rows);
        let picker = screen(&app);
        assert!(picker.contains("p***@example.org · Business"));
        assert!(picker.contains("5h 24% used · resets"));
        assert!(picker.contains("weekly 11% used · resets"));
        assert!(picker.contains("usage unavailable"));
        assert!(!picker.contains("0% used"));
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        pool.write(|p| p.set_active(1));
        app.set_accounts(crate::resources::account_entries(Some(&pool), None));
        decorate(&mut app.resources.accounts[1], &reading(), NOW);
        app.status.account = crate::resources::account_status(Some(&pool), &app.resources.accounts);
        assert!(!screen(&app).contains(CANARY));
        let (_, skills) = crate::skills::SkillContext::compose(
            smith_runtime::skills::SmithSkillSources::new(),
            &user,
            project,
            true,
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
        assert!(status.contains("chatgpt-2 · p***@example.org · Business"));
        assert!(status.contains("weekly 11% used · resets"));
        assert!(status.contains("5h 24% · weekly 11%"));
        assert!(!format!("{:?}", app.transcript.blocks()).contains("weekly 11%"));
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
        app.resources.accounts = crate::resources::account_entries(None, Some("authfile:chatgpt"));
        bind(&user, &mut app.resources.accounts);
        assert!(!screen(&app).contains("single@example.org"));
        assert!(!format!("{:?}", app.resources).contains("single@example.org"));
        app.composer.replace("/account");
        app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(screen(&app).contains("s***@example.org · Plus"));
        let mut rows = app.resources.accounts.clone();
        let label = rows[0].chatgpt_account.clone().unwrap();
        decorate(&mut rows[0], &reading(), NOW);
        app.set_accounts(rows);
        app.status.account = crate::resources::account_status(None, &app.resources.accounts);
        let open = screen(&app);
        assert!(open.contains("s***@example.org · Business"));
        assert!(open.contains("5h 24% used · resets"));
        assert!(open.contains("weekly 11% used · resets"));
        let mut setup = Vec::new();
        write_login(&mut setup, label, Some(&reading()), NOW).unwrap();
        let setup = String::from_utf8(setup).unwrap();
        assert!(setup.starts_with("s***@example.org · Business\n   5h 24% used"));
        assert!(setup.contains("weekly 11% used"));
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        let closed = screen(&app);
        assert!(!closed.contains("single@example.org"));
        assert!(closed.contains("5h 24% · weekly 11%"));
    }
}
