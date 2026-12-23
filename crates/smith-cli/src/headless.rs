//! Non-interactive execution and versioned stdout contracts.

use std::io;
use std::time::Duration;

use agent_runtime_core::content::{ContentPart, UserInput};
use anyhow::Result;
use smith_client::cache::CachePrice;
use smith_config::model::BackgroundExit;
use smith_host::{HeadlessApproval, HeadlessInteraction, HeadlessRotation};
use smith_runtime::host::HostSession;
use smith_runtime::rotation::SharedPool;

use crate::cli::OutputFormat;

mod background;
mod file_commands;
mod fold;
mod output;
mod run_flow;
pub(crate) mod signals;

#[cfg(unix)]
pub(crate) use signals::shutdown_stdio_servers;

#[cfg(test)]
pub(crate) use file_commands::prepare_prompt;
pub(crate) use file_commands::prepare_prompt_with_config;
use run_flow::run_with_io;

/// Version of Smith's result/event wrappers, independent of runtime events.
const OUTPUT_SCHEMA_VERSION: u32 = 3;

/// Stable process status used when an unattended call needs authorization.
pub(crate) const APPROVAL_REQUIRED_EXIT: u8 = 4;
/// Stable process status used when an unattended run needs task input.
pub(crate) const INTERACTION_REQUIRED_EXIT: u8 = 5;

/// How often `wait`/`stop` re-poll the registry for a terminal state.
const BACKGROUND_TASK_POLL_INTERVAL: Duration = Duration::from_millis(100);
/// Ceiling on how long `stop` waits for tasks to acknowledge the stop signal.
/// Generous relative to the worker's own ~500 ms kill grace period: this
/// bounds the headless exit, not the kill itself.
const BACKGROUND_STOP_POLL_BOUND: Duration = Duration::from_secs(5);

/// The result of presenting one non-interactive run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Outcome {
    /// Stable process exit code.
    pub exit_code: u8,
}

/// The out-of-band brokers a headless turn consults when the runtime asks for
/// something stdin would normally supply. Each is absent when the surface was
/// started without that capability; a headless turn never blocks on one.
#[derive(Default, Clone, Copy)]
pub(crate) struct HeadlessBrokers<'a> {
    pub(crate) approval: Option<&'a HeadlessApproval>,
    pub(crate) interaction: Option<&'a HeadlessInteraction>,
    pub(crate) rotation: Option<&'a HeadlessRotation>,
    pub(crate) credential_pool: Option<&'a SharedPool>,
    /// The exact active-model price reference, when the catalog supplies one.
    pub(crate) cache_price: Option<CachePrice>,
    /// Frozen catalog used to attribute configured fallback model prices.
    pub(crate) catalog: Option<&'a smith_config::catalog::CatalogSnapshot>,
    /// Layered local notice policy.
    pub(crate) cache_miss_notices: bool,
    /// Declared servers that cannot run until the user confirms trust.
    pub(crate) mcp_trust_notices: &'a [String],
}

/// Applies the flag override before the resolved configuration and default.
pub(crate) fn background_exit_policy(
    flag: Option<BackgroundExit>,
    configured: Option<BackgroundExit>,
) -> BackgroundExit {
    flag.or(configured).unwrap_or_default()
}

/// Materializes caller-authorized image input before a session is started.
pub(crate) fn prepare_image_input(
    prompt: String,
    paths: &[std::path::PathBuf],
    config: &smith_config::resolve::ResolvedConfig,
) -> Result<UserInput> {
    if !paths.is_empty()
        && config
            .model
            .value
            .starts_with(smith_config::cli_agents::CLI_MODEL_PREFIX)
    {
        anyhow::bail!("--image is not supported for installed coding agents yet");
    }
    let limits =
        smith_runtime::factory::image_limits_for_provider_kind(&config.provider.kind.value);
    let mut input = UserInput::text(prompt);
    for path in paths {
        let image = smith_tools::prepare_image_path(path, &limits)
            .map_err(|error| anyhow::anyhow!("image `{}` was not sent: {error}", path.display()))?;
        let description = image.describe(&path.display().to_string());
        input.parts.push(ContentPart::Image {
            url: image.data_url,
            detail: None,
        });
        input.parts.push(ContentPart::text(description));
    }
    Ok(input)
}

/// The mounted executable module command `prompt` names, as
/// `(qualified_name, args)`.
///
/// Decided on the raw prompt after the host starts: a `//` escape is never a
/// command, and built-ins, file commands, and skills keep their names, exactly
/// as the interactive registry resolves them.
pub(crate) fn module_invocation(
    prompt: &str,
    host: &HostSession,
    catalog: &smith_client::file_commands::CommandCatalog,
) -> Option<(String, String)> {
    if !prompt.starts_with('/') || prompt.starts_with("//") {
        return None;
    }
    let descriptors = smith_client::module_commands::descriptors(&host.module_commands());
    match smith_client::commands::parse_in(prompt, catalog, &descriptors) {
        Ok(smith_client::commands::ParsedInput::Module(
            smith_client::commands::HostCommand::ModuleCommand {
                qualified_name,
                args,
            },
        )) => Some((qualified_name, args)),
        _ => None,
    }
}

/// Runs an executable module command unattended. `Message` and `NoOp` write
/// a bounded local result without any provider request; `SubmitPrompt` runs
/// the returned text as an ordinary turn, built by `prompt`.
pub(crate) async fn run_module_command(
    host: &HostSession,
    qualified_name: &str,
    args: &str,
    format: OutputFormat,
    brokers: HeadlessBrokers<'_>,
    background_exit: BackgroundExit,
    prompt: impl FnOnce(String) -> Result<UserInput>,
) -> Result<Outcome> {
    let outcome = host.run_module_command(qualified_name, args, false).await;
    if let Ok(smith_module::CommandOutcome::SubmitPrompt { text, .. }) = outcome {
        return run(host, prompt(text)?, format, brokers, background_exit).await;
    }
    let stdout = io::stdout();
    let stderr = io::stderr();
    run_flow::write_local_command(
        host,
        format,
        qualified_name,
        outcome,
        brokers.mcp_trust_notices.to_vec(),
        &mut stdout.lock(),
        &mut stderr.lock(),
    )
    .await
}

/// Runs one turn, preserving canonical event order for stream JSON.
pub(crate) async fn run(
    host: &HostSession,
    prompt: UserInput,
    format: OutputFormat,
    brokers: HeadlessBrokers<'_>,
    background_exit: BackgroundExit,
) -> Result<Outcome> {
    let stdout = io::stdout();
    let stderr = io::stderr();
    run_with_io(
        host,
        prompt,
        format,
        brokers,
        background_exit,
        &mut stdout.lock(),
        &mut stderr.lock(),
    )
    .await
}

#[cfg(test)]
#[allow(clippy::wildcard_imports)]
mod tests;
