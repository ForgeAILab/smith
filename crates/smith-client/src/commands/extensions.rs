//! `/extensions` grammar and which mounted module commands keep their name.

use super::{Command, ExtensionsAction, HostCommand};
use crate::file_commands::CommandCatalog;
use crate::module_commands::ModuleCommandDescriptor;

/// Executable module commands that keep their name in this registry.
///
/// Built-ins, file commands (including withheld project winners and plugin
/// namespaces), and skill shortcuts keep their names, so a module command is
/// offered only when no other source claims it. The first descriptor of a
/// name wins and unqualified names are never offered.
pub(super) fn effective_module_commands<'a>(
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

pub(super) fn module_command_named<'a>(
    name: &str,
    catalog: &'a CommandCatalog,
    module_commands: &'a [ModuleCommandDescriptor],
) -> Option<&'a ModuleCommandDescriptor> {
    effective_module_commands(catalog, module_commands)
        .find(|command| command.qualified_name == name)
}

pub(super) fn parse_extensions(
    argument: Option<String>,
    second: Option<String>,
) -> Result<Command, String> {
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
