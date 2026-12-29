//! The `read` tool.
//!
//! Reads prepared images or text, optionally a line range. Text is line-numbered
//! because the `edit` tool and the model's own references are both easier to
//! ground when every line has a visible address, and because a model asked to
//! "fix line 40" needs to have seen line 40 labelled as such.

use agent_runtime_core::error::RuntimeError;
use agent_runtime_core::security::PermissionSet;
use agent_runtime_core::tool::{
    InvocationContext, PreparationContext, PreparedToolCall, Tool, ToolCallDisplay, ToolEffects,
    ToolOutcome, ToolSpec,
};
use agent_runtime_registry::Permission;
use async_trait::async_trait;
use serde_json::{Value, json};

use crate::support::{
    MAX_READ_BYTES, WorkspaceMedia, display_path, invalid, optional_usize, prepare_path_argument,
    read_bounded, require_str, resolve,
};

/// How many lines a read returns when the caller does not say.
const DEFAULT_LINE_LIMIT: usize = 2000;

/// Reads text or prepared images from the project.
#[derive(Debug, Clone)]
pub struct ReadTool {
    secrets: smith_host::secrets::SecretFilter,
    image_limits: crate::ImageLimits,
}

impl Default for ReadTool {
    fn default() -> Self {
        Self::new(crate::ImageLimits::for_provider(
            crate::ImageProvider::Other,
        ))
    }
}

impl ReadTool {
    /// Constructs a reader with the serving model provider's image limits.
    pub fn new(image_limits: crate::ImageLimits) -> Self {
        Self {
            image_limits,
            secrets: Default::default(),
        }
    }

    pub(crate) fn with_secrets(mut self, secrets: smith_host::secrets::SecretFilter) -> Self {
        self.secrets = secrets;
        self
    }
}

#[async_trait]
impl Tool for ReadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            "read",
            "Read text or an image. Text starts after the tab following each line number. \
             Page with `offset`/`limit`.",
            json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "File path, relative to the project or absolute. External paths require permission, granted automatically in allow-all/YOLO runs."
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "First line to return, 1-based. Defaults to 1."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Maximum lines to return. Defaults to 2000."
                    }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
            ToolEffects::read_only(),
        )
        .with_permission_upper_bound(PermissionSet::single(Permission::FsRead))
    }

    async fn prepare(
        &self,
        mut arguments: Value,
        ctx: &PreparationContext,
    ) -> Result<PreparedToolCall, RuntimeError> {
        let path = prepare_path_argument(&mut arguments, "path", None, ctx)?;
        Ok(PreparedToolCall::new(
            ctx.call_id.clone(),
            "read",
            arguments,
            PermissionSet::single(Permission::FsRead),
            path.resource,
            ToolEffects::read_only(),
            ToolCallDisplay::new(format!("Read {}", path.display)),
        ))
    }

    async fn invoke(
        &self,
        prepared: PreparedToolCall,
        ctx: &InvocationContext,
    ) -> Result<ToolOutcome, RuntimeError> {
        let arguments = prepared.into_arguments();
        let raw_path = require_str(&arguments, "path")?;
        let path = resolve(ctx, raw_path)?;

        let offset = match optional_usize(&arguments, "offset") {
            Some(0) => return Err(invalid("`offset` is 1-based; the first line is 1")),
            Some(value) => value,
            None => 1,
        };
        let limit = optional_usize(&arguments, "limit").unwrap_or(DEFAULT_LINE_LIMIT);
        if limit == 0 {
            return Err(invalid("`limit` must be at least 1"));
        }

        let media = crate::support::prepare_workspace_media(
            crate::support::project_workspace(ctx)?.clone(),
            &path,
            &self.image_limits,
        )
        .await?;
        if matches!(media, WorkspaceMedia::Video) {
            return Err(invalid(
                "Video cannot be shown as text. Use video_view with this path.",
            ));
        }
        if let WorkspaceMedia::Image(image) = media {
            let description = image.describe(&display_path(ctx, &path));
            return Ok(ToolOutcome {
                value: json!({"path": display_path(ctx, &path)}),
                content: vec![
                    agent_runtime_core::content::ContentPart::Image {
                        url: image.data_url,
                        detail: Some("high".to_owned()),
                    },
                    agent_runtime_core::content::ContentPart::text(description),
                ]
                .into(),
                is_error: false,
            });
        }
        let contents = read_bounded(ctx, &path, MAX_READ_BYTES).await?;
        // Line numbers would break multiline matches, notably PEM blocks.
        let text = self
            .secrets
            .filter(&contents.text, "file read")
            .unwrap_or(contents.text);
        let all: Vec<&str> = text.lines().collect();
        let total = all.len();

        // The first page of a zero-byte file is a complete, versioned read.
        if offset > total.max(1) {
            // An empty result would read as "the file is empty"; say what is
            // actually true so the model corrects its offset rather than its
            // conclusion.
            return Ok(ToolOutcome::error(format!(
                "`{}` has {total} lines; `offset` {offset} is past the end",
                display_path(ctx, &path)
            )));
        }

        let start = offset - 1;
        let end = start.saturating_add(limit).min(total);
        let width = end.to_string().len();

        let mut rendered = String::new();
        if total == 0 {
            rendered.push_str("(empty file)");
        }
        for (index, line) in all[start..end].iter().enumerate() {
            let number = start + index + 1;
            rendered.push_str(&format!("{number:>width$}\t{line}\n"));
        }
        if end < total {
            rendered.push_str(&format!(
                "\n[{} more lines; read from offset {}]\n",
                total - end,
                end + 1
            ));
        }

        Ok(ToolOutcome {
            value: json!({
                "path": display_path(ctx, &path),
                "lines": total,
                "shown": [offset.min(total), end],
                "_smith_file_version": serde_json::to_value(&contents.version)
                    .map_err(|_| RuntimeError::internal("file version could not be encoded"))?,
            }),
            content: vec![agent_runtime_core::content::ContentPart::text(rendered)].into(),
            is_error: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::project;

    #[tokio::test]
    async fn an_image_returns_image_then_description_without_edit_read_state() {
        use agent_runtime_core::content::ContentPart;
        let (dir, ctx) = project();
        let path = dir.path().join("picture.dat");
        ::image::RgbImage::new(2, 3)
            .save_with_format(&path, ::image::ImageFormat::Png)
            .unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let expected = crate::prepare_image(
            &bytes,
            &crate::ImageLimits::for_provider(crate::ImageProvider::Other),
        )
        .unwrap();
        let outcome = ReadTool::default()
            .invoke(json!({"path": "picture.dat"}), &ctx)
            .await
            .unwrap();
        assert!(!outcome.is_error);
        let parts = outcome.content.as_inline().unwrap();
        assert!(
            matches!(&parts[0], ContentPart::Image { url, detail } if url == &expected.data_url && detail.as_deref() == Some("high"))
        );
        assert_eq!(parts[1], ContentPart::text("picture.dat · 2×3 PNG · 1 KiB"));
        assert!(outcome.value.get("_smith_file_version").is_none());
    }

    #[tokio::test]
    async fn an_observed_image_read_does_not_authorize_overwriting_the_file() {
        let (dir, ctx) = project();
        ::image::RgbImage::new(2, 3)
            .save(dir.path().join("picture.png"))
            .unwrap();
        let tools = crate::all();
        crate::testing::call(&tools, "read", json!({"path": "picture.png"}), &ctx)
            .await
            .unwrap();
        let error = crate::testing::call(
            &tools,
            "edit",
            json!({
                "path": "picture.png", "operation": "overwrite", "new_string": "replacement"
            }),
            &ctx,
        )
        .await
        .unwrap_err();
        assert!(error.message.contains("has not been read"), "{error}");
    }

    #[tokio::test]
    async fn fake_image_names_keep_text_and_binary_behavior_and_corrupt_images_report_reason() {
        let (dir, ctx) = project();
        std::fs::write(dir.path().join("text.png"), "still text\n").unwrap();
        let outcome = ReadTool::default()
            .invoke(json!({"path": "text.png"}), &ctx)
            .await
            .unwrap();
        assert_eq!(crate::testing::text_of(&outcome), "1\tstill text\n");
        std::fs::write(dir.path().join("binary.png"), b"other\0binary").unwrap();
        let error = ReadTool::default()
            .invoke(json!({"path": "binary.png"}), &ctx)
            .await
            .unwrap_err();
        assert!(
            error.message.contains("looks like binary content"),
            "{error}"
        );
        std::fs::write(dir.path().join("broken.png"), b"\x89PNG\r\n\x1a\ninvalid").unwrap();
        let error = ReadTool::default()
            .invoke(json!({"path": "broken.png"}), &ctx)
            .await
            .unwrap_err();
        assert!(
            error.message.contains("unsupported or corrupt image"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_tab_separates_line_numbers_from_exact_file_indentation() {
        let (dir, ctx) = project();
        std::fs::write(
            dir.path().join("a.rs"),
            "fn main() {\n    ok();\n\n\tmore();\n}\n",
        )
        .unwrap();

        let outcome = ReadTool::default()
            .invoke(json!({"path": "a.rs"}), &ctx)
            .await
            .unwrap();
        let text = crate::testing::text_of(&outcome);

        assert!(!outcome.is_error);
        assert_eq!(
            text,
            "1\tfn main() {\n2\t    ok();\n3\t\n4\t\tmore();\n5\t}\n"
        );
        assert_eq!(outcome.value["lines"], 5);
        assert!(
            ReadTool::default()
                .spec()
                .description
                .contains("starts after the tab")
        );
    }

    #[tokio::test]
    async fn a_line_range_is_honored_and_reports_what_remains() {
        let (dir, ctx) = project();
        let body: String = (1..=100).map(|n| format!("line {n}\n")).collect();
        std::fs::write(dir.path().join("long.txt"), body).unwrap();

        let outcome = ReadTool::default()
            .invoke(json!({"path": "long.txt", "offset": 10, "limit": 5}), &ctx)
            .await
            .unwrap();
        let text = crate::testing::text_of(&outcome);

        assert!(text.contains("10\tline 10"), "{text}");
        assert!(text.contains("14\tline 14"), "{text}");
        assert!(!text.contains("line 15"), "{text}");
        assert!(
            text.contains("[86 more lines; read from offset 15]"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn an_offset_past_the_end_says_so_instead_of_looking_empty() {
        let (dir, ctx) = project();
        std::fs::write(dir.path().join("short.txt"), "one\ntwo\n").unwrap();

        let outcome = ReadTool::default()
            .invoke(json!({"path": "short.txt", "offset": 50}), &ctx)
            .await
            .unwrap();

        assert!(outcome.is_error);
        let text = crate::testing::text_of(&outcome);
        assert!(text.contains("has 2 lines"), "{text}");
    }

    #[tokio::test]
    async fn reading_outside_the_project_is_refused_during_preparation() {
        use agent_runtime_core::tool::PreparationContext;

        let (_dir, ctx) = project();
        let preparation = PreparationContext {
            session: ctx.session.clone(),
            turn: ctx.turn.clone(),
            call_id: ctx.call_id.clone(),
            request: ctx.request.clone(),
            workspace: ctx.workspace.clone(),
            clock: ctx.clock.clone(),
            cancel: ctx.cancel.clone(),
            deadline: ctx.deadline,
        };
        let err = ReadTool::default()
            .prepare(json!({"path": "../../etc/passwd"}), &preparation)
            .await
            .expect_err("ordinary reads cannot request host paths");
        assert_eq!(err.kind, agent_runtime_core::error::ErrorKind::Workspace);
    }

    #[tokio::test]
    async fn a_file_outside_the_project_is_refused() {
        let (_dir, ctx) = project();
        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join("outside.txt");
        std::fs::write(&path, "beyond the boundary\n").unwrap();

        let err = ReadTool::default()
            .invoke(json!({"path": path.to_str().unwrap()}), &ctx)
            .await
            .expect_err("ordinary reads are capability-contained");
        assert_eq!(err.kind, agent_runtime_core::error::ErrorKind::Workspace);
    }

    #[tokio::test]
    async fn a_zero_offset_is_rejected_rather_than_silently_shifted() {
        let (dir, ctx) = project();
        std::fs::write(dir.path().join("a.txt"), "x\n").unwrap();
        assert!(
            ReadTool::default()
                .invoke(json!({"path": "a.txt", "offset": 0}), &ctx)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_missing_file_reports_the_path() {
        let (_dir, ctx) = project();
        let err = ReadTool::default()
            .invoke(json!({"path": "absent.rs"}), &ctx)
            .await
            .unwrap_err();
        assert!(err.message.contains("absent.rs"), "{err:?}");
    }
}
