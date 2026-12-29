---
created_at: 2026-12-28T21:48:06Z
updated_at: 2026-12-29T01:22:56Z
completed_at:
---

# Tasks: Load tools and start turns without losing the cache

- [x] Agent Runtime: return a model's own thinking from earlier turns, and pass
      the setting through every Smith provider wrapper.
- [x] Agent Runtime: add fixed-list loading with `registry_call`, unwrapped
      before validation, approval, hooks, display and records.
- [ ] Agent Runtime: send Anthropic tool loads as `tool_addition` blocks.
- [x] Return the schema from `registry_search` for an exact or single match.
- [x] Test each provider's requests: everything already sent stays identical
      after a load and after a new message.
- [x] Measure both cases live again on GLM-5.3, GPT-6.1 and GPT-6.3, and compare
      failed calls over 20 runs.
- [x] Verify formatting, Clippy and all tests in both repositories.
