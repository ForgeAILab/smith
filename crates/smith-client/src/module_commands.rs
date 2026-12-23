//! Plain descriptors for mounted modules' executable slash commands.
//!
//! The host keeps every handler. Clients see only names and descriptions, so
//! discovery and parsing never hold a runtime or async handle.

/// One mounted module's executable command, as discovery surfaces show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleCommandDescriptor {
    /// `<module>:<command>`, without the leading slash.
    pub qualified_name: String,
    /// Mounting module's configuration id.
    pub module: String,
    /// Short user-facing description.
    pub description: String,
}

impl ModuleCommandDescriptor {
    /// The description's first line, for single-row palette and help entries.
    pub fn summary(&self) -> &str {
        self.description.lines().next().unwrap_or_default().trim()
    }

    /// Whether the name has a module qualifier and a valid command part.
    ///
    /// A module id may itself be namespaced, so only the last `:` separates
    /// the command. Unqualified names never reach the registry, which keeps
    /// them from competing with built-ins and unprefixed file commands.
    pub fn is_qualified(&self) -> bool {
        !self
            .qualified_name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
            && self
                .qualified_name
                .rsplit_once(':')
                .is_some_and(|(module, command)| {
                    !module.is_empty()
                        && !module.starts_with('/')
                        && smith_module::valid_command_name(command)
                })
    }
}

impl From<&smith_module::ModuleCommand> for ModuleCommandDescriptor {
    fn from(command: &smith_module::ModuleCommand) -> Self {
        Self {
            qualified_name: command.qualified_name.clone(),
            module: command.module.clone(),
            description: command.description.clone(),
        }
    }
}

/// Descriptors for every executable command the mounted modules provide.
pub fn descriptors(commands: &[smith_module::ModuleCommand]) -> Vec<ModuleCommandDescriptor> {
    commands.iter().map(ModuleCommandDescriptor::from).collect()
}
