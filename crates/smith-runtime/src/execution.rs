//! Execution mode shared by providers and optional installed agents.
#[cfg(feature = "cli-agents")]
use crate::cli_agent::CliAgentPlan;
#[cfg(feature = "cli-agents")]
pub(crate) use crate::cli_agent::turn_execution;
#[cfg(not(feature = "cli-agents"))]
pub(crate) fn turn_execution(
    _: &smith_config::resolve::ResolvedConfig,
    _: Option<&std::path::Path>,
    _: smith_host::secrets::SecretFilter,
) -> TurnExecution {
    TurnExecution::Provider
}
/// What executes a turn for one resolved configuration.
#[derive(Debug, Clone)]
pub(crate) enum TurnExecution {
    /// No installed agent was selected; the resolved provider runs the turn,
    /// which leaves the composition exactly as it was before harnesses
    /// existed.
    Provider,
    /// The installed agent turns run on.
    #[cfg(feature = "cli-agents")]
    InstalledAgent(CliAgentPlan),
    /// An installed agent was selected, but its program is not installed.
    ///
    /// Carried rather than collapsed into [`Self::Provider`]: falling back
    /// would send the agent's `cli/<kind>/<model>` id to an HTTP provider
    /// that has never heard of it, so the run would report that provider
    /// rejecting an unknown model instead of the program being missing.
    #[cfg(feature = "cli-agents")]
    MissingProgram {
        /// The `cli/<kind>/<model>` id that selected it.
        model: String,
        /// The installed agent kind, which is also its `[harness.<kind>]` key.
        kind: String,
        /// The program that was looked for.
        program: String,
    },
}
impl TurnExecution {
    pub(crate) fn installed(&self) -> bool {
        match self {
            Self::Provider => false,
            #[cfg(feature = "cli-agents")]
            Self::InstalledAgent(_) => true,
            #[cfg(feature = "cli-agents")]
            Self::MissingProgram { .. } => false,
        }
    }
    /// Stable label naming what executes a turn, for policy fingerprints.
    pub(crate) fn label(&self) -> String {
        match self {
            Self::Provider => "provider".to_owned(),
            #[cfg(feature = "cli-agents")]
            Self::InstalledAgent(plan) => plan.label(),
            #[cfg(feature = "cli-agents")]
            Self::MissingProgram { kind, .. } => format!("cli-missing:{kind}"),
        }
    }
}
