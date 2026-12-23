//! Non-widening guards for pipeline components contributed by external extensions.
//!
//! WASM and process extensions may narrow a turn's tool view and patch a small
//! allowlist of model options. They may not force tool use, raise reasoning
//! or output spend, or clear a configured output ceiling.
use std::sync::Arc;

use agent_runtime::harness::{
    ComponentDescriptor, ModelInterceptor, ModelRequestPatch, ModelView, ToolViewContext,
    ToolViewPatch, ToolViewResolver,
};
use agent_runtime_core::error::RuntimeError;
use agent_runtime_core::provider::{ProviderRequest, Sampling};

use crate::PipelineComponent;

/// Most tool ids one external resolver may deny per turn.
pub const MAX_EXTERNAL_TOOL_DENIALS: usize = 256;
/// Most routing hints one external resolver may add per turn.
pub const MAX_EXTERNAL_ROUTING_HINTS: usize = 8;
/// Largest external routing hint.
pub const MAX_EXTERNAL_ROUTING_HINT_BYTES: usize = 128;

impl PipelineComponent {
    /// Wraps tool-view and model components in their non-widening guards.
    /// Other phases already have bounded, non-authoritative contracts.
    pub fn guarded_external(self) -> Self {
        match self {
            Self::ToolViewResolver(inner) => {
                Self::ToolViewResolver(Arc::new(NarrowingToolView { inner }))
            }
            Self::ModelInterceptor(inner) => {
                Self::ModelInterceptor(Arc::new(BoundedModelPatch { inner }))
            }
            other => other,
        }
    }
}

/// Keeps only bounded denials and routing hints. The runtime already refuses
/// to re-add a denied id; this bounds what an external component can submit.
#[derive(Debug)]
pub struct NarrowingToolView {
    inner: Arc<dyn ToolViewResolver>,
}

impl NarrowingToolView {
    /// Guards `inner`.
    pub fn new(inner: Arc<dyn ToolViewResolver>) -> Self {
        Self { inner }
    }
}

#[async_trait::async_trait]
impl ToolViewResolver for NarrowingToolView {
    fn descriptor(&self) -> ComponentDescriptor {
        self.inner.descriptor()
    }

    async fn resolve(&self, view: &ToolViewContext) -> Result<ToolViewPatch, RuntimeError> {
        Ok(narrow_tool_view_patch(self.inner.resolve(view).await?))
    }
}

/// Bounds an external tool-view patch.
pub fn narrow_tool_view_patch(patch: ToolViewPatch) -> ToolViewPatch {
    ToolViewPatch {
        deny: patch
            .deny
            .into_iter()
            .take(MAX_EXTERNAL_TOOL_DENIALS)
            .collect(),
        routing_hints: patch
            .routing_hints
            .into_iter()
            .filter(|hint| !hint.trim().is_empty() && hint.len() <= MAX_EXTERNAL_ROUTING_HINT_BYTES)
            .take(MAX_EXTERNAL_ROUTING_HINTS)
            .collect(),
    }
}

/// Applies only allowlisted, non-widening model option changes.
#[derive(Debug)]
pub struct BoundedModelPatch {
    inner: Arc<dyn ModelInterceptor>,
}

impl BoundedModelPatch {
    /// Guards `inner`.
    pub fn new(inner: Arc<dyn ModelInterceptor>) -> Self {
        Self { inner }
    }
}

#[async_trait::async_trait]
impl ModelInterceptor for BoundedModelPatch {
    fn descriptor(&self) -> ComponentDescriptor {
        self.inner.descriptor()
    }

    async fn before_model(&self, view: &ModelView) -> Result<ModelRequestPatch, RuntimeError> {
        Ok(narrow_model_patch(
            self.inner.before_model(view).await?,
            &view.request,
        ))
    }
}

/// Keeps finite in-range sampling and an output ceiling no higher than the
/// planned request's. A sampling value that is absent or out of range leaves
/// the planned one, because the runtime replaces both values together. Tool
/// choice and reasoning changes are dropped.
pub fn narrow_model_patch(
    patch: ModelRequestPatch,
    request: &ProviderRequest,
) -> ModelRequestPatch {
    let max_output_tokens = match patch.max_output_tokens {
        Some(Some(tokens))
            if tokens > 0
                && request
                    .max_output_tokens
                    .is_none_or(|ceiling| tokens <= ceiling) =>
        {
            Some(Some(tokens))
        }
        _ => None,
    };
    ModelRequestPatch {
        tool_choice: None,
        sampling: patch.sampling.map(|sampling| Sampling {
            temperature: sampling
                .temperature
                .filter(|value| value.is_finite() && (0.0..=2.0).contains(value))
                .or(request.sampling.temperature),
            top_p: sampling
                .top_p
                .filter(|value| value.is_finite() && *value > 0.0 && *value <= 1.0)
                .or(request.sampling.top_p),
        }),
        reasoning: None,
        max_output_tokens,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_runtime::registry::RegistryId;
    use agent_runtime_core::provider::{ReasoningConfig, ToolChoice};

    fn request(max_output_tokens: Option<u32>) -> ProviderRequest {
        let mut request =
            ProviderRequest::new(agent_runtime_core::provider::ModelId::new("m"), Vec::new());
        request.max_output_tokens = max_output_tokens;
        request
    }

    #[test]
    fn model_patches_cannot_force_tools_raise_reasoning_or_widen_output() {
        let patch = ModelRequestPatch {
            tool_choice: Some(ToolChoice::Required),
            sampling: Some(Sampling {
                temperature: Some(0.2),
                top_p: Some(0.9),
            }),
            reasoning: Some(Some(ReasoningConfig {
                effort: Some("high".into()),
                max_tokens: Some(64_000),
            })),
            max_output_tokens: Some(Some(8_192)),
        };
        let narrowed = narrow_model_patch(patch.clone(), &request(Some(4_096)));
        assert!(narrowed.tool_choice.is_none());
        assert!(narrowed.reasoning.is_none());
        assert_eq!(narrowed.max_output_tokens, None);
        let sampling = narrowed.sampling.unwrap();
        assert_eq!(sampling.temperature, Some(0.2));
        assert_eq!(sampling.top_p, Some(0.9));

        let lowered = ModelRequestPatch {
            max_output_tokens: Some(Some(1_024)),
            ..patch.clone()
        };
        assert_eq!(
            narrow_model_patch(lowered.clone(), &request(Some(4_096))).max_output_tokens,
            Some(Some(1_024))
        );
        assert_eq!(
            narrow_model_patch(lowered, &request(None)).max_output_tokens,
            Some(Some(1_024))
        );
        let cleared = ModelRequestPatch {
            max_output_tokens: Some(None),
            ..patch.clone()
        };
        assert_eq!(
            narrow_model_patch(cleared, &request(Some(4_096))).max_output_tokens,
            None
        );
        let zero = ModelRequestPatch {
            max_output_tokens: Some(Some(0)),
            ..patch
        };
        assert_eq!(
            narrow_model_patch(zero, &request(Some(4_096))).max_output_tokens,
            None
        );
    }

    #[test]
    fn out_of_range_sampling_values_are_dropped() {
        let patch = ModelRequestPatch {
            sampling: Some(Sampling {
                temperature: Some(f32::NAN),
                top_p: Some(1.5),
            }),
            ..Default::default()
        };
        let sampling = narrow_model_patch(patch.clone(), &request(None))
            .sampling
            .unwrap();
        assert_eq!(sampling.temperature, None);
        assert_eq!(sampling.top_p, None);

        // Dropping a bad value must not clear what the user configured.
        let mut configured = request(None);
        configured.sampling = Sampling {
            temperature: Some(0.3),
            top_p: Some(0.8),
        };
        let sampling = narrow_model_patch(patch, &configured).sampling.unwrap();
        assert_eq!(sampling.temperature, Some(0.3));
        assert_eq!(sampling.top_p, Some(0.8));
    }

    #[test]
    fn tool_view_patches_keep_bounded_denials_and_hints() {
        let patch = ToolViewPatch {
            deny: (0..MAX_EXTERNAL_TOOL_DENIALS + 10)
                .map(|i| RegistryId::tool(format!("tool{i}")))
                .collect(),
            routing_hints: vec![
                "review".into(),
                " ".into(),
                "h".repeat(MAX_EXTERNAL_ROUTING_HINT_BYTES + 1),
            ]
            .into_iter()
            .chain((0..20).map(|i| format!("hint{i}")))
            .collect(),
        };
        let narrowed = narrow_tool_view_patch(patch);
        assert_eq!(narrowed.deny.len(), MAX_EXTERNAL_TOOL_DENIALS);
        assert_eq!(narrowed.routing_hints.len(), MAX_EXTERNAL_ROUTING_HINTS);
        assert_eq!(narrowed.routing_hints[0], "review");
        assert!(
            narrowed.routing_hints.iter().all(
                |hint| !hint.trim().is_empty() && hint.len() <= MAX_EXTERNAL_ROUTING_HINT_BYTES
            )
        );
    }
}
