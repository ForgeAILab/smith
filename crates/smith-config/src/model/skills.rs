//! `[skills]`: which skill folders Smith reads.

use serde::{Deserialize, Serialize};

/// Skill discovery policy.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillsSection {
    /// Whether the folders shared with other agents (`.agents/skills`) are read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<bool>,
}
