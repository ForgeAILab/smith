//! Discover secrets from data Smith already owns. Never resolve a reference here.

use agent_runtime::harness::{
    ComponentDescriptor, ToolOutputPatch, ToolOutputProcessor, ToolOutputView,
};
use agent_runtime::registry::RegistryRevision;
use agent_runtime_core::content::{ContentPart, Message, Role};
use agent_runtime_core::error::RuntimeError;
use agent_runtime_core::provider::{ProviderError, ProviderErrorKind, ProviderRequest};
use agent_runtime_core::store::Secret;
use agent_runtime_core::tool::ToolOutcome;
use async_trait::async_trait;
use smith_config::auth_file::OwnerOnlyAuthFile;
use smith_config::credential::{CredentialRef, CredentialSink};
use smith_config::resolve::{McpValue, ResolvedConfig, ResolvedMcpTransport};
use smith_host::secrets::SecretFilter;

use crate::journal::DefaultRedactor;

impl CredentialSink for DefaultRedactor {
    fn loaded(&self, reference: &CredentialRef, secret: &Secret) {
        self.register_named(&reference.to_string(), secret);
    }
}

impl DefaultRedactor {
    pub(crate) fn register_named(&self, name: &str, secret: &Secret) {
        let value = secret.expose();
        // OAuth bundles are themselves JSON strings inside auth.json. Both
        // the whole bundle and individual login tokens can be printed.
        if value.starts_with('{')
            && let Ok(bundle) = serde_json::from_str::<serde_json::Value>(value)
            && ["access_token", "refresh_token", "id_token"]
                .iter()
                .any(|&field| bundle[field].is_string())
        {
            self.model.register_bundle(name, value);
            for field in ["access_token", "refresh_token", "id_token"] {
                if let Some(token) = bundle[field].as_str() {
                    self.model.register(&format!("{name}.{field}"), token);
                }
            }
        } else {
            self.model.register(name, value);
        }
    }

    fn register_header(&self, server: &str, header: &str, value: &str) {
        let lower = header.to_ascii_lowercase();
        if !matches!(lower.as_str(), "authorization" | "cookie")
            && !["key", "token", "secret", "password"]
                .iter()
                .any(|word| lower.contains(word))
        {
            return;
        }
        let value = value.trim();
        let token = match value.split_once(char::is_whitespace) {
            Some((scheme, token))
                if scheme.eq_ignore_ascii_case("bearer")
                    || scheme.eq_ignore_ascii_case("basic") =>
            {
                token.trim_start()
            }
            _ => value,
        };
        self.model
            .register(&format!("mcp.{server}.{header}"), token);
    }

    pub(crate) fn configure(&self, config: &ResolvedConfig) -> SecretFilter {
        self.model.patterns(config.secret_patterns);
        for text in &config.public_route_text {
            self.model.public_text(text);
        }
        for (provider, key) in &config.inline_keys {
            self.register_named(provider, key);
        }
        if let Some(key) = &config.persistence.checkpoint_key {
            self.register_named("checkpoint", &key.value);
        }
        for (name, server) in &config.mcp.servers {
            if let ResolvedMcpTransport::StreamableHttp { headers, .. } = &server.transport {
                for (header, value) in headers {
                    if let McpValue::Literal(secret) = &value.value {
                        self.register_header(name, header, secret.expose());
                    }
                }
            }
        }
        if let Ok(entries) = OwnerOnlyAuthFile::new(&config.user_dir).inspect_all() {
            for (entry, value) in entries {
                self.register_named(&format!("authfile:{entry}"), &value);
            }
        }
        self.model.clone()
    }
}

pub(crate) const INSTRUCTION: &str = "A [secret:NAME] stands for a value Smith hides; refer to it by the marker, do not try to reveal or decode it.";

/// Work on decoded strings: a newline, quote or backslash in a credential
/// would not match the corresponding bytes in serialized JSON.
pub(crate) fn filtered<T: serde::Serialize + serde::de::DeserializeOwned>(
    filter: &SecretFilter,
    input: T,
    source: &str,
) -> Result<T, RuntimeError> {
    let failed = |_| RuntimeError::internal("could not safely filter model content");
    let mut value = serde_json::to_value(&input).map_err(failed)?;
    if filter.scrub(&mut value, source) {
        serde_json::from_value(value).map_err(failed)
    } else {
        Ok(input)
    }
}

/// Last line of defense for every provider, including persisted history,
/// injected instructions, tool definitions, summaries and secondary routes.
pub(crate) fn request(
    filter: &SecretFilter,
    request: ProviderRequest,
) -> Result<ProviderRequest, ProviderError> {
    let explain = filter.explain();
    let mut request = filtered(filter, request, "model input").map_err(|_| {
        ProviderError::new(
            ProviderErrorKind::BadRequest,
            "could not safely filter model input",
        )
    })?;
    if explain {
        // Keep the route's system-message count and any profile suffix intact.
        if let Some(system) = request
            .messages
            .first_mut()
            .filter(|m| m.role == Role::System)
            && let Some(ContentPart::Text { text }) = system.content.first_mut()
        {
            text.insert_str(0, &format!("{INSTRUCTION}\n"));
        } else {
            request.messages.insert(0, Message::system(INSTRUCTION));
        }
    }
    Ok(request)
}

/// Process before truncation, previews, external bridges and artifact offload.
#[derive(Debug)]
pub(crate) struct FilterOutput(pub(crate) SecretFilter);

#[async_trait]
impl ToolOutputProcessor for FilterOutput {
    fn descriptor(&self) -> ComponentDescriptor {
        ComponentDescriptor::new("smith.secrets", RegistryRevision::new("1"))
    }
    async fn process(
        &self,
        view: &ToolOutputView,
        outcome: ToolOutcome,
    ) -> Result<ToolOutputPatch, RuntimeError> {
        let source = match view.call.name.as_str() {
            "shell" => "shell output",
            "read" => "file read",
            "search" => "search results",
            "edit" => "edit result",
            "agent" => "child result",
            "task_output" => "background output",
            _ => "tool result",
        };
        Ok(ToolOutputPatch::outcome(filtered(
            &self.0, outcome, source,
        )?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_runtime_core::provider::ModelId;

    #[test]
    fn stable_prefix_is_conditional_and_survives_route_changes() {
        let filter = SecretFilter::default();
        let input = || {
            ProviderRequest::new(
                ModelId::new("fixture"),
                vec![
                    Message::system("instructions: fixture-note"),
                    Message::user("fixture-note"),
                ],
            )
        };
        let first = request(&filter, input()).unwrap();
        assert!(first.messages[0].joined_text().starts_with(INSTRUCTION));
        let mut pasted = input();
        pasted
            .messages
            .push(Message::user(format!("sk-{}", "X".repeat(40))));
        let later = request(&filter, pasted).unwrap();
        assert!(later.messages.starts_with(&first.messages));
        assert!(
            later
                .messages
                .last()
                .unwrap()
                .joined_text()
                .starts_with("[secret:unknown-")
        );

        let off = SecretFilter::default();
        off.patterns(false);
        assert_eq!(request(&off, input()).unwrap().messages, input().messages);
        off.register("late", "fixture-note");
        let late = request(&off, input()).unwrap();
        assert_eq!(
            late.messages[0].joined_text(),
            "instructions: [secret:late]"
        );

        let filter = SecretFilter::default();
        filter.patterns(false);
        filter.register("fixture", "fixture-note");
        let first = request(&filter, input()).unwrap();
        assert_eq!(first.messages.len(), 2);
        assert_eq!(
            first.messages[0].joined_text(),
            format!("{INSTRUCTION}\ninstructions: [secret:fixture]")
        );
        assert_eq!(first.messages[1].joined_text(), "[secret:fixture]");
        let mut next = input();
        next.messages.push(Message::user("new text"));
        let second = request(&filter, next).unwrap();
        assert!(second.messages.starts_with(&first.messages));
    }

    #[test]
    fn cached_fragments_keep_the_exact_request_prefix() {
        let filter = SecretFilter::default();
        let key = "sk-proj-Ab12yxCD34ef5gh6789XYZ";
        filter.register("example", key);
        let mut input = ProviderRequest::new(
            ModelId::new("fixture"),
            vec![
                Message::system("instructions"),
                Message::user(format!("{} {}", "text ".repeat(256), &key[..22])),
            ],
        );
        let first = request(&filter, input.clone()).unwrap();
        assert!(
            first.messages[1]
                .joined_text()
                .ends_with("[secret:example:part]")
        );
        input.messages.push(Message::user(key));
        let second = request(&filter, input).unwrap();
        assert!(second.messages.starts_with(&first.messages));
        assert_eq!(second.messages[2].joined_text(), "[secret:example]");
    }

    #[test]
    fn literal_mcp_headers_and_login_tokens_exclude_public_identifiers() {
        let redactor = DefaultRedactor::new();
        redactor.register_header("fixture", "Content-Type", "application/json");
        redactor.register_header("fixture", "X-Request-Id", "public-identifier");
        redactor.register_named(
            "login",
            &Secret::new(
                serde_json::json!({
                    "account_id":"public-account-id", "access_token":"private-login-fixture"
                })
                .to_string(),
            ),
        );
        let filter = &redactor.model;
        assert!(
            filter
                .filter(
                    "public-account-id application/json public-identifier",
                    "chat"
                )
                .is_none()
        );
        assert_eq!(
            filter.filter("private-login-fixture", "chat").unwrap(),
            "[secret:login.access_token]"
        );
        for (name, scheme) in [
            ("Authorization", "Bearer "),
            ("X-Api-Key", "BASIC "),
            ("cookie", ""),
            ("auth-TOKEN", ""),
            ("Client-Secret", ""),
            ("Password", ""),
        ] {
            let token = format!("fixture-value-{name}");
            redactor.register_header("fixture", name, &format!("{scheme}{token}"));
            let input = format!("{scheme}{token}");
            assert_eq!(
                filter.filter(&input, "read").unwrap(),
                format!("{scheme}[secret:mcp.fixture.{name}]")
            );
        }
    }

    /// cargo test --release --locked -p smith-runtime --lib secrets::tests::request_cost -- --ignored --nocapture --test-threads=4
    #[test]
    #[ignore = "manual release timing, not a wall-clock CI assertion"]
    fn request_cost() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use sha2::{Digest, Sha256};
        use std::time::Instant;
        let filter = SecretFilter::default();
        for i in 0..30 {
            let hash = |s: String| agent_runtime::registry::hex_digest(&Sha256::digest(s));
            let mut value = hash(format!("fixture-{i}"));
            if i < 2 {
                value = format!("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.{value}");
                for j in 0..30 {
                    value.push_str(&hash(format!("fixture-{i}-{j}")));
                }
                value.truncate(1935);
                value.push('.');
                value.push_str(&hash(format!("signature-{i}")));
                assert_eq!(value.len(), 2000);
            }
            filter.register(&format!("provider-{i}"), &value);
        }
        const MIB: usize = 1 << 20;
        let mut messages = (0..256)
            .map(|i| {
                let mut text = format!("{i}: normal text and code: fn example() {{}} ").repeat(480);
                text.truncate(MIB / 64);
                Message::user(text)
            })
            .collect::<Vec<_>>();
        // Deterministic noise produces PNGs of approximately 1 MiB each;
        // the provider request includes the extra base64 overhead too.
        let mut bytes = 0;
        for i in 0..10 {
            let mut pixels = vec![0u8; MIB];
            for (n, block) in pixels.chunks_exact_mut(32).enumerate() {
                block.copy_from_slice(&Sha256::digest((i * MIB + n).to_le_bytes()));
            }
            let picture = image::RgbaImage::from_raw(512, 512, pixels).unwrap();
            let mut png = std::io::Cursor::new(Vec::new());
            picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
            bytes += png.get_ref().len();
            let data = STANDARD.encode(png.into_inner());
            messages.push(Message::assistant(vec![ContentPart::Image {
                url: format!("data:image/png;base64,{data}"),
                detail: None,
            }]));
        }
        let mut input = ProviderRequest::new(ModelId::new("fixture"), messages);
        eprintln!(
            "4 MiB text, {bytes} PNG bytes, {} bytes in request",
            serde_json::to_vec(&input).unwrap().len()
        );
        let mut times = Vec::new();
        for _ in 0..21 {
            let trial = input.clone();
            let start = Instant::now();
            let output = request(&filter, trial).unwrap();
            times.push(start.elapsed());
            std::hint::black_box(output);
            input.messages.push(Message::user("continue"));
        }
        let first = times.remove(0);
        times.sort();
        eprintln!(
            "request(): first {first:?}, median of 20 continuations {:?}",
            (times[9] + times[10]) / 2
        );
    }
}
