---
created_at: 2026-11-30T12:16:51Z
updated_at: 2026-11-30T12:16:51Z
completed_at:
---

# Tasks

## 1. Implementation
- [x] 1.1 Pin `write_todos` in `pinned_core`; update tests and headless fixtures.
- [x] 1.2 Send the session id as the ChatGPT `prompt_cache_key` and `session-id`; test that one session keeps one key with, without, and with a changed cache identity.

## 2. Verification
- [x] 2.1 Smith workspace tests, clippy (Rust 1.88) and `cargo deny` for 1.1; smith-runtime tests and clippy for 1.2.
- [x] 2.2 Three-turn luna canary on a build with both: the unkeyed request read 38,656 of 39,559 tokens (was 3,712 of 61,170), and no tool-list change.
- [x] 2.3 Full `--locked` workspace gate on the branch head: 2,977 passed, 0 failed outside `smith-cli --bin smith`, which hit the known silent SIGABRT; its 440 tests passed in 2 of 3 reruns. Clippy (Rust 1.88) and `cargo deny` clean.
