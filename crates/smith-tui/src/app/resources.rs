//! Palette, runtime-resource selection, and local-result transitions.

use crate::theme::Tone;
use crossterm::event::{KeyCode, KeyEvent};
use smith_client::NoticeKind;
use smith_client::agent_report::{AgentReport, AgentResumeReport};
use smith_client::recovery_report::{RecoveryPreview, RevertPreview};
use smith_client::review_report::{ReviewPreview, ReviewReport};

use crate::commands::{
    self, AdvisorChoice, CapabilitiesAction, Command, ConfirmCommand, GoalAction, HostCommand,
    ParsedCommand, SelectionCommand, SessionControl, UiCommand,
};
use crate::picker::{PickerOutcome, ResourceEntry, ResourcePicker};
use crate::status::Activity;
use crate::transcript::LocalResult;

/// Marks a model id as an installed CLI agent rather than a provider model.
///
/// Mirrors `smith_config::cli_agents::CLI_MODEL_PREFIX`. The TUI reads ids it
/// is handed rather than resolving configuration, so it recognizes the shape
/// without taking a dependency on the resolver to do it.
const CLI_MODEL_PREFIX: &str = "cli/";

use super::state::*;

impl App {
    pub(super) fn on_resource_picker_key(&mut self, key: KeyEvent) -> Option<Action> {
        if key.code == KeyCode::Char('@')
            && matches!(
                self.overlay,
                Some(Overlay::ResourcePicker {
                    target: ResourceTarget::Reference,
                    ref picker,
                    ..
                }) if picker.query.is_empty()
            )
        {
            self.overlay = None;
            self.composer.insert_str("@@");
            return None;
        }
        let outcome = match &mut self.overlay {
            Some(Overlay::ResourcePicker { picker, .. }) => picker.on_key(key),
            _ => return None,
        };
        match outcome {
            PickerOutcome::Pending => None,
            PickerOutcome::Cancelled | PickerOutcome::Back => {
                if let Some(Overlay::ResourcePicker { target, .. }) = self.overlay.take()
                    && target != ResourceTarget::Reference
                {
                    self.composer.clear();
                }
                None
            }
            PickerOutcome::Selected(id) => {
                let (target, restore) = match self.overlay.take() {
                    Some(Overlay::ResourcePicker {
                        target,
                        restore_on_escape,
                        ..
                    }) => (target, restore_on_escape),
                    _ => return None,
                };
                self.apply_resource_selection(target, id, restore)
            }
        }
    }

    /// Replaces the credential-pool entries the account picker lists.
    ///
    /// Separate from `set_resources` because pool state changes on its own
    /// clock — a snapshot arrives, a window resets — and rebuilding every
    /// model, session, and file index to redraw one usage meter would be
    /// wasteful and would stamp on pickers the user has open.
    pub fn set_accounts(&mut self, accounts: Vec<ResourceEntry>) {
        self.resources.accounts = accounts;
    }

    pub(super) fn open_resource_picker(
        &mut self,
        target: ResourceTarget,
        entries: Vec<ResourceEntry>,
        empty_guidance: &str,
        restore_on_escape: String,
        initial_query: Option<&str>,
    ) {
        let title = match target {
            ResourceTarget::Model => "Choose model",
            ResourceTarget::Provider => "Choose provider",
            ResourceTarget::Connect => "Connect provider",
            ResourceTarget::Disconnect => "Disconnect provider",
            ResourceTarget::Profile => "Choose profile",
            ResourceTarget::Resume => "Resume session",
            ResourceTarget::Think => "Choose thinking state",
            ResourceTarget::Effort => "Choose reasoning effort",
            ResourceTarget::Advisor => "Choose advisor",
            ResourceTarget::Reference => "Attach file or invoke agent",
            ResourceTarget::Account => "Choose account",
            ResourceTarget::ContextWindow => "Choose context window",
        };
        let mut picker = ResourcePicker::new(title, entries, empty_guidance);
        if let Some(query) = initial_query {
            picker.query = query.to_owned().into();
        }
        // Runtime selections open on their current choice, so Enter keeps it.
        // Lists of actions or destinations (connect, resume, references, …)
        // keep starting at their first row.
        if matches!(
            target,
            ResourceTarget::Model
                | ResourceTarget::Provider
                | ResourceTarget::Profile
                | ResourceTarget::Think
                | ResourceTarget::Effort
                | ResourceTarget::Advisor
                | ResourceTarget::ContextWindow
        ) {
            picker.selected = picker
                .filtered_indices()
                .iter()
                .position(|index| picker.entries[*index].active)
                .unwrap_or(0);
        }
        self.open_overlay(Overlay::ResourcePicker {
            picker,
            target,
            restore_on_escape,
        });
    }

    pub(super) fn open_target_picker(&mut self, target: ResourceTarget, restore: String) {
        let (entries, guidance) = match target {
            ResourceTarget::Model => (
                self.resources.models.clone(),
                "No local model is selectable · run smith setup add-model",
            ),
            ResourceTarget::Provider => (
                self.resources.providers.clone(),
                "No provider is selectable · run smith setup add-provider",
            ),
            ResourceTarget::Connect => (
                self.resources.connections.clone(),
                "No supported provider connection is available",
            ),
            ResourceTarget::Disconnect => (
                self.resources.disconnections.clone(),
                "No provider is currently connected",
            ),
            ResourceTarget::Profile => (
                self.resources.profiles.clone(),
                "No profile is selectable · run smith setup",
            ),
            ResourceTarget::Resume => (
                self.resources.sessions.clone(),
                "Nothing to resume for this project · use /new",
            ),
            ResourceTarget::Think => (
                self.resources.thinking.clone(),
                "Thinking is not adjustable for this provider/model",
            ),
            ResourceTarget::Effort => (
                self.resources.efforts.clone(),
                "Effort is not adjustable for this provider/model",
            ),
            ResourceTarget::Advisor => (
                self.resources.advisors.clone(),
                "No advisor is selectable for this session",
            ),
            ResourceTarget::Account => (
                self.resources.accounts.clone(),
                "This provider declares a single credential · add `credentials` to pool accounts",
            ),
            ResourceTarget::ContextWindow => (
                self.resources.context_windows.clone(),
                "The active model has no selectable context windows",
            ),
            ResourceTarget::Reference => {
                let mut entries = self
                    .resources
                    .files
                    .iter()
                    .chain(&self.resources.child_agents)
                    .cloned()
                    .map(|mut entry| {
                        // Mentions identify an agent, not its runtime selection.
                        // Keep model and profile provenance out of this picker.
                        if entry.id.starts_with("agent:") {
                            entry.description = "agent".to_owned();
                            entry.detail.clear();
                        }
                        entry
                    })
                    .collect::<Vec<_>>();
                entries.extend(self.children.keys().map(|child| {
                    ResourceEntry::new(format!("agent:{child}"), child.clone(), "agent")
                }));
                (
                    entries,
                    "No matching file, child-enabled profile, or existing child in the bounded local index",
                )
            }
        };
        self.open_resource_picker(target, entries, guidance, restore, None);
    }

    pub(super) fn apply_resource_selection(
        &mut self,
        target: ResourceTarget,
        id: String,
        restore: String,
    ) -> Option<Action> {
        match target {
            ResourceTarget::Model => self.apply_model_id(&id),
            ResourceTarget::Provider => {
                let models: Vec<ResourceEntry> = self
                    .resources
                    .models
                    .iter()
                    .filter(|entry| {
                        model_pair(&self.resources.providers, &entry.id)
                            .is_some_and(|(provider, _)| provider == id)
                    })
                    .cloned()
                    .collect();
                match models.as_slice() {
                    [] => {
                        self.transcript.push_error(format!(
                            "provider `{id}` has no selectable local model; run `smith setup add-model --provider {id}`"
                        ));
                        None
                    }
                    [only] => self.apply_model_id(&only.id),
                    _ => {
                        self.open_resource_picker(
                            ResourceTarget::Model,
                            models,
                            "This provider has no selectable model · run smith setup add-model",
                            restore,
                            None,
                        );
                        None
                    }
                }
            }
            ResourceTarget::Account => {
                self.composer.clear();
                let Ok(position) = id.parse::<usize>() else {
                    self.transcript
                        .push_error("the account picker returned an invalid pool position");
                    return None;
                };
                Some(Action::Reconfigure(SessionControl::Account(position)))
            }
            ResourceTarget::Connect => {
                self.composer.clear();
                Some(Action::Reconfigure(SessionControl::Connect(id)))
            }
            ResourceTarget::Disconnect => {
                self.composer.clear();
                Some(Action::Reconfigure(SessionControl::Disconnect(id)))
            }
            ResourceTarget::Profile => {
                self.composer.clear();
                Some(Action::Reconfigure(SessionControl::Reconfigure(
                    profile_palette_command(id),
                )))
            }
            ResourceTarget::Resume => {
                self.composer.clear();
                if self.resources.current_session.as_deref() == Some(id.as_str()) {
                    self.push_notice(
                        NoticeKind::SessionUnchanged,
                        "already in the selected session",
                    );
                    None
                } else {
                    Some(Action::Reconfigure(SessionControl::Reconfigure(
                        SelectionCommand::Resume(id),
                    )))
                }
            }
            ResourceTarget::Think => {
                self.composer.clear();
                Some(Action::Reconfigure(SessionControl::Reconfigure(
                    SelectionCommand::Think(match id.as_str() {
                        "default" => None,
                        "on" => Some(true),
                        "off" => Some(false),
                        _ => {
                            self.transcript
                                .push_error("thinking picker returned an invalid typed value");
                            return None;
                        }
                    }),
                )))
            }
            ResourceTarget::Effort => {
                self.composer.clear();
                Some(Action::Reconfigure(SessionControl::Reconfigure(
                    SelectionCommand::Effort((id != "default").then_some(id)),
                )))
            }
            ResourceTarget::ContextWindow => {
                self.composer.clear();
                Some(Action::Reconfigure(SessionControl::Reconfigure(
                    SelectionCommand::ContextWindow(Some(id)),
                )))
            }
            ResourceTarget::Advisor => {
                self.composer.clear();
                Some(Action::Reconfigure(SessionControl::Reconfigure(
                    SelectionCommand::Advisor(match id.as_str() {
                        // `on` is offered only when configuration names an
                        // advisor, so both restore that selection.
                        "default" | "on" => AdvisorChoice::Default,
                        "off" => AdvisorChoice::Off,
                        _ => AdvisorChoice::Target(id),
                    }),
                )))
            }
            ResourceTarget::Reference => {
                let selected = id
                    .strip_prefix("file:")
                    .map(|identity| ("file", identity))
                    .or_else(|| {
                        id.strip_prefix("agent:")
                            .map(|identity| ("agent", identity))
                    });
                match selected {
                    Some((kind, identity)) => {
                        let collides = self
                            .resources
                            .files
                            .iter()
                            .any(|entry| entry.id.strip_prefix("file:") == Some(identity))
                            && self
                                .resources
                                .child_agents
                                .iter()
                                .any(|entry| entry.id.strip_prefix("agent:") == Some(identity));
                        if collides {
                            self.composer.insert_str(&format!("@{kind}:{identity} "));
                        } else {
                            self.composer.insert_str(&format!("@{identity} "));
                        }
                    }
                    None => self
                        .transcript
                        .push_error("reference picker returned an invalid typed identity"),
                }
                None
            }
        }
    }

    pub(super) fn cycle_agent_profile(&mut self, backwards: bool) -> Option<Action> {
        let selectable = self
            .resources
            .main_profiles
            .iter()
            .filter(|entry| entry.disabled_reason.is_none())
            .collect::<Vec<_>>();
        if selectable.len() < 2 {
            return None;
        }
        // When the active profile is itself unselectable, cycling starts at
        // the first selectable entry instead of silently skipping it.
        let next = match selectable.iter().position(|entry| entry.active) {
            Some(current) if backwards => current.checked_sub(1).unwrap_or(selectable.len() - 1),
            Some(current) => (current + 1) % selectable.len(),
            None if backwards => selectable.len() - 1,
            None => 0,
        };
        Some(Action::Reconfigure(SessionControl::Reconfigure(
            profile_palette_command(selectable[next].id.clone()),
        )))
    }

    pub(super) fn apply_model_id(&mut self, id: &str) -> Option<Action> {
        // An installed agent is selected by id like any other model, so it
        // needs no provider identity: nothing will be called through one.
        if id.starts_with(CLI_MODEL_PREFIX) {
            self.composer.clear();
            return Some(Action::Reconfigure(SessionControl::Reconfigure(
                SelectionCommand::Model {
                    provider: None,
                    model: id.to_owned(),
                },
            )));
        }
        let Some((provider, model)) = model_pair(&self.resources.providers, id) else {
            self.transcript
                .push_error(format!("model choice `{id}` has no provider identity"));
            return None;
        };
        self.composer.clear();
        Some(Action::Reconfigure(SessionControl::Reconfigure(
            SelectionCommand::Model {
                provider: Some(provider),
                model,
            },
        )))
    }

    pub(super) fn direct_model(&mut self, value: &str, restore: String) -> Option<Action> {
        if self.resources.models.iter().any(|entry| {
            entry.id == value
                && entry.disabled_reason.is_none()
                && model_pair(&self.resources.providers, &entry.id).is_some()
        }) {
            self.accept_composer_input();
            return self.apply_model_id(value);
        }
        let mut matches: Vec<ResourceEntry> = self
            .resources
            .models
            .iter()
            .filter(|entry| {
                entry.disabled_reason.is_none()
                    && model_pair(&self.resources.providers, &entry.id)
                        .is_some_and(|(_, model)| model == value)
            })
            .cloned()
            .collect();
        if let Some(active_provider) = self.status.provider.as_deref()
            && let Some(position) = matches.iter().position(|entry| {
                model_pair(&self.resources.providers, &entry.id)
                    .is_some_and(|(provider, _)| provider == active_provider)
            })
        {
            let selected = matches.remove(position);
            self.accept_composer_input();
            return self.apply_model_id(&selected.id);
        }
        match matches.as_slice() {
            [only] => {
                let id = only.id.clone();
                self.accept_composer_input();
                self.apply_model_id(&id)
            }
            [] => {
                self.transcript.push_error(format!(
                    "model `{value}` is not locally selectable; run `smith setup add-model`"
                ));
                None
            }
            _ => {
                self.transcript.push_error(format!(
                    "model `{value}` is available from multiple providers; choose a qualified pair"
                ));
                self.accept_composer_input();
                self.open_resource_picker(
                    ResourceTarget::Model,
                    matches,
                    "No matching provider/model pair",
                    restore,
                    Some(value),
                );
                None
            }
        }
    }

    pub(super) fn apply_direct_reasoning_choice(
        &mut self,
        target: ResourceTarget,
        value: &str,
        restore: String,
    ) -> Option<Action> {
        let normalized = value.trim().to_ascii_lowercase();
        let entries = match target {
            ResourceTarget::Think => &self.resources.thinking,
            ResourceTarget::Effort => &self.resources.efforts,
            _ => unreachable!("reasoning choice helper receives only reasoning targets"),
        };
        if entries
            .iter()
            .any(|entry| entry.id == normalized && entry.disabled_reason.is_none())
        {
            self.accept_composer_input();
            return self.apply_resource_selection(target, normalized, restore);
        }
        let reason = entries
            .iter()
            .find(|entry| entry.id == normalized)
            .and_then(|entry| entry.disabled_reason.as_deref())
            .map_or_else(
                || match target {
                    ResourceTarget::Think => {
                        "use `on`, `off`, or `default`, subject to the active model".to_owned()
                    }
                    ResourceTarget::Effort => {
                        let supported = entries
                            .iter()
                            .filter(|entry| entry.disabled_reason.is_none())
                            .map(|entry| entry.id.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        format!("supported values: {supported}")
                    }
                    _ => unreachable!(),
                },
                str::to_owned,
            );
        self.transcript.push_error(format!(
            "reasoning choice `{value}` is unavailable: {reason}"
        ));
        None
    }

    /// Accepts only an offered advisor choice, so a target that cannot be
    /// resolved is refused here and the running session is left untouched.
    pub(super) fn apply_direct_advisor_choice(
        &mut self,
        value: &str,
        restore: String,
    ) -> Option<Action> {
        let value = value.trim();
        let keyword = value.to_ascii_lowercase();
        let id = if matches!(keyword.as_str(), "on" | "off" | "default") {
            keyword
        } else {
            value.to_owned()
        };
        match self.resources.advisors.iter().find(|entry| entry.id == id) {
            Some(entry) if entry.disabled_reason.is_none() => {
                self.accept_composer_input();
                self.apply_resource_selection(ResourceTarget::Advisor, id, restore)
            }
            Some(entry) => {
                let reason = entry.disabled_reason.clone().unwrap_or_default();
                self.transcript
                    .push_error(format!("advisor `{value}` is unavailable: {reason}"));
                None
            }
            None => {
                self.transcript.push_error(format!(
                    "advisor `{value}` is not a configured profile or provider/model (including cli/<kind>/<model>); \
                     use `/advisor` to choose"
                ));
                None
            }
        }
    }

    pub(super) fn show_command_help(&mut self) -> Option<Action> {
        self.overlay = None;
        self.accept_composer_input();
        self.show_local_report(LocalResult::Help(Box::new(commands::help_in(
            &self.command_catalog,
            &self.resources.module_commands,
        ))));
        None
    }

    /// Replaces the host's bounded command metadata after discovery.
    pub fn set_command_catalog(&mut self, catalog: smith_client::file_commands::CommandCatalog) {
        self.command_catalog = catalog;
    }

    pub(super) fn dispatch_parsed_input(
        &mut self,
        parsed: commands::ParsedInput,
    ) -> Option<Action> {
        match parsed {
            commands::ParsedInput::Skill(invocation) => self.dispatch_skill(invocation),
            commands::ParsedInput::BuiltIn(command) => self.dispatch_command(command),
            commands::ParsedInput::File { name, arguments } => {
                if self.overlay.as_ref().is_some_and(Overlay::is_prompt)
                    || !self.pending_prompts.is_empty()
                {
                    return None;
                }
                self.overlay = None;
                let action = Action::FileCommand {
                    typed: self.composer.text().to_owned(),
                    name,
                    arguments: self.expand_pasted(&arguments),
                    queue: false,
                };
                self.accept_composer_input();
                Some(action)
            }
            commands::ParsedInput::Module(mut command) => {
                // Like a file command, an extension command runs during a
                // turn; a prompt it submits takes the ordinary submission path.
                if self.overlay.as_ref().is_some_and(Overlay::is_prompt)
                    || !self.pending_prompts.is_empty()
                {
                    return None;
                }
                if let HostCommand::ModuleCommand { args, .. } = &mut command {
                    *args = self.expand_pasted(args);
                }
                self.overlay = None;
                self.accept_composer_input();
                Some(Action::Command(command))
            }
        }
    }

    fn dispatch_skill(
        &mut self,
        invocation: smith_client::skill_commands::SkillInvocation,
    ) -> Option<Action> {
        if self.is_busy() || self.has_pending_input() || self.has_pending_prompt() {
            self.push_notice(
                NoticeKind::CommandRefused,
                format!(
                    "/{} requires an idle turn; draft preserved",
                    invocation.name
                ),
            );
            return None;
        }
        if let Some(reason) = self
            .command_catalog
            .skills()
            .iter()
            .find(|skill| skill.name == invocation.name)
            .and_then(|skill| skill.disabled_reason.as_ref())
        {
            self.transcript
                .push_error(format!("skill `{}`: {reason}", invocation.name));
            return None;
        }
        let action = Action::UseSkill {
            typed: self.composer.text().to_owned(),
            name: invocation.name,
            arguments: self.expand_pasted(&invocation.arguments),
        };
        self.overlay = None;
        self.accept_composer_input();
        Some(action)
    }

    pub(super) fn dispatch_command(&mut self, parsed: ParsedCommand) -> Option<Action> {
        let requires_idle = parsed.requires_idle();
        let idle_label = parsed.idle_label();
        let ParsedCommand { command, .. } = parsed;

        let prompt_waiting = self.overlay.as_ref().is_some_and(Overlay::is_prompt)
            || !self.pending_prompts.is_empty();

        if requires_idle && (self.is_busy() || self.has_pending_input() || prompt_waiting) {
            if !self.overlay.as_ref().is_some_and(Overlay::is_prompt) {
                self.overlay = None;
            }
            self.push_notice(
                NoticeKind::CommandRefused,
                format!("/{idle_label} requires an idle turn; draft preserved"),
            );
            return None;
        }
        if prompt_waiting {
            return None;
        }
        if self.is_busy()
            && matches!(
                command,
                Command::Host(HostCommand::Goal(
                    GoalAction::Create(_)
                        | GoalAction::Edit(_)
                        | GoalAction::Budget(_)
                        | GoalAction::Resume
                        | GoalAction::Clear
                ))
            )
        {
            self.overlay = None;
            self.push_notice(
                NoticeKind::GoalRefused,
                "this goal change requires an idle turn; command preserved",
            );
            return None;
        }

        self.overlay = None;
        let restore = self.composer.text().to_owned();
        match command {
            Command::Skill(invocation) => self.dispatch_skill(invocation),
            Command::Ui(UiCommand::Help) => self.show_command_help(),
            Command::Ui(UiCommand::Details) => {
                self.accept_composer_input();
                self.toggle_work_details();
                self.transcript.push_notice(
                    NoticeKind::Details,
                    if self.work_details {
                        "bounded tool details shown"
                    } else {
                        "bounded tool details hidden"
                    },
                );
                None
            }
            Command::Ui(UiCommand::Quit) => {
                self.accept_composer_input();
                self.request_exit()
            }
            Command::Session(control) => {
                self.accept_composer_input();
                Some(Action::Reconfigure(control))
            }
            Command::Ui(UiCommand::Resume(None)) => {
                self.accept_composer_input();
                self.open_target_picker(ResourceTarget::Resume, restore);
                None
            }
            Command::Ui(UiCommand::Account(None)) => {
                self.accept_composer_input();
                self.open_target_picker(ResourceTarget::Account, restore);
                None
            }
            Command::Ui(UiCommand::Account(Some(value))) => {
                self.accept_composer_input();
                // The argument is the number the picker shows, which is
                // 1-based; pool positions are not.
                let listed = value.trim().parse::<usize>().ok().filter(|n| *n > 0);
                let Some(position) = listed.map(|n| n - 1) else {
                    self.transcript
                        .push_error("name an account by its number, as `/account 2`");
                    return None;
                };
                let entry = self
                    .resources
                    .accounts
                    .iter()
                    .find(|entry| entry.id == position.to_string());
                match entry {
                    Some(entry) if entry.active => {
                        self.push_notice(
                            NoticeKind::AccountUnchanged,
                            "already using that account",
                        );
                        None
                    }
                    Some(entry) => {
                        // A spent account stays selectable: the cooldown is
                        // Smith's estimate, and the user may know better.
                        if let Some(reason) = &entry.disabled_reason {
                            self.transcript
                                .push_notice(NoticeKind::Account, reason.clone());
                        }
                        Some(Action::Reconfigure(SessionControl::Account(position)))
                    }
                    None => {
                        self.transcript
                            .push_error(format!("this provider has no account {value}"));
                        None
                    }
                }
            }
            Command::Ui(UiCommand::Resume(Some(id))) => {
                let selectable = self
                    .resources
                    .sessions
                    .iter()
                    .any(|entry| entry.id == id && entry.disabled_reason.is_none());
                if selectable {
                    self.accept_composer_input();
                    self.apply_resource_selection(ResourceTarget::Resume, id, restore)
                } else {
                    self.transcript.push_error(format!(
                        "session `{id}` is not available for this project; use `/resume` to choose"
                    ));
                    None
                }
            }
            Command::Ui(UiCommand::Profile(None)) => {
                self.accept_composer_input();
                self.open_target_picker(ResourceTarget::Profile, restore);
                None
            }
            Command::Ui(UiCommand::Profile(Some(name))) => {
                let selectable = self
                    .resources
                    .profiles
                    .iter()
                    .find(|entry| {
                        (entry.id == name
                            || entry.id.strip_prefix(LEGACY_AGENT_PROFILE_PREFIX)
                                == Some(name.as_str()))
                            && entry.disabled_reason.is_none()
                    })
                    .map(|entry| entry.id.clone());
                if let Some(id) = selectable {
                    self.accept_composer_input();
                    self.apply_resource_selection(ResourceTarget::Profile, id, restore)
                } else {
                    self.transcript.push_error(format!(
                        "profile `{name}` is not locally selectable; use `/profile` to choose"
                    ));
                    None
                }
            }
            Command::Ui(UiCommand::Provider(None)) => {
                self.accept_composer_input();
                self.open_target_picker(ResourceTarget::Provider, restore);
                None
            }
            Command::Ui(UiCommand::Provider(Some(name))) => {
                let selectable = self
                    .resources
                    .providers
                    .iter()
                    .any(|entry| entry.id == name && entry.disabled_reason.is_none());
                if selectable {
                    let has_model = self.resources.models.iter().any(|entry| {
                        model_pair(&self.resources.providers, &entry.id)
                            .is_some_and(|(provider, _)| provider == name)
                    });
                    if !has_model {
                        return self.apply_resource_selection(
                            ResourceTarget::Provider,
                            name,
                            restore,
                        );
                    }
                    self.accept_composer_input();
                    self.apply_resource_selection(ResourceTarget::Provider, name, restore)
                } else {
                    self.transcript.push_error(format!(
                        "provider `{name}` is not locally selectable; run `smith setup add-provider`"
                    ));
                    None
                }
            }
            Command::Ui(UiCommand::Connect(None)) => {
                self.accept_composer_input();
                self.open_target_picker(ResourceTarget::Connect, restore);
                None
            }
            Command::Ui(UiCommand::Connect(Some(name))) => {
                let selectable = self
                    .resources
                    .connections
                    .iter()
                    .any(|entry| entry.id == name && entry.disabled_reason.is_none());
                if selectable {
                    self.accept_composer_input();
                    self.apply_resource_selection(ResourceTarget::Connect, name, restore)
                } else {
                    self.transcript.push_error(format!(
                        "connection `{name}` is unavailable; use `/connect` to choose"
                    ));
                    None
                }
            }
            Command::Ui(UiCommand::Disconnect(None)) => {
                self.accept_composer_input();
                self.open_target_picker(ResourceTarget::Disconnect, restore);
                None
            }
            Command::Ui(UiCommand::Disconnect(Some(name))) => {
                let selectable = self
                    .resources
                    .disconnections
                    .iter()
                    .any(|entry| entry.id == name && entry.disabled_reason.is_none());
                if selectable {
                    self.accept_composer_input();
                    self.apply_resource_selection(ResourceTarget::Disconnect, name, restore)
                } else {
                    self.transcript.push_error(format!(
                        "connection `{name}` is not active; use `/disconnect` to choose"
                    ));
                    None
                }
            }
            Command::Ui(UiCommand::Model(None)) => {
                self.accept_composer_input();
                self.open_target_picker(ResourceTarget::Model, restore);
                None
            }
            Command::Ui(UiCommand::Model(Some(name))) => self.direct_model(&name, restore),
            Command::Ui(UiCommand::Think(None)) => {
                self.accept_composer_input();
                self.open_target_picker(ResourceTarget::Think, restore);
                None
            }
            Command::Ui(UiCommand::Think(Some(value))) => {
                self.apply_direct_reasoning_choice(ResourceTarget::Think, &value, restore)
            }
            Command::Ui(UiCommand::Effort(None)) => {
                self.accept_composer_input();
                self.open_target_picker(ResourceTarget::Effort, restore);
                None
            }
            Command::Ui(UiCommand::Effort(Some(value))) => {
                self.apply_direct_reasoning_choice(ResourceTarget::Effort, &value, restore)
            }
            Command::Ui(UiCommand::Advisor(None)) => {
                self.accept_composer_input();
                self.open_target_picker(ResourceTarget::Advisor, restore);
                None
            }
            Command::Ui(UiCommand::Advisor(Some(value))) => {
                self.apply_direct_advisor_choice(&value, restore)
            }
            Command::Ui(UiCommand::Context(value)) if value == "default" => {
                self.accept_composer_input();
                Some(Action::Reconfigure(SessionControl::Reconfigure(
                    SelectionCommand::ContextWindow(None),
                )))
            }
            Command::Ui(UiCommand::Context(value)) => {
                if self.resources.context_windows.is_empty() {
                    self.transcript.push_error(
                        "the active model has no selectable context windows".to_owned(),
                    );
                    None
                } else if self
                    .resources
                    .context_windows
                    .iter()
                    .any(|entry| entry.id == value && entry.disabled_reason.is_none())
                {
                    self.accept_composer_input();
                    Some(Action::Reconfigure(SessionControl::Reconfigure(
                        SelectionCommand::ContextWindow(Some(value)),
                    )))
                } else {
                    let available = self
                        .resources
                        .context_windows
                        .iter()
                        .map(|entry| entry.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.transcript.push_error(format!(
                        "context window `{value}` is unavailable; choose one of {available}, or `default`"
                    ));
                    None
                }
            }
            Command::Confirm(ConfirmCommand::AgentResume(child_id)) => {
                if self.is_busy() {
                    self.overlay = None;
                    self.push_notice(
                        NoticeKind::AgentResumeRefused,
                        AgentResumeReport::RequiresIdle.render_value(),
                    );
                    return None;
                }
                let Some(summary) = self.children.get(&child_id) else {
                    self.transcript
                        .push_local(LocalResult::Agent(Box::new(AgentReport::Resume(
                            AgentResumeReport::Missing { child: child_id },
                        ))));
                    return None;
                };
                if !summary.state.is_resumable() {
                    self.transcript
                        .push_local(LocalResult::Agent(Box::new(AgentReport::Resume(
                            AgentResumeReport::Incompatible { child: child_id },
                        ))));
                    return None;
                }
                self.accept_composer_input();
                let content = format!(
                    "child: {child_id}\noperation: continue exact interrupted checkpoint\nnew task: no\nturn slot consumed: no\nprovider spend: may continue\nside effects: committed work is not replayed"
                );
                self.confirm_child(
                    "resume interrupted child",
                    "resume exact checkpoint",
                    "y resume exact checkpoint · n/esc cancel",
                    content,
                    Action::ResumeAgent { child_id },
                );
                None
            }
            Command::Host(local @ HostCommand::Goal(GoalAction::Pause)) => {
                if self.is_busy() {
                    self.status.activity = Activity::Interrupting;
                }
                self.accept_composer_input();
                Some(Action::Command(local))
            }
            Command::Host(HostCommand::Capabilities(CapabilitiesAction::Deny(pattern))) => {
                if self.resources.capability_denials.contains(&pattern) {
                    self.push_notice(
                        NoticeKind::SessionUnchanged,
                        format!("`{pattern}` is already denied for this session"),
                    );
                    return None;
                }
                self.accept_composer_input();
                Some(Action::Reconfigure(SessionControl::Reconfigure(
                    SelectionCommand::CapabilityDeny(pattern),
                )))
            }
            Command::Host(HostCommand::Capabilities(CapabilitiesAction::Allow(pattern))) => {
                // A session can only undo its own denial: anything else that
                // is missing was withheld by the profile.
                if !self.resources.capability_denials.contains(&pattern) {
                    self.transcript.push_error(format!(
                        "`{pattern}` is not denied by this session; a profile's \
                         `capabilities` limits cannot be lifted here"
                    ));
                    return None;
                }
                self.accept_composer_input();
                Some(Action::Reconfigure(SessionControl::Reconfigure(
                    SelectionCommand::CapabilityAllow(pattern),
                )))
            }
            Command::Host(local @ HostCommand::Context) => {
                self.accept_composer_input();
                // The usage report is unchanged. When there is a window to
                // switch to, and the switch would not be refused for a running
                // turn, the window picker opens beneath it as `/model`'s does.
                if self.resources.context_windows.len() > 1
                    && !self.is_busy()
                    && !self.has_pending_input()
                {
                    self.open_target_picker(ResourceTarget::ContextWindow, restore);
                }
                Some(Action::Command(local))
            }
            Command::Host(local) => {
                self.accept_composer_input();
                Some(Action::Command(local))
            }
        }
    }

    /// Appends a typed command report to the transcript.
    pub fn show_local_report(&mut self, result: LocalResult) {
        self.follow_newest();
        let open_at_top = matches!(
            result,
            LocalResult::Help(_)
                | LocalResult::Status(_)
                | LocalResult::Context(_)
                | LocalResult::Diagnostics(_)
        );
        self.transcript.push_local(result);
        if open_at_top {
            self.scroll_to_block = self.transcript.len().checked_sub(1);
            self.result_scroll_revision = Some(self.transcript.append_revision());
        }
    }

    /// Offers three inline dispositions for a stored feedback report.
    pub fn confirm_feedback(&mut self, id: String) {
        use smith_client::commands::{FeedbackAction, HostCommand};
        let mut dialog = ConfirmDialog::new(
            "review harness feedback",
            Tone::Warning,
            vec![format!("Report {id}")],
            "file on GitHub",
            ConfirmOutcome::Action(Action::Command(HostCommand::Feedback(
                FeedbackAction::Preview(id.clone()),
            ))),
            ConfirmOutcome::Dismiss,
        );
        dialog.cancel_label = "keep".into();
        dialog.extra = Some((
            "dismiss report".into(),
            Box::new(ConfirmOutcome::Action(Action::Command(
                HostCommand::Feedback(FeedbackAction::Dismiss(id)),
            ))),
        ));
        dialog.hint = "1 file on GitHub · 2 keep · 3 dismiss · enter select".into();
        self.open_overlay(Overlay::Confirm(dialog));
    }

    /// Reviews the exact public text before opening its prefilled URL.
    pub fn confirm_feedback_filing(
        &mut self,
        id: String,
        url: String,
        title: String,
        body: String,
    ) {
        use smith_client::commands::{FeedbackAction, HostCommand};
        let report = smith_client::feedback_report::FeedbackReport::Preview { title, body };
        self.show_local_report(LocalResult::Feedback(Box::new(report.clone())));
        let mut dialog = ConfirmDialog::new(
            "open GitHub issue preview",
            Tone::Warning,
            smith_client::feedback_report::render_plain(&report)
                .split('\n')
                .map(str::to_owned)
                .collect(),
            "open prefilled GitHub issue",
            ConfirmOutcome::Action(Action::Command(HostCommand::Feedback(
                FeedbackAction::Open { id, url },
            ))),
            ConfirmOutcome::Dismiss,
        );
        dialog.cancel_label = "keep queued".into();
        self.open_overlay(Overlay::Confirm(dialog));
    }

    /// Shows an exact undo preview with no default action.
    pub fn confirm_undo(&mut self, report: RecoveryPreview) {
        let mut dialog = ConfirmDialog::new(
            "undo last Smith turn",
            Tone::Warning,
            patch_body(&report.patch),
            "apply undo",
            ConfirmOutcome::Action(Action::ApplyUndo),
            ConfirmOutcome::Action(Action::CancelUndo),
        );
        dialog.warning = Some((
            "No action is selected by default. Review the complete reverse patch.".to_owned(),
            Tone::Warning,
        ));
        dialog.accept_tone = Tone::Danger;
        self.open_overlay(Overlay::Confirm(dialog));
    }

    /// Shows an exact redo preview with no default action.
    pub fn confirm_redo(&mut self, report: RecoveryPreview) {
        let mut dialog = ConfirmDialog::new(
            "redo last exact Smith turn",
            Tone::Warning,
            patch_body(&report.patch),
            "apply redo",
            ConfirmOutcome::Action(Action::ApplyRedo),
            ConfirmOutcome::Action(Action::CancelRedo),
        );
        dialog.warning = Some((
            "No action is selected by default. Review the complete forward patch.".to_owned(),
            Tone::Warning,
        ));
        dialog.accept_tone = Tone::Danger;
        self.open_overlay(Overlay::Confirm(dialog));
    }

    /// Shows an exact selective-revert preview with no default action.
    pub fn confirm_revert(&mut self, report: RevertPreview) {
        let mut body = vec![format!("origin: {}", report.origin.label()), String::new()];
        body.extend(patch_body(&report.patch));
        let mut dialog = ConfirmDialog::new(
            "revert selected change",
            Tone::Warning,
            body,
            "apply revert",
            ConfirmOutcome::Action(Action::ApplyRevert {
                scope: report.scope.clone(),
                fingerprint: report.fingerprint.clone(),
            }),
            ConfirmOutcome::Action(Action::CancelRevert {
                scope: report.scope,
                fingerprint: report.fingerprint,
            }),
        );
        dialog.warning = Some((
            "No action is selected by default. Review the complete reverse patch.".to_owned(),
            Tone::Warning,
        ));
        dialog.accept_tone = Tone::Danger;
        self.open_overlay(Overlay::Confirm(dialog));
    }

    /// Reviews a user-layer module switch with no default confirmation.
    pub fn confirm_module_switch(
        &mut self,
        request: smith_client::commands::ModuleSwitchRequest,
        preview: String,
    ) {
        let mut dialog = ConfirmDialog::new(
            "switch module",
            Tone::Warning,
            preview.lines().map(str::to_owned).collect(),
            "save and apply",
            ConfirmOutcome::Action(Action::SwitchModule(request)),
            ConfirmOutcome::Dismiss,
        );
        dialog.warning = Some((
            "Only the user configuration changes. Higher layers may override it.".into(),
            Tone::Warning,
        ));
        dialog.cancel_label = "leave unchanged".into();
        dialog.hint = "y save and apply · n/esc leave unchanged".into();
        self.open_overlay(Overlay::Confirm(dialog));
    }

    /// Reviews a user-layer plugin switch with no default confirmation.
    pub fn confirm_plugin_switch(
        &mut self,
        request: smith_client::commands::PluginSwitchRequest,
        preview: String,
    ) {
        let mut dialog = ConfirmDialog::new(
            "switch plugin",
            Tone::Warning,
            preview.lines().map(str::to_owned).collect(),
            "save and apply",
            ConfirmOutcome::Action(Action::SwitchPlugin(request)),
            ConfirmOutcome::Dismiss,
        );
        dialog.warning = Some((
            "Only the user configuration changes. Higher layers may override it.".into(),
            Tone::Warning,
        ));
        dialog.cancel_label = "leave unchanged".into();
        dialog.hint = "y save and apply · n/esc leave unchanged".into();
        self.open_overlay(Overlay::Confirm(dialog));
    }

    /// Shows the MCP server invocation for a deliberate trust decision.
    pub fn confirm_mcp_trust(&mut self, server: impl Into<String>, content: impl Into<String>) {
        let server = server.into();
        let mut body = vec![
            "Trust permits Smith to launch this server and connect its declared tools.".to_owned(),
        ];
        body.extend(content.into().lines().map(str::to_owned));
        let mut dialog = ConfirmDialog::new(
            "trust this MCP server",
            Tone::Warning,
            body,
            "trust and connect",
            ConfirmOutcome::Action(Action::TrustMcpServer {
                server: server.clone(),
            }),
            ConfirmOutcome::Dismiss,
        );
        dialog.warning = Some((
            format!("Trust MCP server {server}? No action is selected by default."),
            Tone::Warning,
        ));
        dialog.cancel_label = "leave untrusted".to_owned();
        dialog.hint = "y trust and connect · n/esc leave untrusted".to_owned();
        self.open_overlay(Overlay::Confirm(dialog));
    }

    /// Shows one project skill's location and content identity, with no default
    /// action: a repository asking Smith to adopt its instructions is decided
    /// deliberately or not at all.
    pub fn confirm_skill_trust(&mut self, skill: impl Into<String>, content: impl Into<String>) {
        let skill = skill.into();
        let mut body =
            vec!["Trust permits Smith to activate this skill's project instructions.".to_owned()];
        body.extend(content.into().lines().map(str::to_owned));
        let mut dialog = ConfirmDialog::new(
            "trust this project skill",
            Tone::Warning,
            body,
            "trust and activate",
            ConfirmOutcome::Action(Action::TrustSkill {
                skill: skill.clone(),
            }),
            ConfirmOutcome::Dismiss,
        );
        dialog.warning = Some((
            format!("Trust project skill {skill}? No action is selected by default."),
            Tone::Warning,
        ));
        dialog.cancel_label = "leave withheld".to_owned();
        dialog.hint = "y trust and activate · n/esc leave withheld".to_owned();
        self.open_overlay(Overlay::Confirm(dialog));
    }

    /// Uses the shared, unselected confirmation surface for project commands.
    pub fn confirm_command_trust(&mut self, name: String, content: String, digest: String) {
        let mut body =
            vec!["Trust permits Smith to submit this project's command prompt.".to_owned()];
        body.extend(content.lines().map(str::to_owned));
        let mut dialog = ConfirmDialog::new(
            "trust this project command",
            Tone::Warning,
            body,
            "trust and admit",
            ConfirmOutcome::Action(Action::TrustCommand {
                name: name.clone(),
                digest,
            }),
            ConfirmOutcome::Dismiss,
        );
        dialog.warning = Some((
            format!("Trust project command {name}? No action is selected by default."),
            Tone::Warning,
        ));
        dialog.cancel_label = "leave withheld".to_owned();
        dialog.hint = "y trust and admit · n/esc leave withheld".to_owned();
        self.open_overlay(Overlay::Confirm(dialog));
    }

    /// Shows one extension's content identity and requested capabilities, with
    /// no default action. Trust lets its code run as a local process.
    pub fn confirm_extension_trust(&mut self, name: String, content: String, digest: String) {
        let mut body = vec![
            "Trust permits Smith to start this extension as a local process. \
             It runs with your OS permissions and is not sandboxed."
                .to_owned(),
        ];
        body.extend(content.lines().map(str::to_owned));
        let mut dialog = ConfirmDialog::new(
            "trust this extension",
            Tone::Warning,
            body,
            "trust and start",
            ConfirmOutcome::Action(Action::TrustExtension {
                name: name.clone(),
                digest,
            }),
            ConfirmOutcome::Dismiss,
        );
        dialog.warning = Some((
            format!("Trust extension {name}? No action is selected by default."),
            Tone::Warning,
        ));
        dialog.mark_wrapped = true;
        dialog.cancel_label = "leave withheld".to_owned();
        dialog.hint = "y trust and start · n/esc leave withheld".to_owned();
        self.open_overlay(Overlay::Confirm(dialog));
    }

    /// Shows review scope and provider spend before dispatch.
    pub fn confirm_review(&mut self, report: ReviewPreview) {
        let mut body: Vec<_> = format!("scope: {}\n", report.title)
            .lines()
            .map(str::to_owned)
            .collect();
        body.extend([
            "provider-backed: yes".to_owned(),
            "workspace authority: read-only".to_owned(),
            ReviewReport::AUTHORITY_MESSAGE.to_owned(),
            String::new(),
        ]);
        body.extend(patch_body(&report.patch));
        let mut dialog = ConfirmDialog::new(
            "read-only review",
            Tone::Accent,
            body,
            "start provider-backed review",
            ConfirmOutcome::Action(Action::StartReview {
                scope: report.scope,
            }),
            ConfirmOutcome::Dismiss,
        );
        dialog.hint = "y start review · n/esc cancel".to_owned();
        self.open_overlay(Overlay::Confirm(dialog));
    }

    pub(super) fn confirm_child(
        &mut self,
        title: &str,
        label: &str,
        hint: &str,
        content: String,
        action: Action,
    ) {
        let body = content.lines().map(str::to_owned).collect();
        let mut dialog = ConfirmDialog::new(
            title,
            Tone::Accent,
            body,
            label,
            ConfirmOutcome::Action(action),
            ConfirmOutcome::Dismiss,
        );
        dialog.hint = hint.to_owned();
        self.open_overlay(Overlay::Confirm(dialog));
    }
}

/// Routes a profile choice to the legacy root-mode override when the entry is
/// a transition-release adapter, and to the unified profile path otherwise.
fn profile_palette_command(id: String) -> SelectionCommand {
    match id.strip_prefix(LEGACY_AGENT_PROFILE_PREFIX) {
        Some(agent) => SelectionCommand::Agent(agent.to_owned()),
        None => SelectionCommand::Profile(id),
    }
}

/// Splits a provider-qualified model ID without assuming provider names cannot
/// themselves contain `/`. The local provider inventory is authoritative; the
/// first-slash fallback only keeps synthetic test inventories useful.
fn model_pair(providers: &[ResourceEntry], id: &str) -> Option<(String, String)> {
    if let Some(provider) = providers
        .iter()
        .filter(|entry| {
            id.strip_prefix(&entry.id)
                .is_some_and(|suffix| suffix.starts_with('/') && suffix.len() > 1)
        })
        .max_by_key(|entry| entry.id.len())
    {
        let model = id.strip_prefix(&provider.id)?.strip_prefix('/')?;
        return Some((provider.id.clone(), model.to_owned()));
    }
    let (provider, model) = id.split_once('/')?;
    (!provider.is_empty() && !model.is_empty()).then(|| (provider.to_owned(), model.to_owned()))
}

fn patch_body(patch: &[smith_client::diff_report::DiffLine]) -> Vec<String> {
    patch
        .iter()
        .flat_map(|line| line.text.lines())
        .map(str::to_owned)
        .collect()
}
