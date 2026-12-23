//! Executable module slash commands: bounded invocation and outcome values.
//!
//! The host owns dispatch. A handler only returns a [`CommandOutcome`]; it
//! never receives a renderer, a runtime handle, or write access to history.
use std::sync::Arc;
use std::{fmt, future::Future, pin::Pin};

use agent_runtime_core::error::RuntimeError;
use agent_runtime_core::ids::SessionId;

use crate::{MountedModule, SlashCommand};

/// Largest argument string passed to a command handler.
pub const MAX_COMMAND_ARGS_BYTES: usize = 16 * 1024;
/// Largest command name, without the module qualifier.
pub const MAX_COMMAND_NAME_BYTES: usize = 64;
/// Largest message title, in Unicode scalar values.
pub const MAX_COMMAND_TITLE_CHARS: usize = 120;
/// Largest message body.
pub const MAX_COMMAND_BODY_BYTES: usize = 64 * 1024;
/// Largest prompt a command may submit as a user turn.
pub const MAX_COMMAND_PROMPT_BYTES: usize = 64 * 1024;
/// Largest transcript label for a submitted prompt, in Unicode scalar values.
pub const MAX_COMMAND_LABEL_CHARS: usize = 80;

/// One host-dispatched command call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandInvocation {
    /// Session the user ran the command in, supplied by the host.
    pub session: SessionId,
    /// Raw argument text after the command name, at most [`MAX_COMMAND_ARGS_BYTES`].
    pub args: String,
    /// Whether a person is at an interactive client (false for `smith -p`).
    pub interactive: bool,
}

impl CommandInvocation {
    /// Builds a bounded invocation.
    pub fn new(
        session: SessionId,
        args: impl Into<String>,
        interactive: bool,
    ) -> Result<Self, CommandBoundsError> {
        let invocation = Self {
            session,
            args: args.into(),
            interactive,
        };
        invocation.check_bounds()?;
        Ok(invocation)
    }

    /// Validates the argument bound.
    pub fn check_bounds(&self) -> Result<(), CommandBoundsError> {
        if self.args.len() > MAX_COMMAND_ARGS_BYTES {
            return Err(CommandBoundsError::TooLarge {
                field: "args",
                maximum: MAX_COMMAND_ARGS_BYTES,
            });
        }
        Ok(())
    }
}

/// Presentation state of a local command message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandMessageState {
    /// Ordinary information.
    Info,
    /// The command ran and had nothing to report.
    Empty,
    /// The command failed in a way the user should see.
    Error,
}

/// Bounded result of an executable module command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandOutcome {
    /// Render inline as a local result; never enters model history.
    Message {
        /// Short heading.
        title: String,
        /// Plain body text.
        body: String,
        /// Presentation state.
        state: CommandMessageState,
    },
    /// Submit `text` as an ordinary user turn through normal approvals and limits.
    SubmitPrompt {
        /// Prompt text.
        text: String,
        /// Optional short transcript label shown instead of the full prompt.
        display_label: Option<String>,
    },
    /// The command changed extension state only.
    NoOp,
}

impl CommandOutcome {
    /// Validates every field bound. Hosts refuse, never truncate, an oversized outcome.
    pub fn check_bounds(&self) -> Result<(), CommandBoundsError> {
        match self {
            Self::Message { title, body, .. } => {
                if title.chars().count() > MAX_COMMAND_TITLE_CHARS {
                    return Err(CommandBoundsError::TooLarge {
                        field: "title",
                        maximum: MAX_COMMAND_TITLE_CHARS,
                    });
                }
                if body.len() > MAX_COMMAND_BODY_BYTES {
                    return Err(CommandBoundsError::TooLarge {
                        field: "body",
                        maximum: MAX_COMMAND_BODY_BYTES,
                    });
                }
            }
            Self::SubmitPrompt {
                text,
                display_label,
            } => {
                if text.trim().is_empty() {
                    return Err(CommandBoundsError::Empty { field: "text" });
                }
                if text.len() > MAX_COMMAND_PROMPT_BYTES {
                    return Err(CommandBoundsError::TooLarge {
                        field: "text",
                        maximum: MAX_COMMAND_PROMPT_BYTES,
                    });
                }
                if display_label
                    .as_ref()
                    .is_some_and(|label| label.chars().count() > MAX_COMMAND_LABEL_CHARS)
                {
                    return Err(CommandBoundsError::TooLarge {
                        field: "display_label",
                        maximum: MAX_COMMAND_LABEL_CHARS,
                    });
                }
            }
            Self::NoOp => {}
        }
        Ok(())
    }
}

/// A command invocation or outcome violated its bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandBoundsError {
    /// A field exceeded its maximum (bytes, or characters for titles and labels).
    TooLarge {
        /// Offending field.
        field: &'static str,
        /// The bound that applied.
        maximum: usize,
    },
    /// A required field was empty.
    Empty {
        /// Offending field.
        field: &'static str,
    },
}

impl fmt::Display for CommandBoundsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { field, maximum } => {
                write!(f, "command {field} exceeds its {maximum} limit")
            }
            Self::Empty { field } => write!(f, "command {field} is empty"),
        }
    }
}

impl std::error::Error for CommandBoundsError {}

/// Boxed command future with shared runtime errors.
pub type ModuleCommandFuture<'a> =
    Pin<Box<dyn Future<Output = Result<CommandOutcome, RuntimeError>> + Send + 'a>>;

/// Executes one module command. The host bounds its deadline and validates the outcome.
pub trait ModuleCommandHandler: Send + Sync + fmt::Debug {
    /// Runs the command for a host-supplied invocation.
    fn execute(&self, invocation: CommandInvocation) -> ModuleCommandFuture<'_>;
}

/// Whether `name` is a valid unqualified command name: 1..=64 bytes of
/// `[a-z0-9._-]`, starting with a letter or digit. A `:` is never allowed,
/// so a module cannot forge another module's qualifier.
pub fn valid_command_name(name: &str) -> bool {
    name.len() <= MAX_COMMAND_NAME_BYTES
        && name
            .bytes()
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

/// The registry name of a module command: `<module>:<command>`.
pub fn qualified_command_name(module: &str, command: &str) -> String {
    format!("{module}:{command}")
}

/// One mounted executable command under its qualified name.
#[derive(Debug, Clone)]
pub struct ModuleCommand {
    /// Mounting module's configuration id.
    pub module: String,
    /// `<module>:<command>`; never shadows a built-in or unprefixed command.
    pub qualified_name: String,
    /// Unqualified name.
    pub name: String,
    /// Short user-facing description.
    pub description: String,
    handler: Arc<dyn ModuleCommandHandler>,
}

impl ModuleCommand {
    /// Runs the handler, refusing an oversized invocation or outcome.
    /// Deadlines are host-owned and applied by the dispatcher.
    pub fn execute(&self, invocation: CommandInvocation) -> ModuleCommandFuture<'_> {
        Box::pin(async move {
            invocation
                .check_bounds()
                .map_err(|error| RuntimeError::tool(error.to_string()))?;
            let outcome = self.handler.execute(invocation).await?;
            outcome
                .check_bounds()
                .map_err(|error| RuntimeError::tool(error.to_string()))?;
            Ok(outcome)
        })
    }
}

impl MountedModule {
    /// Executable commands of this module with valid, unique names.
    /// Declaration-only commands are omitted.
    pub fn executable_commands(&self) -> Vec<ModuleCommand> {
        let mut seen = std::collections::BTreeSet::new();
        self.contributions
            .iter()
            .filter_map(|contribution| match contribution {
                crate::ModuleContribution::Command(SlashCommand {
                    name,
                    description,
                    handler: Some(handler),
                }) if valid_command_name(name) && seen.insert(name.clone()) => {
                    Some(ModuleCommand {
                        module: self.descriptor.id.clone(),
                        qualified_name: qualified_command_name(&self.descriptor.id, name),
                        name: name.clone(),
                        description: description.clone(),
                        handler: handler.clone(),
                    })
                }
                _ => None,
            })
            .collect()
    }
}

impl crate::MountPlan {
    /// Executable commands of every successfully mounted module.
    pub fn executable_commands(&self) -> Vec<ModuleCommand> {
        executable_commands(&self.mounted)
    }
}

/// Executable commands across mounted modules, in mount order, unique by
/// qualified name (the first mounted module wins).
pub fn executable_commands(mounted: &[MountedModule]) -> Vec<ModuleCommand> {
    let mut seen = std::collections::BTreeSet::new();
    mounted
        .iter()
        .flat_map(MountedModule::executable_commands)
        .filter(|command| seen.insert(command.qualified_name.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ModuleContribution, ModuleDescriptor, ModuleOrigin};

    #[derive(Debug)]
    struct Echo;
    impl ModuleCommandHandler for Echo {
        fn execute(&self, invocation: CommandInvocation) -> ModuleCommandFuture<'_> {
            Box::pin(async move {
                Ok(match invocation.args.as_str() {
                    "" => CommandOutcome::NoOp,
                    "huge" => CommandOutcome::Message {
                        title: "t".into(),
                        body: "b".repeat(MAX_COMMAND_BODY_BYTES + 1),
                        state: CommandMessageState::Info,
                    },
                    "blank" => CommandOutcome::SubmitPrompt {
                        text: "  ".into(),
                        display_label: None,
                    },
                    args => CommandOutcome::SubmitPrompt {
                        text: format!("review {args}"),
                        display_label: Some(format!("review {args}")),
                    },
                })
            })
        }
    }

    fn module(id: &str, commands: Vec<SlashCommand>) -> MountedModule {
        MountedModule {
            descriptor: ModuleDescriptor {
                id: id.into(),
                description: "commands".into(),
                default_enabled: true,
                origin: ModuleOrigin::FirstParty,
                compiled_in: true,
            },
            revision: "1".into(),
            contributions: commands
                .into_iter()
                .map(ModuleContribution::Command)
                .collect(),
        }
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        use std::task::{Context, Poll, Waker};
        let mut future = std::pin::pin!(future);
        let mut context = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
                return output;
            }
        }
    }

    #[test]
    fn command_names_cannot_carry_qualifiers_or_unsafe_bytes() {
        for valid in ["summary", "ship-it", "v2.run", "a_b", "9lives"] {
            assert!(valid_command_name(valid), "{valid}");
        }
        for invalid in ["", "my-ext:summary", "Upper", "-flag", "has space", "../x"] {
            assert!(!valid_command_name(invalid), "{invalid}");
        }
        assert!(!valid_command_name(&"a".repeat(MAX_COMMAND_NAME_BYTES + 1)));
        assert_eq!(qualified_command_name("my-ext", "status"), "my-ext:status");
    }

    #[test]
    fn only_executable_valid_unique_commands_are_listed_under_qualified_names() {
        let handler: Arc<dyn ModuleCommandHandler> = Arc::new(Echo);
        let plan = [
            module(
                "my-ext",
                vec![
                    SlashCommand::executable("status", "Show status", handler.clone()),
                    SlashCommand::executable("status", "Duplicate", handler.clone()),
                    SlashCommand::executable("bad:name", "Forged", handler.clone()),
                    SlashCommand::new("declared", "Declaration only"),
                ],
            ),
            module(
                "other",
                vec![SlashCommand::executable("status", "Other status", handler)],
            ),
        ];
        let commands = executable_commands(&plan);
        let mount_plan = crate::MountPlan {
            mounted: plan.to_vec(),
            report: Vec::new(),
        };
        assert_eq!(mount_plan.executable_commands().len(), commands.len());
        let names = commands
            .iter()
            .map(|command| command.qualified_name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["my-ext:status", "other:status"]);
        assert_eq!(commands[0].description, "Show status");
        assert_eq!(commands[0].module, "my-ext");
        assert_eq!(commands[0].name, "status");
    }

    #[test]
    fn execution_bounds_invocations_and_outcomes() {
        let command = module(
            "my-ext",
            vec![SlashCommand::executable("ship", "Ship", Arc::new(Echo))],
        )
        .executable_commands()
        .remove(0);
        let session = SessionId::new("session");
        let run = |args: &str| {
            block_on(command.execute(CommandInvocation {
                session: session.clone(),
                args: args.into(),
                interactive: true,
            }))
        };
        assert_eq!(run("").unwrap(), CommandOutcome::NoOp);
        assert_eq!(
            run("auth").unwrap(),
            CommandOutcome::SubmitPrompt {
                text: "review auth".into(),
                display_label: Some("review auth".into()),
            }
        );
        assert!(run("huge").is_err());
        assert!(run("blank").is_err());
        assert!(run(&"a".repeat(MAX_COMMAND_ARGS_BYTES + 1)).is_err());
        assert_eq!(
            CommandInvocation::new(
                session.clone(),
                "x".repeat(MAX_COMMAND_ARGS_BYTES + 1),
                false
            ),
            Err(CommandBoundsError::TooLarge {
                field: "args",
                maximum: MAX_COMMAND_ARGS_BYTES,
            })
        );
    }

    #[test]
    fn outcome_bounds_count_characters_for_titles_and_labels() {
        let title = CommandOutcome::Message {
            title: "警".repeat(MAX_COMMAND_TITLE_CHARS),
            body: String::new(),
            state: CommandMessageState::Empty,
        };
        assert_eq!(title.check_bounds(), Ok(()));
        let long_title = CommandOutcome::Message {
            title: "t".repeat(MAX_COMMAND_TITLE_CHARS + 1),
            body: String::new(),
            state: CommandMessageState::Error,
        };
        assert!(long_title.check_bounds().is_err());
        let label = CommandOutcome::SubmitPrompt {
            text: "go".into(),
            display_label: Some("l".repeat(MAX_COMMAND_LABEL_CHARS + 1)),
        };
        assert_eq!(
            label.check_bounds(),
            Err(CommandBoundsError::TooLarge {
                field: "display_label",
                maximum: MAX_COMMAND_LABEL_CHARS,
            })
        );
        assert_eq!(CommandOutcome::NoOp.check_bounds(), Ok(()));
    }

    #[test]
    fn slash_command_equality_ignores_handler_identity_but_not_presence() {
        let a = SlashCommand::executable("x", "d", Arc::new(Echo));
        let b = SlashCommand::executable("x", "d", Arc::new(Echo));
        assert_eq!(a, b);
        assert!(a.is_executable());
        assert_ne!(a, SlashCommand::new("x", "d"));
        assert!(!SlashCommand::new("x", "d").is_executable());
    }
}
