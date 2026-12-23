//! Private stdio server watchdog; it never loads Smith configuration.

use std::ffi::{OsStr, OsString};

use anyhow::Result;

#[cfg(unix)]
pub(crate) async fn run(
    parent: u32,
    group: bool,
    program: &OsStr,
    args: &[OsString],
) -> Result<u8> {
    use std::io;
    use std::os::unix::process::ExitStatusExt;
    use std::process::Stdio;
    use std::time::Duration;

    use nix::sys::signal::{Signal, kill, killpg};
    use nix::unistd::{Pid, getppid};
    use tokio::process::Command;
    use tokio::signal::unix::{SignalKind, signal};

    // Install handlers before spawning so startup signals cannot orphan a server.
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    if group {
        command.process_group(0);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("{error}");
            return Ok(
                if error.kind() == io::ErrorKind::PermissionDenied
                    || error.raw_os_error() == Some(nix::errno::Errno::ENOEXEC as i32)
                {
                    126
                } else {
                    127
                },
            );
        }
    };
    // The leader's pid names the group and stays reserved while it has members.
    let leader = group
        .then(|| child.id())
        .flatten()
        .map(|pid| Pid::from_raw(pid as i32));
    let mut poll = tokio::time::interval(Duration::from_millis(100));
    let parent_gone = loop {
        tokio::select! {
            biased;
            _ = poll.tick() => {
                if getppid().as_raw() != parent as i32 {
                    break true;
                }
            }
            _ = terminate.recv() => break false,
            // A server in our group already receives terminal signals; one in
            // a group of its own is stopped by Smith, never by the terminal.
            _ = interrupt.recv() => {},
            _ = hangup.recv() => {},
            status = child.wait() => {
                let status = status?;
                if let Some(leader) = leader {
                    stop_group(leader).await;
                }
                return Ok(status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)) as u8);
            }
        }
    };

    if let Some(leader) = leader {
        let _ = killpg(leader, Signal::SIGTERM);
    } else if let Some(pid) = child.id() {
        let _ = kill(Pid::from_raw(pid as i32), Signal::SIGTERM);
    }
    let status = match tokio::time::timeout(Duration::from_millis(300), child.wait()).await {
        Ok(status) => status?,
        Err(_) => {
            child.start_kill()?;
            child.wait().await?
        }
    };
    if let Some(leader) = leader {
        stop_group(leader).await;
    }
    Ok(if parent_gone {
        1
    } else {
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)) as u8
    })
}

/// Stops whatever the finished leader left behind in its group: SIGTERM, up to
/// 300 ms, then SIGKILL. A process that moved itself to another group escapes.
#[cfg(unix)]
async fn stop_group(leader: nix::unistd::Pid) {
    use nix::sys::signal::{Signal, killpg};

    if killpg(leader, Signal::SIGTERM).is_err() {
        return;
    }
    for _ in 0..30 {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        if killpg(leader, None).is_err() {
            return;
        }
    }
    let _ = killpg(leader, Signal::SIGKILL);
}

#[cfg(not(unix))]
pub(crate) async fn run(
    _parent: u32,
    _group: bool,
    _program: &OsStr,
    _args: &[OsString],
) -> Result<u8> {
    anyhow::bail!("MCP watchdog requires Unix parent process monitoring")
}
