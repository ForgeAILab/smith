use std::sync::Arc;
use std::{fmt, future::Future, pin::Pin};

use agent_runtime::harness::{
    ComponentDescriptor, ComponentPhase, ContextContributor, HistoryProjector, ModelInterceptor,
    ToolOutputProcessor, ToolViewResolver, TurnCommitHook,
};
use agent_runtime_core::error::RuntimeError;
use agent_runtime_core::ids::SessionId;
use agent_runtime_core::observer::EventObserver;
use agent_runtime_core::tool::Tool;

use crate::ModuleCommandHandler;

/// Executable values and bounded client declarations returned by a module.
#[derive(Debug, Clone)]
pub enum ModuleContribution {
    /// Tool governed by the shared registry, security, and approval contracts.
    Tool(Arc<dyn Tool>),
    /// One component in an existing Agent Runtime harness phase.
    Pipeline(PipelineComponent),
    /// Observe-only canonical event sink.
    Observer {
        /// Stable evidence identity; the observer contract has no descriptor.
        name: String,
        /// Shared canonical observer implementation.
        observer: Arc<dyn EventObserver>,
    },
    /// Slash command; dispatch is host-owned even when a handler is attached.
    Command(SlashCommand),
    /// Recorded watcher handle; scheduling and delivery are host-owned.
    Watcher {
        /// Stable evidence identity.
        name: String,
        /// Pollable source, serialised with this module's other calls.
        source: Arc<dyn ModuleWatcher>,
    },
    /// Live bounded declaration; clients own rendering.
    StatusItem {
        /// Stable evidence identity.
        name: String,
        /// Cheap, non-blocking source of the current declaration.
        source: Arc<dyn StatusSource>,
    },
}

/// The six shared harness seams, with no parallel execution contract.
#[derive(Debug, Clone)]
pub enum PipelineComponent {
    /// Projects canonical history.
    HistoryProjector(Arc<dyn HistoryProjector>),
    /// Contributes authoritative context.
    ContextContributor(Arc<dyn ContextContributor>),
    /// Narrows the tool view.
    ToolViewResolver(Arc<dyn ToolViewResolver>),
    /// Patches non-context model options.
    ModelInterceptor(Arc<dyn ModelInterceptor>),
    /// Processes exact tool outcomes.
    ToolOutputProcessor(Arc<dyn ToolOutputProcessor>),
    /// Runs after a terminal commit.
    TurnCommitHook(Arc<dyn TurnCommitHook>),
}

impl PipelineComponent {
    /// Shared phase used for evidence and phase-scoped collision checks.
    pub fn phase(&self) -> ComponentPhase {
        match self {
            Self::HistoryProjector(_) => ComponentPhase::History,
            Self::ContextContributor(_) => ComponentPhase::Context,
            Self::ToolViewResolver(_) => ComponentPhase::ToolView,
            Self::ModelInterceptor(_) => ComponentPhase::Model,
            Self::ToolOutputProcessor(_) => ComponentPhase::ToolOutput,
            Self::TurnCommitHook(_) => ComponentPhase::TurnCommit,
        }
    }

    /// Shared metadata, including pipeline-owned ordering constraints.
    pub fn descriptor(&self) -> ComponentDescriptor {
        match self {
            Self::HistoryProjector(component) => component.descriptor(),
            Self::ContextContributor(component) => component.descriptor(),
            Self::ToolViewResolver(component) => component.descriptor(),
            Self::ModelInterceptor(component) => component.descriptor(),
            Self::ToolOutputProcessor(component) => component.descriptor(),
            Self::TurnCommitHook(component) => component.descriptor(),
        }
    }
}

/// Slash-command declaration with an optional executable handler.
///
/// The handler returns a bounded [`crate::CommandOutcome`]; it receives no
/// renderer or runtime handle, and the host registers it only under the
/// qualified `<module>:<command>` name.
#[derive(Debug, Clone)]
pub struct SlashCommand {
    /// Command name without the slash or module qualifier.
    pub name: String,
    /// Short user-facing description.
    pub description: String,
    /// Executable handler; absent for declaration-only commands.
    pub handler: Option<Arc<dyn ModuleCommandHandler>>,
}

impl SlashCommand {
    /// A declaration-only command.
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            handler: None,
        }
    }

    /// A command the host can execute through `handler`.
    pub fn executable(
        name: impl Into<String>,
        description: impl Into<String>,
        handler: Arc<dyn ModuleCommandHandler>,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            handler: Some(handler),
        }
    }

    /// Whether a handler is attached.
    pub fn is_executable(&self) -> bool {
        self.handler.is_some()
    }
}

/// Declarations compare by name, description, and whether they are executable;
/// handler identity is not part of a declaration.
impl PartialEq for SlashCommand {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.description == other.description
            && self.handler.is_some() == other.handler.is_some()
    }
}
impl Eq for SlashCommand {}

/// Live status declaration, without a renderer or canonical state mutation.
pub trait StatusSource: Send + Sync + fmt::Debug {
    /// Returns the current bounded value; must be cheap and non-blocking.
    fn current(&self) -> Option<StatusItem>;
}

/// Maximum Unicode scalar values in a contributed status label.
pub const MAX_STATUS_LABEL_CHARS: usize = 80;

/// Optional presentation emphasis, independent of terminal styling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusSeverity {
    /// Informational state.
    Info,
    /// Attention requested.
    Warning,
    /// A module reports a failure.
    Error,
}

/// Bounded declarative status data; clients can apply a tighter display bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusItem {
    name: String,
    label: String,
    severity: Option<StatusSeverity>,
}

impl StatusItem {
    /// Bounds labels before a client sees them, without splitting UTF-8.
    pub fn new(
        name: impl Into<String>,
        label: impl AsRef<str>,
        severity: Option<StatusSeverity>,
    ) -> Self {
        Self {
            name: name.into(),
            label: label
                .as_ref()
                .chars()
                .take(MAX_STATUS_LABEL_CHARS)
                .collect(),
            severity,
        }
    }

    /// Stable evidence name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Bounded label for client rendering.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Optional presentation emphasis.
    pub fn severity(&self) -> Option<StatusSeverity> {
        self.severity
    }
}

/// Untrusted notice returned by a watcher; the sandbox validates byte bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleNotice {
    /// Text of at most 4096 UTF-8 bytes.
    pub text: String,
}

/// A bounded poll result containing at most eight notices.
pub type ModulePollFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<ModuleNotice>, RuntimeError>> + Send + 'a>>;

/// Passive watcher; the host decides when to poll and where to deliver notices.
pub trait ModuleWatcher: Send + Sync + fmt::Debug {
    /// Polls in the host's session, without starting a scheduling loop.
    /// A busy sandbox instance skips the call and returns an empty result.
    fn poll(&self, session: &SessionId) -> ModulePollFuture<'_>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_unicode_status_labels_remain_bounded_and_valid_utf8() {
        let item = StatusItem::new(
            "pressure",
            "警".repeat(MAX_STATUS_LABEL_CHARS + 10),
            Some(StatusSeverity::Warning),
        );
        assert_eq!(item.label().chars().count(), MAX_STATUS_LABEL_CHARS);
        assert_eq!(item.severity(), Some(StatusSeverity::Warning));
        assert_eq!(item.name(), "pressure");
    }
}
