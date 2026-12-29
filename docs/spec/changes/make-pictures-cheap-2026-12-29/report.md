# make-pictures-cheap — verification notes

## Cost

- Local debug build, 1600×1000 rendered terminal with a gradient panel and
  10 px Menlo text: 514,128 B PNG → 201,746 B JPEG (quality 85, −61%). JPEG
  encoding took 1.072 s, whole preparation 1.095 s. At native model size
  the `E0425` error, `max_bytes` and `./assets/sky.png` were legible. A dense
  three-column terminal (830,378 B → 740,899 B) stayed PNG. These are synthetic
  screenshots, not a live provider OCR test or release-build timings.
- FileSessionStore benchmark `measure_long_picture_session`: 200 distinct
  520 KB data payloads and 300,000 single-token words (approximate). Inline
  105,523,963 B / 5.34 s; migration 3.88 s; then 1,536,563 B / 1.48 s median
  of three saves. This measures the store, not host filtering or checkpoint
  encryption. Saves still hash the pictures and rewrite the text. No cadence
  change: the redacted journal alone cannot recover exact in-flight work.
- The old binary refused `--resume` on a v2 fixture (exit 1, “this build reads
  version 1”), leaving JSON and sidecar byte-identical. Snapshots and sealed
  checkpoints deduplicate separately so exact state never leaks to plaintext.
  Fork test: load and save as another ID, then delete the source. This checkout
  has no separate session-fork command.
- In the owner's traces Codex re-sent 13/16,655 requests, old Smith 14/490.
  New Smith still evicts: 200 small historical images cause 4 advances vs 19
  at the old default. At the measured JPEG size including base64 the 12 MB
  trigger fires at 45, giving 7 advances. These are window calculations, not
  observed cache misses. Smith is not an append-only, never-evicting log.

## Provider limits checked

- [Anthropic vision](https://platform.claude.com/docs/en/build-with-claude/vision)
  and [API limits](https://platform.claude.com/docs/en/api/overview.md): use
  the conservative 100/32 MB even where newer endpoints allow 600/128 MB.
  Smith's 2576 px edge stays below the documented 3000 px many-image ceiling.
- [Gemini](https://ai.google.dev/gemini-api/docs/generate-content/image-understanding):
  3600 images and less than 20 MB including prompts. Both transports check
  actual body bytes; fitting reserves 2 MB for other input.
- [Z.ai](https://docs.z.ai/api-reference/tools/tokenizer.md) documents 150
  for GLM-5V, under 5 MB per picture, JPEG/PNG and at most 6000×6000.
  [Chat completion](https://docs.z.ai/api-reference/llm/chat-completion.md)
  and [GLM-4.6V](https://docs.z.ai/guides/vlm/glm-4.6v) don't establish one
  universal aggregate byte cap. No live requests made.

## Checks

`cargo test --workspace --locked -- --test-threads=4`: 3,548 passed, 18
ignored; the large save benchmark was run separately with ignored tests enabled.
Locked all-target Clippy with `-D warnings`, formatting and strict spec validation
passed. The initial workspace failure was the nine stale event recordings below.

## Runtime-only split

Revision `8d923ba3321cc9cb0b70932a3f6dce682f21531a`. The migration uses
`ImageWindow::new` for the original behavior in the three factory window
files; the thresholds and new default belong to the next change. The normal
CLI dependency tree excludes LCM; the upstream testkit includes it. The
unconditional runtime event still needs its exhaustive test arm.

Re-recorded with `SMITH_UPDATE_FIXTURES=1 cargo test -p smith-cli --locked --bin smith fixtures_ -- --test-threads=4`.
Verified byte-for-byte: only the runtime event version changed (18 → 19, 149 events).

```text
Cargo.lock
Cargo.toml
crates/modules/harness-feedback/src/store.rs
crates/modules/image-generation/src/image_history.rs
crates/modules/vision/src/history.rs
crates/modules/vision/src/tests.rs
crates/smith-cli/src/model_sync.rs
crates/smith-cli/src/modules/switch.rs
crates/smith-cli/src/plugins/switch.rs
crates/smith-cli/tests/fixtures/headless/answered-turn.jsonl
crates/smith-cli/tests/fixtures/headless/attempts-todos-artifacts.jsonl
crates/smith-cli/tests/fixtures/headless/canonical-cache.jsonl
crates/smith-cli/tests/fixtures/headless/denied-edit.jsonl
crates/smith-cli/tests/fixtures/headless/empty-current-answer.jsonl
crates/smith-cli/tests/fixtures/headless/forced-question.jsonl
crates/smith-cli/tests/fixtures/headless/goal-complete.jsonl
crates/smith-cli/tests/fixtures/headless/rejected-submission.jsonl
crates/smith-cli/tests/fixtures/headless/restored-question.jsonl
crates/smith-client/src/notice.rs
crates/smith-client/src/notice/tests.rs
crates/smith-config/src/resolve/agent.rs
crates/smith-config/src/trust.rs
crates/smith-host/src/changes.rs
crates/smith-host/src/lib.rs
crates/smith-host/src/secrets.rs
crates/smith-host/src/workspace.rs
crates/smith-runtime/src/advisor/transcript.rs
crates/smith-runtime/src/artifact.rs
crates/smith-runtime/src/capability_limits.rs
crates/smith-runtime/src/chatgpt/encoding.rs
crates/smith-runtime/src/chatgpt/tests/image_cache.rs
crates/smith-runtime/src/cli_bridge/server.rs
crates/smith-runtime/src/command_provider.rs
crates/smith-runtime/src/delegation/progress.rs
crates/smith-runtime/src/delegation/transcript.rs
crates/smith-runtime/src/factory/context_policy.rs
crates/smith-runtime/src/factory/modules.rs
crates/smith-runtime/src/factory/tests.rs
crates/smith-runtime/src/factory/tests/image_input.rs
crates/smith-runtime/src/harness.rs
crates/smith-runtime/src/host/history.rs
crates/smith-runtime/src/image_sizing.rs
crates/smith-runtime/src/model_catalog/parsing.rs
crates/smith-runtime/src/model_catalog/tests.rs
crates/smith-runtime/src/provider_models.rs
crates/smith-runtime/src/secrets.rs
crates/smith-runtime/src/summary.rs
crates/smith-runtime/tests/composition/mcp.rs
crates/smith-runtime/tests/host_session/secrets.rs
crates/smith-runtime/tests/vision.rs
crates/smith-tools/src/change.rs
crates/smith-tools/src/shell.rs
crates/smith-tui/src/transcript/history.rs
crates/smith-wasm-host/src/engine.rs
crates/smith-wasm-host/src/projection.rs
```
