//! Content-addressed, session-local image URLs. Never interpret references
//! in user text, tool arguments, extension JSON or legacy snapshots.

use std::path::PathBuf;

use agent_runtime::registry::hex_digest;
use agent_runtime_core::content::{ContentPart, Message};
use agent_runtime_core::error::RuntimeError;
use agent_runtime_core::ids::SessionId;
use sha2::{Digest, Sha256};

use super::SessionPaths;
use crate::checkpoint::CheckpointKey;
use crate::private_storage::{
    ensure_private_directory, read_private_bounded, write_private_atomically,
};

const PREFIX: &str = "smith-picture:sha256:";
// Includes base64 expansion, data URL header and checkpoint encryption.
const MAX_RECORD: usize = 96 * 1024 * 1024;

pub(crate) fn history(messages: &mut [Message]) -> Vec<&mut ContentPart> {
    let mut images = Vec::new();
    for message in messages {
        collect(&mut message.content, &mut images);
    }
    images
}

pub(crate) fn collect<'a>(parts: &'a mut [ContentPart], images: &mut Vec<&'a mut ContentPart>) {
    for part in parts {
        match part {
            ContentPart::ToolResult(result) => collect(&mut result.content, images),
            // Escape reserved URLs on write too. A user-supplied URL must
            // never act as a file selector when history is loaded again.
            ContentPart::Image { url, .. }
                if url.starts_with("data:") || url.starts_with(PREFIX) =>
            {
                images.push(part)
            }
            _ => {}
        }
    }
}

fn digest(url: &str) -> String {
    hex_digest(&Sha256::digest(url.as_bytes()))
}

/// Exact checkpoint data never passes through the ordinary redacted store.
/// Deduplicate separately so an unprotected snapshot cannot read a protected
/// picture, even if a reference is copied between the two records.
pub(crate) struct Pictures<'a> {
    dir: PathBuf,
    session: &'a SessionId,
    paths: &'a SessionPaths,
    key: Option<&'a CheckpointKey>,
}

impl<'a> Pictures<'a> {
    pub(crate) fn new(
        paths: &'a SessionPaths,
        session: &'a SessionId,
        key: Option<&'a CheckpointKey>,
    ) -> Result<Self, RuntimeError> {
        Ok(Self {
            dir: paths.pictures(session)?,
            session,
            paths,
            key,
        })
    }

    fn path(&self, id: &str) -> PathBuf {
        if self.key.is_some() {
            self.dir.join(format!("{id}.sealed"))
        } else {
            self.dir.join(id)
        }
    }

    fn aad(&self, id: &str) -> Vec<u8> {
        format!(
            "smith.picture.v1\0{}\0{}\0{id}",
            self.paths.project(),
            self.session
        )
        .into_bytes()
    }

    pub(crate) async fn save(&self, parts: Vec<&mut ContentPart>) -> Result<(), RuntimeError> {
        if parts.is_empty() {
            return Ok(());
        }
        ensure_private_directory(&self.dir).await?;
        for part in parts {
            let ContentPart::Image { url, .. } = part else {
                continue;
            };
            let id = digest(url);
            let path = self.path(&id);
            if !tokio::fs::symlink_metadata(&path)
                .await
                .is_ok_and(|m| m.is_file())
            {
                let sealed;
                let bytes = if let Some(key) = self.key {
                    sealed = key.seal_picture(url.as_bytes(), &self.aad(&id))?;
                    sealed.as_slice()
                } else {
                    url.as_bytes()
                };
                write_private_atomically(&path, bytes).await?;
            }
            *url = format!("{PREFIX}{id}");
        }
        Ok(())
    }

    async fn read(&self, id: &str) -> Option<String> {
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let bytes = read_private_bounded(&self.path(id), MAX_RECORD)
            .await
            .ok()??;
        let bytes = match self.key {
            Some(key) => key.open_picture(&bytes, &self.aad(id))?,
            None => bytes,
        };
        let url = String::from_utf8(bytes).ok()?;
        (digest(&url) == id).then_some(url)
    }

    /// Returns whether an image had to become a placeholder.
    pub(crate) async fn restore(&self, parts: Vec<&mut ContentPart>) -> bool {
        if parts.is_empty() {
            return false;
        }
        let available = tokio::fs::symlink_metadata(&self.dir)
            .await
            .is_ok_and(|m| m.is_dir());
        let mut missing = false;
        for part in parts {
            let ContentPart::Image { url, .. } = part else {
                continue;
            };
            let Some(id) = url.strip_prefix(PREFIX) else {
                continue;
            };
            if available && let Some(original) = self.read(id).await {
                *url = original;
            } else {
                *part = ContentPart::text("[image unavailable: missing or damaged session file]");
                missing = true;
            }
        }
        missing
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests;
