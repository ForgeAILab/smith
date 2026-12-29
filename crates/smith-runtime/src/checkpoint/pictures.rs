//! Sidecars for the authenticated checkpoint. Pictures are sealed individually
//! with fresh nonces, never copied into the redacted snapshot's namespace.

use super::*;
use crate::session::pictures::{Pictures, collect, history};
use agent_runtime::registry::FingerprintHasher;
use agent_runtime_core::checkpoint::{TURN_TRANSITION_REVISION, ToolSlotCheckpoint};
use agent_runtime_core::content::ContentPart;
use agent_runtime_core::tool::ToolContent;

impl CheckpointKey {
    pub(crate) fn seal_picture(&self, bytes: &[u8], aad: &[u8]) -> Result<Vec<u8>, RuntimeError> {
        let nonce = XNonce::try_generate().map_err(|_| protected_state_error())?;
        let mut record = nonce.to_vec();
        record.extend(
            self.cipher()
                .encrypt(&nonce, Payload { msg: bytes, aad })
                .map_err(|_| protected_state_error())?,
        );
        Ok(record)
    }

    pub(crate) fn open_picture(&self, record: &[u8], aad: &[u8]) -> Option<Vec<u8>> {
        let (nonce, msg) = record.split_at_checked(NONCE_BYTES)?;
        self.cipher()
            .decrypt(nonce.try_into().ok()?, Payload { msg, aad })
            .ok()
    }
}

// Only visit typed image parts. In particular an object resembling an image
// inside a prepared tool's arguments must not be interpreted or rewritten.
fn state_images(state: &mut TurnState) -> Vec<&mut ContentPart> {
    use TurnState::*;
    let mut parts = Vec::new();
    let (slots, completed, outcome) = match state {
        Accepted { input } => {
            collect(&mut input.parts, &mut parts);
            return parts;
        }
        CallingModel { request, .. } => return history(&mut request.messages),
        ModelResponseReady { response, .. } => {
            collect(&mut response.reasoning, &mut parts);
            return parts;
        }
        LocalActionResultReady { result, .. } => {
            collect(&mut result.content, &mut parts);
            return parts;
        }
        LocalActionOutcomeReady { outcome, .. } => (None, None, Some(outcome)),
        AwaitingApproval { slots, .. } => (Some(slots), None, None),
        AwaitingInteraction {
            slots, completed, ..
        }
        | ExecutingTools {
            slots, completed, ..
        } => (Some(slots), Some(completed), None),
        ToolOutcomeReady {
            slots,
            completed,
            outcome,
            ..
        } => (Some(slots), Some(completed), Some(outcome)),
        _ => return parts,
    };
    if let Some(outcome) = outcome {
        let (ToolContent::Inline(content)
        | ToolContent::Artifact {
            preview: content, ..
        }) = &mut outcome.content;
        collect(content, &mut parts);
    }
    for result in completed.into_iter().flatten() {
        collect(&mut result.content, &mut parts);
    }
    for slot in slots.into_iter().flatten() {
        if let ToolSlotCheckpoint::CanonicalResult(result) = slot {
            collect(&mut result.content, &mut parts);
        }
    }
    parts
}

impl SmithCheckpointStore {
    pub(super) async fn seal_with_pictures(
        &self,
        checkpoint: &TurnCheckpoint,
    ) -> Result<Vec<u8>, RuntimeError> {
        let mut stored = checkpoint.clone();
        let mut parts = history(&mut stored.snapshot.history);
        parts.extend(state_images(&mut stored.state));
        let version = if parts.is_empty() {
            1
        } else {
            Pictures::new(&self.paths, &stored.session, Some(&self.key))?
                .save(parts)
                .await?;
            PROTECTED_CHECKPOINT_SCHEMA_VERSION
        };
        self.seal(&stored, version)
    }

    pub(super) async fn restore_pictures(
        &self,
        checkpoint: &mut TurnCheckpoint,
        comparing: Option<&TurnCheckpoint>,
    ) -> Result<(), RuntimeError> {
        let pictures = Pictures::new(&self.paths, &checkpoint.session, Some(&self.key))?;
        // A successor check validates the prior operation, not its old image
        // pixels. Do not re-read a whole session on every checkpoint save.
        let messages = &mut checkpoint.snapshot.history;
        if comparing.is_none_or(|next| {
            next.turn == checkpoint.turn && next.state_revision == checkpoint.state_revision
        }) {
            pictures.restore(history(messages)).await;
        } else if matches!(checkpoint.state, TurnState::Accepted { .. })
            && let Some(message) = messages.get_mut(checkpoint.active_history_start)
        {
            pictures
                .restore(history(std::slice::from_mut(message)))
                .await;
        }
        if pictures.restore(state_images(&mut checkpoint.state)).await {
            // The envelope and operation were authenticated before substitution.
            // Runtime fingerprints the operation including image URLs. Rebuild
            // its derived field only on degradation, then run normal validation.
            let mut hash = FingerprintHasher::new();
            hash.field("turn_checkpoint_operation")
                .field(TURN_TRANSITION_REVISION.to_string())
                .field(checkpoint.active_history_start.to_string())
                .field(if checkpoint.visible_output {
                    "visible"
                } else {
                    "not_visible"
                })
                .nested(&checkpoint.state.operation_fingerprint());
            if let Some(input) = &checkpoint.internal_input {
                hash.field(serde_json::to_vec(input).map_err(|_| protected_state_error())?);
            } else {
                hash.field([]);
            }
            checkpoint.operation_fingerprint = hash.finish();
        }
        Ok(())
    }
}
