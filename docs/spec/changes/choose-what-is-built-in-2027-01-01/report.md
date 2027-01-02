# Build measurements (Darwin)

Baseline `5fb8b0cd`, locked smith-cli release with strip=none, then `strip -o`
on a copy. Binaries and full symsize.py output (`baseline.txt`) retained in
`/Volumes/Data/cargo-target/smith-size`.

| Build | Unstripped bytes | Stripped bytes |
|---|---:|---:|
| Baseline | 38,349,000 | 27,707,312 |
| Without mcp | 35,947,096 | 26,051,680 |
| Without both | 33,901,464 | 24,692,784 |
| Minimal | 32,739,944 | 23,733,440 |

Removing mcp saved 1,655,632 bytes; removing cli-agents next saved another
1,358,896. Together: **3,014,528 bytes (10.88%)**, above the 1% threshold.

```sh
export CARGO_TARGET_DIR=/Volumes/Data/cargo-target/smith-size CARGO_PROFILE_RELEASE_STRIP=none
modules=module-web,module-vision,module-budget-notice,module-harness-feedback,module-image-generation
# Before edits:
cargo build --release --locked -p smith-cli
# At 2.4 (cli-agents still unconditional), then at 3.4 (both off):
cargo build --release --locked -p smith-cli --no-default-features --features "$modules"
# Minimal:
cargo build --release --locked -p smith-cli --no-default-features
# For each build, name=baseline, no-mcp, no-both or minimal:
cp "$CARGO_TARGET_DIR/release/smith" "$CARGO_TARGET_DIR/$name"
strip -o "$CARGO_TARGET_DIR/$name.stripped" "$CARGO_TARGET_DIR/$name"
python3 -I /Volumes/Data/smith-audit-2027-01-01/scripts/weight-smith/symsize.py "$CARGO_TARGET_DIR/$name"
```

| Build | __text | smith_runtime | agent_runtime | rmcp |
|---|---:|---:|---:|---:|
| Without mcp | 19,024,588 | 1,697,196 | 1,463,696 | 289,552 |
| Without both | 17,985,760 | 1,525,784 | 1,414,000 | 0 |
| Minimal | 17,504,444 | 1,526,076 | 1,417,212 | 0 |

Baseline `__text`: 20,224,960 bytes, 100% covered. Defined-in bytes:
smith_runtime 1,775,796; agent_runtime 1,463,716; agent_runtime_core
1,106,824; rmcp 757,892; agent_runtime_provider 390,020.

Using the same section-clipped nm address differences, counting symbols
mentioning each mangled path once per group (overlapping, not savings):
core::journal or runtime::journal 731,100; agent_runtime_mcp or Smith
mcp, mcp_watchdog and local_command::mcp 352,652; Smith cli_agent, cli_bridge,
command_provider, mcp_relay, harness_supervise and runtime top-level
external/command paths 340,732. Shared rmcp mentions: 1,568,176.

## Package counts

Unique (name, version) from `cargo tree --locked --offline -p smith-cli -e normal`:
default 333; without mcp 329; without cli-agents 328; without both 319;
no modules with both engines 311; minimal 297. The isolated deltas match the
design. Together they remove 14 rather than 13: `futures-io` also drops out.

## Verification

- Format check and Clippy passed (workspace default, minimal and WASM with
  warnings denied; CI WASM CLI invocation also passed). Both single-engine
  checks passed. Minimal normal tree: no rmcp. Smoke checks passed.
- Default workspace: 3,651 passed, 18 ignored. Minimal CLI: 438 passed,
  1 ignored (10 focused tests passed). WASM CLI and contract: 621 passed,
  1 ignored. Zero failures in the final runs, run serially by feature set
  because Cargo replaces the binary used by integration tests.
- The completed-turn test uses history and `agent.external` from a default
  build's local stand-in CLI, restored into a temporary session on an HTTP
  profile with an injected fake provider. The interruption test uses a sealed
  checkpoint with the `external_tool_call` state tag, not a live agent.
- The owner profile run of 4.4 was done afterwards, on 2027-01-02, with a
  default release build of `3107fedb`: profile `orchestrator-pro`
  (`cli/claude-code/opus`), headless, one short prompt in a scratch project.
  Result: status `ok`, the expected one-word answer, exit 0.
- Default build unchanged, checked from the manifests: `cargo tree -p smith-cli
  -f '{p} [{f}]' -e normal` gives the same 333 packages on this branch and on
  main, and the same features apart from the two new names (`mcp`,
  `cli-agents`) and the runtime's empty `default`.
