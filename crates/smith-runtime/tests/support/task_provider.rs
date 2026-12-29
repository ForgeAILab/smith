//! Let a scripted turn refer to the task ID assigned by the live host.
use std::sync::{Arc, Mutex};

use agent_runtime::provider::fake::FakeProvider;
use agent_runtime_core::provider::{
    Capabilities, ModelDescriptor, ModelId, Provider, ProviderCallContext, ProviderError,
    ProviderRequest, ProviderStream,
};

#[derive(Debug)]
pub(super) struct TaskProvider(pub(super) Mutex<Arc<FakeProvider>>);

#[async_trait::async_trait]
impl Provider for TaskProvider {
    fn describe(&self) -> Vec<ModelDescriptor> {
        self.0.lock().unwrap().describe()
    }

    fn capabilities(&self, model: &ModelId) -> Option<Capabilities> {
        self.0.lock().unwrap().capabilities(model)
    }

    async fn stream(
        &self,
        request: ProviderRequest,
        context: ProviderCallContext,
    ) -> Result<ProviderStream, ProviderError> {
        let provider = self.0.lock().unwrap().clone();
        provider.stream(request, context).await
    }
}
