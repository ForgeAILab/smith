//! The first-party `smith-ext/1` stdio runner for JavaScript and TypeScript
//! extensions.
//!
//! The zero-dependency SDK sources are compiled into the binary and written
//! to `<user_root>/extensions/.runner/` on first use, so an installed Smith
//! runs `.ts` extensions without a checkout or a package install. Discovery
//! skips dot-entries, so the runner is never mistaken for an extension.
//!
//! `SMITH_EXT_RUNNER` names another runner file, for SDK development. The
//! runner is never resolved from the session's project: repository content
//! would otherwise execute inside every trusted extension.

use std::path::{Path, PathBuf};

/// Environment variable naming an explicit runner entry.
pub(crate) const RUNNER_ENV: &str = "SMITH_EXT_RUNNER";
/// Directory under the user extensions directory holding the bundled SDK.
pub(crate) const RUNNER_DIR: &str = ".runner";

/// The bundled SDK, file by file. `runner.ts` imports its siblings.
const FILES: [(&str, &str); 6] = [
    (
        "host.ts",
        include_str!("../../../../packages/smith-ext-sdk/src/host.ts"),
    ),
    (
        "index.ts",
        include_str!("../../../../packages/smith-ext-sdk/src/index.ts"),
    ),
    (
        "protocol.ts",
        include_str!("../../../../packages/smith-ext-sdk/src/protocol.ts"),
    ),
    (
        "runner.ts",
        include_str!("../../../../packages/smith-ext-sdk/src/runner.ts"),
    ),
    (
        "sdk.ts",
        include_str!("../../../../packages/smith-ext-sdk/src/sdk.ts"),
    ),
    (
        "server.ts",
        include_str!("../../../../packages/smith-ext-sdk/src/server.ts"),
    ),
];

/// The runner entry for this session: `SMITH_EXT_RUNNER`, or the bundled SDK
/// materialized under `user_root`.
pub(crate) fn path(user_root: &Path) -> Result<PathBuf, String> {
    if let Some(value) = std::env::var_os(RUNNER_ENV).filter(|value| !value.is_empty()) {
        let path = PathBuf::from(value);
        return if path.is_file() {
            Ok(path)
        } else {
            Err(format!(
                "`{RUNNER_ENV}` names `{}`, which is not a file",
                path.display()
            ))
        };
    }
    materialize(&smith_config::extensions::user_extensions_dir(user_root).join(RUNNER_DIR))
}

/// Writes any bundled file that is missing or differs, atomically, and
/// returns the runner entry.
pub(crate) fn materialize(dir: &Path) -> Result<PathBuf, String> {
    let failed = |error: std::io::Error| {
        format!(
            "the extension runner cannot be written to {}: {error}",
            dir.display()
        )
    };
    std::fs::create_dir_all(dir).map_err(failed)?;
    for (name, text) in FILES {
        let target = dir.join(name);
        if std::fs::read(&target).is_ok_and(|current| current == text.as_bytes()) {
            continue;
        }
        let staged = dir.join(format!(".{name}.{}.tmp", std::process::id()));
        std::fs::write(&staged, text).map_err(failed)?;
        if let Err(error) = std::fs::rename(&staged, &target) {
            let _ = std::fs::remove_file(&staged);
            return Err(failed(error));
        }
    }
    Ok(dir.join("runner.ts"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_sdk_is_written_once_and_repaired_when_edited() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(RUNNER_DIR);
        let runner = materialize(&dir).unwrap();
        assert_eq!(runner, dir.join("runner.ts"));
        for (name, text) in FILES {
            assert_eq!(std::fs::read_to_string(dir.join(name)).unwrap(), text);
        }
        std::fs::write(dir.join("server.ts"), "tampered").unwrap();
        materialize(&dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("server.ts")).unwrap(),
            FILES[5].1
        );
        assert!(
            std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .all(|entry| !entry.file_name().to_string_lossy().ends_with(".tmp"))
        );
    }

    #[test]
    fn the_runner_imports_only_bundled_siblings() {
        let bundled = FILES.map(|(name, _)| name);
        for (name, text) in FILES {
            for line in text.lines().filter(|line| line.contains(" from \"./")) {
                let imported = line
                    .split("from \"./")
                    .nth(1)
                    .and_then(|rest| rest.split('"').next())
                    .unwrap_or_default();
                assert!(
                    bundled.contains(&imported),
                    "{name} imports `{imported}`, which is not bundled"
                );
            }
        }
    }
}
