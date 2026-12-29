//! Index whole literals and eligible 16-character windows together. No
//! substring copies or per-offset searching on the request path.

use std::collections::{BTreeMap, BTreeSet};

use aho_corasick::AhoCorasick;

use super::Registry;

const WIDTH: usize = 16;

fn windows(text: &str) -> impl Iterator<Item = &str> {
    let ends = text.char_indices().map(|(i, _)| i).chain([text.len()]);
    text.char_indices()
        .zip(ends.skip(WIDTH))
        .map(|((i, _), j)| &text[i..j])
}

// Compact JWTs have three base64url sections. Do not index their shared
// algorithm/key-id header or windows straddling that header.
fn private_text(value: &str) -> &str {
    let Some((header, rest)) = value.split_once('.') else {
        return value;
    };
    let Some((payload, signature)) = rest.split_once('.') else {
        return value;
    };
    let base64url = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
    if header.starts_with("ey")
        && header.bytes().all(base64url)
        && !payload.is_empty()
        && payload.bytes().all(base64url)
        && signature.bytes().all(base64url)
    {
        rest
    } else {
        value
    }
}

pub(super) struct Matcher {
    index: AhoCorasick,
    owners: Vec<usize>,
}

impl Matcher {
    pub(super) fn build(registry: &Registry) -> Self {
        let public: BTreeSet<_> = registry.public.iter().flat_map(|s| windows(s)).collect();
        let mut patterns = BTreeMap::new();
        for &id in &registry.literal_ids {
            let entry = &registry.entries[id];
            patterns.insert(entry.value.as_str(), id);
            if entry.parts {
                for window in windows(private_text(&entry.value)) {
                    if !public.contains(window) {
                        patterns.entry(window).or_insert(id);
                    }
                }
            }
        }
        let index = AhoCorasick::new(patterns.keys()).expect("credential matcher");
        Self {
            index,
            owners: patterns.into_values().collect(),
        }
    }

    pub(super) fn find(&self, text: &str, hits: &mut Vec<(usize, usize, Option<usize>)>) {
        // Standard overlapping search reports by increasing end. Collapse
        // windows as they arrive, even when a later whole match spans several
        // earlier hits. Adjacent credentials remain separate and restorable.
        for found in self.index.find_overlapping_iter(text) {
            let mut start = found.start();
            let mut owner = self.owners[found.pattern().as_usize()];
            while let Some(&(prev, end, Some(id))) = hits.last() {
                if end <= start {
                    break;
                }
                if prev <= start && end == found.end() {
                    owner = id;
                }
                start = start.min(prev);
                hits.pop();
            }
            hits.push((start, found.end(), Some(owner)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::{SecretFilter, digest};

    #[test]
    #[ignore = "manual release measurement of the compiled literal matcher"]
    fn matcher_cost() {
        let f = SecretFilter::default();
        for i in 0..30 {
            let mut value = digest(&format!("fixture-{i}"));
            if i < 2 {
                value = format!("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.{value}");
                for j in 0..30 {
                    value.push_str(&digest(&format!("fixture-{i}-{j}")));
                }
                value.truncate(1935);
                value.push('.');
                value.push_str(&digest(&format!("signature-{i}")));
                assert_eq!(value.len(), 2000);
            }
            f.register(&format!("provider-{i}"), &value);
        }
        let registry = f.lock();
        let mut times = Vec::new();
        for _ in 0..21 {
            let start = std::time::Instant::now();
            let matcher = Matcher::build(&registry);
            times.push(start.elapsed());
            if times.len() == 1 {
                eprintln!(
                    "{} patterns, {} heap bytes (index + owners)",
                    matcher.owners.len(),
                    matcher.index.memory_usage()
                        + matcher.owners.capacity() * std::mem::size_of::<usize>()
                );
            }
            std::hint::black_box(matcher);
        }
        times.sort();
        eprintln!("median of 21 matcher builds: {:?}", times[10]);
    }
}
