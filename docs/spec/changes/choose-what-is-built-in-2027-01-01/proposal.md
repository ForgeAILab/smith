---
created_at: 2027-01-02T03:46:00Z
updated_at: 2027-01-02T03:54:53Z
---

# Proposal: Choose what is built in

Status: approved by the owner on 2027-01-02 ("build"), after the direction was
approved on 2027-01-01 ("yes, behind feature. user can choose.").

## Why

Smith should be a small CLI where the user chooses what is built in. Today
cargo features gate 2.1% of Smith's 146,552 non-test lines and 22 of 333
packages. MCP is always compiled and had no call in the last 156 sessions.
CLI agents and the runtime's session journal engine are always compiled too,
and Smith saves sessions with its own store.

## What Changes

- Two new cargo features of `smith-cli`, both on by default: `mcp` (MCP
  servers) and `cli-agents` (`cli/*` models and `command-jsonl` providers).
  A default build behaves as today.
- **BREAKING** for people who build with `--no-default-features` today: that
  build now leaves both out. It drops 5,515 more Smith lines, about 5,140
  runtime lines and 13 more packages (311 today, then 298).
  `--no-default-features --features mcp` adds one back.
- The config file means the same in every build. When a config or command
  names something that is not built, Smith answers with one line that names
  the cargo feature. Only the selected profile can stop a start.
- Smith takes the runtime crates without their default features.
- Second step, only if the first measurement says it is worth it: one
  agent-runtime change puts its session journal engine behind a runtime
  feature that stays on by default there, and Smith leaves it off. Smith's own
  `session-*.jsonl` event journal is not touched.
- Every gate is measured with one size-by-crate build before and after. A gate
  that saves under 1% of the binary goes back to the owner before it merges.
- Released binaries carry all default features, as today. CI tests the default
  and the minimal build, and checks each new feature alone on one leg.

## Impact

- Affected specs: `code-organization`, `configuration`, `client-surfaces`,
  `release-distribution`.
- Affected code: the workspace, `smith-cli` and `smith-runtime` manifests;
  the gated modules; their seams (10 files for `mcp`, 13 for `cli-agents`,
  listed in `design.md`, decision 1); CI, `scripts/smoke-minimal.sh`, README,
  `docs/modules.md`.
- Prerequisite for the second step only: one agent-runtime change and one
  runtime version (see `design.md`, decision 7).
- Expected saving for the first step: roughly 1.1 to 1.7 MB of the 27.5 MB
  binary. This is an estimate from the 0.8.0 build of 2026-10-25, not a
  measurement.
- Not in this change: plugins, ChatGPT login, keep-alive, images, the setup
  wizard, clipboard, the JSON Schema validator, `panic = "abort"`, a second
  release artifact.
- Saved sessions, config files and installed plugins are untouched, so a
  default build reads everything a minimal build wrote and the reverse, with
  one exception named in `design.md`, decision 4.
