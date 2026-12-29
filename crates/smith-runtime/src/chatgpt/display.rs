//! Unverified access-token claims for explicit local account inspection only.
//! Never part of the bundle, credential identity, pool or provider request.

use super::{ChatGptTokenBundle, CredentialRef, Value, fmt, jwt_claims};

/// Terminal-only label. No serialization or implicit string formatting.
#[derive(Clone, PartialEq, Eq)]
pub struct ChatGptAccountLabel {
    text: String,
    name_len: usize,
}

impl fmt::Debug for ChatGptAccountLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChatGptAccountLabel([redacted])")
    }
}

impl ChatGptAccountLabel {
    /// Only for local account, status and successful login displays.
    pub fn for_terminal(&self) -> &str {
        &self.text
    }

    /// An id is always printed separately. Never put a full email in diagnostics.
    pub fn masked(&self) -> String {
        self.text.split_once('@').map_or_else(
            || self.text.clone(),
            |(name, domain)| format!("{}***@{}", name.chars().next().unwrap_or('*'), domain),
        )
    }

    /// Status lacks the picker's separate alias column.
    pub fn for_status(mut self, id: &str) -> Self {
        self.text = format!("{id} · {}", self.masked());
        self.name_len = self.text.len();
        self
    }

    /// Prefer only an allowlisted plan from this login's usage response.
    pub fn with_usage_plan(mut self, usage: &super::UsageReading) -> Self {
        if let Some(plan) = usage.plan {
            self.text.truncate(self.name_len);
            self.text.push_str(" · ");
            self.text.push_str(plan);
        }
        self
    }
}

impl ChatGptTokenBundle {
    /// Read display hints from the stored access token without refreshing it.
    /// The reference comes from Smith, never from the unverified claims.
    pub fn local_account_label(&self, reference: &CredentialRef) -> ChatGptAccountLabel {
        let claims = jwt_claims(&self.access_token).unwrap_or(Value::Null);
        // Codex login/src/token_data.rs prefers the top-level email over profile.email.
        let email = claims["email"]
            .as_str()
            .or_else(|| claims["https://api.openai.com/profile"]["email"].as_str())
            .filter(|email| safe_email(email));
        let plan = claims["https://api.openai.com/auth"]["chatgpt_plan_type"]
            .as_str()
            .and_then(plan_name);
        let mut label = email.map_or_else(
            || format!("Signed in · email not available · {reference}"),
            str::to_owned,
        );
        let name_len = label.len();
        if let Some(plan) = plan {
            label.push_str(" · ");
            label.push_str(plan);
        }
        ChatGptAccountLabel {
            text: label,
            name_len,
        }
    }
}

// Reject rather than strip or truncate: either could make two logins look alike.
// Only printable ASCII mailbox characters; no whitespace, terminal or bidi controls.
fn safe_email(email: &str) -> bool {
    if email.len() > 254 {
        return false;
    }
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local.len() <= 64
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".!#$%&'*+-/=?^_`{|}~".contains(&b))
        && domain.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

// Keep terminal output independent of arbitrary strings in the plan claim.
pub(super) fn plan_name(raw: &str) -> Option<&'static str> {
    if raw.len() > 40 {
        return None;
    }
    Some(match raw.to_ascii_lowercase().as_str() {
        "free" => "Free",
        "go" => "Go",
        "plus" => "Plus",
        "pro" | "prolite" => "Pro",
        "promax" => "Pro (Max)",
        "team" => "Team",
        "business" => "Business",
        "self_serve_business_prolite" => "Self Serve Business ProLite",
        "self_serve_business_usage_based" => "Self Serve Business Usage Based",
        "enterprise" | "ent26" | "hc_consumption" | "law" | "finserv" => "Enterprise",
        "enterprise_cbp_automation" => "Enterprise (Automation)",
        "enterprise_cbp_usage_based" => "Enterprise CBP Usage Based",
        "edu" => "Edu",
        "edu_plus" => "Edu Plus",
        "edu_pro" => "Edu Pro",
        "sci" => "Academic Researchers",
        "sci_plus" => "Academic Researchers Plus",
        _ => return None,
    })
}
