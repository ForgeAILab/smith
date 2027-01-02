---
created_at: 2027-01-02T03:46:00Z
updated_at: 2027-01-02T03:54:53Z
completed_at:
---

# Tasks: Choose what is built in

Numbers go into `report.md` in this folder. Size builds use one target folder
on the data volume, `/Volumes/Data/cargo-target/smith-size`, never the
checkout or the root volume.

## 0. Baseline

- [ ] 0.1 On the unchanged commit, run the size-by-crate build of
  `findings/weight-smith.md` section 3.4 (`CARGO_PROFILE_RELEASE_STRIP=none
  cargo build --release --locked -p smith-cli`). Tally by crate with
  `symsize.py`, and by module path for the journal, MCP and CLI-agent blocks.
  Record the stripped size too. Keep the binary.

## 1. Runtime lines (Smith only)

- [ ] 1.1 Put `default-features = false` on the six runtime lines and on the
  `smith-runtime` line of the root `Cargo.toml`; name `stdio` for
  `agent-runtime-mcp`; take `server` off the `rmcp` line. Add the manifest
  test.
- [ ] 1.2 Confirm the package counts of `design.md` decision 1 with
  `cargo tree --locked --offline` once the features exist (after 2.1 and 3.1).

## 2. `mcp`

- [ ] 2.1 Add the feature to `smith-runtime` and `smith-cli`; `wasm-modules`
  turns it on. Gate the MCP modules and the 25 places in 10 files that name
  the MCP engine outside them (`design.md`, decision 1).
- [ ] 2.2 Pass what is built from `smith-cli`, as `compiled_in` is today. Add
  the one-line helper. Use it for `/mcp`, the start notice for an `[mcp]`
  table, plugin server rows, `smith mcp-watchdog`, and the module refusal.
  List the features in `smith config modules` and `/modules`.
- [ ] 2.3 Tests named `minimal_build_…` for each of those; manifest tests for
  the optional dependencies and the default list.
- [ ] 2.4 Measure a default build without `mcp` against 0.1 and record it as
  a part. It is not a stop point: `rmcp` leaves only at 3.4.

## 3. `cli-agents`

- [ ] 3.1 Add the feature; gate `cli_agent`, `cli_bridge`,
  `command_provider`, `mcp_relay`, `harness_supervise` and their seams (about
  70 places in 13 files). Move `TurnExecution` out of the gated module first.
  The runtime's `external-agent` and `command-provider` features move into the
  feature.
- [ ] 3.2 Refusals with the line: the selected profile (exit before the
  terminal starts), `/profile` and `/model`, a child call that names such a
  profile, the advisor notice, the hidden commands, and resume of a checkpoint
  in `external_tool_call`. Leave `cli/*` rows out of the model picker and such
  profiles out of what the `agent` tool offers.
- [ ] 3.3 Tests named `minimal_build_…` for each refusal; one that a config
  with an unselected `cli/*` profile still starts; one that a session with
  finished `cli/*` turns, saved by a default build, resumes on an HTTP profile.
- [ ] 3.4 Measure a default build without both, and the minimal build, and
  record them. The pair under 1% of the default binary: stop and report to the
  owner before merging.

## 4. CI, docs, merge

- [ ] 4.1 `scripts/smoke-minimal.sh` checks `mcp · not built` and
  `cli-agents · not built`.
- [ ] 4.2 CI: the minimal step runs every `minimal_build_…` test and asserts
  no `rmcp` in the minimal tree; the dependency-policy leg checks `mcp` alone
  and `cli-agents` alone. Add the test that reads `release.yml`.
- [ ] 4.3 README, `docs/modules.md` (the build commands and the line to copy
  for "everything but one"), `docs/configuration.md`, changelog.
- [ ] 4.4 Formatting, Clippy and tests with defaults, without defaults and
  with `wasm-modules`. Run the owner's `cli/claude-code` profile once on a
  default build.
- [ ] 4.5 Merge to main after the owner agrees.

## 5. Runtime journal (second step)

- [ ] 5.1 Go or no-go from 0.1: symbols that name the journal are at least 1%
  of `__text`. If not, stop here, remove the journal requirement from the
  `code-organization` delta, and say so in the report.
- [ ] 5.2 Prerequisite, in agent-runtime: one change with its own folder and
  approval, one version, with the content of `design.md` decision 7 (move the
  shared types, gate the engine and the native half of `runtime/journal.rs`,
  manifests, testkit features for `journal` and `lcm`, a CI run without
  default features, no saved byte changed).
- [ ] 5.3 Pin that version. Check with `cargo tree --locked -e features`
  that `agent-runtime-core` has no `journal` feature with and without dev
  edges. Add the manifest test.
- [ ] 5.4 Resume a copy of a real session saved by the build before the pin.
  Run 4.4 again.
- [ ] 5.5 Measure a default build before and after the pin and record it.

## 6. Close

- [ ] 6.1 Delete `/Volumes/Data/cargo-target/smith-size`.
- [ ] 6.2 Bring the deltas in line with what shipped and archive.
