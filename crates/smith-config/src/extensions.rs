//! Local process-extension discovery.
//!
//! Two directories hold local extensions:
//!
//! - `~/.smith/extensions/` — the **user** layer. These files belong to the
//!   user; the surface that loads them still confirms requested capabilities
//!   before granting them.
//! - `<project>/.smith/extensions/` — the **project** layer. This is
//!   repository content, so an extension stays inert until the user trusts its
//!   exact digest (see [`project_extension_executable`]).
//!
//! Inside either directory, an extension is one of:
//!
//! - a single script, `<name>.ts`, `<name>.js`, or `<name>.mjs`, with an
//!   optional companion `<name>.ext.json` declaring `description`, `args`, and
//!   `capabilities`. Without a companion it requests **no** capabilities.
//! - a directory, `<name>/`, with an optional `extension.json` (or a plugin
//!   manifest at `.smith-plugin/plugin.json` declaring one process module)
//!   naming an `entry` script or a `command`. Without a manifest, an
//!   `index.ts`, `index.js`, or `index.mjs` inside it is the entry and the
//!   extension requests no capabilities.
//!
//! Discovery reads and digests files; it never runs anything. A malformed
//! extension is reported as a [`LocalExtensionProblem`] and never prevents its
//! neighbours from loading. Every path is confined: a symlink or `..` that
//! leaves the extension's directory refuses that extension rather than
//! following it.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::trust::{ContentDigest, Executable, ExecutableKind};

/// Label prefix of a host an extension may contact.
pub const NETWORK_LABEL: &str = "network: ";
/// Label prefix of a host an extension may send task data to.
pub const EGRESS_LABEL: &str = "send task data to: ";

/// The directory name, inside `~/.smith/` or `<project>/.smith/`, that holds
/// local extensions.
pub const EXTENSIONS_DIR: &str = "extensions";

/// Script file extensions a single-file extension may use.
const SCRIPT_EXTENSIONS: &[&str] = &["ts", "js", "mjs"];
/// Companion manifest suffix for a single-file extension.
const COMPANION_SUFFIX: &str = ".ext.json";
/// Manifest file inside a directory extension.
const DIRECTORY_MANIFEST: &str = "extension.json";
/// Plugin manifest inside a directory extension.
const PLUGIN_MANIFEST: &str = ".smith-plugin/plugin.json";
/// Implicit entries for a directory without a manifest, in preference order.
const INDEX_FILES: &[&str] = &["index.ts", "index.js", "index.mjs"];
/// Directory entries a directory digest never descends into. Each one found is
/// reported in [`LocalExtension::undigested`]. A git repository can carry the
/// metadata directories of other version-control systems, so those are digested.
const UNDIGESTED: &[&str] = &[".git", "node_modules"];
/// Digest domain separator; bump it if the digested layout ever changes.
const DIGEST_DOMAIN: &[u8] = b"smith-local-extension-v1";

const MAX_NAME_BYTES: usize = 64;
const MAX_ENDPOINTS: usize = 32;
const MAX_ENDPOINT_BYTES: usize = 253;
const MAX_ARGS: usize = 64;
const MAX_ARG_BYTES: usize = 4096;
const MAX_COMMAND_BYTES: usize = 256;
const MAX_DESCRIPTION_BYTES: usize = 1024;
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_DIRECTORY_FILES: usize = 4096;
const MAX_DIRECTORY_BYTES: u64 = 64 * 1024 * 1024;

/// Which directory an extension was found in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalExtensionLayer {
    /// `~/.smith/extensions/`: user-owned files.
    User,
    /// `<project>/.smith/extensions/`: repository content, trust-gated.
    Project,
}

impl LocalExtensionLayer {
    /// The layer's stable name, as listings spell it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
        }
    }
}

/// How an extension is laid out on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalExtensionLayout {
    /// One script, optionally with a `<name>.ext.json` companion.
    SingleFile,
    /// A directory, optionally with a manifest.
    Directory,
}

/// How an extension's process is launched. Discovery never launches it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalExtensionLaunch {
    /// A confined script run by the resolved JavaScript/TypeScript runner.
    Entry {
        /// Canonical script path, inside [`LocalExtension::root`].
        path: PathBuf,
        /// The script's path relative to [`LocalExtension::root`], with `/`
        /// separators.
        relative: String,
        /// Arguments appended after the script.
        args: Vec<String>,
    },
    /// An explicit executable, resolved from the user's environment.
    Command {
        /// Executable to run.
        command: String,
        /// Arguments appended after the executable.
        args: Vec<String>,
    },
}

/// Smith broker capabilities an extension requests.
///
/// The field names match plugin module capability requests exactly. The
/// default is no capability at all, which is what an extension without a
/// manifest receives.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalExtensionCapabilities {
    /// Exact lowercase HTTPS hosts or exact `http://host:port` origins.
    #[serde(default)]
    pub network: Vec<String>,
    /// Exact destinations to which task data may be sent.
    #[serde(default)]
    pub data_egress: Vec<String>,
    /// Read confined workspace files.
    #[serde(default)]
    pub workspace_read: bool,
    /// Write confined workspace files.
    #[serde(default)]
    pub workspace_write: bool,
    /// Read extension data files and key-value storage.
    #[serde(default)]
    pub plugin_data_read: bool,
    /// Write extension data files and key-value storage.
    #[serde(default)]
    pub plugin_data_write: bool,
    /// Read recent history in the current session.
    #[serde(default)]
    pub session_history: bool,
    /// Send data to the active model provider, without receiving credentials.
    #[serde(default)]
    pub model: bool,
    /// Notify the live session.
    #[serde(default)]
    pub session_notify: bool,
}

impl LocalExtensionCapabilities {
    /// Whether nothing at all is requested.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Plain words for every requested capability, in deterministic order.
    pub fn labels(&self) -> Vec<String> {
        let mut labels = Vec::new();
        for (enabled, label) in [
            (self.workspace_read, "read files in the workspace"),
            (self.workspace_write, "write files in the workspace"),
            (
                self.plugin_data_read,
                "read extension data and key-value storage",
            ),
            (
                self.plugin_data_write,
                "write extension data and key-value storage",
            ),
            (self.session_history, "read recent session history"),
            (self.model, "send data to the active model provider"),
            (
                self.session_notify,
                "notify the live session and start turns",
            ),
        ] {
            if enabled {
                labels.push(label.to_owned());
            }
        }
        for (kind, values) in [
            (NETWORK_LABEL, &self.network),
            (EGRESS_LABEL, &self.data_egress),
        ] {
            labels.extend(values.iter().map(|host| format!("{kind}{host}")));
        }
        labels
    }

    /// Normalizes and checks requested endpoints exactly as plugin module
    /// capabilities are checked: sorted, deduplicated, at most 32 per list,
    /// each an exact lowercase host or an exact `http://` origin.
    fn validate(&mut self) -> Result<(), String> {
        for endpoints in [&mut self.network, &mut self.data_egress] {
            endpoints.sort();
            endpoints.dedup();
            if endpoints.len() > MAX_ENDPOINTS {
                return Err(format!("at most {MAX_ENDPOINTS} endpoints per capability"));
            }
            for endpoint in endpoints.iter() {
                validate_endpoint(endpoint)?;
            }
        }
        Ok(())
    }
}

/// One discovered local extension, digested and not running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalExtension {
    /// Stable name: the script's stem or the directory's name.
    pub name: String,
    /// Which directory it was found in.
    pub layer: LocalExtensionLayer,
    /// Single script or directory.
    pub layout: LocalExtensionLayout,
    /// Canonical confinement root and working directory: the extension's own
    /// directory, or the `extensions/` directory for a single script.
    pub root: PathBuf,
    /// Canonical manifest path, when one was read.
    pub manifest: Option<PathBuf>,
    /// Author-supplied description, when the manifest gives one.
    pub description: Option<String>,
    /// How the process would be launched.
    pub launch: LocalExtensionLaunch,
    /// Requested broker capabilities; empty without a manifest.
    pub capabilities: LocalExtensionCapabilities,
    /// SHA-256 identity of the content a trust or capability decision covers.
    ///
    /// A single script's digest covers the script and its companion manifest.
    /// A directory's digest covers every confined file inside it except what
    /// [`Self::undigested`] lists; its entry script is always covered, even
    /// when it lives under `node_modules/`.
    pub digest: ContentDigest,
    /// Relative paths of every `.git` and `node_modules` the digest skips, at
    /// any depth, in order. Changes there need no new review.
    pub undigested: Vec<String>,
}

impl LocalExtension {
    /// The trust-store identity of a project extension. `None` for user
    /// extensions, whose files are the user's own and are not project-trusted.
    pub fn project_executable(&self) -> Option<Executable> {
        (self.layer == LocalExtensionLayer::Project)
            .then(|| project_extension_executable(&self.name, &self.digest))
    }
}

/// The trust-store identity of the project extension `name` with `digest`.
///
/// The label stays the same across content changes, so a rewritten extension
/// reads as the same extension with a changed digest rather than a new one.
pub fn project_extension_executable(name: &str, digest: &ContentDigest) -> Executable {
    Executable::new(
        ExecutableKind::Extension,
        format!("project-ext:{name}"),
        digest.clone(),
    )
}

/// An extension that was found but cannot load, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalExtensionProblem {
    /// Which directory it was found in.
    pub layer: LocalExtensionLayer,
    /// The extension's name, or the entry's file name when no name applies.
    pub name: String,
    /// The path that was inspected.
    pub path: PathBuf,
    /// Why it was refused.
    pub reason: String,
}

/// Most characters a review or listing shows of one launch target or path.
const MAX_LABEL_CHARS: usize = 600;
/// How many of them show the end of a text that was cut.
const TAIL_CHARS: usize = 100;
/// Hosts a review names before it only counts the rest.
const HOSTS_SHOWN: usize = 4;

/// Cuts `text` to about `limit` characters. The end stays visible, because a
/// harmless beginning may be followed by what really matters.
pub fn cut_text(text: &str, limit: usize) -> String {
    let length = text.chars().count();
    if length <= limit {
        return text.to_owned();
    }
    let tail = TAIL_CHARS.min(limit / 2);
    let head = limit - tail;
    format!(
        "{}… (+{} characters not shown) …{}",
        text.chars().take(head).collect::<String>(),
        length - limit,
        text.chars().skip(length - tail).collect::<String>()
    )
}

/// A component's name in a review. Some kinds have no length limit, and a name
/// stands before the facts about it.
pub fn name_text(name: &str) -> String {
    cut_text(&display_text(name), 160)
}

/// Requested or granted capabilities as a review shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityText {
    /// Every capability in plain words, with hosts only counted, or `none`.
    pub summary: String,
    /// The hosts themselves, one entry per kind, each cut with a count. A
    /// manifest may name many long ones, so they belong after everything else
    /// the reader decides on.
    pub hosts: Vec<String>,
}

/// Splits capability labels into what must be read first and the host lists.
pub fn capability_text(labels: &[String]) -> CapabilityText {
    let mut summary = Vec::new();
    let mut hosts = Vec::new();
    for label in labels {
        if !label.starts_with(NETWORK_LABEL) && !label.starts_with(EGRESS_LABEL) {
            summary.push(label.clone());
        }
    }
    for (prefix, counted) in [
        (NETWORK_LABEL, "network access to"),
        (EGRESS_LABEL, "send task data to"),
    ] {
        let named = labels
            .iter()
            .filter_map(|label| label.strip_prefix(prefix))
            .collect::<Vec<_>>();
        if named.is_empty() {
            continue;
        }
        summary.push(format!(
            "{counted} {} host{}",
            named.len(),
            if named.len() == 1 { "" } else { "s" }
        ));
        let mut text = format!(
            "{prefix}{}",
            named[..named.len().min(HOSTS_SHOWN)].join(", ")
        );
        if named.len() > HOSTS_SHOWN {
            text.push_str(&format!(
                " and {} more, listed in the manifest",
                named.len() - HOSTS_SHOWN
            ));
        }
        hosts.push(text);
    }
    CapabilityText {
        summary: if summary.is_empty() {
            "none".to_owned()
        } else {
            summary.join(", ")
        },
        hosts,
    }
}

/// Whether `ch` draws nothing, draws as blank without being whitespace, or
/// changes how its neighbours are drawn.
fn is_hidden(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{ad}'
                | '\u{34f}'
                | '\u{61c}'
                | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// A launch target as reviews and listings show it: the program, then each
/// argument, on one line.
///
/// Both come from a manifest the reader is about to judge, so nothing in them
/// may pass for other text. A part with anything unusual is quoted. Inside the
/// quotes only a single ordinary space stays a space: runs of spaces, other
/// blanks, and invisible or direction-changing characters are escaped, or
/// wrapping could turn them into the start of a row. Long labels are cut in the
/// middle, and say how much is missing.
pub fn launch_label(program: &str, args: &[String]) -> String {
    let label = std::iter::once(program)
        .chain(args.iter().map(String::as_str))
        .map(label_part)
        .collect::<Vec<_>>()
        .join(" ");
    cut_text(&label, MAX_LABEL_CHARS)
}

fn label_part(part: &str) -> String {
    let unusual = |ch: char| ch.is_whitespace() || is_hidden(ch) || matches!(ch, '"' | '\\');
    if !part.is_empty() && !part.contains(unusual) {
        return part.to_owned();
    }
    let mut out = String::from("\"");
    let mut chars = part.chars().peekable();
    let mut after_space = false;
    while let Some(ch) = chars.next() {
        let alone = ch == ' ' && !after_space && chars.peek() != Some(&' ');
        after_space = ch == ' ';
        if matches!(ch, '"' | '\\') {
            out.push('\\');
            out.push(ch);
        } else if alone || !unusual(ch) {
            out.push(ch);
        } else if ch.is_control() {
            out.extend(ch.escape_default());
        } else {
            out.extend(ch.escape_unicode());
        }
    }
    out.push('"');
    out
}

/// One line of a report, made safe as a whole: [`display_text`], but keeping
/// its own indentation. Applying it to finished lines means no field in them
/// can be forgotten.
pub fn display_line(line: &str) -> String {
    let text = line.trim_start_matches(' ');
    let mut out = " ".repeat(line.len() - text.len());
    out.push_str(&display_text(text));
    out
}

/// Text a repository or an extension author chose, made safe to print on one
/// line: control, invisible, and direction-changing characters are escaped,
/// and every run of blanks becomes one space, so a file name or description
/// cannot start a line of its own.
pub fn display_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if is_hidden(ch) {
            out.extend(ch.escape_default());
        } else if ch.is_whitespace() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Everything found in the user and project extension directories.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalExtensionDiscovery {
    /// Loadable extensions: user layer first, then project, each by name.
    pub extensions: Vec<LocalExtension>,
    /// Refused extensions, in the same order.
    pub problems: Vec<LocalExtensionProblem>,
}

impl LocalExtensionDiscovery {
    /// The extension named `name` in `layer`, when one loaded.
    pub fn get(&self, layer: LocalExtensionLayer, name: &str) -> Option<&LocalExtension> {
        self.extensions
            .iter()
            .find(|extension| extension.layer == layer && extension.name == name)
    }
}

/// `<user_root>/extensions`, where `user_root` is Smith's user directory
/// (normally `~/.smith`).
pub fn user_extensions_dir(user_root: &Path) -> PathBuf {
    user_root.join(EXTENSIONS_DIR)
}

/// `<project_root>/.smith/extensions`.
pub fn project_extensions_dir(project_root: &Path) -> PathBuf {
    project_root.join(".smith").join(EXTENSIONS_DIR)
}

/// Discovers local extensions in `<user_root>/extensions/` and, when a
/// project is open, `<project_root>/.smith/extensions/`.
///
/// Missing directories contribute nothing. When the project directory is the
/// user directory (a session opened in `~`), it is discovered once, as the
/// user layer.
pub fn discover_local_extensions(
    user_root: &Path,
    project_root: Option<&Path>,
) -> LocalExtensionDiscovery {
    let mut discovery = LocalExtensionDiscovery::default();
    let user_dir = user_extensions_dir(user_root);
    let user_canonical = user_dir.canonicalize().ok();
    discover_layer(LocalExtensionLayer::User, &user_dir, None, &mut discovery);
    if let Some(project_root) = project_root {
        let project_dir = project_extensions_dir(project_root);
        let same_as_user = user_canonical
            .as_ref()
            .is_some_and(|user| project_dir.canonicalize().ok().as_ref() == Some(user));
        if !same_as_user {
            discover_layer(
                LocalExtensionLayer::Project,
                &project_dir,
                Some(project_root),
                &mut discovery,
            );
        }
    }
    discovery
}

/// One directory entry that names, or helps describe, an extension.
enum Candidate {
    Script { path: PathBuf, file_name: String },
    Directory { path: PathBuf },
}

impl Candidate {
    fn spelling(&self) -> String {
        match self {
            Self::Script { file_name, .. } => file_name.clone(),
            Self::Directory { path } => format!(
                "{}/",
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ),
        }
    }
}

fn discover_layer(
    layer: LocalExtensionLayer,
    dir: &Path,
    project_root: Option<&Path>,
    discovery: &mut LocalExtensionDiscovery,
) {
    let problem = |name: &str, path: &Path, reason: String| LocalExtensionProblem {
        layer,
        name: display_text(name),
        path: path.to_path_buf(),
        reason: display_text(&reason),
    };
    match fs::symlink_metadata(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            discovery.problems.push(problem(
                EXTENSIONS_DIR,
                dir,
                format!("the extensions directory cannot be read: {error}"),
            ));
            return;
        }
        Ok(_) => {}
    }
    let root = match dir.canonicalize() {
        Ok(root) if root.is_dir() => root,
        Ok(_) => {
            discovery.problems.push(problem(
                EXTENSIONS_DIR,
                dir,
                "the extensions path is not a directory".to_owned(),
            ));
            return;
        }
        Err(error) => {
            discovery.problems.push(problem(
                EXTENSIONS_DIR,
                dir,
                format!("the extensions directory cannot be resolved: {error}"),
            ));
            return;
        }
    };
    if let Some(project_root) = project_root {
        let inside = project_root
            .canonicalize()
            .is_ok_and(|project| root.starts_with(project));
        if !inside {
            discovery.problems.push(problem(
                EXTENSIONS_DIR,
                dir,
                "the project extensions directory resolves outside the project, so the project's trust cannot cover it".to_owned(),
            ));
            return;
        }
    }
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) => {
            discovery.problems.push(problem(
                EXTENSIONS_DIR,
                dir,
                format!("the extensions directory cannot be listed: {error}"),
            ));
            return;
        }
    };

    let mut names: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => match entry.file_name().into_string() {
                Ok(name) => names.push((name, entry.path())),
                Err(name) => discovery.problems.push(problem(
                    &name.to_string_lossy(),
                    &entry.path(),
                    "extension names must be UTF-8".to_owned(),
                )),
            },
            Err(error) => discovery.problems.push(problem(
                EXTENSIONS_DIR,
                dir,
                format!("the extensions directory cannot be listed: {error}"),
            )),
        }
    }
    names.sort();

    let mut candidates: BTreeMap<String, Vec<Candidate>> = BTreeMap::new();
    let mut companions: BTreeMap<String, PathBuf> = BTreeMap::new();
    for (file_name, path) in names {
        if file_name.starts_with('.') {
            continue;
        }
        if let Some(name) = file_name.strip_suffix(COMPANION_SUFFIX) {
            companions.insert(name.to_owned(), path);
            continue;
        }
        let script_stem = script_stem(&file_name);
        match fs::metadata(&path) {
            Ok(metadata) if metadata.is_dir() => candidates
                .entry(file_name.clone())
                .or_default()
                .push(Candidate::Directory { path }),
            Ok(metadata) if metadata.is_file() => {
                if let Some(stem) = script_stem {
                    candidates
                        .entry(stem.to_owned())
                        .or_default()
                        .push(Candidate::Script {
                            path,
                            file_name: file_name.clone(),
                        });
                }
            }
            Ok(_) => {
                if let Some(stem) = script_stem {
                    discovery.problems.push(problem(
                        stem,
                        &path,
                        "the extension is not a regular file".to_owned(),
                    ));
                }
            }
            // A dangling link is only worth reporting when it looks like an
            // extension; a stale README link is not one.
            Err(error) => {
                if let Some(stem) =
                    script_stem.or((!file_name.contains('.')).then_some(&*file_name))
                {
                    discovery.problems.push(problem(
                        stem,
                        &path,
                        format!("the extension cannot be read: {error}"),
                    ));
                }
            }
        }
    }

    for (name, path) in &companions {
        let has_script = candidates
            .get(name)
            .is_some_and(|found| found.iter().any(|c| matches!(c, Candidate::Script { .. })));
        if !has_script {
            let reason = if candidates.contains_key(name) {
                format!(
                    "`{name}{COMPANION_SUFFIX}` applies only to single-file extensions; declare `{name}/` capabilities in `{name}/{DIRECTORY_MANIFEST}`"
                )
            } else {
                format!(
                    "`{name}{COMPANION_SUFFIX}` has no `{name}.ts`, `{name}.js`, or `{name}.mjs` beside it"
                )
            };
            discovery.problems.push(problem(name, path, reason));
        }
    }

    for (name, mut found) in candidates {
        if found.len() > 1 {
            let spellings = found
                .iter()
                .map(Candidate::spelling)
                .collect::<Vec<_>>()
                .join(", ");
            discovery.problems.push(problem(
                &name,
                &root.join(&name),
                format!("more than one extension is named `{name}` ({spellings}); keep one"),
            ));
            continue;
        }
        let Some(candidate) = found.pop() else {
            continue;
        };
        let path = match &candidate {
            Candidate::Script { path, .. } | Candidate::Directory { path } => path.clone(),
        };
        if let Err(reason) = validate_name(&name) {
            discovery.problems.push(problem(&name, &path, reason));
            continue;
        }
        let loaded = match candidate {
            Candidate::Script { path, file_name } => single_file(
                layer,
                &root,
                &name,
                &path,
                &file_name,
                companions.get(&name),
            ),
            Candidate::Directory { path } => directory(layer, &root, &name, &path),
        };
        match loaded {
            Ok(extension) => discovery.extensions.push(extension),
            Err(reason) => discovery.problems.push(problem(&name, &path, reason)),
        }
    }
}

/// The name a script file stands for, when it is a supported script and not a
/// TypeScript declaration file.
fn script_stem(file_name: &str) -> Option<&str> {
    let (stem, extension) = file_name.rsplit_once('.')?;
    (SCRIPT_EXTENSIONS.contains(&extension) && !stem.is_empty() && !stem.ends_with(".d"))
        .then_some(stem)
}

/// Names address `<name>:<command>` and trust labels, so they stay plain.
fn validate_name(name: &str) -> Result<(), String> {
    let valid = !name.is_empty()
        && name.len() <= MAX_NAME_BYTES
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    if valid {
        Ok(())
    } else {
        Err(format!(
            "extension names must be 1–{MAX_NAME_BYTES} ASCII letters, digits, `-`, or `_`, starting with a letter or digit"
        ))
    }
}

/// Companion manifest for a single script.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompanionManifest {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    capabilities: LocalExtensionCapabilities,
}

/// `extension.json` inside a directory extension.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectoryManifest {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    entry: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    capabilities: LocalExtensionCapabilities,
}

/// One process module from a plugin manifest's `modules` array.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginProcessDeclaration {
    process: PluginProcessSpec,
    #[serde(default)]
    capabilities: LocalExtensionCapabilities,
    /// Accepted for plugin compatibility; a local extension is named by its
    /// directory.
    #[serde(default, rename = "name")]
    _name: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginProcessSpec {
    #[serde(default)]
    entry: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
}

fn single_file(
    layer: LocalExtensionLayer,
    root: &Path,
    name: &str,
    path: &Path,
    file_name: &str,
    companion: Option<&PathBuf>,
) -> Result<LocalExtension, String> {
    let entry = confined_file(root, path, file_name)?;
    let entry_bytes = read_bounded(&entry, MAX_FILE_BYTES, file_name)?;
    let mut parts = vec![
        DIGEST_DOMAIN.to_vec(),
        b"single-file".to_vec(),
        name.as_bytes().to_vec(),
        relative_to(root, &entry)?.into_bytes(),
        entry_bytes,
    ];
    let mut description = None;
    let mut args = Vec::new();
    let mut capabilities = LocalExtensionCapabilities::default();
    let mut manifest = None;
    if let Some(companion) = companion {
        let companion_name = format!("{name}{COMPANION_SUFFIX}");
        let companion_path = confined_file(root, companion, &companion_name)?;
        let bytes = read_bounded(&companion_path, MAX_MANIFEST_BYTES, &companion_name)?;
        let parsed: CompanionManifest = serde_json::from_slice(&bytes)
            .map_err(|error| format!("`{companion_name}` is invalid: {error}"))?;
        description = validate_description(parsed.description)?;
        args = validate_args(parsed.args)?;
        capabilities = parsed.capabilities;
        capabilities.validate()?;
        parts.push(b"manifest".to_vec());
        parts.push(bytes);
        manifest = Some(companion_path);
    }
    Ok(LocalExtension {
        name: name.to_owned(),
        layer,
        layout: LocalExtensionLayout::SingleFile,
        root: root.to_path_buf(),
        manifest,
        description,
        launch: LocalExtensionLaunch::Entry {
            relative: relative_to(root, &entry)?,
            path: entry,
            args,
        },
        capabilities,
        digest: ContentDigest::of_parts(parts.iter().map(Vec::as_slice)),
        undigested: Vec::new(),
    })
}

/// What a directory extension's manifest, if any, declared.
struct Declared {
    manifest: Option<PathBuf>,
    description: Option<String>,
    entry: Option<String>,
    command: Option<String>,
    args: Vec<String>,
    capabilities: LocalExtensionCapabilities,
}

fn directory(
    layer: LocalExtensionLayer,
    extensions_root: &Path,
    name: &str,
    path: &Path,
) -> Result<LocalExtension, String> {
    let root = path
        .canonicalize()
        .map_err(|error| format!("`{name}/` cannot be resolved: {error}"))?;
    if !root.starts_with(extensions_root) || root == extensions_root {
        return Err(format!(
            "`{name}/` resolves outside the extensions directory"
        ));
    }
    let declared = read_directory_manifest(&root, name)?;
    let mut capabilities = declared.capabilities;
    capabilities.validate()?;
    let args = validate_args(declared.args)?;
    let description = validate_description(declared.description)?;
    let launch = match (declared.entry, declared.command) {
        (Some(_), Some(_)) => {
            return Err("an extension cannot declare both `entry` and `command`".to_owned());
        }
        (None, None) => {
            if declared.manifest.is_some() {
                return Err("the manifest must declare `entry` or `command`".to_owned());
            }
            let index = INDEX_FILES
                .iter()
                .find(|index| root.join(index).is_file())
                .ok_or_else(|| {
                    format!(
                        "`{name}/` has no `{DIRECTORY_MANIFEST}`, `{PLUGIN_MANIFEST}`, `index.ts`, `index.js`, or `index.mjs`"
                    )
                })?;
            let entry = confined_file(&root, &root.join(index), index)?;
            LocalExtensionLaunch::Entry {
                relative: relative_to(&root, &entry)?,
                path: entry,
                args,
            }
        }
        (Some(entry), None) => {
            let path = entry_path(&root, &entry)?;
            LocalExtensionLaunch::Entry {
                relative: relative_to(&root, &path)?,
                path,
                args,
            }
        }
        (None, Some(command)) => {
            validate_command(&command)?;
            LocalExtensionLaunch::Command { command, args }
        }
    };
    let (digest, undigested) = directory_digest(&root, name, &launch)?;
    Ok(LocalExtension {
        name: name.to_owned(),
        layer,
        layout: LocalExtensionLayout::Directory,
        root,
        manifest: declared.manifest,
        description,
        launch,
        capabilities,
        digest,
        undigested,
    })
}

fn read_directory_manifest(root: &Path, name: &str) -> Result<Declared, String> {
    let extension_manifest = root.join(DIRECTORY_MANIFEST);
    let plugin_manifest = root.join(PLUGIN_MANIFEST);
    let has_extension = fs::symlink_metadata(&extension_manifest).is_ok();
    let has_plugin = fs::symlink_metadata(&plugin_manifest).is_ok();
    match (has_extension, has_plugin) {
        (true, true) => Err(format!(
            "`{name}/` declares both `{DIRECTORY_MANIFEST}` and `{PLUGIN_MANIFEST}`; keep one"
        )),
        (true, false) => {
            let path = confined_file(root, &extension_manifest, DIRECTORY_MANIFEST)?;
            let bytes = read_bounded(&path, MAX_MANIFEST_BYTES, DIRECTORY_MANIFEST)?;
            let parsed: DirectoryManifest = serde_json::from_slice(&bytes)
                .map_err(|error| format!("`{DIRECTORY_MANIFEST}` is invalid: {error}"))?;
            Ok(Declared {
                manifest: Some(path),
                description: parsed.description,
                entry: parsed.entry,
                command: parsed.command,
                args: parsed.args,
                capabilities: parsed.capabilities,
            })
        }
        (false, true) => {
            let path = confined_file(root, &plugin_manifest, PLUGIN_MANIFEST)?;
            let bytes = read_bounded(&path, MAX_MANIFEST_BYTES, PLUGIN_MANIFEST)?;
            let value: serde_json::Value = serde_json::from_slice(&bytes)
                .map_err(|error| format!("`{PLUGIN_MANIFEST}` is invalid: {error}"))?;
            let description = match value.get("description") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::String(text)) => Some(text.clone()),
                Some(_) => {
                    return Err(format!(
                        "`{PLUGIN_MANIFEST}` `description` must be a string"
                    ));
                }
            };
            let modules = value
                .get("modules")
                .and_then(serde_json::Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let [module] = modules else {
                return Err(format!(
                    "`{PLUGIN_MANIFEST}` must declare exactly one process module to run as a local extension; install other bundles with `smith plugin add`"
                ));
            };
            if module.get("wasm").is_some() || module.get("process").is_none() {
                return Err(format!(
                    "`{PLUGIN_MANIFEST}` declares a module that is not a process module; install WASM bundles with `smith plugin add`"
                ));
            }
            let parsed: PluginProcessDeclaration =
                serde_json::from_value(module.clone()).map_err(|error| {
                    format!("`{PLUGIN_MANIFEST}` process module is invalid: {error}")
                })?;
            Ok(Declared {
                manifest: Some(path),
                description,
                entry: parsed.process.entry,
                command: parsed.process.command,
                args: parsed.process.args,
                capabilities: parsed.capabilities,
            })
        }
        (false, false) => Ok(Declared {
            manifest: None,
            description: None,
            entry: None,
            command: None,
            args: Vec::new(),
            capabilities: LocalExtensionCapabilities::default(),
        }),
    }
}

/// Resolves a manifest's `./`-relative entry inside `root`.
fn entry_path(root: &Path, value: &str) -> Result<PathBuf, String> {
    if !value.starts_with("./") || value.contains('\\') {
        return Err(format!("entry `{value}` must be ./-relative"));
    }
    let mut depth = 0usize;
    for component in Path::new(value).components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return Err(format!("entry `{value}` leaves the extension directory")),
        }
    }
    confined_file(root, &root.join(value), value)
}

/// Canonicalizes `path`, requires it inside `root`, and requires a regular file.
fn confined_file(root: &Path, path: &Path, shown: &str) -> Result<PathBuf, String> {
    let resolved = path
        .canonicalize()
        .map_err(|error| format!("`{shown}` cannot be resolved: {error}"))?;
    if !resolved.starts_with(root) {
        return Err(format!(
            "`{shown}` resolves outside the extension's directory"
        ));
    }
    if !resolved.is_file() {
        return Err(format!("`{shown}` is not a regular file"));
    }
    Ok(resolved)
}

/// `path` relative to `root`, with `/` separators.
fn relative_to(root: &Path, path: &Path) -> Result<String, String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| format!("`{}` is outside the extension's directory", path.display()))?;
    relative
        .components()
        .map(|part| {
            part.as_os_str()
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| "extension paths must be UTF-8".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|parts| parts.join("/"))
}

/// Reads at most `limit` bytes, refusing anything larger rather than
/// digesting a prefix of it.
fn read_bounded(path: &Path, limit: u64, shown: &str) -> Result<Vec<u8>, String> {
    let file =
        fs::File::open(path).map_err(|error| format!("`{shown}` cannot be read: {error}"))?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("`{shown}` cannot be read: {error}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("`{shown}` is larger than {limit} bytes"));
    }
    Ok(bytes)
}

/// Remaining room in one directory digest.
struct Budget {
    files: usize,
    bytes: u64,
}

fn directory_digest(
    root: &Path,
    name: &str,
    launch: &LocalExtensionLaunch,
) -> Result<(ContentDigest, Vec<String>), String> {
    let mut files = BTreeMap::new();
    let mut undigested = Vec::new();
    let mut budget = Budget {
        files: MAX_DIRECTORY_FILES,
        bytes: MAX_DIRECTORY_BYTES,
    };
    collect(
        root,
        root,
        &mut vec![root.to_path_buf()],
        &mut files,
        &mut undigested,
        &mut budget,
    )?;
    undigested.sort();
    if let LocalExtensionLaunch::Entry { path, relative, .. } = launch
        && !files.contains_key(relative)
    {
        files.insert(
            relative.clone(),
            read_bounded(path, MAX_FILE_BYTES, relative)?,
        );
    }
    let mut parts = vec![
        DIGEST_DOMAIN.to_vec(),
        b"directory".to_vec(),
        name.as_bytes().to_vec(),
    ];
    for (path, bytes) in files {
        parts.push(path.into_bytes());
        parts.push(bytes);
    }
    Ok((
        ContentDigest::of_parts(parts.iter().map(Vec::as_slice)),
        undigested,
    ))
}

fn collect(
    root: &Path,
    dir: &Path,
    parents: &mut Vec<PathBuf>,
    files: &mut BTreeMap<String, Vec<u8>>,
    undigested: &mut Vec<String>,
    budget: &mut Budget,
) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|error| format!("`{}` cannot be listed: {error}", dir.display()))?;
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("`{}` cannot be listed: {error}", dir.display()))?;
        if UNDIGESTED
            .iter()
            .any(|skipped| entry.file_name() == std::ffi::OsStr::new(skipped))
        {
            undigested.push(relative_to(root, &entry.path())?);
            continue;
        }
        let path = entry.path();
        let shown = relative_to(root, &path)?;
        let resolved = path
            .canonicalize()
            .map_err(|error| format!("`{shown}` cannot be resolved: {error}"))?;
        if !resolved.starts_with(root) {
            return Err(format!(
                "`{shown}` resolves outside the extension's directory"
            ));
        }
        let metadata = fs::metadata(&resolved)
            .map_err(|error| format!("`{shown}` cannot be read: {error}"))?;
        if metadata.is_dir() {
            if parents.contains(&resolved) {
                return Err(format!("`{shown}` is a symlink cycle"));
            }
            parents.push(resolved);
            collect(root, &path, parents, files, undigested, budget)?;
            parents.pop();
        } else if metadata.is_file() {
            budget.files = budget.files.checked_sub(1).ok_or_else(|| {
                format!("the extension directory holds more than {MAX_DIRECTORY_FILES} files")
            })?;
            let bytes = read_bounded(&resolved, MAX_FILE_BYTES, &shown)?;
            budget.bytes = budget
                .bytes
                .checked_sub(bytes.len() as u64)
                .ok_or_else(|| {
                    format!("the extension directory holds more than {MAX_DIRECTORY_BYTES} bytes")
                })?;
            files.insert(shown, bytes);
        } else {
            return Err(format!("`{shown}` is not a regular file or directory"));
        }
    }
    Ok(())
}

fn validate_description(description: Option<String>) -> Result<Option<String>, String> {
    match description {
        Some(text) if text.len() > MAX_DESCRIPTION_BYTES => Err(format!(
            "descriptions must be at most {MAX_DESCRIPTION_BYTES} bytes"
        )),
        Some(text) if text.trim().is_empty() => Ok(None),
        other => Ok(other.map(|text| display_text(&text))),
    }
}

fn validate_args(args: Vec<String>) -> Result<Vec<String>, String> {
    if args.len() > MAX_ARGS {
        return Err(format!("extensions accept at most {MAX_ARGS} arguments"));
    }
    if args.iter().any(|arg| arg.len() > MAX_ARG_BYTES) {
        return Err(format!(
            "extension arguments must be at most {MAX_ARG_BYTES} bytes"
        ));
    }
    if args.iter().any(|arg| arg.contains('\0')) {
        return Err("extension arguments must not contain NUL".to_owned());
    }
    Ok(args)
}

fn validate_command(command: &str) -> Result<(), String> {
    if command.trim().is_empty() {
        return Err("`command` must not be empty".to_owned());
    }
    if command.len() > MAX_COMMAND_BYTES {
        return Err(format!(
            "`command` must be at most {MAX_COMMAND_BYTES} bytes"
        ));
    }
    if command
        .bytes()
        .any(|byte| matches!(byte, b'\0' | b'\n' | b'\r'))
    {
        return Err("`command` must not contain NUL or newlines".to_owned());
    }
    Ok(())
}

/// An exact lowercase host, or an exact `http://host[:port]` origin.
fn validate_endpoint(endpoint: &str) -> Result<(), String> {
    if endpoint.len() > MAX_ENDPOINT_BYTES {
        return Err(format!(
            "network endpoints must be at most {MAX_ENDPOINT_BYTES} bytes"
        ));
    }
    if endpoint.starts_with("http://") {
        let url = url::Url::parse(endpoint).map_err(|_| "invalid HTTP origin".to_owned())?;
        if url.origin().ascii_serialization() != endpoint
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err("network HTTP grants must be exact origins".to_owned());
        }
        if url.host_str().is_none() {
            return Err("missing host".to_owned());
        }
        return Ok(());
    }
    if endpoint.is_empty()
        || endpoint.starts_with('.')
        || endpoint.ends_with('.')
        || !endpoint
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b".-".contains(&byte))
    {
        return Err("network grants must name exact lowercase hosts or HTTP origins".to_owned());
    }
    Ok(())
}

#[cfg(test)]
#[path = "extensions/tests.rs"]
mod tests;
