---
created_at: 2026-12-29T17:57:00Z
updated_at: 2026-12-29T18:42:02Z
---

# Use one TOML version

## Why
Smith's TOML reader and editor pull in winnow 0.7 alongside the parser's 1.x.

## What changes
Move both to the Rust 1.88-compatible 1.x parser stack without changing accepted inputs, diagnostic locations or unrelated configuration bytes. Owner approved 2026-12-29.

## Comparison
The minimal-build fixture, 436 Rust literals, 47 documentation examples and 22 edge cases gave identical typed values and serialization (356) or error spans and messages (150). No quoted diagnostics changed. The same 10 edits were refused; all 346 permitted no-op edits now preserve the input bytes (281 before). Plugin manifests are JSON; the store's installed and marketplace records use TOML.
