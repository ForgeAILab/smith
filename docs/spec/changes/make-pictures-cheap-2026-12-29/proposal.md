---
created_at: 2026-12-29T13:41:51Z
updated_at: 2026-12-29T14:20:54Z
---

# Proposal: Make pictures cheap

Status: approved by the owner on 2026-12-29.

## Why

Frequent image eviction broke prompt prefixes (59% of new input tokens).
Screenshots dominated uploads and made each snapshot rewrite about 100 MB.

## What Changes

Pin runtime 8d923ba without LCM. Try JPEG for large opaque pictures, advance
history in larger bounded batches and store filtered pictures once per session.
Keep old snapshots readable. Measure encoding and saves before considering
less frequent saves; do not change crash recovery cadence here.
