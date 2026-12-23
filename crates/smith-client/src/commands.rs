//! Smith's client-neutral command registry and argument grammar.
//!
//! Slash completion, `Ctrl+P`, `/help`, and parsing consume the same table.
//! Each parsed value carries its entry and encodes the executor in its type.

/// Feedback actions issued by local review controls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedbackAction {
    /// List reports, or inspect one by id.
    Show(Option<String>),
    /// Build the public issue preview.
    Preview(String),
    /// Dismiss one report locally.
    Dismiss(String),
    /// Open the exact prefilled URL approved in the preview.
    Open {
        /// Report to mark filed after hand-off.
        id: String,
        /// URL carried from the reviewed preview.
        url: String,
    },
}

use crate::file_commands::{CatalogEntry, CommandCatalog};
use crate::help_report::{HelpCommand, HelpKey, HelpReport};
use crate::module_commands::ModuleCommandDescriptor;
use crate::skill_commands::{SkillCommand, SkillInvocation};

/// A command routed to the executor that can handle it.
///
/// The local host accepts only [`HostCommand`], so a UI or session command
/// cannot be passed to that executor.
///
/// ```compile_fail
/// use smith_client::commands::{HostCommand, UiCommand};
/// fn dispatch_host(_: HostCommand) {}
/// dispatch_host(UiCommand::Help);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Explicit skill activation, optionally followed by a task.
    Skill(SkillInvocation),
    /// A local application transition.
    Ui(UiCommand),
    /// A command executed against the hosted runtime.
    Host(HostCommand),
    /// A resolved session or live-account control.
    Session(SessionControl),
    /// A transition requiring application confirmation.
    Confirm(ConfirmCommand),
}

/// A resolved control after resource selection and validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionControl {
    /// Rebuild or replace the session with a resolved selection.
    Reconfigure(SelectionCommand),
    /// Open the reviewed connection ceremony for a provider or backend.
    Connect(String),
    /// Remove one provider or backend authentication source.
    Disconnect(String),
    /// Switch the active provider credential to a pool position.
    Account(usize),
}

/// A resolved selection that rebuilds or replaces the hosted session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionCommand {
    /// Create a fresh session with the current selection.
    NewSession,
    /// Resume an existing session identity.
    Resume(String),
    /// Select a configured profile and clear narrower provider/model flags.
    Profile(String),
    /// Select a model, with the provider that serves it when there is one.
    Model {
        /// Serving provider, absent for an installed CLI agent: nothing is
        /// called through a provider to run its turn.
        provider: Option<String>,
        /// Model ID.
        model: String,
    },
    /// Select a deprecated legacy root mode at a safe session boundary.
    Agent(String),
    /// Select an explicit thinking state; `None` restores provider behavior.
    Think(Option<bool>),
    /// Select an advertised effort; `None` restores provider behavior.
    Effort(Option<String>),
    /// Choose the session's advisor in place of the configured one.
    Advisor(AdvisorChoice),
    /// Deny one capability pattern for the rest of this session.
    CapabilityDeny(String),
    /// Lift a denial this session added.
    CapabilityAllow(String),
    /// Select a model context window; `None` restores the model default.
    ContextWindow(Option<String>),
}

/// A session's advisor choice, already checked against the offered targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdvisorChoice {
    /// Use what configuration resolves.
    Default,
    /// Consult no advisor.
    Off,
    /// Consult this profile or `provider/model`.
    Target(String),
}

/// Typed capability listing and session-limit control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilitiesAction {
    /// List active, available, and denied capabilities.
    List,
    /// Deny a `<domain>:<name>` pattern for this session.
    Deny(String),
    /// Lift a denial this session added.
    Allow(String),
}

/// Compaction attempts and persistent defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactAction {
    /// Compact now, optionally with instructions for this attempt only.
    Run(Option<String>),
    /// Set or reset the default summary target.
    Model(Option<String>),
    /// Set or reset the default summary instructions.
    Instructions(Option<String>),
    /// Set or reset the active model's idle cutoff in milliseconds.
    Idle(Option<u64>),
}

/// A confirmed edit tied to the exact preview and user-file contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSwitchRequest {
    /// Module being switched.
    pub id: String,
    /// Requested user-file value.
    pub enabled: bool,
    /// Host-owned identity of the previewed edit.
    pub fingerprint: String,
}

/// Typed module listing and reviewed user-configuration switching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModulesAction {
    /// List every known module and its mount outcome.
    List,
    /// Preview one user-layer switch before confirmation.
    Switch {
        /// Known module id, checked by the host.
        id: String,
        /// Requested user-layer value.
        enabled: bool,
    },
}

/// A confirmed plugin edit tied to the exact preview and user-file bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSwitchRequest {
    /// Installed bundle name.
    pub name: String,
    /// Requested user-file value.
    pub enabled: bool,
    /// Host-owned identity of the previewed edit.
    pub fingerprint: String,
}

/// Typed installed-plugin listing and reviewed enablement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginsAction {
    /// List installed states and components.
    List,
    /// Preview one user-layer enablement edit.
    Switch {
        /// Installed plugin name, checked by the host.
        name: String,
        /// Requested enablement.
        enabled: bool,
    },
}

/// Typed local MCP server control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpAction {
    /// List every declared server with its state.
    List,
    /// Show the named server's resolved invocation and content identity, and
    /// ask whether it may be run.
    Trust(String),
}

/// Typed local skill-catalog control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillsAction {
    /// List every indexed skill and every file discovery refused.
    List,
    /// Show the named project skill's path and content identity, and ask
    /// whether its instructions may be activated.
    Trust(String),
}

/// Typed local file-command catalog control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandsAction {
    /// List every command and discovery problem.
    List,
    /// Review the named project command for approval.
    Trust(String),
    /// Rebuild command metadata and admission decisions from disk.
    Reload,
}

/// Typed local extension control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionsAction {
    /// List every extension with its tier, health, capabilities, and stderr tail.
    List,
    /// Review the named extension's content and requested capabilities for trust.
    Trust(String),
    /// Re-scan local extensions and rebuild the session at an idle boundary.
    Reload,
}

/// Typed local persistent-goal control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalAction {
    /// Render the current goal, if any.
    Show,
    /// Create a goal with the supplied bounded objective.
    Create(String),
    /// Replace the unfinished goal objective.
    Edit(String),
    /// Set a positive token budget or remove it with `None`.
    Budget(Option<u64>),
    /// Pause active automatic work.
    Pause,
    /// Resume eligible stopped automatic work.
    Resume,
    /// Clear the current goal without marking it complete.
    Clear,
}

/// An existing-child selection parsed by the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentAction {
    /// List retained children.
    List,
    /// Return to the root timeline.
    Parent,
    /// Inspect the next retained child.
    Next,
    /// Inspect the previous retained child.
    Previous,
    /// Inspect one exact child identity.
    Inspect(String),
}

/// A diff source parsed before host dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffScope {
    /// Inspect the newest attributable Smith turn.
    LastTurn,
    /// Inspect a Git scope or path; `None` selects all uncommitted changes.
    Git(Option<String>),
}

/// The argument shape and constructor for one routed command.
#[derive(Debug, Clone, Copy)]
pub enum ArgumentGrammar {
    /// A command with no value.
    NoValue(fn() -> Command),
    /// At most one whitespace-delimited value.
    OptionalValue(fn(Option<String>) -> Result<Command, String>),
    /// At most two words, interpreted as a subcommand and its value.
    Subcommand(fn(Option<String>, Option<String>) -> Result<Command, String>),
    /// The complete remaining text, including internal whitespace.
    WholeValue(fn(&str) -> Result<Command, String>),
}

/// One discoverable command, including its grammar and routed constructor.
#[derive(Debug, Clone, Copy)]
pub struct CommandSpec {
    /// Name without the leading slash.
    pub name: &'static str,
    /// Optional argument syntax.
    pub argument_hint: &'static str,
    /// One-line description.
    pub description: &'static str,
    /// Commands that require a safe idle boundary.
    pub requires_idle: bool,
    /// Less-frequent commands shown in the advanced help group.
    pub advanced: bool,
    /// Argument grammar that constructs the typed route.
    pub grammar: ArgumentGrammar,
    /// One valid invocation exercising this entry's grammar.
    pub usage_example: &'static str,
    /// Whether completion is a complete bare command despite optional values.
    pub complete_without_value: bool,
}

/// A routed command with the registry entry that supplied its policy.
#[derive(Debug, Clone)]
pub struct ParsedCommand {
    /// Entry used for parsing, discovery, and the idle-boundary notice.
    pub spec: &'static CommandSpec,
    /// Typed executor and arguments.
    pub command: Command,
}

impl ParsedCommand {
    /// Whether this invocation must wait for a safe idle boundary.
    ///
    /// Most entries decide once for every form. Selecting a context window
    /// and reloading extensions rebuild the session, while the same entries'
    /// listings stay available during a turn.
    pub fn requires_idle(&self) -> bool {
        self.spec.requires_idle
            || matches!(
                self.command,
                Command::Ui(UiCommand::Context(_))
                    | Command::Host(HostCommand::Extensions(ExtensionsAction::Reload))
            )
    }

    /// The invocation an idle-boundary refusal names, without the slash.
    pub fn idle_label(&self) -> &'static str {
        match self.command {
            Command::Host(HostCommand::Extensions(ExtensionsAction::Reload)) => "extensions reload",
            _ => self.spec.name,
        }
    }
}

/// A built-in or resolved file command shown by shared discovery surfaces.
#[derive(Debug, Clone, Copy)]
pub enum MenuRow<'a> {
    /// A compiled command, always authoritative for its name.
    BuiltIn(&'static CommandSpec),
    /// A file winner, including a withheld project command without a fallback.
    File(&'a CatalogEntry),
    /// Effective skill descriptor, with its source and availability.
    Skill(&'a SkillCommand),
    /// A mounted module's executable command under its qualified name.
    Module(&'a ModuleCommandDescriptor),
}

impl MenuRow<'_> {
    /// Name without the slash.
    pub fn name(&self) -> &str {
        match self {
            Self::BuiltIn(spec) => spec.name,
            Self::File(entry) => &entry.command.name,
            Self::Skill(skill) => &skill.alias,
            Self::Module(command) => &command.qualified_name,
        }
    }

    /// The bounded description supplied by the command's source.
    pub fn description(&self) -> &str {
        match self {
            Self::BuiltIn(spec) => spec.description,
            Self::File(entry) => &entry.command.description,
            Self::Skill(skill) => &skill.description,
            Self::Module(command) => command.summary(),
        }
    }

    /// Argument syntax, when the source declares it.
    pub fn argument_hint(&self) -> Option<&str> {
        match self {
            Self::BuiltIn(spec) => (!spec.argument_hint.is_empty()).then_some(spec.argument_hint),
            Self::File(entry) => entry.command.argument_hint.as_deref(),
            Self::Skill(_) => Some("[task]"),
            Self::Module(_) => None,
        }
    }

    /// File source layer; built-ins have no layer label.
    pub fn layer_label(&self) -> Option<&str> {
        match self {
            Self::BuiltIn(_) => None,
            Self::Skill(skill) => Some(&skill.source),
            Self::Module(_) => Some(MODULE_COMMAND_LAYER),
            Self::File(entry) => Some(
                entry
                    .command
                    .plugin_name()
                    .unwrap_or(entry.command.layer.label()),
            ),
        }
    }
}

/// Source label shown beside executable module commands.
pub const MODULE_COMMAND_LAYER: &str = "extension";

/// Parsed routing data, before any file command is prepared or submitted.
#[derive(Debug, Clone)]
pub enum ParsedInput {
    /// A resolved skill name and its unmodified remaining task text.
    Skill(SkillInvocation),
    /// A registry command with its existing typed grammar.
    BuiltIn(ParsedCommand),
    /// A file command's name and unmodified remaining argument text.
    File {
        /// Name without the slash.
        name: String,
        /// Raw arguments after removing the separating whitespace run.
        arguments: String,
    },
    /// A mounted module's executable command, always
    /// [`HostCommand::ModuleCommand`], routed unchanged to the local host.
    Module(HostCommand),
}

// Collect route variants and entries in one declaration. A new host command
// needs one entry below and one exhaustive handler arm, with no separate enum
// or name-to-parser list to update. Entries retain their discovery order.
macro_rules! command_registry {
    (@collect [$($ui:tt)*] [$($host:tt)*] [$($confirm:tt)*] [$($spec:expr,)*];) => {
        /// Commands handled by the application reducer.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum UiCommand { $($ui)* }
        /// Commands accepted by the local host executor.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum HostCommand { $($host)* }
        /// Commands for which the application opens a confirmation.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum ConfirmCommand { $($confirm)* }
        /// The complete implemented command set in discovery order.
        pub static COMMANDS: &[CommandSpec] = &[$($spec,)*];
    };
    (@collect [$($ui:tt)*] [$($host:tt)*] [$($confirm:tt)*] [$($spec:expr,)*];
        $(#[$doc:meta])* Ui $variant:ident $(($value:ty))? => $entry:expr, $($rest:tt)*) => {
        command_registry!(@collect
            [$($ui)* $(#[$doc])* $variant $(($value))?,]
            [$($host)*] [$($confirm)*] [$($spec,)* $entry,]; $($rest)*);
    };
    (@collect [$($ui:tt)*] [$($host:tt)*] [$($confirm:tt)*] [$($spec:expr,)*];
        $(#[$doc:meta])* Host $variant:ident $(($value:ty))? => $entry:expr, $($rest:tt)*) => {
        command_registry!(@collect
            [$($ui)*] [$($host)* $(#[$doc])* $variant $(($value))?,]
            [$($confirm)*] [$($spec,)* $entry,]; $($rest)*);
    };
    (@collect [$($ui:tt)*] [$($host:tt)*] [$($confirm:tt)*] [$($spec:expr,)*];
        $(#[$doc:meta])* Confirm $variant:ident $(($value:ty))? => $entry:expr, $($rest:tt)*) => {
        command_registry!(@collect
            [$($ui)*] [$($host)*] [$($confirm)* $(#[$doc])* $variant $(($value))?,]
            [$($spec,)* $entry,]; $($rest)*);
    };
    (@collect [$($ui:tt)*] [$($host:tt)*] [$($confirm:tt)*] [$($spec:expr,)*];
        Session => $entry:expr, $($rest:tt)*) => {
        command_registry!(@collect
            [$($ui)*] [$($host)*] [$($confirm)*] [$($spec,)* $entry,]; $($rest)*);
    };
    // /context and /agent have argument-dependent routes. Their additional
    // typed variants belong to those same entries, without advertising a row.
    (@collect [$($ui:tt)*] [$($host:tt)*] [$($confirm:tt)*] [$($spec:expr,)*];
        $(#[$doc:meta])* Host $variant:ident; $($rest:tt)*) => {
        command_registry!(@collect
            [$($ui)*] [$($host)* $(#[$doc])* $variant,]
            [$($confirm)*] [$($spec,)*]; $($rest)*);
    };
    // Executable module commands are registered at runtime, so their route
    // has a variant but no compiled entry.
    (@collect [$($ui:tt)*] [$($host:tt)*] [$($confirm:tt)*] [$($spec:expr,)*];
        $(#[$doc:meta])* Host $variant:ident { $($fields:tt)* }; $($rest:tt)*) => {
        command_registry!(@collect
            [$($ui)*] [$($host)* $(#[$doc])* $variant { $($fields)* },]
            [$($confirm)*] [$($spec,)*]; $($rest)*);
    };
    (@collect [$($ui:tt)*] [$($host:tt)*] [$($confirm:tt)*] [$($spec:expr,)*];
        $(#[$doc:meta])* Confirm $variant:ident($value:ty); $($rest:tt)*) => {
        command_registry!(@collect
            [$($ui)*] [$($host)*] [$($confirm)* $(#[$doc])* $variant($value),]
            [$($spec,)*]; $($rest)*);
    };
    ($($entries:tt)*) => { command_registry!(@collect [] [] [] []; $($entries)*); };
}

command_registry! {
    /// List available commands.
    Ui Help => CommandSpec {
        name: "help",
        argument_hint: "",
        description: "List commands and keys",
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::NoValue(|| Command::Ui(UiCommand::Help)),
        usage_example: "/help",
        complete_without_value: true,
    },
    /// Inspect or control a persistent multi-turn goal.
    Host Goal(GoalAction) => CommandSpec {
        name: "goal",
        argument_hint: "[OBJECTIVE|edit …|budget N|pause|resume|clear]",
        description: "Inspect or control a multi-turn goal",
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::WholeValue(parse_goal),
        usage_example: "/goal ship the persistent goal system",
        complete_without_value: false,
    },
    /// Show context usage or select a named window.
    Ui Context(String) => CommandSpec {
        name: "context",
        argument_hint: "[NAME|default]",
        description: "Show context usage or choose a window",
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::OptionalValue(parse_context),
        usage_example: "/context 272k",
        complete_without_value: false,
    },
    /// Show session, usage, and workspace status.
    Host Status => CommandSpec {
        name: "status",
        argument_hint: "[--verbose]",
        description: "Show session, usage, and workspace status",
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::OptionalValue(parse_status),
        usage_example: "/status --verbose",
        complete_without_value: true,
    },
    /// Switch model.
    Ui Model(Option<String>) => CommandSpec {
        name: "model",
        argument_hint: "[PROVIDER/MODEL]",
        description: "Switch model",
        requires_idle: true,
        advanced: false,
        grammar: ArgumentGrammar::OptionalValue(|value| Ok(Command::Ui(UiCommand::Model(value)))),
        usage_example: "/model zai",
        complete_without_value: false,
    },
    /// Visualize the latest model-facing context plan.
    Host Context;
    /// Summarize older conversation history at an idle boundary.
    Host Compact(CompactAction) => CommandSpec {
        name: "compact",
        argument_hint: "[instructions|model …|instructions …|idle …]",
        description: "Summarize older conversation history",
        requires_idle: true,
        advanced: false,
        grammar: ArgumentGrammar::WholeValue(parse_compact),
        usage_example: "/compact",
        complete_without_value: true,
    },
    /// Toggle bounded live tool detail.
    Ui Details => CommandSpec {
        name: "details",
        argument_hint: "",
        description: "Toggle bounded live tool detail",
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::NoValue(|| Command::Ui(UiCommand::Details)),
        usage_example: "/details",
        complete_without_value: true,
    },
    /// Show local turn, child, and recovery history.
    Host Timeline => CommandSpec {
        name: "timeline",
        argument_hint: "",
        description: "Show local turn, child, and recovery history",
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::NoValue(|| Command::Host(HostCommand::Timeline)),
        usage_example: "/timeline",
        complete_without_value: true,
    },
    Session => CommandSpec {
        name: "new",
        argument_hint: "",
        description: "Start a fresh session",
        requires_idle: true,
        advanced: false,
        grammar: ArgumentGrammar::NoValue(|| Command::Session(SessionControl::Reconfigure(SelectionCommand::NewSession))),
        usage_example: "/new",
        complete_without_value: true,
    },
    /// Resume a saved session.
    Ui Resume(Option<String>) => CommandSpec {
        name: "resume",
        argument_hint: "[ID]",
        description: "Resume a saved session",
        requires_idle: true,
        advanced: false,
        grammar: ArgumentGrammar::OptionalValue(|value| Ok(Command::Ui(UiCommand::Resume(value)))),
        usage_example: "/resume session-7",
        complete_without_value: false,
    },
    /// Connect or reconnect a provider.
    Ui Connect(Option<String>) => CommandSpec {
        name: "connect",
        argument_hint: "[PROVIDER]",
        description: "Connect or reconnect a provider",
        requires_idle: true,
        advanced: false,
        grammar: ArgumentGrammar::OptionalValue(|value| Ok(Command::Ui(UiCommand::Connect(value)))),
        usage_example: "/connect openrouter",
        complete_without_value: false,
    },
    /// Disconnect a provider.
    Ui Disconnect(Option<String>) => CommandSpec {
        name: "disconnect",
        argument_hint: "[PROVIDER]",
        description: "Disconnect a provider",
        requires_idle: true,
        advanced: false,
        grammar: ArgumentGrammar::OptionalValue(|value| Ok(Command::Ui(UiCommand::Disconnect(value)))),
        usage_example: "/disconnect openrouter",
        complete_without_value: false,
    },
    /// Set thinking for the next turn.
    Ui Think(Option<String>) => CommandSpec {
        name: "think",
        argument_hint: "[on|off|default]",
        description: "Set thinking for the next turn",
        requires_idle: true,
        advanced: false,
        grammar: ArgumentGrammar::OptionalValue(|value| Ok(Command::Ui(UiCommand::Think(value)))),
        usage_example: "/think off",
        complete_without_value: false,
    },
    /// Set reasoning effort for the next turn.
    Ui Effort(Option<String>) => CommandSpec {
        name: "effort",
        argument_hint: "[LEVEL|default]",
        description: "Set reasoning effort for the next turn",
        requires_idle: true,
        advanced: false,
        grammar: ArgumentGrammar::OptionalValue(|value| Ok(Command::Ui(UiCommand::Effort(value)))),
        usage_example: "/effort high",
        complete_without_value: false,
    },
    /// Turn the advisor on or off, or choose who advises.
    Ui Advisor(Option<String>) => CommandSpec {
        name: "advisor",
        argument_hint: "[on|off|default|TARGET]",
        description: "Turn the advisor on or off, or choose it",
        requires_idle: true,
        advanced: false,
        grammar: ArgumentGrammar::OptionalValue(|value| Ok(Command::Ui(UiCommand::Advisor(value)))),
        usage_example: "/advisor off",
        complete_without_value: false,
    },
    /// Show provider accounts and their usage.
    Ui Account(Option<String>) => CommandSpec {
        name: "account",
        argument_hint: "[N]",
        description: "Show provider accounts and their usage",
        requires_idle: true,
        advanced: false,
        grammar: ArgumentGrammar::OptionalValue(|value| Ok(Command::Ui(UiCommand::Account(value)))),
        usage_example: "/account 2",
        complete_without_value: false,
    },
    /// List, inspect, or resume an existing agent.
    Host Agent(AgentAction) => CommandSpec {
        name: "agent",
        argument_hint: "[ID|resume ID]",
        description: "List, inspect, or resume an existing agent",
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::Subcommand(parse_agent),
        usage_example: "/agent child-7",
        complete_without_value: false,
    },
    /// Explicitly continue one interrupted child's exact checkpoint.
    Confirm AgentResume(String);
    /// Show MCP servers, or trust one so it may run.
    Host Mcp(McpAction) => CommandSpec {
        name: "mcp",
        argument_hint: "[trust NAME]",
        description: "Show MCP servers, or trust one so it may run",
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::Subcommand(parse_mcp),
        usage_example: "/mcp trust github",
        complete_without_value: false,
    },
    /// List native modules or review a user-layer switch.
    Host Modules(ModulesAction) => CommandSpec {
        name: "modules",
        argument_hint: "[ID on|off]",
        description: "List modules or turn one on or off",
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::Subcommand(parse_modules),
        usage_example: "/modules image-generation off",
        complete_without_value: true,
    },
    /// List installed bundles or review their enablement.
    Host Plugins(PluginsAction) => CommandSpec {
        name: "plugins",
        argument_hint: "[NAME on|off]",
        description: "List plugin bundles or turn one on or off",
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::Subcommand(parse_plugins),
        usage_example: "/plugins deploy-tools off",
        complete_without_value: true,
    },
    /// Show what the session can use, or narrow it for this session.
    Host Capabilities(CapabilitiesAction) => CommandSpec {
        name: "capabilities",
        argument_hint: "[deny ID|allow ID]",
        description: "Show capabilities, or deny one for this session",
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::Subcommand(parse_capabilities),
        usage_example: "/capabilities deny tool:shell",
        complete_without_value: true,
    },
    /// Show indexed skills, or trust one this project ships.
    Host Skills(SkillsAction) => CommandSpec {
        name: "skills",
        argument_hint: "[trust NAME|use NAME [task]]",
        description: "List skills, activate one, or review project skill trust",
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::WholeValue(parse_skills),
        usage_example: "/skills trust deploy",
        complete_without_value: false,
    },
    /// Show file commands, trust one this project ships, or reload the catalog.
    Host Commands(CommandsAction) => CommandSpec {
        name: "commands",
        argument_hint: "[trust NAME|reload]",
        description: "Show file commands, trust one, or reload the catalog",
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::Subcommand(parse_commands),
        usage_example: "/commands trust deploy",
        complete_without_value: false,
    },
    /// List extensions, trust a project extension, or reload local extensions.
    Host Extensions(ExtensionsAction) => CommandSpec {
        name: "extensions",
        argument_hint: "[trust NAME|reload]",
        description: "List extensions, trust one, or reload them",
        // Listing and trust review work during a turn; reload alone waits for
        // an idle boundary, see `ParsedCommand::requires_idle`.
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::Subcommand(parse_extensions),
        usage_example: "/extensions trust review-mode",
        complete_without_value: true,
    },
    /// Run a mounted module's executable command.
    Host ModuleCommand {
        /// `<module>:<command>`, without the slash.
        qualified_name: String,
        /// Raw arguments after the separating whitespace.
        args: String,
    };
    /// Inspect workspace changes.
    Host Diff(DiffScope) => CommandSpec {
        name: "diff",
        argument_hint: "[SCOPE]",
        description: "Inspect workspace changes",
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::OptionalValue(parse_diff),
        usage_example: "/diff staged",
        complete_without_value: false,
    },
    /// Run a read-only change review.
    Host Review(Option<String>) => CommandSpec {
        name: "review",
        argument_hint: "[SCOPE]",
        description: "Run a read-only change review",
        requires_idle: true,
        advanced: false,
        grammar: ArgumentGrammar::OptionalValue(|value| Ok(Command::Host(HostCommand::Review(value)))),
        usage_example: "/review all",
        complete_without_value: false,
    },
    /// Undo the last attributable turn.
    Host Undo => CommandSpec {
        name: "undo",
        argument_hint: "",
        description: "Undo the last attributable turn",
        requires_idle: true,
        advanced: false,
        grammar: ArgumentGrammar::NoValue(|| Command::Host(HostCommand::Undo)),
        usage_example: "/undo",
        complete_without_value: true,
    },
    /// Reapply the newest exact undone turn.
    Host Redo => CommandSpec {
        name: "redo",
        argument_hint: "",
        description: "Reapply the newest exact undone turn",
        requires_idle: true,
        advanced: false,
        grammar: ArgumentGrammar::NoValue(|| Command::Host(HostCommand::Redo)),
        usage_example: "/redo",
        complete_without_value: true,
    },
    /// Selectively revert a file or hunk.
    Host Revert(Option<String>) => CommandSpec {
        name: "revert",
        argument_hint: "[FILE]",
        description: "Selectively revert a file or hunk",
        requires_idle: true,
        advanced: false,
        grammar: ArgumentGrammar::OptionalValue(|value| Ok(Command::Host(HostCommand::Revert(value)))),
        usage_example: "/revert tracked.txt",
        complete_without_value: false,
    },
    /// Review locally queued harness feedback.
    Host Feedback(FeedbackAction) => CommandSpec {
        name: "feedback",
        argument_hint: "[ID]",
        description: "Review local harness feedback",
        requires_idle: false,
        advanced: false,
        grammar: ArgumentGrammar::OptionalValue(|value| Ok(Command::Host(HostCommand::Feedback(FeedbackAction::Show(value))))),
        usage_example: "/feedback",
        complete_without_value: true,
    },
    /// Show detailed cache and recovery diagnostics.
    Host Diagnostics => CommandSpec {
        name: "diagnostics",
        argument_hint: "",
        description: "Show detailed cache and recovery diagnostics",
        requires_idle: false,
        advanced: true,
        grammar: ArgumentGrammar::NoValue(|| Command::Host(HostCommand::Diagnostics)),
        usage_example: "/diagnostics",
        complete_without_value: true,
    },
    /// Switch configured profile.
    Ui Profile(Option<String>) => CommandSpec {
        name: "profile",
        argument_hint: "[NAME]",
        description: "Switch configured profile",
        requires_idle: true,
        advanced: true,
        grammar: ArgumentGrammar::OptionalValue(|value| Ok(Command::Ui(UiCommand::Profile(value)))),
        usage_example: "/profile work",
        complete_without_value: false,
    },
    /// Switch provider.
    Ui Provider(Option<String>) => CommandSpec {
        name: "provider",
        argument_hint: "[NAME]",
        description: "Switch provider",
        requires_idle: true,
        advanced: true,
        grammar: ArgumentGrammar::OptionalValue(|value| Ok(Command::Ui(UiCommand::Provider(value)))),
        usage_example: "/provider local",
        complete_without_value: false,
    },
    /// Exit Smith.
    Ui Quit => CommandSpec {
        name: "quit",
        argument_hint: "",
        description: "Exit Smith",
        requires_idle: false,
        advanced: true,
        grammar: ArgumentGrammar::NoValue(|| Command::Ui(UiCommand::Quit)),
        usage_example: "/quit",
        complete_without_value: true,
    },
}

/// Registry entries matching a composer draft or palette query.
pub fn matches(input: &str) -> Vec<&'static CommandSpec> {
    let query = input.trim().trim_start_matches('/');
    let name = query.split_whitespace().next().unwrap_or_default();
    let name_matches = COMMANDS
        .iter()
        .filter(|command| command.name.starts_with(name))
        .collect::<Vec<_>>();
    if !name_matches.is_empty() || name.is_empty() {
        return name_matches;
    }

    // A command's description is part of its discoverable surface. Keep name
    // prefixes authoritative so `/mod` never turns into a description search,
    // then let intent words such as `switch` find the same registered rows.
    let query = query.to_ascii_lowercase();
    COMMANDS
        .iter()
        .filter(|command| command.description.to_ascii_lowercase().contains(&query))
        .collect()
}

/// Whether the first token names a registered command exactly.
///
/// The palette uses this distinction to decide whether Enter should preserve
/// parser errors for an explicitly named command or activate its highlighted
/// completion for a partial/intent query.
pub fn has_exact_name(input: &str) -> bool {
    let query = input.trim().trim_start_matches('/');
    let Some(name) = query.split_whitespace().next() else {
        return false;
    };
    COMMANDS.iter().any(|command| command.name == name)
}

/// Matches built-ins first, then resolved files, with the shared prefix rule.
pub fn matches_with<'a>(input: &str, catalog: &'a CommandCatalog) -> Vec<MenuRow<'a>> {
    matches_in(input, catalog, &[])
}

/// Executable module commands that keep their name in this registry.
///
/// Built-ins, file commands (including withheld project winners and plugin
/// namespaces), and skill shortcuts keep their names, so a module command is
/// offered only when no other source claims it. The first descriptor of a
/// name wins and unqualified names are never offered.
fn effective_module_commands<'a>(
    catalog: &'a CommandCatalog,
    module_commands: &'a [ModuleCommandDescriptor],
) -> impl Iterator<Item = &'a ModuleCommandDescriptor> {
    let mut seen = std::collections::BTreeSet::new();
    module_commands.iter().filter(move |command| {
        let name = command.qualified_name.as_str();
        command.is_qualified()
            && !crate::file_commands::is_reserved_name(name)
            && !catalog.recognizes(name)
            && !catalog.skills().iter().any(|skill| skill.alias == name)
            && seen.insert(name)
    })
}

fn module_command_named<'a>(
    name: &str,
    catalog: &'a CommandCatalog,
    module_commands: &'a [ModuleCommandDescriptor],
) -> Option<&'a ModuleCommandDescriptor> {
    effective_module_commands(catalog, module_commands)
        .find(|command| command.qualified_name == name)
}

/// Matches built-ins, resolved files, executable module commands, and skill
/// shortcuts, with the shared prefix rule and description fallback.
pub fn matches_in<'a>(
    input: &str,
    catalog: &'a CommandCatalog,
    module_commands: &'a [ModuleCommandDescriptor],
) -> Vec<MenuRow<'a>> {
    let query = input.trim().trim_start_matches('/');
    let name = query.split_whitespace().next().unwrap_or_default();
    let rows = COMMANDS
        .iter()
        .map(MenuRow::BuiltIn)
        .chain(
            catalog
                .entries()
                .iter()
                .filter(|entry| {
                    !crate::file_commands::is_reserved_name(&entry.command.name)
                        && catalog
                            .resolve(&entry.command.name)
                            .is_some_and(|winner| std::ptr::eq(winner, *entry))
                })
                .map(MenuRow::File),
        )
        .chain(effective_module_commands(catalog, module_commands).map(MenuRow::Module))
        .chain(catalog.skills().iter().map(MenuRow::Skill))
        .collect::<Vec<_>>();
    let name_matches = rows
        .iter()
        .copied()
        .filter(|row| row.name().starts_with(name))
        .collect::<Vec<_>>();
    if !name_matches.is_empty() || name.is_empty() {
        return name_matches;
    }
    let query = query.to_ascii_lowercase();
    rows.into_iter()
        .filter(|row| row.description().to_ascii_lowercase().contains(&query))
        .collect()
}

/// Whether the first token exactly names a built-in or resolved file command.
pub fn has_exact_name_with(input: &str, catalog: &CommandCatalog) -> bool {
    has_exact_name_in(input, catalog, &[])
}

/// Whether the first token exactly names any command [`matches_in`] offers.
pub fn has_exact_name_in(
    input: &str,
    catalog: &CommandCatalog,
    module_commands: &[ModuleCommandDescriptor],
) -> bool {
    if has_exact_name(input) {
        return true;
    }
    let query = input.trim().trim_start_matches('/');
    query.split_whitespace().next().is_some_and(|name| {
        catalog.recognizes(name)
            || catalog.skills().iter().any(|skill| skill.alias == name)
            || module_command_named(name, catalog, module_commands).is_some()
    })
}

/// Parses built-ins first; file arguments retain internal and trailing whitespace.
///
/// # Errors
///
/// Preserves built-in grammar errors and the existing unknown-command diagnostic.
pub fn parse_with(input: &str, catalog: &CommandCatalog) -> Result<ParsedInput, String> {
    parse_in(input, catalog, &[])
}

/// Parses built-ins, then file commands, skill shortcuts, and finally
/// executable module commands, so a module never takes another source's name.
///
/// Module and file arguments retain internal and trailing whitespace.
///
/// # Errors
///
/// Preserves built-in grammar errors and the existing unknown-command diagnostic.
pub fn parse_in(
    input: &str,
    catalog: &CommandCatalog,
    module_commands: &[ModuleCommandDescriptor],
) -> Result<ParsedInput, String> {
    if has_exact_name(input) {
        let text = input.trim_start().trim_start_matches('/');
        if let Some(rest) = text.strip_prefix("skills")
            && rest.starts_with(char::is_whitespace)
            && let Some(rest) = rest.trim_start().strip_prefix("use")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            return parse_skill_invocation(rest).map(ParsedInput::Skill);
        }
        return parse(input).map(ParsedInput::BuiltIn);
    }
    let text = input.trim_start().trim_start_matches('/').trim_start();
    let Some(name) = text.split_whitespace().next() else {
        return parse(input).map(ParsedInput::BuiltIn);
    };
    let arguments = text.strip_prefix(name).unwrap_or_default().trim_start();
    if !catalog.recognizes(name) {
        if catalog.skills().iter().any(|skill| skill.alias == name) {
            return parse_skill_invocation(text).map(ParsedInput::Skill);
        }
        if let Some(command) = module_command_named(name, catalog, module_commands) {
            return Ok(ParsedInput::Module(HostCommand::ModuleCommand {
                qualified_name: command.qualified_name.clone(),
                args: arguments.to_owned(),
            }));
        }
        return parse(input).map(ParsedInput::BuiltIn);
    }
    Ok(ParsedInput::File {
        name: name.to_owned(),
        arguments: arguments.to_owned(),
    })
}

/// Completes the selected command without executing it.
pub fn completion(command: &CommandSpec) -> String {
    // /status is complete by itself; its diagnostic flag is optional.
    if command.complete_without_value {
        format!("/{}", command.name)
    } else {
        format!("/{} ", command.name)
    }
}

/// Completes a shared menu row without executing it.
pub fn completion_with(command: MenuRow<'_>) -> String {
    match command {
        MenuRow::BuiltIn(spec) => completion(spec),
        MenuRow::File(entry) => format!("/{} ", entry.command.name),
        MenuRow::Skill(skill) => format!("/{} ", skill.alias),
        MenuRow::Module(command) => format!("/{} ", command.qualified_name),
    }
}

/// Parses one command using the same entry shown by discovery and help.
pub fn parse(input: &str) -> Result<ParsedCommand, String> {
    let trimmed = input.trim().trim_start_matches('/');
    let Some(name) = trimmed.split_whitespace().next() else {
        return Err("select or enter a command".to_owned());
    };
    let Some(spec) = COMMANDS.iter().find(|command| command.name == name) else {
        return Err(format!("unknown command `/{name}` — type /help"));
    };
    let argument = trimmed.strip_prefix(name).unwrap_or_default().trim();
    let command = match spec.grammar {
        ArgumentGrammar::WholeValue(parse) => parse(argument)?,
        grammar => {
            let mut words = argument.split_whitespace();
            let first = words.next().map(str::to_owned);
            let second = words.next().map(str::to_owned);
            if words.next().is_some() {
                return Err(format!("`/{name}` accepts at most one value"));
            }
            match grammar {
                ArgumentGrammar::NoValue(command) => {
                    if first.is_some() {
                        return Err(format!("`/{name}` takes no value"));
                    }
                    command()
                }
                ArgumentGrammar::OptionalValue(parse) => {
                    if second.is_some() {
                        return Err(format!("`/{name}` accepts at most one value"));
                    }
                    parse(first)?
                }
                ArgumentGrammar::Subcommand(parse) => parse(first, second)?,
                ArgumentGrammar::WholeValue(parse) => parse(argument)?,
            }
        }
    };
    Ok(ParsedCommand { spec, command })
}

fn parse_status(argument: Option<String>) -> Result<Command, String> {
    match argument.as_deref() {
        None => Ok(Command::Host(HostCommand::Status)),
        Some("--verbose") => Ok(Command::Host(HostCommand::Diagnostics)),
        _ => Err("use `/status` or `/status --verbose`".to_owned()),
    }
}

fn parse_context(argument: Option<String>) -> Result<Command, String> {
    Ok(match argument {
        None => Command::Host(HostCommand::Context),
        Some(value) => Command::Ui(UiCommand::Context(value)),
    })
}

fn parse_compact(argument: &str) -> Result<Command, String> {
    if argument.trim().is_empty() {
        return Ok(Command::Host(HostCommand::Compact(CompactAction::Run(
            None,
        ))));
    }
    let argument = argument.trim();
    let (verb, value) = argument
        .split_once(char::is_whitespace)
        .map_or((argument, ""), |(verb, value)| (verb, value.trim()));
    let reset = value == "default";
    let action = match verb {
        "model" | "instructions" | "idle" if value.is_empty() => {
            return Err(format!("/compact {verb} requires a value or default"));
        }
        "model" => {
            if !reset
                && (value.chars().any(char::is_whitespace)
                    || smith_config::resolve::AdvisorTarget::parse(value).is_none())
            {
                return Err(
                    "/compact model requires a profile, provider/model, or default".to_owned(),
                );
            }
            CompactAction::Model((!reset).then(|| value.to_owned()))
        }
        "instructions" => CompactAction::Instructions((!reset).then(|| value.to_owned())),
        "idle" => {
            let duration = if reset {
                None
            } else {
                let (number, multiplier) = if let Some(number) = value.strip_suffix("ms") {
                    (number, 1u64)
                } else if let Some(number) = value.strip_suffix('s') {
                    (number, 1_000)
                } else if let Some(number) = value.strip_suffix('m') {
                    (number, 60_000)
                } else if let Some(number) = value.strip_suffix('h') {
                    (number, 3_600_000)
                } else {
                    return Err("use an idle duration such as 30s, 15m, 1h, or default".to_owned());
                };
                let milliseconds = number
                    .parse::<u64>()
                    .ok()
                    .and_then(|value| value.checked_mul(multiplier))
                    .filter(|value| (1_000..=86_400_000).contains(value))
                    .ok_or_else(|| "idle duration must be between 1s and 24h".to_owned())?;
                Some(milliseconds)
            };
            CompactAction::Idle(duration)
        }
        _ => CompactAction::Run(Some(argument.to_owned())),
    };
    if matches!(&action, CompactAction::Run(Some(text)) | CompactAction::Instructions(Some(text)) if text.chars().count() > 8_000)
    {
        return Err("compaction instructions must contain at most 8000 characters".to_owned());
    }
    Ok(Command::Host(HostCommand::Compact(action)))
}

fn parse_diff(argument: Option<String>) -> Result<Command, String> {
    let scope = match argument.as_deref() {
        Some("last-turn") => DiffScope::LastTurn,
        _ => DiffScope::Git(argument),
    };
    Ok(Command::Host(HostCommand::Diff(scope)))
}

fn parse_agent(argument: Option<String>, second: Option<String>) -> Result<Command, String> {
    if argument.as_deref() == Some("resume") {
        let child = second.ok_or_else(|| "`/agent resume` requires a child ID".to_owned())?;
        return Ok(Command::Confirm(ConfirmCommand::AgentResume(child)));
    }
    if second.is_some() {
        return Err("`/agent` accepts at most one value".to_owned());
    }
    let action = match argument {
        None => AgentAction::List,
        Some(value) => match value.as_str() {
            "parent" => AgentAction::Parent,
            "next" => AgentAction::Next,
            "previous" => AgentAction::Previous,
            _ => AgentAction::Inspect(value),
        },
    };
    Ok(Command::Host(HostCommand::Agent(action)))
}

fn parse_modules(argument: Option<String>, second: Option<String>) -> Result<Command, String> {
    let action = match (argument, second.as_deref()) {
        (None, None) => ModulesAction::List,
        (Some(id), Some("on" | "off")) => ModulesAction::Switch {
            id,
            enabled: second.as_deref() == Some("on"),
        },
        _ => return Err("usage: /modules [ID on|off]".into()),
    };
    Ok(Command::Host(HostCommand::Modules(action)))
}

fn parse_plugins(argument: Option<String>, second: Option<String>) -> Result<Command, String> {
    let action = match (argument, second.as_deref()) {
        (None, None) => PluginsAction::List,
        (Some(name), Some("on" | "off")) => PluginsAction::Switch {
            name,
            enabled: second.as_deref() == Some("on"),
        },
        _ => return Err("usage: /plugins [NAME on|off]".into()),
    };
    Ok(Command::Host(HostCommand::Plugins(action)))
}

fn parse_mcp(argument: Option<String>, second: Option<String>) -> Result<Command, String> {
    match (argument.as_deref(), second) {
        (None, _) => Ok(Command::Host(HostCommand::Mcp(McpAction::List))),
        (Some("trust"), Some(server)) => {
            Ok(Command::Host(HostCommand::Mcp(McpAction::Trust(server))))
        }
        (Some("trust"), None) => {
            Err("`/mcp trust` requires a server name — run `/mcp` to list them".to_owned())
        }
        (Some(other), _) => Err(format!(
            "`/mcp` takes no value, or `trust NAME`; `{other}` is neither"
        )),
    }
}

fn parse_capabilities(argument: Option<String>, second: Option<String>) -> Result<Command, String> {
    let action = match (argument.as_deref(), second) {
        (None, _) => CapabilitiesAction::List,
        (Some(verb @ ("deny" | "allow")), Some(pattern)) => {
            smith_config::resolve::validate_capability_pattern(&pattern)?;
            if verb == "deny" {
                CapabilitiesAction::Deny(pattern)
            } else {
                CapabilitiesAction::Allow(pattern)
            }
        }
        (Some(verb @ ("deny" | "allow")), None) => {
            return Err(format!(
                "`/capabilities {verb}` requires an id such as `tool:shell` — run \
                 `/capabilities` to list them"
            ));
        }
        (Some(other), _) => {
            return Err(format!(
                "`/capabilities` takes no value, `deny ID`, or `allow ID`; `{other}` is none of those"
            ));
        }
    };
    Ok(Command::Host(HostCommand::Capabilities(action)))
}

fn parse_skill_invocation(value: &str) -> Result<SkillInvocation, String> {
    let value = value.trim_start();
    let name = value.split_whitespace().next().ok_or_else(|| {
        "`/skills use` requires a skill name; run `/skills` to list them".to_owned()
    })?;
    Ok(SkillInvocation {
        name: name.to_owned(),
        arguments: value[name.len()..].trim_start().to_owned(),
    })
}

fn parse_skills(value: &str) -> Result<Command, String> {
    let mut words = value.split_whitespace();
    match (words.next(), words.next()) {
        (None, _) => Ok(Command::Host(HostCommand::Skills(SkillsAction::List))),
        (Some("use"), _) => {
            parse_skill_invocation(value.trim_start_matches("use")).map(Command::Skill)
        }
        (Some("trust"), Some(skill)) if words.next().is_none() => Ok(Command::Host(
            HostCommand::Skills(SkillsAction::Trust(skill.to_owned())),
        )),
        (Some("trust"), None) => {
            Err("`/skills trust` requires a skill name — run `/skills` to list them".to_owned())
        }
        (Some(other), _) => Err(format!(
            "`/skills` takes no value, `trust NAME`, or `use NAME [task]`; `{other}` is not a valid invocation"
        )),
    }
}

fn parse_commands(argument: Option<String>, second: Option<String>) -> Result<Command, String> {
    let action = match (argument.as_deref(), second) {
        (None, _) => CommandsAction::List,
        (Some("trust"), Some(name)) => CommandsAction::Trust(name),
        (Some("reload"), None) => CommandsAction::Reload,
        (Some("trust"), None) => {
            return Err(
                "`/commands trust` requires a command name — run `/commands` to list them"
                    .to_owned(),
            );
        }
        (Some("reload"), Some(_)) => return Err("`/commands reload` takes no value".to_owned()),
        (Some(other), _) => {
            return Err(format!(
                "`/commands` takes no value, `trust NAME`, or `reload`; `{other}` is none of those"
            ));
        }
    };
    Ok(Command::Host(HostCommand::Commands(action)))
}

fn parse_extensions(argument: Option<String>, second: Option<String>) -> Result<Command, String> {
    let action = match (argument.as_deref(), second) {
        (None, _) => ExtensionsAction::List,
        (Some("trust"), Some(name)) => ExtensionsAction::Trust(name),
        (Some("reload"), None) => ExtensionsAction::Reload,
        (Some("trust"), None) => {
            return Err(
                "`/extensions trust` requires an extension name — run `/extensions` to list them"
                    .to_owned(),
            );
        }
        (Some("reload"), Some(_)) => return Err("`/extensions reload` takes no value".to_owned()),
        (Some(other), _) => {
            return Err(format!(
                "`/extensions` takes no value, `trust NAME`, or `reload`; `{other}` is none of those"
            ));
        }
    };
    Ok(Command::Host(HostCommand::Extensions(action)))
}

fn parse_goal(argument: &str) -> Result<Command, String> {
    let action = if argument.is_empty() {
        GoalAction::Show
    } else if let Some(objective) = argument.strip_prefix("edit ") {
        let objective = objective.trim();
        if objective.is_empty() {
            return Err("`/goal edit` requires an objective".to_owned());
        }
        GoalAction::Edit(objective.to_owned())
    } else if argument == "edit" {
        return Err("`/goal edit` requires an objective".to_owned());
    } else if let Some(value) = argument.strip_prefix("budget ") {
        let value = value.trim();
        if value == "none" {
            GoalAction::Budget(None)
        } else {
            let budget = value
                .parse::<u64>()
                .map_err(|_| "`/goal budget` requires a positive integer or `none`".to_owned())?;
            if budget == 0 {
                return Err("`/goal budget` requires a positive integer or `none`".to_owned());
            }
            GoalAction::Budget(Some(budget))
        }
    } else if argument == "budget" {
        return Err("`/goal budget` requires a positive integer or `none`".to_owned());
    } else {
        match argument {
            "pause" => GoalAction::Pause,
            "resume" => GoalAction::Resume,
            "clear" => GoalAction::Clear,
            objective => GoalAction::Create(objective.to_owned()),
        }
    };
    Ok(Command::Host(HostCommand::Goal(action)))
}

/// The shared startup suggestions, in order, with registry descriptions.
pub fn getting_started_commands() -> impl Iterator<Item = &'static CommandSpec> {
    ["model", "connect", "help"].into_iter().map(|name| {
        COMMANDS
            .iter()
            .find(|command| command.name == name)
            .expect("getting-started command exists in the registry")
    })
}

/// The typed `/help` guide, derived from the registry.
pub fn help() -> HelpReport {
    HelpReport {
        introduction: "Type a task and press Enter.".to_owned(),
        getting_started: getting_started_commands()
            .map(|command| HelpCommand {
                name: command.name.to_owned(),
                argument_hint: String::new(),
                description: command.description.to_owned(),
            })
            .collect(),
        primary: COMMANDS
            .iter()
            .filter(|command| !command.advanced)
            .map(help_command)
            .collect(),
        advanced: COMMANDS
            .iter()
            .filter(|command| command.advanced)
            .map(help_command)
            .collect(),
        file_commands: Vec::new(),
        extension_commands: Vec::new(),
        skills: Vec::new(),
        composer: [
            "? or /help shows this local guide without contacting the model.",
            "Tab cycles the configured profile order only while empty and idle.",
            "While work is serving, Enter steers an ordinary prompt and Tab queues it.",
            "Alt+Up restores the newest explicit queued turn for editing.",
            "Esc interrupts; uncommitted steers are resent only after cancellation discards them.",
            "Ctrl+B moves a running foreground shell command to the background without killing it.",
            "@ completes exact files and read-only agents; @@ sends a literal @.",
            "! runs a prepared local shell action; !! sends a literal !.",
            "PageUp/PageDown/Home/End or the mouse wheel scrolls the transcript.",
            "Up/Down browse accepted and Ctrl+C-stashed input without losing your draft.",
            "Down past the newest draft walks the delegated agents; the transcript shows",
            "that agent's log, Enter continues it, and Esc returns to the root timeline.",
            "Ctrl+R searches composer history; Enter restores a match and Esc cancels.",
            "Ctrl+C twice within 1s exits; the first press stashes and clears the draft.",
            "Start a message with // to send a literal leading slash.",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        keys: help_keys(),
    }
}

/// Adds runnable file winners after the built-in help groups.
pub fn help_with(catalog: &CommandCatalog) -> HelpReport {
    help_in(catalog, &[])
}

/// Adds file winners, executable module commands, and skill shortcuts after
/// the built-in help groups.
pub fn help_in(
    catalog: &CommandCatalog,
    module_commands: &[ModuleCommandDescriptor],
) -> HelpReport {
    let mut report = help();
    report.extension_commands = effective_module_commands(catalog, module_commands)
        .map(|command| HelpCommand {
            name: command.qualified_name.clone(),
            argument_hint: String::new(),
            description: format!("{} · {}", command.module, command.summary()),
        })
        .collect();
    report.file_commands = catalog
        .runnable()
        .filter(|entry| !crate::file_commands::is_reserved_name(&entry.command.name))
        .map(|entry| HelpCommand {
            name: entry.command.name.clone(),
            argument_hint: entry.command.argument_hint.clone().unwrap_or_default(),
            description: format!(
                "{} · {}",
                entry.command.source_label(),
                entry.command.description
            ),
        })
        .collect();
    report
        .skills
        .extend(catalog.skills().iter().map(|skill| HelpCommand {
            name: skill.alias.clone(),
            argument_hint: "[task]".to_owned(),
            description: format!(
                "skill · {} · {}{}",
                skill.source,
                skill.description,
                skill
                    .disabled_reason
                    .as_ref()
                    .map(|reason| format!(" · {reason}"))
                    .unwrap_or_default()
            ),
        }));
    report
}

/// The shared key table for `/help` and the ephemeral shortcuts panel.
pub fn help_keys() -> Vec<HelpKey> {
    crate::keymap::KEY_BINDINGS
        .iter()
        .map(|binding| HelpKey {
            key: binding.label.to_owned(),
            description: binding.description.to_owned(),
        })
        .collect()
}

fn help_command(command: &CommandSpec) -> HelpCommand {
    HelpCommand {
        name: command.name.to_owned(),
        argument_hint: command.argument_hint.to_owned(),
        description: command.description.to_owned(),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod diagnostics_tests;

#[cfg(test)]
#[path = "commands/module_tests.rs"]
mod module_tests;

#[cfg(test)]
#[path = "commands/extension_tests.rs"]
mod extension_tests;
