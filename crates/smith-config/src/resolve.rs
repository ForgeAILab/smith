//! Smith's deterministic layered configuration resolver.
//!
//! Public paths remain rooted here while resolution responsibilities live in
//! private child modules.

mod agent;
mod fallback;
mod harness;
mod load;
pub use load::ConfigFiles;
mod mcp;
mod modules;
mod plugins;
mod provenance;
mod provider;
mod types;
mod vision;
mod web;

pub use load::{
    discover, endpoint_discovery_authorized, env_name, inspect, resolve,
    resolve_model_sync_request, resolve_user_model_sync, resolve_user_provider,
};
pub use plugins::{PluginSelection, resolve_plugin_selection};
pub use provenance::*;
pub use provider::nearest;
pub use types::*;
pub use vision::image_input;

/// Test instrumentation for isolated startup tests.
#[cfg(feature = "test-counters")]
pub static CONFIG_READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
