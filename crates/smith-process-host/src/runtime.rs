//! The host's private I/O runtime and JavaScript runtime discovery.
use std::ffi::OsString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use crate::ProcessError;

/// Supported runtimes for TypeScript extensions, in resolution order.
pub const SUPPORTED_JS_RUNTIMES: [&str; 3] = ["bun", "node", "deno"];

/// Oldest Node.js release that strips TypeScript types natively.
const NODE_MINIMUM: (u64, u64, u64) = (22, 6, 0);
const VERSION_PROBE: Duration = Duration::from_secs(5);
const SETUP_HINT: &str = "install Bun, Node.js 22.6 or newer, or Deno, or set `runtime` under \
     [extensions] in your Smith config to an executable path";

/// Extension transports run on a host-owned runtime, so a synchronous mount
/// can wait for the handshake whatever runtime flavor its caller uses, and
/// cleanup started from `Drop` always has an executor.
pub(crate) fn io() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("smith-ext-io")
            .enable_all()
            .build()
            .expect("process extension I/O runtime")
    })
}

/// Runs `future` on the I/O runtime and blocks this thread for its output.
/// Never call it from an I/O runtime worker.
pub(crate) fn block_on_io<F>(future: F) -> Option<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    io().spawn(async move {
        let _ = sender.send(future.await);
    });
    receiver.recv().ok()
}

/// Resolves the JavaScript runtime for a `.ts` / `.js` extension entry.
///
/// An explicit user `configured` runtime (a name on `PATH` or a path) wins;
/// otherwise `PATH` is searched in order for `bun`, `node` (22.6 or newer,
/// which strips types natively), then `deno`. The error names every
/// supported runtime and how to configure one.
pub fn resolve_js_runtime(configured: Option<&str>) -> Result<PathBuf, ProcessError> {
    resolve_in(configured, std::env::var_os("PATH"))
}

fn resolve_in(configured: Option<&str>, path: Option<OsString>) -> Result<PathBuf, ProcessError> {
    if let Some(configured) = configured.map(str::trim).filter(|value| !value.is_empty()) {
        let candidate = Path::new(configured);
        let found = if candidate.components().count() > 1 || candidate.is_absolute() {
            is_executable(candidate).then(|| candidate.to_path_buf())
        } else {
            find_on(configured, path.as_ref())
        };
        return found.ok_or_else(|| {
            ProcessError::RuntimeNotFound(format!(
                "configured JavaScript runtime `{configured}` was not found or is not executable; {SETUP_HINT}"
            ))
        });
    }
    let mut notes = Vec::new();
    if let Some(bun) = find_on("bun", path.as_ref()) {
        return Ok(bun);
    }
    if let Some(node) = find_on("node", path.as_ref()) {
        match node_version(&node) {
            Some(version) if version >= NODE_MINIMUM => return Ok(node),
            Some((major, minor, patch)) => notes.push(format!(
                "node {major}.{minor}.{patch} is older than 22.6 and cannot run TypeScript"
            )),
            None => notes.push("node is installed but its version could not be read".into()),
        }
    }
    if let Some(deno) = find_on("deno", path.as_ref()) {
        return Ok(deno);
    }
    let mut message = format!(
        "no supported JavaScript runtime found for TypeScript extensions (tried {})",
        SUPPORTED_JS_RUNTIMES.join(", ")
    );
    for note in notes {
        message.push_str("; ");
        message.push_str(&note);
    }
    message.push_str("; ");
    message.push_str(SETUP_HINT);
    Err(ProcessError::RuntimeNotFound(message))
}

/// An always-empty configuration file for Bun.
#[cfg(not(windows))]
const EMPTY_CONFIG: &str = "/dev/null";
#[cfg(windows)]
const EMPTY_CONFIG: &str = "NUL";

/// The program and arguments that run `entry` through the SDK `runner` with
/// a resolved JavaScript `runtime`.
///
/// Bun otherwise reads three files from the working directory before or while
/// it runs the entry: `bunfig.toml` (whose `preload` scripts run first),
/// `tsconfig.json`, also from a parent directory (whose `paths` can replace any
/// import), and `.env`. A single-file project extension runs in
/// `.smith/extensions/`, where all three are repository content the trusted
/// digest does not cover, so Bun gets an empty file for each. Deno's
/// configuration can replace imports the same way and is switched off.
pub fn js_runtime_command(
    runtime: &Path,
    runner: &Path,
    entry: &Path,
) -> Result<(PathBuf, Vec<String>), ProcessError> {
    let text = |path: &Path| {
        path.to_str()
            .map(str::to_owned)
            .ok_or_else(|| ProcessError::Config("extension paths must be valid UTF-8".into()))
    };
    let runner = text(runner)?;
    let entry = text(entry)?;
    let args = match RuntimeKind::of(runtime)? {
        RuntimeKind::Deno => vec![
            "run".into(),
            "--quiet".into(),
            "--no-config".into(),
            "--allow-read".into(),
            "--allow-env".into(),
            runner,
            entry,
        ],
        RuntimeKind::Node(version) => {
            let mut args = Vec::new();
            // Type stripping is unflagged from 22.18 and 23.6.
            if version < (22, 18, 0) || ((23, 0, 0)..(23, 6, 0)).contains(&version) {
                args.push("--experimental-strip-types".into());
            }
            args.push("--disable-warning=ExperimentalWarning".into());
            args.extend([runner, entry]);
            args
        }
        RuntimeKind::Bun => ["--config", "--tsconfig-override", "--env-file"]
            .into_iter()
            .map(|flag| format!("{flag}={EMPTY_CONFIG}"))
            .chain([runner, entry])
            .collect(),
    };
    Ok((runtime.to_path_buf(), args))
}

/// Which JavaScript runtime an executable is.
enum RuntimeKind {
    Bun,
    Deno,
    Node(Version),
}

impl RuntimeKind {
    /// Asks the executable, because its name need not say: `bun-1.2` is Bun,
    /// and so is the `node` that Bun installs. One that does not answer is
    /// refused: Smith cannot know which unreviewed project files it would read.
    fn of(runtime: &Path) -> Result<Self, ProcessError> {
        match runtime.file_stem().and_then(|stem| stem.to_str()) {
            Some("bun") => return Ok(Self::Bun),
            Some("deno") => return Ok(Self::Deno),
            _ => {}
        }
        let text = version_text(runtime).unwrap_or_default();
        match parse_version(&text) {
            _ if text.starts_with("deno ") => Ok(Self::Deno),
            Some(version) if text.starts_with('v') => Ok(Self::Node(version)),
            Some(_) => Ok(Self::Bun),
            None => Err(ProcessError::RuntimeNotFound(format!(
                "`{}` did not say which JavaScript runtime it is when asked with `--version`, so \
                 Smith cannot keep unreviewed project configuration away from it and does not \
                 start it; {SETUP_HINT}",
                runtime.display()
            ))),
        }
    }
}

/// Relative `PATH` entries are skipped: they would resolve inside the
/// session's project, or inside the extension's own directory once it starts.
fn find_on(name: &str, path: Option<&OsString>) -> Option<PathBuf> {
    std::env::split_paths(path?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

type Version = (u64, u64, u64);

fn node_version(node: &Path) -> Option<Version> {
    parse_version(&version_text(node)?)
}

/// `<runtime> --version`. A wedged binary cannot stall startup, and is stopped.
fn version_text(runtime: &Path) -> Option<String> {
    use std::io::Read as _;

    let mut child = std::process::Command::new(runtime)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let reader = std::thread::Builder::new()
        .name("smith-ext-runtime-version".into())
        .spawn(move || {
            let mut text = String::new();
            let read = stdout.take(4096).read_to_string(&mut text);
            let _ = sender.send(read.ok().map(|_| text));
        });
    let text = reader
        .ok()
        .and_then(|_| receiver.recv_timeout(VERSION_PROBE).ok())
        .flatten();
    if text.is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    Some(text?.trim().to_owned())
}

fn parse_version(text: &str) -> Option<Version> {
    let mut parts = text.trim_start_matches('v').splitn(3, '.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts
        .next()?
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()?;
    Some((major, minor, patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_bin(dir: &Path, name: &str, script: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    #[test]
    fn versions_parse_with_and_without_prefix() {
        assert_eq!(parse_version("v22.6.0"), Some((22, 6, 0)));
        assert_eq!(parse_version("24.22.1"), Some((24, 22, 1)));
        assert_eq!(parse_version("v23.0.0-nightly"), Some((23, 0, 0)));
        assert_eq!(parse_version("garbage"), None);
    }

    #[test]
    fn missing_runtimes_produce_an_actionable_error_naming_every_runtime() {
        let empty = tempfile::tempdir().unwrap();
        let error = resolve_in(None, Some(empty.path().as_os_str().to_owned())).unwrap_err();
        let ProcessError::RuntimeNotFound(message) = error else {
            panic!("runtime error expected");
        };
        for name in SUPPORTED_JS_RUNTIMES {
            assert!(message.contains(name), "{message}");
        }
        assert!(message.contains("22.6"), "{message}");
        assert!(message.contains("[extensions]"), "{message}");
    }

    #[cfg(unix)]
    #[test]
    fn explicit_configuration_wins_and_order_is_bun_node_deno() {
        let dir = tempfile::tempdir().unwrap();
        let path = Some(dir.path().as_os_str().to_owned());
        fake_bin(dir.path(), "deno", "#!/bin/sh\nexit 0\n");
        assert_eq!(
            resolve_in(None, path.clone()).unwrap(),
            dir.path().join("deno")
        );
        // An old node is skipped with a reason, a new one wins over deno.
        fake_bin(dir.path(), "node", "#!/bin/sh\necho v20.1.0\n");
        assert_eq!(
            resolve_in(None, path.clone()).unwrap(),
            dir.path().join("deno")
        );
        fake_bin(dir.path(), "node", "#!/bin/sh\necho v22.6.0\n");
        assert_eq!(
            resolve_in(None, path.clone()).unwrap(),
            dir.path().join("node")
        );
        fake_bin(dir.path(), "bun", "#!/bin/sh\nexit 0\n");
        assert_eq!(
            resolve_in(None, path.clone()).unwrap(),
            dir.path().join("bun")
        );
        let custom = fake_bin(dir.path(), "my-runtime", "#!/bin/sh\nexit 0\n");
        assert_eq!(
            resolve_in(Some(custom.to_str().unwrap()), path.clone()).unwrap(),
            custom
        );
        assert_eq!(
            resolve_in(Some("my-runtime"), path.clone()).unwrap(),
            custom
        );
        assert!(matches!(
            resolve_in(Some("/nonexistent/runtime"), path),
            Err(ProcessError::RuntimeNotFound(message)) if message.contains("/nonexistent/runtime")
        ));
    }

    #[test]
    fn relative_path_entries_never_supply_a_runtime() {
        // `cargo test` runs in the crate root, so `src` exists relative to it.
        for path in ["", ".", "src"] {
            assert_eq!(find_on("lib.rs", Some(&path.into())), None);
        }
        assert!(matches!(
            resolve_in(None, Some(".:bin:".into())),
            Err(ProcessError::RuntimeNotFound(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn runner_commands_match_each_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let bun = fake_bin(dir.path(), "bun", "#!/bin/sh\nexit 0\n");
        let old_node = fake_bin(dir.path(), "node", "#!/bin/sh\necho v22.6.0\n");
        let (program, args) =
            js_runtime_command(&bun, Path::new("runner.ts"), Path::new("ext.ts")).unwrap();
        assert_eq!(program, bun);
        assert_eq!(
            args,
            [
                "--config=/dev/null",
                "--tsconfig-override=/dev/null",
                "--env-file=/dev/null",
                "runner.ts",
                "ext.ts"
            ]
        );
        let (_, args) =
            js_runtime_command(&old_node, Path::new("runner.ts"), Path::new("ext.ts")).unwrap();
        assert_eq!(args[0], "--experimental-strip-types");
        assert_eq!(&args[args.len() - 2..], ["runner.ts", "ext.ts"]);
        // What a runtime is decides, not what its file is called.
        for (name, version, expected) in [
            ("bun-1.2", "1.2.21", "--config=/dev/null"),
            ("js", "deno 2.4.0 (stable, release, x86_64)", "run"),
            ("node-old", "v22.6.0", "--experimental-strip-types"),
        ] {
            let renamed = fake_bin(dir.path(), name, &format!("#!/bin/sh\necho '{version}'\n"));
            let (_, args) =
                js_runtime_command(&renamed, Path::new("runner.ts"), Path::new("ext.ts")).unwrap();
            assert_eq!(args[0], expected, "{name}");
        }
        // Bun installs itself as `node` too.
        let shim = dir.path().join("shim");
        std::fs::create_dir(&shim).unwrap();
        let shim = fake_bin(&shim, "node", "#!/bin/sh\necho 1.4.3\n");
        let (_, args) =
            js_runtime_command(&shim, Path::new("runner.ts"), Path::new("ext.ts")).unwrap();
        assert_eq!(args[0], "--config=/dev/null");
        // One that does not say gets no protection, so it does not start.
        let started = std::time::Instant::now();
        for (name, script) in [
            ("silent", "#!/bin/sh\nexit 0\n"),
            ("python", "#!/bin/sh\necho 'Python 3.14.0'\n"),
            ("wedged", "#!/bin/sh\nexec sleep 30\n"),
        ] {
            let unknown = fake_bin(dir.path(), name, script);
            let error = js_runtime_command(&unknown, Path::new("runner.ts"), Path::new("ext.ts"))
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(name) && error.contains("--version"),
                "{error}"
            );
        }
        assert!(started.elapsed() < Duration::from_secs(20));
        let deno = fake_bin(dir.path(), "deno", "#!/bin/sh\nexit 0\n");
        let (_, args) =
            js_runtime_command(&deno, Path::new("runner.ts"), Path::new("ext.ts")).unwrap();
        assert_eq!(args[0], "run");
        assert!(args.contains(&"--no-config".to_owned()));
    }
}
