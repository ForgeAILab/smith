//! The `task_output` tool.
//!
//! Reads a background task's spooled output incrementally by byte offset —
//! the poll half of `run_in_background`. A model that started a build in the
//! background has no other way to learn how it's going short of guessing when
//! it might be done, so this stays cheap to call repeatedly: pass the
//! previous response's `next_offset` back in as `offset` and only the output
//! that arrived since comes back.
//!
//! The spool is runtime-owned session state addressed by task ID, not a path
//! the caller names, so this claims [`Permission::StdioRead`] over a
//! `background_task` resource rather than filesystem authority. A filesystem
//! permission must be paired with a [`SecurityResource::Filesystem`]; claiming
//! `FsRead` over the task-ID resource made every call fail its effect check
//! before the host was ever asked.

use std::sync::Arc;

use agent_runtime_core::error::RuntimeError;
use agent_runtime_core::security::{PermissionSet, SecurityResource};
use agent_runtime_core::tool::{
    InvocationContext, PreparationContext, PreparedToolCall, Tool, ToolCallDisplay, ToolEffects,
    ToolOutcome, ToolSpec,
};
use agent_runtime_registry::Permission;
use async_trait::async_trait;
use serde_json::{Value, json};

use crate::background;
use crate::support::{invalid, optional_usize, require_str};

/// Output slice size when the caller does not say.
const DEFAULT_LIMIT: usize = 65_536;

/// The security-resource kind a background task's spool is addressed under.
///
/// Shared with `task_stop`, so an approval reviewing one background task
/// reviews the same resource identity whichever of the two asked.
pub const BACKGROUND_TASK_RESOURCE_KIND: &str = "background_task";

/// Reads a background task's status and spooled output.
#[derive(Debug, Clone)]
pub struct TaskOutputTool {
    pub(crate) inline_bytes: Option<usize>,
    pub(crate) background: Arc<dyn background::BackgroundTaskHost>,
}

impl TaskOutputTool {
    /// Builds the tool with the background-task owner for this runtime.
    pub fn new(background: Arc<dyn background::BackgroundTaskHost>) -> Self {
        Self {
            background,
            inline_bytes: None,
        }
    }
}

impl Default for TaskOutputTool {
    fn default() -> Self {
        Self::new(background::unavailable())
    }
}

#[async_trait]
impl Tool for TaskOutputTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            "task_output",
            "Read a background shell task's status and spooled output: running or \
             terminal, exit code once terminal, and output between `offset` and \
             `next_offset`. Pass the previous `next_offset` back as `offset` to poll \
             only new output.",
            json!({
                "type": "object",
                "properties": {
                    "task_id": {
                        "type": "string",
                        "description": "The background task ID, from `shell`'s `run_in_background` response or a manual-backgrounding notice."
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Byte offset to start reading from. Defaults to 0."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Maximum bytes to return. Defaults to 65536."
                    }
                },
                "required": ["task_id"],
                "additionalProperties": false
            }),
            ToolEffects::default(),
        )
        .with_permission_upper_bound(PermissionSet::single(Permission::StdioRead))
    }

    async fn prepare(
        &self,
        arguments: Value,
        ctx: &PreparationContext,
    ) -> Result<PreparedToolCall, RuntimeError> {
        let task_id = require_str(&arguments, "task_id")?.to_owned();
        if task_id.trim().is_empty() {
            return Err(invalid("`task_id` must not be empty"));
        }
        Ok(PreparedToolCall::new(
            ctx.call_id.clone(),
            "task_output",
            arguments,
            PermissionSet::single(Permission::StdioRead),
            SecurityResource::other(BACKGROUND_TASK_RESOURCE_KIND, task_id.clone()),
            ToolEffects::default(),
            ToolCallDisplay::new(format!("Read output of task {task_id}")),
        ))
    }

    async fn invoke(
        &self,
        prepared: PreparedToolCall,
        ctx: &InvocationContext,
    ) -> Result<ToolOutcome, RuntimeError> {
        let arguments = prepared.into_arguments();
        let task_id = require_str(&arguments, "task_id")?.to_owned();
        let offset = optional_usize(&arguments, "offset").unwrap_or(0);
        let mut limit = optional_usize(&arguments, "limit")
            .unwrap_or(DEFAULT_LIMIT)
            .max(1);

        let mut cut = false;
        loop {
            let result = self
                .background
                .output(ctx.session.clone(), task_id.clone(), offset, limit)
                .await?;

            let mut rendered = format!("task {task_id}: {}", result.status.as_str());
            if let Some(code) = result.exit_code {
                rendered.push_str(&format!(" (exit {code})"));
            }
            rendered.push('\n');
            if result.output.is_empty() {
                rendered.push_str("(no new output)");
            } else {
                rendered.push_str(&result.output);
            }
            if result.truncated {
                rendered.push_str("\n[the task's spool was truncated at its byte cap]");
            }

            let next = result.next_offset;
            if cut {
                rendered.push_str(&format!(
                    "\n[cut to fit one result; continue with offset {next}]"
                ));
            } else {
                rendered.push_str(&format!("\n[next_offset {next}]"));
            }
            let outcome = ToolOutcome {
                value: json!({
                    "task_id": task_id,
                    "status": result.status.as_str(),
                    "exit_code": result.exit_code,
                    "offset": result.offset,
                    "next_offset": result.next_offset,
                    "truncated": result.truncated,
                }),
                content: vec![agent_runtime_core::content::ContentPart::text(rendered)].into(),
                is_error: false,
            };
            if crate::support::fits(&outcome, self.inline_bytes) {
                return Ok(outcome);
            }
            let bytes = limit.min(next.saturating_sub(result.offset));
            if bytes <= 1 {
                return Err(invalid("task output exceeds the inline window"));
            }
            // Avoid introducing a split code point when shrinking a UTF-8 slice.
            // Only the host knows the real cursor for lossy output.
            limit = bytes / 2;
            while limit > 1 && !result.output.is_char_boundary(limit) {
                limit -= 1;
            }
            cut = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{preparation_context, project, text_of};
    use agent_runtime_core::ids::SessionId;
    use background::*;
    use std::path::PathBuf;
    use tokio::{
        process::Child,
        sync::{mpsc, oneshot},
    };
    #[derive(Debug)]
    struct Spool(Vec<u8>);
    #[async_trait]
    impl BackgroundTaskHost for Spool {
        async fn spawn(
            &self,
            _session: SessionId,
            _command: String,
            _cwd: PathBuf,
            _timeout_ms: Option<u64>,
        ) -> Result<SpawnedTask, RuntimeError> {
            Err(host_unavailable())
        }

        async fn adopt(
            &self,
            _session: SessionId,
            _command: String,
            _cwd: PathBuf,
            _child: Child,
            _group_pid: Option<u32>,
            _captured_so_far: String,
            _lines: mpsc::Receiver<String>,
            _timeout_ms: Option<u64>,
        ) -> Result<SpawnedTask, RuntimeError> {
            Err(host_unavailable())
        }

        async fn output(
            &self,
            _session: SessionId,
            _task_id: String,
            offset: usize,
            limit: usize,
        ) -> Result<BackgroundTaskOutput, RuntimeError> {
            let next_offset = (offset + limit).min(self.0.len());
            Ok(BackgroundTaskOutput {
                status: BackgroundTaskStatus::Running,
                exit_code: None,
                offset,
                next_offset,
                output: String::from_utf8_lossy(&self.0[offset..next_offset]).into_owned(),
                truncated: true,
            })
        }

        async fn stop(
            &self,
            _session: SessionId,
            _task_id: String,
        ) -> Result<BackgroundTaskStatus, RuntimeError> {
            Err(host_unavailable())
        }

        fn register_foreground_signal(&self, _session: SessionId) -> Option<oneshot::Receiver<()>> {
            None
        }
    }

    #[tokio::test]
    async fn cursor_follows_spool_truncation() {
        let (_dir, ctx) = project();
        let result = TaskOutputTool::new(Arc::new(Spool(vec![0xff])))
            .invoke(json!({"task_id":"t"}), &ctx)
            .await
            .unwrap();
        assert_eq!(result.value["next_offset"], 1);
        assert!(text_of(&result).ends_with("byte cap]\n[next_offset 1]"));
    }

    #[tokio::test]
    async fn inline_cursor_reassembles_spool() {
        let (_dir, ctx) = project();
        let spool = "é界\n\"cd\t ".repeat(3001);
        let tool = TaskOutputTool {
            inline_bytes: Some(8192),
            background: Arc::new(Spool(spool.as_bytes().to_vec())),
        };
        let mut joined = String::new();
        while joined.len() < spool.len() {
            let result = tool
                .invoke(json!({"task_id":"t","offset":joined.len()}), &ctx)
                .await
                .unwrap();
            assert!(serde_json::to_vec(&result).unwrap().len() <= 8192);
            let text = text_of(&result);
            let (body, note) = text
                .split_once("\n[the task's spool was truncated at its byte cap]\n")
                .unwrap();
            let chunk = body.split_once('\n').unwrap().1;
            assert!(!chunk.is_empty());
            joined.push_str(chunk);
            let n = joined.len();
            assert_eq!(result.value["next_offset"], n);
            assert_eq!(
                note,
                if n < spool.len() {
                    format!("[cut to fit one result; continue with offset {n}]")
                } else {
                    format!("[next_offset {n}]")
                }
            );
        }
        assert_eq!(joined, spool);
    }

    #[tokio::test]
    async fn without_an_installed_host_the_error_is_clear_rather_than_a_panic() {
        let (_dir, ctx) = project();
        let err = TaskOutputTool::default()
            .invoke(json!({"task_id": "task:1"}), &ctx)
            .await
            .unwrap_err();
        assert!(err.message.contains("does not provide"), "{err:?}");
    }

    #[tokio::test]
    async fn an_empty_task_id_is_rejected_before_any_host_lookup() {
        let (_dir, ctx) = project();
        let err = TaskOutputTool::default()
            .invoke(json!({"task_id": "   "}), &ctx)
            .await
            .unwrap_err();
        assert!(err.message.contains("task_id"), "{err:?}");
    }

    #[tokio::test]
    async fn a_missing_task_id_is_rejected() {
        let (_dir, ctx) = project();
        assert!(
            TaskOutputTool::default()
                .invoke(json!({}), &ctx)
                .await
                .is_err()
        );
    }

    #[test]
    fn the_tool_declares_read_only_effects() {
        let spec = TaskOutputTool::default().spec();
        assert!(spec.effects.is_read_only());
    }

    /// The executor pairs every declared permission against the prepared
    /// resource before a host ever sees the call. A filesystem permission
    /// demands a `SecurityResource::Filesystem`, and this tool's resource is
    /// a task ID, so the two must not be paired: that mismatch failed every
    /// poll with "prepared filesystem permission requires a filesystem
    /// resource".
    #[tokio::test]
    async fn polling_claims_stdio_authority_over_the_task_resource() {
        let (_dir, ctx) = project();
        let prepared = TaskOutputTool::default()
            .prepare(json!({"task_id": "task_1"}), &preparation_context(&ctx))
            .await
            .expect("a prepared call");
        assert_eq!(
            prepared.required_permissions(),
            &PermissionSet::single(Permission::StdioRead)
        );
        assert!(
            matches!(
                prepared.resource(),
                SecurityResource::Other { kind, id }
                    if kind == BACKGROUND_TASK_RESOURCE_KIND && id == "task_1"
            ),
            "{:?}",
            prepared.resource()
        );
        assert!(
            prepared
                .effects()
                .permission_upper_bound()
                .is_subset(prepared.required_permissions()),
            "the prepared effects must not exercise undeclared permissions"
        );
    }
}
