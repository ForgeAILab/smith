//! The `search` tool.
//!
//! Substring search across project text files, reported as `path:line: text`.
//!
//! It is deliberately **not** a regular-expression engine. A literal substring
//! has no catastrophic-backtracking failure mode, no dialect ambiguity between
//! what the model writes and what the engine accepts, and no way for a mistyped
//! pattern to become an accidental `.*`. Matching a shape rather than a string
//! is what `shell` with `rg` is for, once the user has approved it.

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
    check_stop, display_path, invalid, looks_binary, optional_bool, optional_str, optional_usize,
    prepare_path_argument, project_workspace, require_str, resolve,
};

/// How many matches a search returns when the caller does not say.
const DEFAULT_LIMIT: usize = 100;

/// The longest match line reported before it is trimmed.
const MAX_LINE: usize = 300;

/// Files above this size are skipped: a minified bundle or a checked-in dump
/// produces matches nobody can act on.
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// Searches project files for a literal substring.
#[derive(Debug, Default, Clone)]
pub struct SearchTool {
    pub(crate) inline_bytes: Option<usize>,
    pub(crate) secrets: Option<smith_host::secrets::SecretFilter>,
}

/// Standalone search, without session-specific credentials.
#[allow(non_upper_case_globals)]
pub const SearchTool: SearchTool = SearchTool {
    secrets: None,
    inline_bytes: None,
};

#[async_trait]
impl Tool for SearchTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            "search",
            "Search text files for a literal substring (not regex). Returns `path:line: text`.",
            json!({
                "type": "object",
                "properties": {
                    "pattern": {
                        "type": "string"
                    },
                    "path": {
                        "type": "string",
                        "description": "File or directory, project-relative or absolute (default: project root). External paths require permission; automatic in allow-all/YOLO."
                    },
                    "extension": {
                        "type": "string",
                        "description": "File extension, e.g. `rs`."
                    },
                    "case_sensitive": {
                        "type": "boolean",
                        "default": false
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "default": 100
                    }
                },
                "required": ["pattern"],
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
        let pattern = require_str(&arguments, "pattern")?.to_owned();
        if pattern.is_empty() {
            return Err(invalid("`pattern` must not be empty"));
        }
        let path = prepare_path_argument(&mut arguments, "path", Some("."), ctx)?;
        Ok(PreparedToolCall::new(
            ctx.call_id.clone(),
            "search",
            arguments,
            PermissionSet::single(Permission::FsRead),
            path.resource,
            ToolEffects::read_only(),
            ToolCallDisplay::new(format!("Search {}", path.display))
                .with_detail(format!("Find literal {pattern:?}")),
        ))
    }

    async fn invoke(
        &self,
        prepared: PreparedToolCall,
        ctx: &InvocationContext,
    ) -> Result<ToolOutcome, RuntimeError> {
        let arguments = prepared.into_arguments();
        let pattern = require_str(&arguments, "pattern")?;
        if pattern.is_empty() {
            return Err(invalid("`pattern` must not be empty"));
        }
        let root = resolve(ctx, optional_str(&arguments, "path").unwrap_or("."))?;
        let extension =
            optional_str(&arguments, "extension").map(|ext| ext.trim_start_matches('.'));
        let case_sensitive = optional_bool(&arguments, "case_sensitive").unwrap_or(false);
        let limit = optional_usize(&arguments, "limit")
            .unwrap_or(DEFAULT_LIMIT)
            .max(1);

        let needle = if case_sensitive {
            pattern.to_owned()
        } else {
            pattern.to_lowercase()
        };

        let mut matches = Vec::new();
        let mut files_searched = 0usize;
        let mut truncated = false;

        let workspace = project_workspace(ctx)?.clone();
        let root_for_walk = root.clone();
        let entries = tokio::task::spawn_blocking(move || {
            let root_entry = workspace.entry(&root_for_walk)?;
            if root_entry.is_file {
                Ok(vec![root_entry])
            } else {
                workspace.entries(root_for_walk, true, false, 100_000)
            }
        })
        .await
        .map_err(|_| RuntimeError::internal("workspace search walk failed"))??;

        'walk: for entry in entries {
            check_stop(ctx)?;
            if !entry.is_file {
                continue;
            }
            let path = entry.relative_path;
            if let Some(wanted) = extension
                && path.extension().and_then(|ext| ext.to_str()) != Some(wanted)
            {
                continue;
            }
            if entry.size.is_some_and(|size| size > MAX_FILE_BYTES) {
                continue;
            }

            let workspace = project_workspace(ctx)?.clone();
            let path_for_read = path.clone();
            let Ok(read) = tokio::task::spawn_blocking(move || {
                workspace.read_bounded(path_for_read, MAX_FILE_BYTES as usize)
            })
            .await
            .map_err(|_| RuntimeError::internal("workspace search read failed"))?
            else {
                continue;
            };
            let bytes = read.bytes;
            if looks_binary(&bytes) {
                continue;
            }
            let Ok(contents) = String::from_utf8(bytes) else {
                continue;
            };
            files_searched += 1;

            // Redact before line numbering and shortening, otherwise a
            // matching long header or multiline key could be split in two.
            let filtered = self
                .secrets
                .as_ref()
                .and_then(|s| s.filter(&contents, "search results"));
            let visible = filtered.as_deref().unwrap_or(&contents);
            for (index, line) in visible.lines().enumerate() {
                let haystack = if case_sensitive {
                    line.to_owned()
                } else {
                    line.to_lowercase()
                };
                if !haystack.contains(&needle) {
                    continue;
                }
                if matches.len() >= limit {
                    truncated = true;
                    break 'walk;
                }
                matches.push(format!(
                    "{}:{}: {}",
                    path.display(),
                    index + 1,
                    trim_line(line)
                ));
            }
        }

        crate::support::inline_prefix(self.inline_bytes, matches.len(), |found| {
            let mut rendered = matches[..found].join("\n");
            let cut = found < matches.len();
            if cut {
                rendered.push_str(&format!("\n\n[stopped at {found} matches to fit one result; narrow `path` or the pattern for the rest]"));
            } else if found == 0 {
                let path = display_path(ctx, &root);
                let shown = if path.is_empty() { "." } else { &path };
                rendered = format!(
                    "no matches for `{pattern}` in {files_searched} file(s) under `{shown}`"
                );
                if pattern.starts_with('^')
                    || pattern.ends_with('$')
                    || pattern
                        .split_once('[')
                        .is_some_and(|(_, rest)| rest.contains(']'))
                    || ["|", ".*", ".+", r"\d", r"\w", r"\s", r"\b", r"\(", r"\."]
                        .iter()
                        .any(|token| pattern.contains(token))
                {
                    rendered.push_str(". The pattern is matched as literal text, not as a regular expression; search each alternative on its own.");
                }
            } else if truncated {
                rendered.push_str(&format!("\n\n[stopped at {limit} matches]"));
            }
            ToolOutcome {
                value: json!({
                    "pattern": pattern,
                    "matches": found,
                    "files_searched": files_searched,
                    "truncated": truncated || cut,
                }),
                content: vec![agent_runtime_core::content::ContentPart::text(rendered)].into(),
                is_error: false,
            }
        })
    }
}

/// Trims a long line so one minified match cannot flood the result.
fn trim_line(line: &str) -> String {
    let trimmed = line.trim_end();
    if trimmed.chars().count() <= MAX_LINE {
        return trimmed.to_owned();
    }
    let head: String = trimmed.chars().take(MAX_LINE).collect();
    format!("{head}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{project, text_of};

    fn populate(dir: &std::path::Path) {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/retry.rs"),
            "pub fn retry() {\n    // retry the request\n    backoff();\n}\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {\n    retry();\n}\n").unwrap();
        std::fs::write(dir.join("notes.md"), "The RETRY policy is documented.\n").unwrap();
    }

    #[tokio::test]
    async fn inline_search_counts_only_visible_matches() {
        let (dir, ctx) = project();
        std::fs::write(
            dir.path().join("file"),
            "foo\t\"\\123456789012345678901234\n".repeat(1000),
        )
        .unwrap();
        let result = SearchTool {
            inline_bytes: Some(8192),
            ..SearchTool
        }
        .invoke(json!({"pattern":"foo","limit":1000}), &ctx)
        .await
        .unwrap();
        assert!(serde_json::to_vec(&result).unwrap().len() <= 8192);
        let text = text_of(&result);
        let k = text.lines().filter(|l| l.starts_with("file:")).count();
        assert_eq!(result.value["matches"], k);
        assert!(text.ends_with(&format!(
            "[stopped at {k} matches to fit one result; narrow `path` or the pattern for the rest]"
        )));
    }

    #[tokio::test]
    async fn literal_hint_only_for_regex_like_misses() {
        let (dir, ctx) = project();
        std::fs::write(dir.path().join("file"), "foo").unwrap();
        for pattern in ["foo|bar", "zzz"] {
            let result = SearchTool
                .invoke(json!({"pattern":pattern}), &ctx)
                .await
                .unwrap();
            let text = text_of(&result);
            assert_eq!(text.contains("literal text"), pattern != "zzz");
            assert!(text.contains("under `.`"));
        }
    }

    #[tokio::test]
    async fn matches_are_reported_with_path_and_line() {
        let (dir, ctx) = project();
        populate(dir.path());

        let outcome = SearchTool
            .invoke(json!({"pattern": "backoff"}), &ctx)
            .await
            .unwrap();
        let text = text_of(&outcome);

        assert_eq!(outcome.value["matches"], 1);
        assert!(text.contains("src/retry.rs:3: "), "{text}");
        assert!(text.contains("backoff();"), "{text}");
    }

    #[tokio::test]
    async fn search_is_case_insensitive_unless_asked_otherwise() {
        let (dir, ctx) = project();
        populate(dir.path());

        let loose = SearchTool
            .invoke(json!({"pattern": "RETRY"}), &ctx)
            .await
            .unwrap();
        assert!(loose.value["matches"].as_u64().unwrap() >= 3);

        let strict = SearchTool
            .invoke(json!({"pattern": "RETRY", "case_sensitive": true}), &ctx)
            .await
            .unwrap();
        assert_eq!(strict.value["matches"], 1, "only notes.md has uppercase");
    }

    #[tokio::test]
    async fn the_pattern_is_literal_not_a_regular_expression() {
        let (dir, ctx) = project();
        std::fs::write(dir.path().join("a.txt"), "a.b\naxb\n").unwrap();

        let outcome = SearchTool
            .invoke(json!({"pattern": "a.b"}), &ctx)
            .await
            .unwrap();

        // A regex engine would match both lines; a literal search matches one.
        assert_eq!(outcome.value["matches"], 1);
        assert!(!text_of(&outcome).contains("axb"));
    }

    #[tokio::test]
    async fn an_extension_filter_narrows_the_walk() {
        let (dir, ctx) = project();
        populate(dir.path());

        let outcome = SearchTool
            .invoke(json!({"pattern": "retry", "extension": "md"}), &ctx)
            .await
            .unwrap();
        let text = text_of(&outcome);
        assert!(text.contains("notes.md"), "{text}");
        assert!(!text.contains(".rs"), "{text}");
    }

    #[tokio::test]
    async fn no_matches_says_where_it_looked() {
        let (dir, ctx) = project();
        populate(dir.path());

        let outcome = SearchTool
            .invoke(json!({"pattern": "quantum"}), &ctx)
            .await
            .unwrap();
        let text = text_of(&outcome);

        assert_eq!(outcome.value["matches"], 0);
        assert!(text.contains("no matches"), "{text}");
        assert!(
            text.contains("file(s)"),
            "an empty result must say how much was searched: {text}"
        );
    }

    #[tokio::test]
    async fn binary_files_are_skipped_rather_than_matched_as_garbage() {
        let (dir, ctx) = project();
        std::fs::write(dir.path().join("a.bin"), b"needle\x00\x01\x02needle").unwrap();
        std::fs::write(dir.path().join("a.txt"), "needle\n").unwrap();

        let outcome = SearchTool
            .invoke(json!({"pattern": "needle"}), &ctx)
            .await
            .unwrap();
        assert_eq!(outcome.value["matches"], 1);
        assert!(!text_of(&outcome).contains("a.bin"));
    }

    #[tokio::test]
    async fn a_limit_stops_the_search_and_says_so() {
        let (dir, ctx) = project();
        let body: String = (0..200).map(|_| "needle\n").collect();
        std::fs::write(dir.path().join("many.txt"), body).unwrap();

        let outcome = SearchTool
            .invoke(json!({"pattern": "needle", "limit": 5}), &ctx)
            .await
            .unwrap();

        assert_eq!(outcome.value["matches"], 5);
        assert_eq!(outcome.value["truncated"], true);
        assert!(text_of(&outcome).contains("[stopped at 5 matches]"));
    }

    #[tokio::test]
    async fn a_long_header_is_filtered_before_the_line_limit() {
        let (dir, ctx) = project();
        let key = "fixture-value".repeat(MAX_LINE);
        std::fs::write(dir.path().join("file"), format!("header: {key}")).unwrap();
        let filter = smith_host::secrets::SecretFilter::default();
        filter.register("demo", &key);
        let search = SearchTool {
            secrets: Some(filter),
            ..SearchTool
        };
        let result = search
            .invoke(json!({"pattern":"header"}), &ctx)
            .await
            .unwrap();
        assert_eq!(text_of(&result), "file:1: header: [secret:demo]");
    }

    #[tokio::test]
    async fn a_very_long_match_line_is_trimmed() {
        let (dir, ctx) = project();
        let long = format!("{}needle{}", "x".repeat(500), "y".repeat(500));
        std::fs::write(dir.path().join("min.js"), long).unwrap();

        let text = text_of(
            &SearchTool
                .invoke(json!({"pattern": "needle"}), &ctx)
                .await
                .unwrap(),
        );
        assert!(text.contains('…'), "{text}");
        assert!(text.chars().count() < 500, "the line must be trimmed");
    }

    #[tokio::test]
    async fn an_empty_pattern_is_rejected() {
        let (_dir, ctx) = project();
        assert!(
            SearchTool
                .invoke(json!({"pattern": ""}), &ctx)
                .await
                .is_err()
        );
    }
}
