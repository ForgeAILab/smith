//! Session-local, non-printing credential registry shared by model and edit boundaries.

mod matcher;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock, Mutex};

use matcher::Matcher;
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};

// No generic entropy, bearer, hex or base64 heuristic.
static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?-u:\b(?:sk-(?:ant|proj|or)-[a-zA-Z0-9_-]{12,}|ghp_[a-zA-Z0-9]{12,}|",
        r"sk-[a-zA-Z0-9]{40,}|xai-[a-zA-Z0-9]{12,}|[0-9a-f]{32}\.[a-zA-Z0-9]{16}|",
        r"github_pat_[a-zA-Z0-9_]{12,}|AIza[a-zA-Z0-9_-]{12,35}|",
        r"xox[baprs]-[a-zA-Z0-9-]{12,}|AKIA[A-Z0-9]{16})\b)|",
        r"-----BEGIN (?:RSA |EC |DSA |OPENSSH |ENCRYPTED )?PRIVATE KEY-----\r?\n",
        r"[a-zA-Z0-9+/=\r\n]+-----END (?:RSA |EC |DSA |OPENSSH |ENCRYPTED )?PRIVATE KEY-----"
    ))
    .expect("static token patterns")
});
static MARKER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[secret:([^\]\r\n]+)\]").unwrap());

const DIGEST_LEN: usize = 6;

fn digest(value: &str) -> String {
    agent_runtime_registry::hex_digest(&Sha256::digest(value.as_bytes()))
}

fn unknown_digest(name: &str) -> Option<&str> {
    name.strip_prefix("unknown-").filter(|hex| {
        (DIGEST_LEN..=64).contains(&hex.len())
            && hex
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    })
}

// Require a mix of letters and digits for the newly recognized short
// suffixes. Keep recognizing longer formats even if they lack that mix.
fn distinctive(token: &str) -> bool {
    let (suffix, long) = if let Some(rest) = token.strip_prefix("xai-") {
        (rest, 60)
    } else if let Some(rest) = token
        .strip_prefix("ghp_")
        .or_else(|| token.strip_prefix("github_pat_"))
    {
        (rest, 30)
    } else if let Some(rest) = token.strip_prefix("AIza") {
        (rest, 35)
    } else if token.starts_with("xox") {
        (&token[5..], 16)
    } else if let Some((_, rest)) = token.strip_prefix("sk-").and_then(|t| t.split_once('-')) {
        (rest, 16)
    } else {
        return true;
    };
    suffix.len() >= long
        || (suffix.bytes().any(|c| c.is_ascii_alphabetic())
            && suffix.bytes().any(|c| c.is_ascii_digit()))
}

fn tokens(text: &str) -> impl Iterator<Item = regex::Match<'_>> {
    TOKEN.find_iter(text).filter(|m| {
        // A dotted fingerprint in a URL path or compound version is not a Z.ai token.
        distinctive(m.as_str())
            && (m.as_str().as_bytes().get(32) != Some(&b'.')
                || !text[..m.start()].ends_with(['/', '.']))
    })
}

struct Entry {
    value: String,
    name: String,
    issued: bool,
    parts: bool,
}

struct Replacement {
    start: usize,
    end: usize,
    entry: usize,
    part: bool,
}

#[derive(Default)]
struct Registry {
    // Exact byte comparisons avoid both digest collisions and re-hashing
    // megabytes of images on every turn. Never trust message indices: the
    // history can change on compaction, edits and provider switches.
    checked: BTreeMap<Box<str>, Vec<Replacement>>,
    checked_bytes: usize,
    entries: Vec<Entry>,
    // Inferred tokens keep their marker but must still satisfy the pattern
    // in context. Never promote them to unconditional substring matches.
    literal_ids: Vec<usize>,
    public: BTreeSet<String>,
    matcher: Option<Matcher>,
    disable_patterns: bool,
    explain: Option<bool>,
    notices: Vec<String>,
}

impl Registry {
    fn add(&mut self, name: &str, value: &str) -> usize {
        if let Some(index) = self.entries.iter().position(|e| e.value == value) {
            return index;
        }
        let base = name.replace(
            |c: char| !c.is_ascii_alphanumeric() && !"-_.:/".contains(c),
            "-",
        );
        // Colons are valid in credential references (e.g. env:NAME).
        // Reserve just the terminal fragment discriminator.
        let base = if base.ends_with(":part") {
            format!("{base}-value")
        } else {
            base
        };
        let mut name = base.clone();
        let mut n = 1;
        while self.entries.iter().any(|e| e.name == name) {
            n += 1;
            name = format!("{base}-{n}");
        }
        self.entries.push(Entry {
            value: value.into(),
            name,
            issued: false,
            parts: false,
        });
        self.entries.len() - 1
    }

    fn clear_checked(&mut self) {
        self.checked.clear();
        self.checked_bytes = 0;
    }

    fn filter(&mut self, text: &str, source: &str) -> Option<String> {
        const MAX_BYTES: usize = 32 * 1024 * 1024;
        if text.is_empty() {
            return None;
        }
        let cacheable = (1024..=MAX_BYTES).contains(&text.len());
        if cacheable && let Some(cached) = self.checked.get(text) {
            return self.render(text, cached);
        }
        let replacements = self.scan(text, source);
        let clean = self.render(text, &replacements);
        if cacheable {
            let size = text.len() + std::mem::size_of_val(replacements.as_slice());
            if size <= MAX_BYTES {
                if self.checked.len() >= 4096 || self.checked_bytes + size > MAX_BYTES {
                    self.clear_checked();
                }
                self.checked.insert(text.into(), replacements);
                self.checked_bytes += size;
            }
        }
        clean
    }

    fn render(&self, text: &str, replacements: &[Replacement]) -> Option<String> {
        if replacements.is_empty() {
            return None;
        }
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for hit in replacements {
            out.push_str(&text[last..hit.start]);
            out.push_str("[secret:");
            out.push_str(&self.entries[hit.entry].name);
            if hit.part {
                out.push_str(":part");
            }
            out.push(']');
            last = hit.end;
        }
        out.push_str(&text[last..]);
        Some(out)
    }

    fn scan(&mut self, text: &str, source: &str) -> Vec<Replacement> {
        let mut hits = Vec::new();
        if !self.literal_ids.is_empty() {
            if self.matcher.is_none() {
                self.matcher = Some(Matcher::build(self));
            }
            self.matcher.as_ref().unwrap().find(text, &mut hits);
        }
        // A base64 image can randomly contain a token-shaped substring.
        // Only registered values apply inside an image data URL.
        let picture = text.starts_with("data:image/") && text.contains(";base64,");
        if !self.disable_patterns && !picture {
            hits.extend(tokens(text).map(|m| (m.start(), m.end(), None)));
        }
        if hits.is_empty() {
            return Vec::new();
        }
        hits.sort_unstable_by_key(|&(start, end, id)| {
            (start, std::cmp::Reverse(end), id.is_none())
        });
        // A provider name may itself contain a registered literal. Protect only
        // markers we actually issued, not arbitrary marker-shaped input.
        let mut markers = MARKER
            .captures_iter(text)
            .filter(|m| {
                let name = m[1].strip_suffix(":part").unwrap_or(&m[1]);
                self.entries.iter().any(|e| e.issued && e.name == name)
            })
            .map(|m| m.get(0).unwrap().range())
            .collect::<Vec<_>>()
            .into_iter()
            .peekable();
        let mut replacements = Vec::new();
        let mut hits = hits.into_iter().peekable();
        while let Some((start, mut end, mut id)) = hits.next() {
            // A shortened literal can also look like an unknown key. Keep
            // the registered name and cover the union, not just its prefix.
            while let Some((_, next_end, next_id)) = hits.next_if(|hit| hit.0 < end) {
                end = end.max(next_end);
                id = id.or(next_id);
            }
            while markers.peek().is_some_and(|m| m.end <= start) {
                markers.next();
            }
            if markers
                .peek()
                .is_some_and(|m| m.start <= start && end <= m.end)
            {
                continue;
            }
            let index = id.unwrap_or_else(|| {
                let value = &text[start..end];
                if let Some(index) = self.entries.iter().position(|e| e.value == value) {
                    return index;
                }
                let hash = digest(value);
                let mut length = DIGEST_LEN;
                let mut name = format!("unknown-{}", &hash[..length]);
                while length < hash.len() && self.entries.iter().any(|e| e.name == name) {
                    name.push(hash.as_bytes()[length] as char);
                    length += 1;
                }
                self.add(&name, value)
            });
            let entry = &mut self.entries[index];
            let part = entry.value != text[start..end];
            if !entry.issued {
                entry.issued = true;
                let suffix = if part { ":part" } else { "" };
                self.notices.push(format!(
                    "Hidden [secret:{}{suffix}] in {source}.",
                    entry.name
                ));
            }
            replacements.push(Replacement {
                start,
                end,
                entry: index,
                part,
            });
        }
        replacements
    }
}

/// Shared across a single Smith session, including its delegated turns.
#[derive(Clone, Default)]
pub struct SecretFilter(Arc<Mutex<Registry>>);

impl std::fmt::Debug for SecretFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretFilter").finish_non_exhaustive()
    }
}

impl SecretFilter {
    fn lock(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Configure recognition of otherwise unknown values, never literal matching.
    pub fn patterns(&self, enabled: bool) {
        let mut registry = self.lock();
        if registry.disable_patterns == enabled {
            registry.clear_checked();
            registry.disable_patterns = !enabled;
        }
    }

    /// Register a value by non-secret provider or credential reference.
    pub fn register(&self, name: &str, value: &str) {
        self.register_value(name, value, true);
    }

    /// An OAuth envelope is protected as a whole. Its individual token
    /// fields are registered separately, not the public JSON scaffolding.
    pub fn register_bundle(&self, name: &str, value: &str) {
        self.register_value(name, value, false);
    }

    /// Exclude windows shared with public names, models and endpoints.
    pub fn public_text(&self, text: &str) {
        if text.len() < 16 {
            return;
        }
        let mut registry = self.lock();
        if registry.public.insert(text.to_owned()) {
            registry.matcher = None;
            registry.clear_checked();
        }
    }

    fn register_value(&self, name: &str, value: &str, parts: bool) {
        let Some(first) = value.chars().next() else {
            return;
        };
        if value.chars().take(12).count() < 12 || value.chars().all(|ch| ch == first) {
            return;
        }
        let mut registry = self.lock();
        let id = registry.add(name, value);
        if !registry.literal_ids.contains(&id) {
            registry.literal_ids.push(id);
        } else if !parts || registry.entries[id].parts {
            return;
        }
        registry.entries[id].parts = parts;
        registry.matcher = None;
        registry.clear_checked();
    }

    /// Whether any credentials have been registered or detected so far.
    pub fn known(&self) -> bool {
        !self.lock().entries.is_empty()
    }

    /// Freeze the instruction decision at the first request, even when
    /// credentials arrive later or a route is rebuilt mid-session.
    pub fn explain(&self) -> bool {
        let mut registry = self.lock();
        let enabled = !registry.disable_patterns || !registry.entries.is_empty();
        *registry.explain.get_or_insert(enabled)
    }

    /// Returns a replacement only when necessary. Source must be a trusted label.
    pub fn filter(&self, text: &str, source: &str) -> Option<String> {
        self.lock().filter(text, source)
    }

    /// Apply to decoded JSON, including map keys and multiline string values.
    pub fn scrub(&self, value: &mut Value, source: &str) -> bool {
        let mut changed = false;
        match value {
            Value::String(s) => {
                if let Some(clean) = self.filter(s, source) {
                    *s = clean;
                    changed = true;
                }
            }
            Value::Array(items) => {
                for item in items {
                    changed |= self.scrub(item, source);
                }
            }
            Value::Object(items) => {
                let mut renamed = BTreeMap::new();
                for (key, item) in items.iter_mut() {
                    if let Some(clean) = self.filter(key, source) {
                        renamed.insert(key.clone(), clean);
                    }
                    changed |= self.scrub(item, source);
                }
                for (old, new) in renamed {
                    if let Some(item) = items.remove(&old) {
                        items.insert(new, item);
                        changed = true;
                    }
                }
            }
            _ => {}
        }
        changed
    }

    /// Drain first-use notices for display outside the model transcript.
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut self.lock().notices)
    }

    /// Only for an approved edit, against the exact version about to be replaced.
    pub fn for_edit<'a>(
        &self,
        text: &'a str,
        original: &str,
    ) -> Result<std::borrow::Cow<'a, str>, &'static str> {
        if !text.contains("[secret:") {
            return Ok(text.into());
        }
        let registry = self.lock();
        let mut candidates = None;
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for capture in MARKER.captures_iter(text) {
            let m = capture.get(0).unwrap();
            let name = &capture[1];
            if name.ends_with(":part") {
                return Err(
                    "edit refused: partial secret markers cannot be restored; read the whole value as a marker first",
                );
            }
            let literal = original.contains(m.as_str());
            let value = if let Some(prefix) = unknown_digest(name) {
                // A resumed registry may be empty or have seen colliding
                // tokens in a different order. Only trust the target bytes.
                let tokens = candidates.get_or_insert_with(|| {
                    tokens(original)
                        .map(|m| (digest(m.as_str()), m.as_str()))
                        .collect::<Vec<_>>()
                });
                let mut matches = tokens
                    .iter()
                    .filter(|(hash, _)| hash.starts_with(prefix))
                    .map(|(_, value)| *value);
                let first = matches.next();
                if matches.any(|value| Some(value) != first) {
                    return Err("edit refused: ambiguous secret digest in target file");
                }
                first
            } else if let Some(entry) = registry.entries.iter().find(|e| e.name == name) {
                original
                    .contains(&entry.value)
                    .then_some(entry.value.as_str())
            } else {
                continue; // Documentation such as [secret:NAME].
            };
            match (literal, value) {
                (true, None) => continue,
                (true, Some(_)) => {
                    return Err("edit refused: ambiguous literal marker and secret in target file");
                }
                (false, None) => {
                    return Err(
                        "edit refused: the target file does not already contain this secret",
                    );
                }
                (false, Some(value)) => {
                    out.push_str(&text[last..m.start()]);
                    out.push_str(value);
                }
            }
            last = m.end();
        }
        out.push_str(&text[last..]);
        Ok(out.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_literals_are_leftmost_longest_multiline_and_idempotent() {
        let f = SecretFilter::default();
        f.register("short", "fixture-alpha");
        f.register("long-provider", "fixture-alpha\nsecond line");
        f.register("duplicate", "fixture-alpha");
        f.register("other", "long-provider");
        f.patterns(false);
        let mut text = "plain ".repeat(500_000);
        text.push_str("fixture-alpha\nsecond line fixture-alpha");
        let clean = f.filter(&text, "read").unwrap();
        assert!(clean.ends_with("[secret:long-provider] [secret:short]"));
        assert!(f.filter(&clean, "history").is_none());
        assert_eq!(
            f.take_notices(),
            [
                "Hidden [secret:long-provider] in read.",
                "Hidden [secret:short] in read."
            ]
        );
        assert_eq!(f.for_edit(&clean, &text).unwrap(), text);
        assert!(f.take_notices().is_empty());
    }

    #[test]
    fn persisted_digest_and_marker_are_stable() {
        let sample = format!("sk-{}", "X".repeat(40));
        assert_eq!(
            digest(&sample),
            "c03ee92411dbc36a35485106e011c815c3b401f591ec75353295519608525c98"
        );
        assert_eq!(
            SecretFilter::default().filter(&sample, "read").as_deref(),
            Some("[secret:unknown-c03ee9]")
        );
    }

    #[test]
    fn narrowly_recognized_tokens_keep_digest_names() {
        let f = SecretFilter::default();
        for (prefix, len) in [
            ("sk-", 40),
            ("xai-", 60),
            ("sk-ant-", 30),
            ("sk-proj-", 40),
            ("sk-or-", 32),
            ("ghp_", 36),
            ("github_pat_", 75),
            ("AIza", 35),
            ("xoxb-", 48),
            ("AKIA", 16),
        ] {
            let sample = format!("{prefix}{}", "X".repeat(len));
            let marker = format!("[secret:unknown-{}]", &digest(&sample)[..6]);
            assert_eq!(
                f.filter(&format!("{sample} {sample}"), "shell").unwrap(),
                format!("{marker} {marker}")
            );
            assert_eq!(f.filter(&sample, "read"), Some(marker));
        }
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----",
            "TEST".repeat(8)
        );
        assert_eq!(
            f.filter(&pem, "file"),
            Some(format!("[secret:unknown-{}]", &digest(&pem)[..6]))
        );
        assert!(f.filter(&format!("{} 12345678-1234-1234-abcd-000000000000 data:image/png;base64,{} sk-ant-example", "deadbeef".repeat(8), "AAAA".repeat(1024)), "file").is_none());
        let picture = format!("data:image/png;base64,AAAA/AIza{}+AA", "X".repeat(35));
        assert!(f.filter(&picture, "image").is_none());
        let off = SecretFilter::default();
        off.patterns(false);
        assert!(off.filter(&pem, "file").is_none());
        assert!(!off.explain());
        off.register("provider", &pem);
        assert_eq!(
            off.filter(&pem, "file").as_deref(),
            Some("[secret:provider]")
        );
    }

    #[test]
    fn every_window_is_masked_even_when_patterns_are_disabled() {
        let f = SecretFilter::default();
        f.patterns(false);
        let value = "abc界defghijklmnopqrstuv01234567🌿abcdefg";
        f.register("env:part", value);
        let boundaries: Vec<_> = value
            .char_indices()
            .map(|(i, _)| i)
            .chain([value.len()])
            .collect();
        for (i, &start) in boundaries.iter().enumerate() {
            for (j, &end) in boundaries.iter().enumerate().skip(i + 1) {
                let piece = &value[start..end];
                let text = format!("left:{piece}:right");
                if j - i < 16 {
                    assert!(f.filter(&text, "file").is_none());
                } else {
                    let marker = if piece == value {
                        "[secret:env:part-value]"
                    } else {
                        "[secret:env:part-value:part]"
                    };
                    let clean = f.filter(&text, "file").unwrap();
                    assert_eq!(clean, format!("left:{marker}:right"));
                    assert!(f.filter(&clean, "history").is_none());
                    if piece == value {
                        assert_eq!(f.for_edit(marker, value).unwrap(), value);
                    } else {
                        assert!(
                            f.for_edit(marker, value)
                                .unwrap_err()
                                .contains("partial secret")
                        );
                    }
                }
            }
        }
        let short = "ABcd12345678901";
        f.register("short", short);
        assert!(f.filter(&short[1..], "chat").is_none());
        assert_eq!(f.filter(short, "chat").unwrap(), "[secret:short]");
        assert!(f.for_edit("[secret:missing:part]", "").is_err());
    }

    #[test]
    fn intact_values_win_over_windows_and_unknown_patterns() {
        let f = SecretFilter::default();
        let shared = "a1234567890bcdefghijk";
        let a = format!("sk-ant-{shared}AAA");
        let b = format!("sk-ant-{shared}BBB");
        f.register("first", &a);
        f.register("second", &b);
        let raw = format!("{a} {b} {}", &b[..b.len() - 1]);
        assert_eq!(
            f.filter(&raw, "shell").unwrap(),
            "[secret:first] [secret:second] [secret:second:part]"
        );
        let repeated = format!("x{}y", "A".repeat(2048));
        f.register("repeat", &repeated);
        let part = &repeated[1..2000];
        assert_eq!(f.filter(part, "shell").unwrap(), "[secret:repeat:part]");
        assert_eq!(f.filter(part, "history").unwrap(), "[secret:repeat:part]");
        assert_eq!(f.filter(&repeated, "read").unwrap(), "[secret:repeat]");
    }

    #[test]
    fn public_fragments_are_excluded_without_weakening_whole_matches() {
        let f = SecretFilter::default();
        let header = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9";
        let body = "ZXhhbXBsZXBheWxvYWQ";
        let jwt = format!("{header}.{body}.ZmFrZXNpZ25hdHVyZQ");
        f.register("jwt", &jwt);
        assert!(f.filter(header, "chat").is_none());
        assert_eq!(f.filter(body, "chat").unwrap(), "[secret:jwt:part]");
        assert_eq!(f.filter(&jwt, "chat").unwrap(), "[secret:jwt]");
        let url = "https://example.invalid/v1";
        let secret = format!("{url}/some-secret-portion-001");
        f.register("example", &secret);
        let text = format!("{} {url}", "hello".repeat(210));
        assert!(f.filter(&text, "chat").is_some());
        f.public_text(url);
        assert!(f.filter(&text, "history").is_none());
        assert_eq!(f.filter(&secret, "chat").unwrap(), "[secret:example]");
        assert_eq!(
            f.filter("secret-portion-001", "chat").unwrap(),
            "[secret:example:part]"
        );
    }

    #[test]
    fn short_distinctive_prefixes_require_a_mixed_suffix() {
        let f = SecretFilter::default();
        for prefix in [
            "sk-ant-",
            "sk-proj-",
            "sk-or-",
            "ghp_",
            "github_pat_",
            "AIza",
            "xoxb-",
            "xoxp-",
            "xai-",
        ] {
            let token = format!("{prefix}AbCd9xYz1Qw2");
            assert!(
                f.filter(&token, "chat")
                    .unwrap()
                    .starts_with("[secret:unknown-")
            );
            for suffix in ["AbCd9xYz1Qw", "documentation", "123456789012"] {
                assert!(f.filter(&format!("{prefix}{suffix}"), "doc").is_none());
            }
        }
        assert!(f.filter("See [secret:unknown-421727], [secret:NAME:part], sk-ant-example and xai-model-release", "doc").is_none());
    }

    #[test]
    fn editing_accepts_registered_values_without_issuance_and_preserves_literal_text() {
        let f = SecretFilter::default();
        let marker = "[secret:demo]";
        f.register("demo", "fixture-only");
        assert_eq!(f.for_edit(marker, "fixture-only").unwrap(), "fixture-only");
        assert!(f.for_edit(marker, "public").is_err());
        assert_eq!(f.for_edit(marker, marker).unwrap(), marker);
        assert!(
            f.for_edit(marker, &format!("{marker} fixture-only"))
                .unwrap_err()
                .contains("ambiguous")
        );
        let docs = "Keep [secret:NAME], [secret:unknown-1] and [secret:unknown-xyzxyz]";
        assert_eq!(f.for_edit(docs, "").unwrap(), docs);
        let unknown = "[secret:unknown-123abc]";
        assert!(f.for_edit(unknown, "").is_err());
        assert_eq!(f.for_edit(unknown, unknown).unwrap(), unknown);
    }

    #[test]
    fn short_digest_collision_extends_and_ambiguous_restoration_fails_closed() {
        let f = SecretFilter::default();
        let a = format!("sk-{:040}", 258);
        let b = format!("sk-{:040}", 264);
        let first = f.filter(&a, "chat").unwrap();
        assert_eq!(first, "[secret:unknown-58b259]");
        let second = f.filter(&b, "chat").unwrap();
        assert!(second.starts_with("[secret:unknown-58b2595"));
        assert_eq!(f.filter(&a, "history").unwrap(), first);
        let resumed = SecretFilter::default();
        let both = format!("{b} {a}");
        assert!(
            resumed
                .for_edit(&first, &both)
                .unwrap_err()
                .contains("ambiguous")
        );
        assert_eq!(resumed.for_edit(&second, &both).unwrap(), b);
        assert_eq!(resumed.for_edit(&first, &format!("{a} {a}")).unwrap(), a);
    }

    #[test]
    fn pasted_keys_but_not_identifiers_code_paths_or_versions() {
        let f = SecretFilter::default();
        let hex = "0123456789abcdef".repeat(2);
        let zai = format!("{hex}.{}", "Z9".repeat(8));
        for token in [
            zai.clone(),
            format!("sk-{}", "aB7".repeat(14)),
            format!("xai-{}", "7b".repeat(31)),
        ] {
            let marker = format!("[secret:unknown-{}]", &digest(&token)[..6]);
            assert_eq!(
                f.filter(&format!("pasted: `{token}`."), "chat").unwrap(),
                format!("pasted: `{marker}`.")
            );
        }
        for ordinary in [
            hex.repeat(2),
            format!("commit {hex}12345678"),
            "12345678-1234-1234-abcd-000000000000".into(),
            format!("(()=>{{const h=\"{hex}\";return h.slice(0,16)+h.slice(16)}})();"),
            format!("https://example.test/{hex}/deadbeefdeadbeef/{hex}.0123456789abcdef"),
            format!("v4.8.12+build.{hex}.1234567890123456"),
            format!("sk-{}-{}", "x".repeat(39), "y".repeat(6)),
            format!("xai-{}", "a".repeat(59)),
            format!("{}.{}", hex.to_uppercase(), "a".repeat(16)),
            format!("{zai}A"),
        ] {
            assert!(f.filter(&ordinary, "file").is_none());
        }
    }

    #[test]
    fn checked_parts_are_content_addressed_and_invalidated_on_policy_or_key_changes() {
        let f = SecretFilter::default();
        f.patterns(false);
        let token = format!("sk-{}", "B".repeat(40));
        let text = format!(
            "{} {token} fixture-late-value",
            "ordinary text ".repeat(200)
        );
        assert!(f.filter(&text, "read").is_none());
        assert_eq!(f.lock().checked.len(), 1);
        f.patterns(true);
        assert!(f.lock().checked.is_empty());
        let clean = f.filter(&text, "chat").unwrap();
        assert!(!clean.contains(&token));
        assert_eq!(f.filter(&text, "history").unwrap(), clean);
        assert_eq!(f.take_notices().len(), 1);
        f.register("late", "fixture-late-value");
        assert!(f.lock().checked.is_empty());
        let both = f.filter(&text, "history").unwrap();
        assert!(both.ends_with("[secret:late]") && !both.contains(&token));
        assert_eq!(f.filter(&text, "history").unwrap(), both);
        f.patterns(false);
        assert!(f.filter(&text, "history").unwrap().contains(&token));
        let changed = text.replace("fixture-late-value", "ordinary-new-value");
        assert!(f.filter(&changed, "history").is_none());
    }

    #[test]
    fn ignores_placeholder_credentials_and_counts_unicode_characters() {
        let f = SecretFilter::default();
        f.patterns(false);
        for value in [
            "",
            "ollama",
            "none",
            "12345678901",
            "aaaaaaaaaaaaaaaa",
            "ééééééééééx",
            "界界界界界界界界界界界界",
        ] {
            f.register("placeholder", value);
            assert!(f.filter(value, "fixture").is_none());
        }
        assert!(!f.known());
        assert!(!f.explain());
        f.register("real-provider", "fixture-1234");
        assert_eq!(
            f.filter("fixture-1234", "chat").unwrap(),
            "[secret:real-provider]"
        );
    }
}
