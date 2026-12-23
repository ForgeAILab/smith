//! Smith's deterministic layered configuration resolver.
//!
//! Public paths remain rooted here while resolution responsibilities live in
//! private child modules.

mod agent;
mod extensions;
mod fallback;
mod harness;
mod load;
mod mcp;
mod modules;
mod plugins;
mod provenance;
mod provider;
mod types;
mod vision;
mod web;

pub use extensions::{
    EXTENSION_MODEL_MAX_CALLS_PER_TURN, EXTENSION_MODEL_MAX_OUTPUT_TOKENS, resolve_extensions,
};
pub use load::{
    endpoint_discovery_authorized, env_name, inspect, project_root, resolve,
    resolve_model_sync_request, resolve_user_model_sync, resolve_user_provider,
};
pub use plugins::{PluginSelection, resolve_plugin_selection};
pub use provenance::*;
pub use types::*;
pub use vision::image_input;
