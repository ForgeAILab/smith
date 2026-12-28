---
created_at: 2026-12-28T21:32:29Z
updated_at: 2026-12-28T21:47:18Z
---

# Proposal: Leave the WASM engine out of default builds

Status: approved by the owner on 2026-12-28.

## Why

Smith should be a small CLI. The WASM engine is about a seventh of its code, and
nobody uses a WASM module: the only one installed is this repository's `relay`
sample.

## What Changes

- **BREAKING** The `wasm-modules` feature of `smith-cli` is off by default, so
  released builds do not load WASM modules. `--features wasm-modules` builds a
  Smith that does.
- A plugin with a WASM module still installs, and its skills, commands and MCP
  servers work. Smith lists the module as not supported in this build.
- CI keeps testing the engine and the CLI with the feature on.

## Impact

- Affected spec: `code-organization`. Affected code: `smith-cli` features, CI,
  README and `docs/wasm-modules.md`.
- Installed plugins, their data and their grants are untouched, so turning the
  feature back on restores them.
