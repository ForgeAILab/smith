---
created_at: 2026-12-29T09:26:47Z
updated_at: 2026-12-29T12:01:45Z
completed_at: 2026-12-29T12:01:45Z
---

- [x] Collect credentials without extra prompts and match literals and optional precise patterns.
- [x] Filter model, display, storage and replay paths; explain markers and notify once.
- [x] Restrict restoration to same-file edits and document configuration editing.
- [x] Exercise config round trips and regressions; validate workspace and spec.
- [x] Tighten credential selection and token patterns, use digest markers, and freeze the explanation.
- [x] Verify same-file restoration and literal markers across a two-process resume.
- [x] Measure release request cost (4 MiB text, ten 1 MiB pictures, 30 values); reuse checks if over 50 ms. Revalidate.
- [x] Mask known fragments, excluding public configuration and JWT headers; shorten distinctive unknown patterns and refuse partial markers in edits.
- [x] Exercise real shell cuts and wrapping, Smith truncation, false positives and request-prefix stability.
- [x] Measure matcher construction, size and request timing with 30 credentials including two 2,000-character logins; run workspace, Clippy (including 1.88), formatting and spec checks.
