//! Request-local image preparation, shared by every attempt in a provider stack.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex};

use agent_runtime_core::content::ContentPart;
use agent_runtime_core::provider::ProviderStreamEvent;
use agent_runtime_core::provider::{
    CacheResourceProvider, Capabilities, ModelDescriptor, ModelId, Provider, ProviderCallContext,
    ProviderError, ProviderRequest, ProviderStream,
};
use async_trait::async_trait;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use smith_host::secrets::SecretFilter;
use smith_tools::image_preparation::prepare_image_data_url;
use smith_tools::{ImageLimits, ImageProvider};

const CACHE_ENTRIES: usize = 64;
const CACHE_BYTES: usize = 64 * 1024 * 1024;

// Hard limits cover the *whole* request, including the newest user, which
// is deliberately exempt from the planner's soft window. Leave 2 MB for
// other input and check the exact serialized body in the HTTP transport.
pub(crate) const ANTHROPIC_BODY: usize = 32_000_000;
pub(crate) const GEMINI_BODY: usize = 20_000_000;

#[derive(Clone, Copy)]
struct ImageBudget {
    count: usize,
    bytes: usize,
}

impl ImageBudget {
    fn for_route(family: ImageProvider, zai: bool) -> Self {
        match family {
            // The 2576px Anthropic edge is already below the many-image
            // ceiling (3000px). Use the conservative 200k model count.
            ImageProvider::Anthropic => Self {
                count: 100,
                bytes: ANTHROPIC_BODY - 2_000_000,
            },
            ImageProvider::Gemini => Self {
                count: 3600,
                bytes: GEMINI_BODY - 2_000_000,
            },
            _ if zai => Self {
                count: 150,
                bytes: usize::MAX,
            },
            _ => Self {
                count: usize::MAX,
                bytes: usize::MAX,
            },
        }
    }

    fn retain_newest(&mut self, parts: &mut [ContentPart]) {
        for part in parts.iter_mut().rev() {
            match part {
                ContentPart::Image { url, .. } if self.count > 0 && self.bytes >= url.len() => {
                    self.count -= 1;
                    self.bytes -= url.len();
                }
                ContentPart::Image { .. } => {
                    *part = ContentPart::text("[image omitted: provider request limit]")
                }
                ContentPart::ToolResult(result) => self.retain_newest(&mut result.content),
                _ => {}
            }
        }
    }
}

type PreparedUrl = Result<String, String>;

struct CacheEntry {
    key: [u8; 32],
    output: PreparedUrl,
}

impl CacheEntry {
    fn size(&self) -> usize {
        match &self.output {
            Ok(url) => url.len(),
            Err(reason) => reason.len(),
        }
    }
}

#[derive(Default)]
struct ImageCache {
    entries: VecDeque<CacheEntry>,
    bytes: usize,
    #[cfg(test)]
    preparations: usize,
}

impl ImageCache {
    fn get(&mut self, key: &[u8; 32]) -> Option<PreparedUrl> {
        let index = self.entries.iter().position(|entry| &entry.key == key)?;
        let entry = self.entries.remove(index)?;
        let output = entry.output.clone();
        self.entries.push_back(entry);
        Some(output)
    }

    fn insert(&mut self, key: [u8; 32], output: PreparedUrl) {
        let entry = CacheEntry { key, output };
        let size = entry.size();
        if size > CACHE_BYTES {
            return;
        }
        while self.entries.len() >= CACHE_ENTRIES || self.bytes + size > CACHE_BYTES {
            if let Some(oldest) = self.entries.pop_front() {
                self.bytes -= oldest.size();
            }
        }
        self.bytes += size;
        self.entries.push_back(entry);
    }
}

#[derive(Clone)]
pub(crate) struct ImageFittingProvider {
    inner: Arc<dyn Provider>,
    limits: ImageLimits,
    budget: ImageBudget,
    limits_key: [u8; 32],
    cache: Arc<Mutex<ImageCache>>,
    secrets: SecretFilter,
}

impl fmt::Debug for ImageFittingProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ImageFittingProvider")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl ImageFittingProvider {
    pub(crate) fn for_provider(
        inner: Arc<dyn Provider>,
        provider: &smith_config::resolve::ResolvedProvider,
    ) -> Self {
        let family = crate::factory::image_provider_for_kind(&provider.kind.value);
        let zai = provider.name.value == "zai"
            || provider
                .base_url
                .as_ref()
                .and_then(|url| url::Url::parse(&url.value).ok())
                .is_some_and(|url| url.host_str() == Some("api.z.ai"));
        let mut limits = ImageLimits::for_provider(family);
        if zai {
            // Z.ai requires PNG/JPEG, strictly under 5 MB and <=6000px.
            // Apply the same formats to Z.ai's Anthropic-compatible route.
            limits.formats = ImageLimits::for_provider(ImageProvider::Other).formats;
            limits.max_encoded_bytes =
                Some(smith_tools::image_preparation::EncodedSizeLimit::Base64Bytes(4_999_999));
        }
        let mut fitting = Self::new(inner, limits);
        fitting.budget = ImageBudget::for_route(family, zai);
        fitting
    }

    fn new(inner: Arc<dyn Provider>, limits: ImageLimits) -> Self {
        // Hash the complete policy once; URL bytes are hashed on each lookup.
        let limits_key = Sha256::digest(format!("{limits:?}").as_bytes()).into();
        Self {
            inner,
            limits,
            limits_key,
            budget: ImageBudget::for_route(ImageProvider::Other, false),
            cache: Arc::default(),
            secrets: SecretFilter::default(),
        }
    }

    pub(crate) fn with_secrets(mut self, secrets: SecretFilter) -> Self {
        self.secrets = secrets;
        self
    }

    fn fit_url(&self, url: &str) -> PreparedUrl {
        let mut digest = Sha256::new();
        digest.update(self.limits_key);
        digest.update(url.as_bytes());
        let key = digest.finalize().into();
        // Serialize preparation as well as lookup so concurrent retries cannot
        // decode the same image twice. Never hold this lock across provider I/O.
        let mut cache = self.cache.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(output) = cache.get(&key) {
            return output;
        }
        #[cfg(test)]
        {
            cache.preparations += 1;
        }
        let output = prepare_image_data_url(url, &self.limits).map_err(|error| error.to_string());
        cache.insert(key, output.clone());
        output
    }

    fn fit_content(&self, content: &mut [ContentPart]) {
        for part in content {
            match part {
                ContentPart::Image { url, .. } if url.starts_with("data:") => {
                    match self.fit_url(url) {
                        Ok(prepared) => *url = prepared,
                        Err(reason) => {
                            *part = ContentPart::text(format!("[image omitted: {reason}]"))
                        }
                    }
                }
                ContentPart::ToolResult(result) => self.fit_content(&mut result.content),
                _ => {}
            }
        }
    }
}

fn has_image(parts: &[ContentPart]) -> bool {
    parts.iter().any(|part| match part {
        ContentPart::Image { .. } => true,
        ContentPart::ToolResult(result) => has_image(&result.content),
        _ => false,
    })
}

#[async_trait]
impl Provider for ImageFittingProvider {
    async fn prepare_request(
        &self,
        request: &ProviderRequest,
        ctx: &ProviderCallContext,
    ) -> Result<(), ProviderError> {
        let clean = crate::secrets::request(&self.secrets, request.clone())?;
        self.inner.prepare_request(&clean, ctx).await
    }
    fn pre_output_replay_safe(&self, request: &ProviderRequest) -> bool {
        self.inner.pre_output_replay_safe(request)
    }
    fn describe(&self) -> Vec<ModelDescriptor> {
        self.inner.describe()
    }

    fn capabilities(&self, model: &ModelId) -> Option<Capabilities> {
        self.inner.capabilities(model)
    }

    fn requires_nonempty_assistant_content(&self) -> bool {
        self.inner.requires_nonempty_assistant_content()
    }

    fn replays_prior_reasoning(&self) -> bool {
        self.inner.replays_prior_reasoning()
    }

    fn loads_abilities_in_place(&self) -> bool {
        self.inner.loads_abilities_in_place()
    }

    fn cache_resource_provider(&self) -> Option<&dyn CacheResourceProvider> {
        self.inner.cache_resource_provider()
    }

    async fn stream(
        &self,
        mut request: ProviderRequest,
        context: ProviderCallContext,
    ) -> Result<ProviderStream, ProviderError> {
        if request.messages.iter().any(|m| has_image(&m.content)) {
            let fitting = self.clone();
            request = tokio::task::spawn_blocking(move || {
                let mut budget = fitting.budget;
                let newest = request
                    .messages
                    .iter()
                    .rposition(|m| m.role == agent_runtime_core::content::Role::User);
                for i in newest.into_iter().chain(
                    (0..request.messages.len())
                        .rev()
                        .filter(|i| Some(*i) != newest),
                ) {
                    let parts = &mut request.messages[i].content;
                    fitting.fit_content(parts);
                    budget.retain_newest(parts);
                }
                request
            })
            .await
            .map_err(|_| {
                ProviderError::new(
                    agent_runtime_core::provider::ProviderErrorKind::BadRequest,
                    "image preparation interrupted",
                )
            })?;
        }
        let request = crate::secrets::request(&self.secrets, request)?;
        let stream = self.inner.stream(request, context).await?;
        let secrets = self.secrets.clone();
        Ok(Box::pin(stream.map(move |mut event| {
            match &mut event {
                ProviderStreamEvent::TextDelta { text }
                | ProviderStreamEvent::ReasoningDelta { text, .. } => {
                    if let Some(clean) = secrets.filter(text, "model output") {
                        *text = clean;
                    }
                }
                _ => {}
            }
            event
        })))
    }
}

#[cfg(test)]
#[path = "image_fitting_tests.rs"]
mod tests;
