//! Smith's built-in coding tools.
//!
//! The shared runtime supplies the [`Tool`](agent_runtime_core::tool::Tool)
//! trait, the approval gate, and the executor, but no concrete tools — what an
//! agent may do to a machine is product policy. These are Smith's:
//!
//! | Tool | Effects |
//! | --- | --- |
//! | [`ReadTool`] | read-only |
//! | [`VideoViewTool`] | read-only |
//! | [`ListTool`] | read-only |
//! | [`SearchTool`] | read-only |
//! | [`EditTool`] | writes |
//! | [`ShellTool`] | writes, spawns processes, network |
//! | [`TaskOutputTool`] | read-only |
//! | [`TaskStopTool`] | spawns processes (process control) |
//!
//! Built-in filesystem tools resolve paths through the session's
//! [`Workspace`](agent_runtime_core::workspace::Workspace), so their project
//! boundary is enforced in one place. [`ShellTool`] is the explicit exception:
//! until Smith supplies an OS sandbox, it declares same-user host authority
//! rather than pretending its working directory contains the process. Mutating
//! tools declare their effects, which is what makes the runtime route them
//! through approval before they run.
//!
//! Reads, searches, listings, and command output are all bounded. A tool that
//! can return an unbounded amount of text is a tool that can exhaust a context
//! window on one call.
//!
//! [`ShellTool`] can also hand a command to a session-owned background task
//! registry instead of waiting for it — see [`background`] for the seam
//! `TaskOutputTool` and `TaskStopTool` poll and control through. That
//! registry lives one crate up, in `smith-runtime`; a host that never
//! installs one still gets a coherent tool surface, just with those three
//! paths returning a clear error instead of running.

pub mod background;
pub mod change;
pub mod display;
pub mod edit;
pub mod image;
pub mod image_header;
pub mod image_preparation;
pub mod list;
pub mod read;
pub mod read_state;
pub mod search;
pub mod shell;
pub mod support;
pub mod task_output;
pub mod task_stop;
mod video;
pub mod video_view;

#[cfg(test)]
mod testing;

pub use change::{
    ChangeRecorder, EditMutation, ToolMutation, TurnChangeSet, observed_tools,
    observed_tools_with_background, observed_tools_with_background_and_image_limits,
    observed_tools_with_options,
};
pub use display::{
    ToolCallDisplay, external_tool_result_text, has_tool_call_display_schema,
    project_external_tool_call_display, project_tool_call_display, tool_display_label,
};
pub use edit::EditTool;
pub use image::{
    GenerateImageTool, ImageGenerationBackend, ImageGenerationRequest, ImageReference,
    MAX_GENERATED_PNG_BYTES, MAX_RECENT_IMAGE_DATA_URL_BYTES, MAX_REFERENCE_BYTES,
    RecentImageSource,
};
pub use image_header::{ImageHeader, describe_image_url};
pub use image_preparation::{
    EncodedSizeLimit, ImageInfo, ImageInputError, ImageLimits, ImageProvider, PreparedImage,
    prepare_image, prepare_image_path,
};
pub use list::ListTool;
pub use read::ReadTool;
pub use read_state::{ReadDefect, ReadObservation, ReadRecorder};
pub use search::SearchTool;
pub use shell::{HOST_SHELL_RESOURCE_KIND, ShellTool};
pub use task_output::{BACKGROUND_TASK_RESOURCE_KIND, TaskOutputTool};
pub use task_stop::TaskStopTool;
pub use video_view::{VideoAudioInput, VideoViewTool};

use std::sync::Arc;

use agent_runtime_core::tool::Tool;

/// Host-supplied options for assembling Smith's built-in tool set.
#[derive(Clone)]
pub struct BuiltInToolOptions {
    /// Maximum serialized bytes for pageable output, when offloading is enabled.
    pub inline_bytes: Option<usize>,
    /// Session-local proof shared with committed summary attachments.
    pub reads: Arc<ReadRecorder>,
    /// The owning session's shared marker registry.
    pub secrets: smith_host::secrets::SecretFilter,
    /// Session-owned background-task host for `shell`, `task_output`, and `task_stop`.
    pub background: Arc<dyn background::BackgroundTaskHost>,
    /// Active provider image ingestion limits for `read` and `video_view`.
    pub image_limits: ImageLimits,
    /// Whether the serving model accepts sound from videos.
    pub audio_input: Arc<VideoAudioInput>,
    /// Inherited credential environment variable names removed from spawned shell children.
    pub scrubbed_env_vars: Arc<[String]>,
}

impl std::fmt::Debug for BuiltInToolOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuiltInToolOptions")
            .field("image_limits", &self.image_limits)
            .field("scrubbed_env_var_count", &self.scrubbed_env_vars.len())
            .finish()
    }
}

impl BuiltInToolOptions {
    /// Creates options with the active background host and provider image limits.
    pub fn new(
        background: Arc<dyn background::BackgroundTaskHost>,
        image_limits: ImageLimits,
    ) -> Self {
        Self {
            background,
            image_limits,
            inline_bytes: None,
            audio_input: Default::default(),
            scrubbed_env_vars: Arc::from([]),
            reads: ReadRecorder::new(),
            secrets: Default::default(),
        }
    }

    /// Enable sound only for routes that accept audio inputs.
    #[must_use]
    pub fn with_audio_input(mut self, enabled: Arc<VideoAudioInput>) -> Self {
        self.audio_input = enabled;
        self
    }

    /// Attach the session filter used by read and edit.
    #[must_use]
    pub fn with_secrets(mut self, secrets: smith_host::secrets::SecretFilter) -> Self {
        self.secrets = secrets;
        self
    }

    /// Removes these inherited environment variable names from spawned shell subprocesses.
    #[must_use]
    pub fn with_scrubbed_env_vars(mut self, vars: Arc<[String]>) -> Self {
        self.scrubbed_env_vars = vars;
        self
    }
}

/// The bare tools, before any session observation is attached.
///
/// Ordering is stable so the model sees the same tool list across runs — a
/// changing order needlessly invalidates a provider's prompt cache.
pub(crate) fn built_in(options: BuiltInToolOptions) -> Vec<Arc<dyn Tool>> {
    let background = options.background;
    vec![
        Arc::new(ReadTool::new(options.image_limits.clone()).with_secrets(options.secrets.clone())),
        Arc::new(VideoViewTool::new(options.image_limits).with_audio_input(options.audio_input)),
        Arc::new(ListTool {
            inline_bytes: options.inline_bytes,
        }),
        Arc::new(SearchTool {
            secrets: Some(options.secrets.clone()),
            inline_bytes: options.inline_bytes,
        }),
        Arc::new(EditTool {
            secrets: Some(options.secrets),
        }),
        Arc::new(
            ShellTool::new(background.clone()).with_scrubbed_env_vars(options.scrubbed_env_vars),
        ),
        Arc::new(TaskOutputTool {
            inline_bytes: options.inline_bytes,
            background: background.clone(),
        }),
        Arc::new(TaskStopTool::new(background)),
    ]
}

/// Every built-in tool, ready to register with a runtime builder.
///
/// The tools are always wrapped, even without a [`ChangeRecorder`], because
/// `edit`'s destructive operations are gated on what the session has read and
/// that state has to live somewhere. Tools themselves stay pure functions of
/// their arguments and the workspace.
pub fn all() -> Vec<Arc<dyn Tool>> {
    all_with_background(background::unavailable())
}

/// Every built-in tool, wired to the background-task owner for this runtime.
pub fn all_with_background(
    background: Arc<dyn background::BackgroundTaskHost>,
) -> Vec<Arc<dyn Tool>> {
    all_with_background_and_image_limits(
        background,
        ImageLimits::for_provider(ImageProvider::Other),
    )
}

/// Built-in tools with the active model provider's image limits.
pub fn all_with_background_and_image_limits(
    background: Arc<dyn background::BackgroundTaskHost>,
    image_limits: ImageLimits,
) -> Vec<Arc<dyn Tool>> {
    all_with_options(BuiltInToolOptions::new(background, image_limits))
}

/// Built-in tools assembled with explicit host options, including shell env scrubbing.
pub fn all_with_options(options: BuiltInToolOptions) -> Vec<Arc<dyn Tool>> {
    change::observe_with_options(None, options.reads.clone(), options)
}

/// Only the tools that cannot change anything.
///
/// Useful for a read-only child agent or an exploratory session, where the
/// approval gate should have nothing to be asked about.
pub fn read_only() -> Vec<Arc<dyn Tool>> {
    read_only_with_image_limits(ImageLimits::for_provider(ImageProvider::Other))
}

/// Read-only tools with the active model provider's image limits.
pub fn read_only_with_image_limits(image_limits: ImageLimits) -> Vec<Arc<dyn Tool>> {
    read_only_with_secrets(image_limits, Default::default())
}

/// Read-only tools sharing the session's credential filter.
pub fn read_only_with_secrets(
    image_limits: ImageLimits,
    secrets: smith_host::secrets::SecretFilter,
) -> Vec<Arc<dyn Tool>> {
    read_only_with_media(image_limits, Default::default(), secrets)
}

/// Read-only tools for a resolved model route.
pub fn read_only_with_media(
    image_limits: ImageLimits,
    audio_input: Arc<VideoAudioInput>,
    secrets: smith_host::secrets::SecretFilter,
) -> Vec<Arc<dyn Tool>> {
    let options = BuiltInToolOptions::new(background::unavailable(), image_limits)
        .with_audio_input(audio_input)
        .with_secrets(secrets);
    read_only_with_options(options)
}

/// Read-only tools with session-specific output bounds.
pub fn read_only_with_options(options: BuiltInToolOptions) -> Vec<Arc<dyn Tool>> {
    let BuiltInToolOptions {
        image_limits,
        audio_input,
        secrets,
        inline_bytes,
        ..
    } = options;
    vec![
        Arc::new(ReadTool::new(image_limits.clone()).with_secrets(secrets.clone())),
        Arc::new(VideoViewTool::new(image_limits).with_audio_input(audio_input)),
        Arc::new(ListTool { inline_bytes }),
        Arc::new(SearchTool {
            secrets: Some(secrets),
            inline_bytes,
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_set_has_unique_stable_names() {
        let tools = all();
        let names: Vec<String> = tools.iter().map(|tool| tool.spec().name).collect();
        assert_eq!(
            names,
            [
                "read",
                "video_view",
                "list",
                "search",
                "edit",
                "shell",
                "task_output",
                "task_stop"
            ]
        );

        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len(), "tool names must be unique");
    }

    /// The executor refuses every call from a tool whose effects imply a
    /// permission outside its declared upper bound.
    #[test]
    fn every_built_in_tool_declares_the_permissions_its_effects_imply() {
        for tool in all() {
            let spec = tool.spec();
            let implied = spec.effects.permission_upper_bound();
            assert!(
                implied.is_subset(&spec.permission_upper_bound),
                "`{}` implies {implied:?} but declares {:?}",
                spec.name,
                spec.permission_upper_bound
            );
        }
    }

    #[test]
    fn the_read_only_set_declares_no_mutating_effects() {
        for tool in read_only() {
            let spec = tool.spec();
            assert!(
                spec.effects.is_read_only(),
                "`{}` is in the read-only set but declares effects",
                spec.name
            );
        }
    }

    #[test]
    fn mutating_tools_declare_effects_so_approval_is_reachable() {
        // A mutating tool that forgot to declare its effects would bypass the
        // approval gate entirely, so this is a safety check, not a style one.
        for tool in all() {
            let spec = tool.spec();
            let mutating = matches!(spec.name.as_str(), "edit" | "shell" | "task_stop");
            assert_eq!(
                spec.effects.mutates(),
                mutating,
                "`{}` declares the wrong effects",
                spec.name
            );
        }
    }

    #[test]
    fn every_tool_advertises_a_usable_object_schema() {
        for tool in all() {
            let spec = tool.spec();
            let schema = spec.input_schema;
            assert_eq!(schema["type"], "object", "`{}`", spec.name);
            assert!(
                schema["properties"].is_object(),
                "`{}` has no properties",
                spec.name
            );
            assert!(
                !spec.description.is_empty(),
                "`{}` has no description",
                spec.name
            );
        }
    }
}
