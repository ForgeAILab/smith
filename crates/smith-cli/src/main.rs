//! The `smith` composition root.
//!
//! Both terminal and one-prompt runs resolve the same configuration, inject
//! the same project/credential policy, and start through
//! [`smith_runtime::host`]. Presentation begins only after that preflight and
//! the session restore have succeeded.

#![warn(clippy::wildcard_imports)]

mod browser;
mod chatgpt;
mod chatgpt_accounts;
mod cli;
mod config_command;
mod connection;
mod connection_review;
mod exit_deadline;
mod feedback_command;
#[cfg(feature = "cli-agents")]
mod harness_supervise;
mod headless;
mod interaction;
mod local_command;
mod logging;
mod login_progress;
#[cfg(feature = "mcp")]
mod mcp;
#[cfg(not(feature = "mcp"))]
mod mcp {
    pub(crate) enum McpContext {}
    pub(crate) fn refusal() -> String {
        smith_config::not_built("MCP", "mcp")
    }
    pub(crate) fn notices(config: &smith_config::resolve::ResolvedConfig) -> Vec<String> {
        (!config.mcp.servers.is_empty())
            .then(refusal)
            .into_iter()
            .collect()
    }
}
#[cfg(feature = "cli-agents")]
mod mcp_relay;
#[cfg(feature = "mcp")]
mod mcp_watchdog;
mod model_sync;
mod modules;
mod plugin_command;
mod plugins;
mod resources;
mod runtime_host;
mod screen_runner;
mod setup;
mod skills;
mod submission;
mod terminal;
mod tui_driver;
mod xai;

use std::io::IsTerminal;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result};
use cli::{Command, Prompt, RunArgs};
use smith_config::resolve::ConfigReadiness;
use smith_runtime::factory::HostSurface;

use config_command::{explain_config, inspect_selection};
use resources::{choose_resume_session, list_sessions};
use runtime_host::{read_prompt, run_interactive_command, start_host};

/// The frame budget: `DESIGN.md` §6 caps redraws at 30 fps.
const FRAME: Duration = Duration::from_millis(33);

/// The spinner advances every 100 ms, independently of the frame rate.
const SPINNER_TICK: Duration = Duration::from_millis(100);

/// A piped prompt is bounded before it can consume process memory. The runtime
/// applies the model-specific token budget later.
const MAX_STDIN_PROMPT_BYTES: usize = 1024 * 1024;

#[tokio::main]
async fn main() -> ExitCode {
    let command = match cli::parse(std::env::args_os().skip(1)) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("smith: {error}");
            eprintln!("Try `smith --help` for usage.");
            return ExitCode::from(2);
        }
    };

    let result = execute(command).await;
    #[cfg(unix)]
    let result = exit_deadline::finish().await.and(result);
    match result {
        Ok(code) => ExitCode::from(code),
        Err(error) => report_failure(&error, &mut std::io::stderr().lock()),
    }
}

fn report_failure(error: &anyhow::Error, stderr: &mut impl std::io::Write) -> ExitCode {
    let _ = writeln!(stderr, "smith: {error:#}");
    ExitCode::FAILURE
}

async fn execute(command: Command) -> Result<u8> {
    match command {
        #[cfg(not(all(feature = "cli-agents", feature = "mcp")))]
        Command::NotBuilt(line) => anyhow::bail!(line),
        Command::Help => {
            print!("{}", cli::HELP);
            Ok(0)
        }
        Command::Version => {
            println!("smith {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        Command::WasmEngineDiagnostic => {
            #[cfg(feature = "wasm-modules")]
            println!("{}", smith_wasm_host::diagnostic()?);
            #[cfg(not(feature = "wasm-modules"))]
            println!("WASM modules are not supported in this build");
            Ok(0)
        }
        #[cfg(feature = "cli-agents")]
        Command::McpRelay { socket } => {
            mcp_relay::run(&socket)?;
            Ok(0)
        }
        #[cfg(feature = "cli-agents")]
        Command::HarnessSupervise { program, args } => {
            harness_supervise::run(&program, &args).await
        }
        #[cfg(feature = "mcp")]
        Command::McpWatchdog {
            parent,
            program,
            args,
        } => mcp_watchdog::run(parent, &program, &args).await,
        Command::ConfigShow { selection } => {
            config_command::show_config(&selection)?;
            Ok(0)
        }
        Command::ConfigExplain { key, selection } => {
            explain_config(&key, &selection)?;
            Ok(0)
        }
        Command::ConfigModules { selection } => {
            config_command::list_modules(&selection).await?;
            Ok(0)
        }
        Command::SessionsList { selection } => {
            list_sessions(&selection).await?;
            Ok(0)
        }
        Command::Feedback(action) => {
            feedback_command::run(action)?;
            Ok(0)
        }
        Command::SetupAccount(action) => {
            chatgpt_accounts::run(
                action,
                &smith_config::credential::user_state_root()?,
                &mut std::io::stdout(),
            )
            .await?;
            Ok(0)
        }
        Command::Setup(args) => {
            let outcome = setup::run_explicit(args).await?;
            print_setup_outcome(outcome, &mut std::io::stdout().lock())?;
            Ok(0)
        }
        Command::Plugin(action) => {
            plugin_command::run(action)?;
            Ok(0)
        }
        Command::ModelsSync { provider, force } => {
            model_sync::run(provider.as_deref(), force).await
        }
        Command::Run(args) => run_command(args).await,
    }
}

async fn run_command(mut args: RunArgs) -> Result<u8> {
    // Before any MCP server is spawned, so its startup lands in the log.
    logging::start();
    let mut setup_notice = None;
    let mut model_sync = None;
    let configured_background_exit = match inspect_selection(&args.selection)? {
        ConfigReadiness::Ready(resolution) => {
            if let Some(line) = smith_runtime::factory::unavailable_model(&resolution.config) {
                anyhow::bail!(line);
            }
            // Freeze this decision for prompt expansion, resume, and every host
            // rebuild. A changing symlink or a newly created marker must not
            // redirect a run after we have announced its workspace.
            let workspace = resolution.layout.workspace();
            if args.prompt.is_some() {
                eprintln!("smith: workspace: {}", workspace.display());
            }
            args.selection.project = Some(workspace.to_owned());
            model_sync = Some(model_sync::BackgroundSync::start(
                resolution.layout.user_dir.clone(),
            ));
            Some(resolution.config.background.exit_policy.value)
        }
        ConfigReadiness::Invalid(error) => {
            return Err(anyhow::anyhow!("{error}")).context("resolving Smith configuration");
        }
        ConfigReadiness::Unconfigured(context) => {
            args.selection.project = Some(context.layout.workspace().to_owned());
            let interactive = args.prompt.is_none() && is_interactive_terminal();
            if !interactive {
                anyhow::bail!(
                    "Smith has no configured provider/model. Run `smith setup` in an interactive \
                     terminal, or supply a complete provider, model, and limits through config"
                );
            }
            match setup::run_first_run(args.selection.clone(), args.no_color, args.no_motion)
                .await?
            {
                (setup::SetupOutcome::Cancelled, _) => {
                    print_setup_outcome(
                        setup::SetupOutcome::Cancelled,
                        &mut std::io::stdout().lock(),
                    )?;
                    return Ok(0);
                }
                (setup::SetupOutcome::Completed, summary) => setup_notice = summary,
            }
            None
        }
    };

    if model_sync.is_none() {
        let prepared = config_command::prepare(&args.selection)?;
        model_sync = Some(model_sync::BackgroundSync::start(
            prepared.resolution.layout.user_dir,
        ));
    }
    // Keep ownership through the complete run, including safe host rebuilds.
    let _model_sync = model_sync;

    if args.resume_requested && args.resume.is_none() {
        if args.prompt.is_some() {
            anyhow::bail!(
                "bare `--resume` needs an interactive terminal; use `smith sessions list` and \
                 pass `--resume <SESSION_ID>` for a headless run"
            );
        }
        if !is_interactive_terminal() {
            anyhow::bail!(
                "bare `--resume` needs an interactive terminal; use `smith sessions list` or \
                 pass `--resume <SESSION_ID>`"
            );
        }
        args.resume =
            match choose_resume_session(&args.selection, args.no_color, args.no_motion).await? {
                Some(session) => Some(session),
                None => return Ok(0),
            };
    }

    if args.prompt.is_none() && !is_interactive_terminal() {
        anyhow::bail!(
            "the interactive surface needs a terminal on stdin, stdout, and stderr; \
             use `smith -p -` to read the prompt from standard input, or `smith -p <PROMPT>`"
        );
    }

    let prompt = match args.prompt.take() {
        Some(Prompt::Argument(prompt)) => Some(prompt),
        Some(Prompt::Stdin) => Some(read_prompt(std::io::stdin().lock())?),
        None => None,
    };

    match prompt {
        Some(prompt) => {
            let prompt = {
                let prepared = config_command::prepare(&args.selection)?;
                let prompt = headless::prepare_prompt_with_config(
                    &prompt,
                    &prepared.resolution.layout.user_dir,
                    &prepared.project,
                    &prepared.resolution.config,
                )?;
                headless::prepare_image_input(prompt, &args.images, &prepared.resolution.config)?
            };
            let started = start_host(
                &args.selection,
                args.resume.as_deref(),
                HostSurface::Headless,
                None,
                None,
            )
            .await?;
            logging::init(started.host.session().id()).await;
            let cache_price =
                tui_driver::resolve_price(started.host.runtime().policy(), &started.catalog)
                    .map(|price| smith_client::cache::CachePrice::from(&price.table));
            headless::run(
                &started.host,
                prompt,
                args.output,
                headless::HeadlessBrokers {
                    approval: started.headless_approval.as_deref(),
                    interaction: started.headless_interaction.as_deref(),
                    rotation: started.headless_rotation.as_deref(),
                    credential_pool: started.credential_pool.as_ref(),
                    cache_price,
                    catalog: Some(&started.catalog),
                    cache_miss_notices: started.cache_miss_notices,
                    mcp_trust_notices: &started.mcp_trust_notices,
                },
                headless::background_exit_policy(
                    args.selection.background_exit,
                    configured_background_exit,
                ),
            )
            .await
            .map(|outcome| outcome.exit_code)
        }
        None => run_interactive_command(args, setup_notice).await,
    }
}

/// Reports cancellation only after standalone callers have restored the terminal.
fn print_setup_outcome(
    outcome: setup::SetupOutcome,
    output: &mut impl std::io::Write,
) -> std::io::Result<()> {
    if outcome == setup::SetupOutcome::Cancelled {
        writeln!(output, "Setup cancelled · nothing was written")?;
    }
    Ok(())
}

fn is_interactive_terminal() -> bool {
    std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::io::stderr().is_terminal()
}

#[cfg(test)]
#[allow(clippy::wildcard_imports)]
#[path = "main_tests/mod.rs"]
mod tests;
