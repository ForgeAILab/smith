//! Private local presentation, separate from session token/cost accounting.
use std::fmt;

use chrono::{DateTime, Local, Utc};
use smith_runtime::chatgpt::UsageReading;

/// Terminal-only usage, not a transcript, diagnostics or machine-output field.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountUsage {
    lines: Vec<String>,
    compact: String,
}

impl fmt::Debug for AccountUsage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccountUsage([redacted])")
    }
}

impl AccountUsage {
    /// Format the last observation, never extrapolate across a reset or a failure.
    pub fn new(reading: &UsageReading, now: u64) -> Self {
        let mut lines = Vec::new();
        let mut meters = Vec::new();
        if let Some((snapshot, observed)) = reading.measurement() {
            for window in &snapshot.windows {
                let Some(percent) = window.used_percent.filter(|p| p.is_finite() && *p >= 0.0)
                else {
                    continue;
                };
                let name = window_name(window.window_seconds);
                let meter = format!("{name}{}%", percent.round() as u64);
                let mut detail = format!("{meter} used");
                let reset = window
                    .resets_at_ms
                    .filter(|at| *at > 0)
                    .or_else(|| observed.checked_add(window.resets_in_ms?));
                if let Some(at) = reset.and_then(local_time) {
                    let pattern = if local_time(now)
                        .is_some_and(|today| today.date_naive() == at.date_naive())
                    {
                        "%H:%M"
                    } else {
                        "%b %-d"
                    };
                    detail.push_str(&format!(" · resets {}", at.format(pattern)));
                }
                lines.push(detail);
                meters.push(meter);
            }
            let elapsed = now.saturating_sub(observed) / 1000;
            if !lines.is_empty() && (reading.failed() || elapsed >= 60) {
                let age = match elapsed {
                    0..60 => format!("{elapsed}s ago"),
                    60..3600 => format!("{}m ago", elapsed / 60),
                    _ => format!("{}h ago", elapsed / 3600),
                };
                lines.push(if reading.failed() {
                    format!("refresh failed · {age}")
                } else {
                    format!("updated {age}")
                });
                meters.push(age);
            }
        }
        if lines.is_empty() {
            lines.push("usage unavailable".into());
            meters.push("usage unavailable".into());
        }
        Self {
            lines,
            compact: meters.join(" · "),
        }
    }

    /// Full rows for local inspection.
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// One short meter per measured window for the footer.
    pub fn compact(&self) -> &str {
        &self.compact
    }
}

fn local_time(ms: u64) -> Option<DateTime<Local>> {
    Some(DateTime::<Utc>::from_timestamp_millis(i64::try_from(ms).ok()?)?.with_timezone(&Local))
}

fn window_name(seconds: Option<u64>) -> String {
    match seconds {
        None | Some(0) => String::new(),
        Some(604800) => "weekly ".into(),
        Some(s) if s % 86400 == 0 => format!("{}d ", s / 86400),
        Some(s) if s % 3600 == 0 => format!("{}h ", s / 3600),
        Some(s) if s % 60 == 0 => format!("{}m ", s / 60),
        Some(s) => format!("{s}s "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn local_reset_labels_use_duration_not_slot_and_age_from_observation() {
        let now = Local
            .with_ymd_and_hms(2026, 12, 28, 12, 0, 0)
            .unwrap()
            .timestamp_millis() as u64;
        let weekly = Local
            .with_ymd_and_hms(2027, 1, 4, 12, 0, 0)
            .unwrap()
            .timestamp();
        let response = format!(
            r#"{{"rate_limit":{{"primary_window":{{"used_percent":11,"limit_window_seconds":604800,"reset_at":{weekly}}},"secondary_window":{{"used_percent":24,"limit_window_seconds":18000,"reset_after_seconds":7500}}}}}}"#
        );
        let reading = UsageReading::from_payload(response.as_bytes(), now).unwrap();
        let usage = AccountUsage::new(&reading, now + 120000);
        assert_eq!(
            usage.lines(),
            [
                "weekly 11% used · resets Jan 4",
                "5h 24% used · resets 14:05",
                "updated 2m ago"
            ]
        );
        assert_eq!(usage.compact(), "weekly 11% · 5h 24% · 2m ago");
        assert!(!format!("{usage:?}").contains("24%"));
    }

    #[test]
    fn only_an_actual_zero_is_rendered_as_zero() {
        let empty =
            UsageReading::from_payload(br#"{"rate_limit":{"primary_window":{"reset_at":1}}}"#, 0)
                .unwrap();
        assert_eq!(AccountUsage::new(&empty, 0).lines(), ["usage unavailable"]);
        let zero = UsageReading::from_payload(br#"{"rate_limit":{"secondary_window":{"limit_window_seconds":18000,"used_percent":0}}}"#, 0).unwrap();
        assert_eq!(AccountUsage::new(&zero, 0).lines(), ["5h 0% used"]);
    }
}
