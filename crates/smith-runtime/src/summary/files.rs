//! Freeze working text at the canonical cut. Neither planning nor retry reads the file.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use agent_runtime::harness::{
    SemanticSummaryPolicy, SummaryAttachment, SummaryModelRequest, SummaryModelResponse,
};
use agent_runtime::registry::RegistryRevision;
use agent_runtime_core::content::{ContentPart, Message, ToolCall, ToolResultBlock};
use agent_runtime_core::event::{EventEnvelope, RuntimeEvent};
use agent_runtime_core::observer::EventObserver;
use agent_runtime_core::workspace::Workspace;
use smith_host::secrets::SecretFilter;
use smith_host::workspace::{FileVersion, ProjectWorkspace};
use smith_tools::ReadRecorder;

use crate::background_tasks::BackgroundServices;
use crate::session_history::LiveSessionHistory;

const MAX_BYTES: usize = smith_tools::support::MAX_READ_BYTES as usize;
// Same text estimate as SmithRequestSizer (CharRatioSizer).
const PER_FILE: usize = 5000 * 4;
const TOTAL: usize = 25000 * 4;
const STAMP: &str = " (as of this summary; version ";

pub(crate) struct WorkingSet {
    pub(crate) diagnostic: Arc<super::diagnostic::Diagnostic>,
    workspace: Option<ProjectWorkspace>,
    reads: Arc<ReadRecorder>,
    pending: Mutex<Vec<FileVersion>>,
    history: Arc<LiveSessionHistory>,
    background: Option<BackgroundServices>,
    secrets: SecretFilter,
    policy: SemanticSummaryPolicy,
    pub(super) reports: crate::rotation::AccountReports,
}

impl std::fmt::Debug for WorkingSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WorkingSet")
    }
}

impl WorkingSet {
    pub(crate) fn new(
        request: &crate::factory::RuntimeRequest,
        history: Arc<LiveSessionHistory>,
        policy: SemanticSummaryPolicy,
    ) -> Self {
        Self {
            diagnostic: Default::default(),
            workspace: request
                .workspace
                .as_deref()
                .and_then(ProjectWorkspace::from_workspace)
                .cloned(),
            reads: request.read_recorder.clone(),
            pending: Mutex::default(),
            history,
            background: request.background_services.clone(),
            secrets: request.secrets(),
            policy,
            reports: request.account_reports.clone(),
        }
    }

    fn read(&self, path: &Path) -> Option<smith_host::workspace::CapabilityRead> {
        let ws = self.workspace.as_ref()?;
        // A host-wide mount is not a blanket permission. Never follow a replaced
        // symlink out of the project, or infer a read grant from a failed call.
        if !path.starts_with(ws.root()) && self.reads.observation(path).is_none() {
            return None;
        }
        ws.read_bounded(path, MAX_BYTES).ok()
    }

    /// Revalidate just the version proof, never regenerate a projected attachment.
    pub(crate) fn restore(&self, attachments: &[SummaryAttachment]) {
        let Some(ws) = &self.workspace else { return };
        for item in attachments {
            if let Some((display, _)) = item.label.rsplit_once(STAMP)
                && let Ok(path) = ws.resolve(display)
                && let Some(file) = self.read(Path::new(&path))
                && item.label == label(display, &file.version)
            {
                self.reads.record(path.into(), true, file.version);
            }
        }
    }

    pub(super) fn attach(
        &self,
        request: &SummaryModelRequest,
        response: &mut SummaryModelResponse,
        input_budget: u64,
    ) {
        let mut pending = self.pending.lock().expect("summary reads");
        pending.clear();
        let p = &self.policy;
        let ceiling = (input_budget * u64::from(p.max_summary_percent) / 100) as usize;
        let mut left = p
            .max_attachment_chars
            .min((ceiling.saturating_sub(8) * 4).saturating_sub(response.text.chars().count()));
        let mut slots = p.max_attachments;
        let attachments = &mut response.attachments;
        for a in attachments.iter() {
            left = left.saturating_sub(a.label.chars().count() + a.text.chars().count() + 4);
            slots = slots.saturating_sub(1);
        }
        let clean = |s: String| self.secrets.filter(&s, "summary attachment").unwrap_or(s);
        // Todos already have an independent context contributor.
        let work = self
            .history
            .outstanding_work(self.background.as_ref(), &request.kept);
        if !work.is_empty() && slots > 0 && left > 80 {
            let text: String = clean(work).chars().take((left - 64).min(4000)).collect();
            left -= text.chars().count() + 64;
            slots -= 1;
            attachments.push(SummaryAttachment {
                label: "Outstanding work as of this summary".into(),
                text,
            });
        }
        let Some(ws) = &self.workspace else { return };
        left = left.min(TOTAL);
        slots = slots.min(8);
        let kept = exchanges(ws, &request.kept);
        let omitted = exchanges(ws, &request.omitted);
        let newest = || omitted.iter().rev();
        let mut seen = HashSet::new();
        for entry in newest()
            .filter(|e| e.edit())
            .chain(newest().filter(|e| !e.edit()))
        {
            if left < 128 || slots == 0 {
                break;
            }
            let path = &entry.path;
            if !seen.insert(path) {
                continue;
            }
            let Some(file) = self.read(path) else {
                continue;
            };
            if smith_tools::support::looks_binary(&file.bytes) {
                continue;
            }
            let Ok(text) = String::from_utf8(file.bytes) else {
                continue;
            };
            let text = clean(text);
            if kept.iter().any(|e| e.path == *path && e.shows(&text)) {
                continue;
            }
            let display = path
                .strip_prefix(ws.root())
                .unwrap_or(path)
                .to_string_lossy();
            if display.contains(char::is_control)
                || self.secrets.filter(&display, "summary file path").is_some()
            {
                continue;
            }
            let mut label = label(&display, &file.version);
            let space = left.min(PER_FILE).saturating_sub(label.chars().count() + 4);
            if space < 64 {
                continue;
            }
            let body = if text.chars().count() <= space {
                pending.push(file.version);
                if text.trim().is_empty() {
                    format!("(blank file){text}").chars().take(space).collect()
                } else {
                    text
                }
            } else {
                label = format!("{display} (as of this summary; partial)");
                excerpt(&text, newest().filter(|e| e.path == *path), space)
            };
            left -= body.chars().count() + label.chars().count() + 4;
            slots -= 1;
            attachments.push(SummaryAttachment { label, text: body });
        }
    }
}

// Only committed attempts confer read authority, not failed or cancelled requests.
impl EventObserver for WorkingSet {
    fn observe(&self, event: &EventEnvelope) {
        if let RuntimeEvent::Usage { record } = &event.payload
            && record.provenance.summary.is_some()
        {
            for version in self.pending.lock().expect("summary reads").drain(..) {
                if !record.provenance.failed {
                    self.reads
                        .record(version.canonical_path.clone().into(), true, version);
                }
            }
        }
    }
}

fn label(display: &str, version: &FileVersion) -> String {
    let proof = RegistryRevision::from_content(serde_json::to_vec(version).expect("file version"));
    format!("{display}{STAMP}{proof})")
}

struct Exchange<'a> {
    path: PathBuf,
    call: &'a ToolCall,
    result: &'a ToolResultBlock,
}
impl Exchange<'_> {
    fn edit(&self) -> bool {
        self.call.name == "edit"
    }
    fn shows(&self, text: &str) -> bool {
        if self.edit() {
            return matches!(
                self.call.arguments["operation"].as_str(),
                Some("create" | "overwrite")
            ) && self.call.arguments["new_string"].as_str() == Some(text);
        }
        self.result.content.iter().any(|part| {
            let ContentPart::Text { text: shown } = part else {
                return false;
            };
            shown
                .lines()
                .enumerate()
                .map(|(i, line)| {
                    line.split_once('\t')
                        .filter(|(n, _)| n.trim().parse::<usize>() == Ok(i + 1))
                        .map(|(_, s)| s)
                })
                .eq(text.lines().map(Some))
        })
    }
    fn line(&self, text: &str) -> usize {
        let args = &self.call.arguments;
        if let Some(needle) = args["new_string"].as_str().filter(|s| !s.is_empty())
            && let Some(pos) = text.rfind(needle)
        {
            return 1 + text[..pos].bytes().filter(|b| *b == b'\n').count();
        }
        args["offset"].as_u64().unwrap_or(1) as usize
    }
}

fn exchanges<'a>(ws: &ProjectWorkspace, messages: &'a [Message]) -> Vec<Exchange<'a>> {
    let mut calls = HashMap::new();
    let mut out = vec![];
    for part in messages.iter().flat_map(|m| &m.content) {
        match part {
            ContentPart::ToolCall(call) if matches!(call.name.as_str(), "read" | "edit") => {
                calls.insert(&call.id, call);
            }
            ContentPart::ToolResult(result) if !result.is_error => {
                if let Some(call) = calls.remove(&result.call_id)
                    && call.name == result.name
                    && let Some(raw) = call.arguments["path"].as_str()
                    && let Ok(path) = ws.resolve(raw)
                {
                    out.push(Exchange {
                        path: path.into(),
                        call,
                        result,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

fn excerpt<'a>(text: &str, recent: impl Iterator<Item = &'a Exchange<'a>>, space: usize) -> String {
    let lines: Vec<_> = text.lines().collect();
    let mut output = format!("[{} lines; unshown text omitted]\n", lines.len());
    let mut anchors = Vec::new();
    for e in recent.take(8) {
        let line = e.line(text).clamp(1, lines.len());
        if !anchors.contains(&line) {
            anchors.push(line);
        }
        if anchors.len() == 3 {
            break;
        }
    }
    let allowance = (space - output.chars().count()) / anchors.len();
    let mut shown = HashSet::new();
    for anchor in anchors {
        let mut remaining = allowance;
        for i in anchor..=lines.len() {
            if !shown.insert(i) || remaining < 12 {
                break;
            }
            let line = format!("{i}\t{}\n", lines[i - 1]);
            let n = line.chars().count();
            if n > remaining {
                output.extend(line.chars().take(remaining - 2));
                output.push_str("…\n");
                break;
            }
            remaining -= n;
            output.push_str(&line);
        }
    }
    output
}
