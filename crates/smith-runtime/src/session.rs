//! Where a Smith session lives on disk.
//!
//! Agent Runtime owns the canonical [`SessionSnapshot`]; Smith owns three
//! questions a neutral runtime cannot answer: *where* a snapshot is kept,
//! *how* a half-written one is prevented from ever being observed, and *which
//! component state may enter this ordinary JSON store*. This module answers
//! those host-policy questions without introducing a second message
//! vocabulary or rewriting canonical conversation content.
//!
//! Four decisions are worth stating, because each one is a failure mode that
//! only shows up after a crash or a version skew:
//!
//! - **The root is injectable.** `~/.smith/sessions/<project-id>/` is the
//!   default shape, not a hard-coded constant. A test that writes into a real
//!   home directory is a test that corrupts the developer running it.
//! - **Writes are atomic.** A snapshot is written to a sibling temporary file,
//!   fsynced, and renamed over the target. Within a filesystem a rename is
//!   atomic, so a concurrent reader sees the previous snapshot or the new one
//!   and never a truncated one. Writing in place would make every crash during
//!   `save` a corrupted session.
//! - **The on-disk version is explicit and checked first.** The stored record
//!   wraps the host-prepared snapshot in a [`SNAPSHOT_SCHEMA_VERSION`]
//!   envelope, and load reads that version *before* attempting the full parse.
//!   The standard host removes registered credential literals before calling
//!   this store. A future record then fails with "this build cannot read
//!   version N" instead of silently deserializing into a snapshot missing
//!   whatever that version added.
//! - **Component state is classified.** Ordinary JSON snapshots retain only
//!   records explicitly marked `RedactionSafe`. Sensitive namespaces are
//!   omitted both while saving and while loading a legacy/tampered record.
//!   Exact sensitive state belongs in Smith's authenticated checkpoint store,
//!   never this plaintext persistence layer.
//!
//! Resume wiring and rebuilding a snapshot from a crashed journal are
//! deliberately not here; they are separate tasks that build on this contract.

mod listing;
pub(crate) mod pictures;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use agent_runtime::delegation::{CHILD_CATALOG_NAMESPACE, DurableChildCatalog};
use agent_runtime_core::clock::Timestamp;
use agent_runtime_core::content::Role;
use agent_runtime_core::error::{ErrorKind, RuntimeError};
use agent_runtime_core::ids::SessionId;
use agent_runtime_core::metadata::Metadata;
use agent_runtime_core::store::{
    SessionSnapshot, SessionStateSensitivity, SessionStore, VersionedSessionState,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::private_storage::{
    ensure_private_directory, open_private_append, read_private, write_private_atomically,
};

/// The on-disk schema version of a persisted snapshot record.
///
/// Bumped whenever the stored envelope changes shape in a way an older build
/// cannot read. It is deliberately independent of the runtime's own snapshot
/// type: Smith controls the file format, Agent Runtime controls the payload.
pub const SNAPSHOT_SCHEMA_VERSION: u32 = 2;
// Keep sessions without external images readable by older Smith builds.
const INLINE_SCHEMA: u32 = 1;

/// Schema version of bounded metadata used by session pickers.
pub const LISTING_SCHEMA_VERSION: u32 = 1;

/// The file extension of a persisted snapshot, and the marker [`FileSessionStore::list`]
/// enumerates by.
const SNAPSHOT_SUFFIX: &str = ".snapshot.json";

/// The protected latest-turn checkpoint for one session.
const CHECKPOINT_SUFFIX: &str = ".checkpoint.bin";
const CHECKPOINT_LOCK_SUFFIX: &str = ".checkpoint.lock";
const SESSION_LIFECYCLE_LOCK_SUFFIX: &str = ".session.lock";

/// The directory the default root lives under, relative to the user's home.
const DEFAULT_STATE_DIR: &str = ".smith";

/// A project's identifier, used as one path component of the session root.
///
/// A newtype rather than a bare `String` because this value becomes part of a
/// filesystem path: `..` or a separator inside it would place sessions
/// somewhere other than the session root. Deriving the identifier from a
/// project path belongs to configuration resolution, not here; this type only
/// guarantees that whatever was derived is safe to join.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProjectId(String);

impl ProjectId {
    /// Validates `value` as a single, safe path component.
    pub fn new(value: impl Into<String>) -> Result<Self, RuntimeError> {
        let value = value.into();
        safe_component(&value, "project id")?;
        Ok(Self(value))
    }

    /// The identifier as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ProjectId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Rejects any value that would not stay inside the directory it is joined to.
///
/// Empty names, `.`, `..`, path separators, and control characters are all
/// refused. Sanitizing instead of refusing would silently map two distinct
/// sessions onto one file.
fn safe_component(value: &str, what: &str) -> Result<(), RuntimeError> {
    let bad = value.is_empty()
        || value == "."
        || value == ".."
        || value.contains(['/', '\\'])
        || value.chars().any(char::is_control);
    if bad {
        return Err(RuntimeError::new(
            ErrorKind::Config,
            format!("{what} `{value}` is not a usable file name"),
        ));
    }
    Ok(())
}

/// The directory one project's sessions are stored in, and the file names
/// within it.
///
/// Both the snapshot store and the event journal resolve their paths through
/// this type so the two can never disagree about where a session lives.
#[derive(Debug, Clone)]
pub struct SessionPaths {
    directory: PathBuf,
    project: ProjectId,
}

impl SessionPaths {
    /// Roots a project's sessions at `<state_root>/sessions/<project>`.
    ///
    /// `state_root` is the injection point: production passes the user's
    /// `~/.smith`, tests pass a temporary directory.
    pub fn new(state_root: impl AsRef<Path>, project: &ProjectId) -> Self {
        Self::from_sessions_dir(state_root.as_ref().join("sessions"), project)
    }

    /// Roots a project's sessions directly below `sessions_dir`.
    ///
    /// Resolved Smith configuration already names `~/.smith/sessions`, while
    /// [`SessionPaths::new`] accepts the broader state root. Keeping both
    /// constructors explicit prevents a host from accidentally producing
    /// `~/.smith/sessions/sessions/<project>`.
    pub fn from_sessions_dir(sessions_dir: impl AsRef<Path>, project: &ProjectId) -> Self {
        Self {
            directory: sessions_dir.as_ref().join(project.as_str()),
            project: project.clone(),
        }
    }

    /// Roots a project's sessions under the user's `~/.smith`.
    ///
    /// Fails when the home directory cannot be determined, rather than falling
    /// back to the working directory: writing session state into whatever
    /// directory the user happened to launch from is worse than not starting.
    pub fn under_home(project: &ProjectId) -> Result<Self, RuntimeError> {
        Ok(Self::new(state_root_under_home()?, project))
    }

    /// The directory sessions for this project are stored in.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Stable project identity bound into protected records.
    pub fn project(&self) -> &ProjectId {
        &self.project
    }

    /// The snapshot file for `session`.
    pub fn snapshot(&self, session: &SessionId) -> Result<PathBuf, RuntimeError> {
        safe_component(session.as_str(), "session id")?;
        Ok(self
            .directory
            .join(format!("{}{SNAPSHOT_SUFFIX}", session.as_str())))
    }

    pub(crate) fn pictures(&self, session: &SessionId) -> Result<PathBuf, RuntimeError> {
        safe_component(session.as_str(), "session id")?;
        Ok(self.directory.join(format!("{session}.pictures")))
    }

    /// The protected latest-turn checkpoint for `session`.
    pub fn checkpoint(&self, session: &SessionId) -> Result<PathBuf, RuntimeError> {
        safe_component(session.as_str(), "session id")?;
        Ok(self
            .directory
            .join(format!("{}{CHECKPOINT_SUFFIX}", session.as_str())))
    }

    /// Cross-process writer lease for `session`'s protected checkpoint.
    pub(crate) fn checkpoint_lock(&self, session: &SessionId) -> Result<PathBuf, RuntimeError> {
        safe_component(session.as_str(), "session id")?;
        Ok(self
            .directory
            .join(format!("{}{CHECKPOINT_LOCK_SUFFIX}", session.as_str())))
    }

    /// Cross-process lifecycle lease held while one host owns `session`.
    pub(crate) fn lifecycle_lock(&self, session: &SessionId) -> Result<PathBuf, RuntimeError> {
        safe_component(session.as_str(), "session id")?;
        Ok(self.directory.join(format!(
            "{}{SESSION_LIFECYCLE_LOCK_SUFFIX}",
            session.as_str()
        )))
    }

    /// The event-journal file for `session`.
    pub fn journal(&self, session: &SessionId) -> Result<PathBuf, RuntimeError> {
        safe_component(session.as_str(), "session id")?;
        Ok(self.directory.join(format!("{}.jsonl", session.as_str())))
    }

    /// Removes exactly this session's persistence files after its host releases
    /// all writer leases. Validation happens before deletion so an invalid id
    /// cannot escape the project directory; missing files are harmless.
    /// The caller decides whether history is empty and may ignore I/O failures.
    pub async fn remove_session_files(&self, session: &SessionId) -> Result<(), RuntimeError> {
        let files = [
            self.snapshot(session)?,
            self.directory.join(format!("{session}.listing.json")),
            self.journal(session)?,
            self.lifecycle_lock(session)?,
            self.shell(session)?,
            self.checkpoint(session)?,
            self.checkpoint_lock(session)?,
        ];
        let mut failure = None;
        for path in files {
            if let Err(error) = tokio::fs::remove_file(&path).await
                && error.kind() != std::io::ErrorKind::NotFound
            {
                failure = Some(RuntimeError::new(
                    ErrorKind::Internal,
                    format!("removing session file {}: {error}", path.display()),
                ));
            }
        }
        // Do not remove pictures still needed by a record we failed to remove.
        if failure.is_none()
            && let Err(error) = tokio::fs::remove_dir_all(self.pictures(session)?).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(io_error(format!("removing session pictures: {error}")));
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// The bounded per-task output spool directory for `session`.
    ///
    /// Background task output is not conversation content and is never
    /// replayed into canonical history, so it lives in its own subdirectory
    /// rather than beside the snapshot and journal files. The directory is
    /// created lazily by the background-task registry on first spawn, not
    /// here.
    pub fn tasks_dir(&self, session: &SessionId) -> Result<PathBuf, RuntimeError> {
        safe_component(session.as_str(), "session id")?;
        Ok(self.directory.join(format!("{}.tasks", session.as_str())))
    }

    /// The metadata-only change attribution journal for `session`.
    pub fn changes(&self, session: &SessionId) -> Result<PathBuf, RuntimeError> {
        safe_component(session.as_str(), "session id")?;
        Ok(self
            .directory
            .join(format!("{}.changes.jsonl", session.as_str())))
    }

    /// The display-only user shell shortcut sidecar for `session`.
    pub fn shell(&self, session: &SessionId) -> Result<PathBuf, RuntimeError> {
        safe_component(session.as_str(), "session id")?;
        Ok(self
            .directory
            .join(format!("{}.shell.jsonl", session.as_str())))
    }

    /// Owner-only store for session-attributed artifacts in this project.
    ///
    /// Artifacts are not workspace files. The store keeps owner metadata
    /// inside this user-state directory and authorizes every read against the
    /// runtime-owned session identity.
    pub fn artifacts_directory(&self) -> PathBuf {
        self.directory.join(".artifacts")
    }

    /// Creates the session directory if it does not exist yet.
    pub async fn ensure_directory(&self) -> Result<(), RuntimeError> {
        ensure_private_directory(&self.directory).await
    }
}

/// Resolves the user's `~/.smith` state root.
///
/// Fails when the home directory cannot be determined, rather than falling
/// back to the working directory: writing session state into whatever
/// directory the user happened to launch from is worse than not starting.
/// Shared by [`SessionPaths::under_home`] and [`open_session_log_under_home`]
/// so the two never disagree about where `~/.smith` is.
fn state_root_under_home() -> Result<PathBuf, RuntimeError> {
    dirs::home_dir()
        .map(|home| home.join(DEFAULT_STATE_DIR))
        .ok_or_else(|| {
            RuntimeError::new(
                ErrorKind::Config,
                "no home directory is available for Smith's session state",
            )
        })
}

/// The directory Smith's process-scoped diagnostic logs are written under,
/// relative to a state root.
///
/// Kept beside `sessions/` rather than inside a project's session directory:
/// [`FileSessionStore::list`] enumerates every file under a project directory
/// by suffix, and a log is operational exhaust, not session content, that
/// must never be mistaken for one of the records it lists.
const LOG_DIR: &str = "logs";

/// The diagnostic log file for `session`, rooted at `state_root`.
///
/// Mirrors [`SessionPaths::new`]'s injection point: production passes the
/// user's `~/.smith`, tests pass a temporary directory, so a test never has
/// to touch a real home directory to exercise this path.
pub fn session_log_path(
    state_root: impl AsRef<Path>,
    session: &SessionId,
) -> Result<PathBuf, RuntimeError> {
    safe_component(session.as_str(), "session id")?;
    Ok(state_root
        .as_ref()
        .join(LOG_DIR)
        .join(format!("{}.log", session.as_str())))
}

/// Opens (creating if necessary) the owner-only diagnostic log file for
/// `session` under `state_root`, ready for a subscriber to append to.
///
/// The file gets the same owner-only mode `0600` every other private Smith
/// file uses — a log line can carry the same tool arguments and provider
/// metadata the journal redacts — but unlike a snapshot it is appended to for
/// the life of a process rather than replaced wholesale in one shot, so it
/// goes through [`open_private_append`] rather than
/// [`write_private_atomically`].
pub async fn open_session_log(
    state_root: impl AsRef<Path>,
    session: &SessionId,
) -> Result<std::fs::File, RuntimeError> {
    let path = session_log_path(state_root, session)?;
    let directory = path.parent().ok_or_else(|| {
        RuntimeError::new(
            ErrorKind::Config,
            "the diagnostic log path has no parent directory",
        )
    })?;
    ensure_private_directory(directory).await?;
    let file = open_private_append(&path).await?;
    Ok(file.into_std().await)
}

/// Opens `session`'s diagnostic log under the user's `~/.smith` state root.
///
/// See [`SessionPaths::under_home`] for why a missing home directory fails
/// outright instead of falling back to the working directory.
pub async fn open_session_log_under_home(
    session: &SessionId,
) -> Result<std::fs::File, RuntimeError> {
    open_session_log(state_root_under_home()?, session).await
}

/// One entry of [`FileSessionStore::list`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionListing {
    /// The session's identifier.
    pub id: SessionId,
    /// The snapshot file.
    pub path: PathBuf,
    /// The record's on-disk schema version.
    pub schema_version: u32,
    /// When the snapshot was last saved, or `None` when the record's schema
    /// version is newer than this build understands. A session written by a
    /// newer Smith is still worth listing — resuming it is what fails, not
    /// knowing it exists.
    pub updated: Option<Timestamp>,
    /// Completed turn count, when listing metadata is understood.
    pub turn_count: Option<u64>,
    /// Provider used by the latest recorded turn, when known.
    pub provider: Option<String>,
    /// Model used by the latest recorded turn, when known.
    pub model: Option<String>,
    /// Bounded, single-line text from the latest user message.
    pub user_preview: Option<String>,
}

impl SessionListing {
    /// Whether this build can read the snapshot, including inline v1 history.
    pub fn is_supported(&self) -> bool {
        matches!(self.schema_version, INLINE_SCHEMA | SNAPSHOT_SCHEMA_VERSION)
    }

    /// Keeps legacy listings available when metadata cannot prove emptiness.
    /// A preview preserves failed prompts with no completed turns; completed
    /// turns preserve image-only prompts whose preview has no text.
    pub fn should_offer_resume(&self) -> bool {
        self.turn_count != Some(0) || self.user_preview.is_some()
    }
}

/// The persisted form of a snapshot: an explicit version plus the
/// host-prepared runtime payload.
#[derive(Debug, Serialize, Deserialize)]
struct StoredSnapshot {
    schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    listing: Option<StoredListingMetadata>,
    snapshot: SessionSnapshot,
}

/// Just enough of a stored record to decide whether this build may parse it.
///
/// Read first, and separately, so an unknown version produces a compatibility
/// error rather than a confusing failure from inside the payload.
#[derive(Debug, Deserialize)]
struct StoredVersion {
    schema_version: u32,
}

/// Just enough of a stored record to list it without materializing history.
#[derive(Debug, Deserialize)]
struct StoredIdentity {
    #[serde(default)]
    listing: Option<StoredListingMetadata>,
    snapshot: StoredIdentityPayload,
}

#[derive(Debug, Deserialize)]
struct StoredIdentityPayload {
    updated: Timestamp,
    #[serde(default)]
    extension_state: BTreeMap<String, VersionedSessionState>,
}

/// Versioned, bounded metadata prepared while saving a snapshot.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredListingMetadata {
    schema_version: u32,
    turn_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_preview: Option<String>,
}

/// A [`SessionStore`] backed by one versioned JSON file per session.
///
/// Snapshots sit beside their event journal in the same session directory, so
/// a session is one directory listing rather than a join across two trees.
#[derive(Debug)]
pub struct FileSessionStore {
    #[cfg(test)]
    listing_reads: std::sync::atomic::AtomicUsize,
    paths: SessionPaths,
}

impl FileSessionStore {
    /// A store over `paths`.
    pub fn new(paths: SessionPaths) -> Self {
        Self {
            paths,
            #[cfg(test)]
            listing_reads: Default::default(),
        }
    }

    /// The paths this store reads and writes.
    pub fn paths(&self) -> &SessionPaths {
        &self.paths
    }

    /// Enumerates the project's saved top-level sessions, newest first.
    ///
    /// Durable children belong to their parent's catalog and are reached via
    /// that parent, so they are omitted from discovery without changing direct
    /// loading by id. Unknown ownership remains top-level for older snapshots.
    ///
    /// A missing session directory is an empty list, not an error: a project
    /// that has never been opened has no sessions. An individual file that
    /// cannot be read at all is logged and skipped, because one damaged
    /// snapshot must not make every other session unlistable.
    pub async fn list(&self) -> Result<Vec<SessionListing>, RuntimeError> {
        let mut entries = match tokio::fs::read_dir(&self.paths.directory).await {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(io_error(format!(
                    "cannot list sessions in `{}`: {err}",
                    self.paths.directory.display()
                )));
            }
        };

        let mut listings = Vec::new();
        let mut child_sessions = BTreeSet::new();
        while let Some(entry) = entries.next_entry().await.map_err(|err| {
            io_error(format!(
                "cannot list sessions in `{}`: {err}",
                self.paths.directory.display()
            ))
        })? {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(id) = name.strip_suffix(SNAPSHOT_SUFFIX) else {
                continue;
            };

            let Some(record) = self.listing(&path, id).await else {
                continue;
            };
            child_sessions.extend(record.children);
            let metadata = record.listing;
            let metadata =
                metadata.filter(|metadata| metadata.schema_version == LISTING_SCHEMA_VERSION);

            listings.push(SessionListing {
                id: SessionId::new(id),
                path,
                schema_version: record.snapshot_version,
                updated: record.updated,
                turn_count: metadata.as_ref().map(|metadata| metadata.turn_count),
                provider: metadata
                    .as_ref()
                    .and_then(|metadata| metadata.provider.clone()),
                model: metadata
                    .as_ref()
                    .and_then(|metadata| metadata.model.clone()),
                user_preview: metadata.and_then(|metadata| metadata.user_preview),
            });
        }

        listings.retain(|listing| !child_sessions.contains(&listing.id));

        // Newest first, with records this build cannot date sorted last: a
        // resume picker wants the session the user was just in at the top.
        listings.sort_by(|a, b| match (b.updated, a.updated) {
            (Some(left), Some(right)) => left.cmp(&right).then_with(|| a.id.cmp(&b.id)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.id.cmp(&b.id),
        });
        Ok(listings)
    }
}

/// Uses the parent's durable ownership records rather than the child's name:
/// the child's snapshot identity contains counters, not a parent relation.
/// Unsupported catalogs cannot establish ownership and leave listings intact.
fn catalog_child_sessions(
    extension_state: &BTreeMap<String, VersionedSessionState>,
    parent: &SessionId,
) -> Vec<SessionId> {
    let Some(state) = extension_state.get(CHILD_CATALOG_NAMESPACE) else {
        return Vec::new();
    };
    if state.revision != DurableChildCatalog::revision()
        || state.sensitivity != SessionStateSensitivity::RedactionSafe
    {
        return Vec::new();
    }
    let Ok(catalog) = serde_json::from_value::<DurableChildCatalog>(state.value.clone()) else {
        return Vec::new();
    };
    if catalog.schema_version != 1 {
        return Vec::new();
    }
    catalog
        .children
        .into_iter()
        .filter(|record| {
            record.schema_version == 1
                && record.parent_session == *parent
                && record.child_session != *parent
                && record.status.parent == *parent
                && record.status.session == record.child_session
                && record.status.child == record.child
        })
        .map(|record| record.child_session)
        .collect()
}

#[async_trait]
impl SessionStore for FileSessionStore {
    async fn load(&self, id: &SessionId) -> Result<Option<SessionSnapshot>, RuntimeError> {
        let path = self.paths.snapshot(id)?;
        let Some(bytes) = read_private(&path).await? else {
            return Ok(None);
        };

        // The version gate runs before the payload parse. Reversing the order
        // would let a future record fail as "missing field", which reads like
        // corruption and invites a partial-parse workaround.
        let version = serde_json::from_slice::<StoredVersion>(&bytes)
            .map_err(|err| {
                RuntimeError::new(
                    ErrorKind::Serialization,
                    format!("session `{id}` has no readable schema version: {err}"),
                )
            })?
            .schema_version;
        if !matches!(version, INLINE_SCHEMA | SNAPSHOT_SCHEMA_VERSION) {
            return Err(RuntimeError::new(
                ErrorKind::Serialization,
                format!(
                    "session `{id}` was written with snapshot schema version {version}; \
                     this build reads version 1 or {SNAPSHOT_SCHEMA_VERSION}"
                ),
            )
            .with_metadata(
                Metadata::new()
                    .with("session", id.as_str())
                    .with("found_schema_version", u64::from(version))
                    .with(
                        "supported_schema_version",
                        u64::from(SNAPSHOT_SCHEMA_VERSION),
                    ),
            ));
        }

        let mut stored: StoredSnapshot = serde_json::from_slice(&bytes).map_err(|err| {
            RuntimeError::new(
                ErrorKind::Serialization,
                format!("session `{id}` could not be parsed: {err}"),
            )
        })?;
        retain_redaction_safe_extension_state(&mut stored.snapshot);
        if version == SNAPSHOT_SCHEMA_VERSION {
            pictures::Pictures::new(&self.paths, id, None)?
                .restore(pictures::history(&mut stored.snapshot.history))
                .await;
        }
        Ok(Some(stored.snapshot))
    }

    async fn save(&self, snapshot: &SessionSnapshot) -> Result<(), RuntimeError> {
        self.save_owned(snapshot.clone()).await
    }
}

impl FileSessionStore {
    pub(crate) async fn save_owned(
        &self,
        mut snapshot: SessionSnapshot,
    ) -> Result<(), RuntimeError> {
        let path = self.paths.snapshot(&snapshot.id)?;
        self.paths.ensure_directory().await?;
        retain_redaction_safe_extension_state(&mut snapshot);
        let session_id = snapshot.id.clone();

        let parts = pictures::history(&mut snapshot.history);
        let schema_version = if parts.is_empty() {
            INLINE_SCHEMA
        } else {
            pictures::Pictures::new(&self.paths, &session_id, None)?
                .save(parts)
                .await?;
            SNAPSHOT_SCHEMA_VERSION
        };
        let stored = StoredSnapshot {
            schema_version,
            listing: Some(listing_metadata(&snapshot)),
            snapshot,
        };
        let bytes = serde_json::to_vec(&stored).map_err(|err| {
            RuntimeError::new(
                ErrorKind::Serialization,
                format!("session `{session_id}` could not be serialized: {err}"),
            )
        })?;

        write_private_atomically(&path, &bytes).await?;
        listing::save(&path, &stored).await;
        Ok(())
    }
}

/// Enforces the confidentiality boundary of Smith's ordinary JSON store.
///
/// Omitting a namespace is intentional: a placeholder value could be mistaken
/// for valid resumable component state. The authenticated checkpoint retains
/// the exact snapshot separately when mid-turn durability is available.
fn retain_redaction_safe_extension_state(snapshot: &mut SessionSnapshot) {
    snapshot
        .extension_state
        .retain(|_, state| state.sensitivity == SessionStateSensitivity::RedactionSafe);
}

fn listing_metadata(snapshot: &SessionSnapshot) -> StoredListingMetadata {
    let (provider, model) = snapshot.manifests.last().map_or((None, None), |entry| {
        (
            Some(entry.manifest.model.provider.clone()),
            Some(entry.manifest.model.model.as_str().to_owned()),
        )
    });
    let user_preview = snapshot
        .history
        .iter()
        .rev()
        .find(|message| message.role == Role::User)
        .map(|message| single_line(&message.joined_text()))
        .filter(|preview| !preview.is_empty());
    StoredListingMetadata {
        schema_version: LISTING_SCHEMA_VERSION,
        turn_count: snapshot.identity.turn,
        provider,
        model,
        user_preview,
    }
}

fn single_line(text: &str) -> String {
    const MAX_PREVIEW_CHARS: usize = 120;

    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut characters = collapsed.chars();
    let mut bounded: String = characters.by_ref().take(MAX_PREVIEW_CHARS).collect();
    if characters.next().is_some() {
        bounded.push('…');
    }
    bounded
}

/// Filesystem failures carry no runtime classification of their own, so they
/// land in [`ErrorKind::Internal`] with a message naming the operation.
fn io_error(message: String) -> RuntimeError {
    RuntimeError::new(ErrorKind::Internal, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> ProjectId {
        ProjectId::new("demo").expect("a project id")
    }

    #[test]
    fn a_project_id_that_would_escape_its_directory_is_refused() {
        assert!(ProjectId::new("..").is_err());
        assert!(ProjectId::new("a/b").is_err());
        assert!(ProjectId::new("").is_err());
        assert!(ProjectId::new("ok-1.2").is_ok());
    }

    #[test]
    fn the_default_root_shape_is_state_root_sessions_project() {
        let paths = SessionPaths::new("/state", &project());
        assert!(paths.directory().ends_with("sessions/demo"));
        let snapshot = paths.snapshot(&SessionId::new("s-1")).expect("a path");
        assert!(snapshot.ends_with("sessions/demo/s-1.snapshot.json"));
        let journal = paths.journal(&SessionId::new("s-1")).expect("a path");
        assert!(journal.ends_with("sessions/demo/s-1.jsonl"));
        let shell = paths.shell(&SessionId::new("s-1")).expect("a path");
        assert!(shell.ends_with("sessions/demo/s-1.shell.jsonl"));
        assert_eq!(shell.parent(), snapshot.parent());
        let tasks = paths.tasks_dir(&SessionId::new("s-1")).expect("a path");
        assert!(tasks.ends_with("sessions/demo/s-1.tasks"));
    }

    #[test]
    fn a_session_id_that_would_escape_its_directory_is_refused() {
        let paths = SessionPaths::new("/state", &project());
        let err = paths
            .snapshot(&SessionId::new("../../escape"))
            .expect_err("an error");
        assert_eq!(err.kind, ErrorKind::Config);
        assert!(paths.journal(&SessionId::new("../../escape")).is_err());
        assert!(paths.shell(&SessionId::new("../../escape")).is_err());
        assert!(paths.tasks_dir(&SessionId::new("../../escape")).is_err());
    }

    #[tokio::test]
    async fn removing_one_session_deletes_only_its_seven_files_and_rejects_escaping_ids() {
        let root = tempfile::tempdir().expect("root");
        let paths = SessionPaths::new(root.path(), &project());
        std::fs::create_dir_all(paths.directory()).expect("directory");
        let suffixes = [
            ".snapshot.json",
            ".listing.json",
            ".jsonl",
            ".session.lock",
            ".shell.jsonl",
            ".checkpoint.bin",
            ".checkpoint.lock",
        ];
        for id in ["empty", "other"] {
            for suffix in suffixes {
                std::fs::write(paths.directory().join(format!("{id}{suffix}")), "file")
                    .expect("file");
            }
        }
        let retained = paths
            .changes(&SessionId::new("empty"))
            .expect("changes path");
        std::fs::write(&retained, "file").expect("changes file");
        assert!(
            paths
                .remove_session_files(&SessionId::new("../../escape"))
                .await
                .is_err()
        );
        assert!(
            paths
                .snapshot(&SessionId::new("empty"))
                .expect("path")
                .exists()
        );
        paths
            .remove_session_files(&SessionId::new("empty"))
            .await
            .expect("remove");
        paths
            .remove_session_files(&SessionId::new("empty"))
            .await
            .expect("missing is harmless");
        for suffix in suffixes {
            assert!(!paths.directory().join(format!("empty{suffix}")).exists());
            assert!(paths.directory().join(format!("other{suffix}")).exists());
        }
        assert!(retained.exists());
    }

    #[test]
    fn the_session_log_sits_beside_sessions_not_inside_a_project_directory() {
        let path = session_log_path("/state", &SessionId::new("s-1")).expect("a path");
        assert_eq!(path, Path::new("/state/logs/s-1.log"));
        // Not under `sessions/`: `FileSessionStore::list` enumerates that
        // tree by suffix and must never trip over a log file.
        assert!(!path.starts_with("/state/sessions"));
    }

    #[test]
    fn a_session_id_that_would_escape_its_directory_is_refused_for_the_log_too() {
        let err =
            session_log_path("/state", &SessionId::new("../../escape")).expect_err("an error");
        assert_eq!(err.kind, ErrorKind::Config);
    }

    #[tokio::test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn a_session_log_is_owner_only_and_appended_to_across_opens() {
        use std::io::Write as _;
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().expect("a temp dir");
        let session = SessionId::new("s-1");

        let mut file = open_session_log(root.path(), &session)
            .await
            .expect("an owner-only log file");
        file.write_all(b"first\n").expect("a write");
        drop(file);

        let path = session_log_path(root.path(), &session).expect("a path");
        let directory_mode = std::fs::metadata(path.parent().expect("a parent"))
            .expect("the logs directory")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(directory_mode, 0o700);
        let file_mode = std::fs::metadata(&path)
            .expect("the log file")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(file_mode, 0o600);

        // A resumed process reopens the same session's log rather than
        // truncating it: the subscriber must keep appending across restarts,
        // the same way the journal resumes instead of overwriting.
        let mut file = open_session_log(root.path(), &session)
            .await
            .expect("reopening the same log");
        file.write_all(b"second\n").expect("a second write");
        drop(file);

        let contents = std::fs::read_to_string(&path).expect("a readable log");
        assert_eq!(contents, "first\nsecond\n");
    }

    #[tokio::test]
    async fn listing_reuses_only_fresh_valid_sidecars() {
        let root = tempfile::tempdir().unwrap();
        let paths = SessionPaths::new(root.path(), &ProjectId::new("demo").unwrap());
        let store = FileSessionStore::new(paths.clone());
        let reads = || {
            store
                .listing_reads
                .load(std::sync::atomic::Ordering::Relaxed)
        };
        for n in 1..=3 {
            store
                .save_owned(SessionSnapshot {
                    id: SessionId::new(n.to_string()),
                    history: vec![],
                    usage: Default::default(),
                    identity: Default::default(),
                    manifests: vec![],
                    extension_state: Default::default(),
                    updated: Timestamp(n),
                })
                .await
                .unwrap();
        }
        let rows = store.list().await.unwrap();
        assert_eq!(reads(), 0);
        assert_eq!(rows.len(), 3);
        for row in &rows {
            std::fs::remove_file(paths.directory().join(format!("{}.listing.json", row.id)))
                .unwrap();
        }
        assert_eq!(store.list().await.unwrap(), rows);
        assert_eq!(reads(), 3);
        let sidecar = paths.directory().join("1.listing.json");
        let path = &rows[2].path;
        let mut old: StoredSnapshot =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let modified = path.metadata().unwrap().modified().unwrap();
        old.snapshot.updated = Timestamp(1000);
        std::fs::write(path, serde_json::to_vec(&old).unwrap()).unwrap();
        // Same mtime, different length, as on a coarse filesystem.
        std::fs::File::open(path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        let updated = store.list().await.unwrap();
        assert_eq!(updated[0].updated, Some(Timestamp(1000)));
        assert_eq!(reads(), 4);
        assert_eq!(store.list().await.unwrap(), updated);
        assert_eq!(reads(), 4);
        let mut future: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&sidecar).unwrap()).unwrap();
        future["schema_version"] = 2.into();
        for bytes in [b"bad".to_vec(), serde_json::to_vec(&future).unwrap()] {
            std::fs::write(&sidecar, bytes).unwrap();
            assert_eq!(store.list().await.unwrap(), updated);
        }
        assert_eq!(reads(), 6);
        // Same length, different mtime.
        old.snapshot.updated = Timestamp(2000);
        std::fs::write(path, serde_json::to_vec(&old).unwrap()).unwrap();
        std::fs::File::open(path)
            .unwrap()
            .set_modified(modified - std::time::Duration::from_secs(10))
            .unwrap();
        assert_eq!(
            store.list().await.unwrap()[0].updated,
            Some(Timestamp(2000))
        );
        assert_eq!(reads(), 7);
        paths.remove_session_files(&updated[0].id).await.unwrap();
        assert!(!sidecar.exists());
    }
}
