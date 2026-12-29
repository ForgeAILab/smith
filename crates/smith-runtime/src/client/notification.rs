//! Notices a module sends to the user outside the event stream.

use serde::{Deserialize, Serialize};

/// Bounded host notification, separate from canonical event sequence numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleNotification {
    /// Root session receiving the notification.
    pub session: String,
    /// Installed plugin name, supplied by the host rather than guest text.
    pub plugin: String,
    /// Ordered untrusted notices, each at most 4096 bytes.
    pub notices: Vec<String>,
    /// Host diagnostic when this module's watcher schedule was stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_reason: Option<String>,
}

impl ModuleNotification {
    /// Text for an immediate transcript notice.
    pub fn display_text(&self) -> String {
        let text = self.stopped_reason.as_ref().map_or_else(
            || self.notices.join("\n"),
            |reason| format!("watcher stopped: {reason}"),
        );
        let text: String = text
            .chars()
            .filter(|character| {
                (!character.is_control() || matches!(*character, '\n' | '\t'))
                    && !matches!(
                        *character,
                        '\u{200b}'..='\u{200f}'
                            | '\u{202a}'..='\u{202e}'
                            | '\u{2060}'..='\u{206f}'
                            | '\u{feff}'
                    )
            })
            .collect();
        format!("{}: {text}", self.plugin)
    }
}
