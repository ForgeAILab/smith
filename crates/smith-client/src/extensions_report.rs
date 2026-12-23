//! Process, WASM, and native extension listings, independent of a terminal.
//!
//! Tier labels state isolation honestly: a subprocess extension has host OS
//! access and is never described as sandboxed.

use smith_module::{ModuleOrigin, ModuleState};

/// Stderr lines a listing shows, counted from the newest line.
pub const MAX_STDERR_TAIL_LINES: usize = 12;
/// Characters a listing shows from one stderr line.
pub const MAX_STDERR_LINE_CHARS: usize = 240;

/// Where an extension's code runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionTier {
    /// A brokered subprocess with the host process's OS access.
    Process,
    /// A WASM component whose system access is confined.
    Wasm,
    /// First-party code compiled into Smith.
    BuiltIn,
    /// Native third-party code compiled into this build.
    ThirdParty,
}

impl ExtensionTier {
    /// The tier from a module's build or install provenance.
    pub fn from_origin(origin: &ModuleOrigin) -> Self {
        match origin {
            ModuleOrigin::ProcessHost { .. } => Self::Process,
            ModuleOrigin::Sandboxed { .. } => Self::Wasm,
            ModuleOrigin::FirstParty => Self::BuiltIn,
            ModuleOrigin::ThirdParty { .. } => Self::ThirdParty,
        }
    }

    /// Short badge, using the `/modules` origin vocabulary.
    pub fn label(self) -> &'static str {
        match self {
            Self::Process => "process",
            Self::Wasm => "sandboxed",
            Self::BuiltIn => "first-party",
            Self::ThirdParty => "third-party",
        }
    }

    /// What the tier can reach, in plain words.
    pub fn isolation(self) -> &'static str {
        match self {
            Self::Process => "subprocess with your OS access; not sandboxed",
            Self::Wasm => "WASM component; system access confined",
            Self::BuiltIn => "compiled into Smith",
            Self::ThirdParty => "native code compiled into this build",
        }
    }
}

/// Where an extension was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionSourceKind {
    /// `~/.smith/extensions/`, owned by the user.
    UserLocal,
    /// `.smith/extensions/`, admitted only by hash-bound trust.
    ProjectLocal,
    /// An installed plugin bundle, by name.
    Plugin(String),
}

impl ExtensionSourceKind {
    /// Readable source.
    pub fn label(&self) -> String {
        match self {
            Self::UserLocal => "user · ~/.smith/extensions".into(),
            Self::ProjectLocal => "project · .smith/extensions".into(),
            Self::Plugin(name) => format!("plugin {name}"),
        }
    }
}

/// An extension's mount and admission outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionStatus {
    /// Mounted and serving its contributions.
    Active,
    /// Configuration turned it off.
    Off,
    /// Present but not mounted, with the reason.
    Inactive(String),
    /// No trust decision covers this content.
    Untrusted,
    /// Content differs from the confirmed digest.
    Changed,
    /// Starting or running it failed, with the reason.
    Failed(String),
}

impl ExtensionStatus {
    /// The status from a module's current mount state.
    pub fn from_module_state(state: &ModuleState) -> Self {
        match state {
            ModuleState::Mounted => Self::Active,
            ModuleState::Off => Self::Off,
            ModuleState::NotBuilt => Self::Inactive("not supported in this build".into()),
            ModuleState::Failed { reason } => Self::Failed(reason.clone()),
            state @ (ModuleState::Blocked { .. } | ModuleState::Inactive { .. }) => {
                let label = crate::modules_report::state_label(state);
                let reason = label
                    .split_once(" · ")
                    .map_or(label.as_str(), |(_, reason)| reason);
                Self::Inactive(reason.to_owned())
            }
        }
    }
}

/// One extension, with everything a listing shows about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionRow {
    /// Stable extension or module id.
    pub id: String,
    /// Where its code runs.
    pub tier: ExtensionTier,
    /// Where it was found.
    pub source: ExtensionSourceKind,
    /// One-line description.
    pub description: String,
    /// Mount and admission outcome.
    pub status: ExtensionStatus,
    /// Effective grants, in plain words.
    pub capabilities: Vec<String>,
    /// Requested grants the user's configuration withholds.
    pub withheld_capabilities: Vec<String>,
    /// Qualified executable commands, without the slash.
    pub commands: Vec<String>,
    /// Contribution and health diagnostics.
    pub diagnostics: Vec<String>,
    /// Retained, already-redacted stderr lines, oldest first.
    pub stderr_tail: Vec<String>,
}

impl ExtensionRow {
    /// Readable status with the action that resolves it.
    pub fn status_label(&self) -> String {
        let review = match &self.source {
            ExtensionSourceKind::Plugin(name) => format!("run `smith plugin update {name}`"),
            ExtensionSourceKind::UserLocal | ExtensionSourceKind::ProjectLocal => {
                format!("review with `/extensions trust {}`", self.id)
            }
        };
        match &self.status {
            ExtensionStatus::Active => "active".into(),
            ExtensionStatus::Off => "off".into(),
            ExtensionStatus::Inactive(reason) => format!("inactive · {reason}"),
            ExtensionStatus::Untrusted => format!("untrusted · {review}"),
            ExtensionStatus::Changed => format!("changed · content changed; {review}"),
            ExtensionStatus::Failed(reason) => format!("failed · {reason}"),
        }
    }

    /// The newest stderr lines a listing shows, and how many older lines it omits.
    /// Control characters are removed and long lines end in `…`.
    pub fn stderr_window(&self) -> (usize, Vec<String>) {
        let omitted = self.stderr_tail.len().saturating_sub(MAX_STDERR_TAIL_LINES);
        let lines = self.stderr_tail[omitted..]
            .iter()
            .map(|line| display_line(line))
            .collect();
        (omitted, lines)
    }
}

/// A local extension Smith found but could not read or admit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionProblem {
    /// Extension name, from its file or directory.
    pub name: String,
    /// Where it was found, when known.
    pub path: Option<String>,
    /// Why it was not loaded.
    pub reason: String,
}

/// Typed `/extensions` content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtensionsReport {
    /// Extensions in deterministic id order.
    pub rows: Vec<ExtensionRow>,
    /// Local extensions that could not be loaded.
    pub problems: Vec<ExtensionProblem>,
    /// Resolved script runtime (for example `bun 1.2`), when one was needed.
    pub runtime_label: Option<String>,
    /// Project or profile settings ignored because they would widen grants.
    pub ignored_settings: Vec<String>,
}

/// Shared guidance for listing surfaces.
pub const GUIDANCE: &str = "Use `/extensions trust NAME` to review a project extension; \
`/extensions reload` applies local edits at the next idle boundary.";

/// Plain rendering shared by headless output and transcript capture.
pub fn render_plain(report: &ExtensionsReport) -> String {
    let mut lines = Vec::new();
    if report.rows.is_empty() && report.problems.is_empty() {
        lines.push(
            "no extensions are installed; add one under ~/.smith/extensions or .smith/extensions"
                .to_owned(),
        );
    }
    for row in &report.rows {
        lines.push(format!(
            "{} · {} · {}",
            row.id,
            row.tier.label(),
            row.status_label()
        ));
        if !row.description.is_empty() {
            lines.push(format!("  {}", single_line(&row.description)));
        }
        lines.push(format!("  tier: {}", row.tier.isolation()));
        lines.push(format!("  source: {}", row.source.label()));
        for (label, value) in row_fields(row) {
            lines.push(format!("  {label}: {value}"));
        }
        let (omitted, stderr) = row.stderr_window();
        if !stderr.is_empty() {
            lines.push(format!("  {}:", stderr_heading(omitted, stderr.len())));
            lines.extend(stderr.into_iter().map(|line| format!("    {line}")));
        }
    }
    if !report.problems.is_empty() {
        lines.push("not loaded".to_owned());
        lines.extend(report.problems.iter().map(problem_line));
    }
    if let Some(runtime) = &report.runtime_label {
        lines.push(format!("script runtime: {runtime}"));
    }
    if !report.ignored_settings.is_empty() {
        lines.push("ignored settings (only your user configuration can narrow grants)".to_owned());
        lines.extend(
            report
                .ignored_settings
                .iter()
                .map(|setting| format!("  {setting}")),
        );
    }
    lines.push(GUIDANCE.to_owned());
    lines.join("\n")
}

/// Labelled per-row fields shared by the plain and terminal renderers.
pub fn row_fields(row: &ExtensionRow) -> Vec<(&'static str, String)> {
    let mut fields = vec![(
        "capabilities",
        if row.capabilities.is_empty() {
            "none".to_owned()
        } else {
            row.capabilities.join(", ")
        },
    )];
    if !row.withheld_capabilities.is_empty() {
        fields.push(("withheld by you", row.withheld_capabilities.join(", ")));
    }
    if !row.commands.is_empty() {
        fields.push((
            "commands",
            row.commands
                .iter()
                .map(|command| format!("/{command}"))
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    fields.extend(
        row.diagnostics
            .iter()
            .map(|diagnostic| ("diagnostic", single_line(diagnostic))),
    );
    fields
}

/// Heading for a bounded stderr tail.
pub fn stderr_heading(omitted: usize, shown: usize) -> String {
    let shown = crate::plural(shown, "line", "lines");
    if omitted == 0 {
        format!("stderr (last {shown})")
    } else {
        format!(
            "stderr (last {shown}; {} in the session log)",
            crate::plural(omitted, "earlier line", "earlier lines")
        )
    }
}

/// One not-loaded entry.
pub fn problem_line(problem: &ExtensionProblem) -> String {
    match &problem.path {
        Some(path) => format!("  {} · {} · {path}", problem.name, problem.reason),
        None => format!("  {} · {}", problem.name, problem.reason),
    }
}

fn single_line(text: &str) -> String {
    text.split(['\n', '\r'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn display_line(line: &str) -> String {
    let clean = line
        .chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect::<String>();
    if clean.chars().count() > MAX_STDERR_LINE_CHARS {
        let mut clipped = clean
            .chars()
            .take(MAX_STDERR_LINE_CHARS - 1)
            .collect::<String>();
        clipped.push('…');
        clipped
    } else {
        clean
    }
}

#[cfg(test)]
#[path = "extensions_report/tests.rs"]
mod tests;
