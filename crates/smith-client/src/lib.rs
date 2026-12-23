//! Smith's client-neutral session accounting, commands, and local reports.
//!
//! Terminal and headless clients share the same cache projection, usage
//! counters, catalog pricing, and append-only usage log. These modules consume
//! runtime events and plain values; terminal drawing belongs to `smith-tui`.

pub mod agent_report;
pub mod cache;
pub mod commands;
pub mod commands_report;
pub mod context_report;
pub mod diagnostics_report;
pub mod diff_report;
pub mod extensions_report;
pub mod feedback_report;
pub mod file_commands;
mod format;
pub use format::{compact_tokens, plural};
pub mod goal_report;
pub mod help_report;
pub mod keymap;
pub mod local_result;
pub mod mcp_report;
pub mod message_report;
pub mod module_commands;
pub mod modules_report;
pub mod notice;
pub mod plugins_report;
pub use notice::{Notice, NoticeKind, NoticePersistence};
pub mod recovery_report;
pub mod review_report;
pub mod shell_report;
pub mod skill_commands;
pub mod skills_report;
pub mod status;
pub mod status_report;
pub mod time_display;
pub mod timeline_report;
pub mod usage_log;
