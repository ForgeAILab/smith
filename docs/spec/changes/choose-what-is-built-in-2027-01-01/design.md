---
created_at: 2027-01-02T03:46:00Z
updated_at: 2027-01-02T03:54:53Z
---

# Design: Choose what is built in

## Context

Source read: Smith `tui-compact` at `c4e8466e`, agent-runtime `main` at
`7c152e7` (0.20.0). Evidence: `/Volumes/Data/smith-audit-2027-01-01`
(`REPORT.md` B5, `findings/weight-smith.md` WGT-5 to WGT-10,
`findings/runtime.md` RT-7 and RT-10, and both `verify/` files).

Three words that are easy to mix up:

- **Smith's event journal** is the `session-*.jsonl` file Smith appends to. It
  stays as it is.
- **The runtime's session journal engine** is `agent-runtime-core/src/journal/`,
  a storage engine Smith does not use. This is what "journal" means below.
- **Feature** means a cargo feature. MCP and CLI agents are not modules and
  get no `modules.<id>` switch.

Line counts use the audit's rule (`scripts/weight-smith/out/loc-smith.json`
and `loc-runtime.json`): physical non-test lines, whole files.

## Goals / Non-Goals

- Goals: a user can leave MCP and CLI agents out of a build; Smith says which
  feature is missing; every saving is measured; a default build does not
  change.
- Non-Goals: changing what a default or released build contains; removing
  any capability; moving Smith to the runtime's journal storage; gating
  plugins, ChatGPT login, keep-alive, images, the setup wizard or clipboard.

## Decisions

### 1. The feature list

| feature | default | what it gates in Smith | Smith lines | runtime code that stops compiling | packages that leave when only this one is off |
|---|---|---|---:|---|---|
| `mcp` | on | `smith-runtime/src/mcp.rs`, `mcp/`; `smith-cli/src/mcp.rs`, `mcp_watchdog.rs`, `local_command/mcp.rs` | 2,049 | crate `agent-runtime-mcp` (1,896 lines) | 4: `agent-runtime-mcp`, `sse-stream`, `tokio-stream`, `base64` 0.23 |
| `cli-agents` | on | `smith-runtime/src/cli_agent.rs`, `cli_agent/`, `cli_bridge.rs`, `cli_bridge/`, `command_provider.rs`; `smith-cli/src/mcp_relay.rs`, `harness_supervise.rs` | 3,466 | runtime features `external-agent` (1,610 lines in three files, about 70 cfg lines elsewhere) and `command-provider` (1,471 lines) | 5: `schemars`, `schemars_derive`, `serde_derive_internals`, `dyn-clone`, `pastey` |
| both off | | | 5,515 | about 5,140 (with `process.rs`, 161) | 13: the 9 above, `rmcp`, `process-wrap`, `futures`, `futures-executor` |

With the five module features off as well, a minimal build goes from 311
packages today to 298, and from 3,138 gated Smith lines to 8,653 (5.9% of
146,552).

How these differ from the audit's rows:

- The audit's MCP block is 2,557 lines. 551 of them are `smith-config`'s
  `mcp.rs` and `resolve/mcp.rs`, which stay so Smith can read an `[mcp]` table
  and answer it. 54 are `mcp_relay.rs`, which is the CLI bridge's relay and
  belongs to `cli-agents`. `local_command/mcp.rs` (97) was not in the block.
- The audit's CLI-agent block is 4,271 lines. 859 of them are
  `smith-runtime/src/harness.rs`, which resolves modules on every start and
  stays.
- Package counts come from the `cargo tree --locked --offline -e normal`
  graph at `c4e8466e` (333 packages) with edges removed by hand. They are a
  simulation until the manifests exist; task 1.2 confirms them with
  `cargo tree`.

**Where the gates cut.** Outside the gated files, the MCP engine is named 25
times in 10 files (`smith-cli`: `runtime_host.rs`, `plugins.rs`,
`tui_driver.rs`, `tui_driver/events.rs`, `headless/signals.rs`,
`exit_deadline.rs`, `local_command.rs`; `smith-runtime`: `factory.rs`,
`factory/modules.rs`, `abilities.rs`). The CLI-agent code is named about 70
times in 13 files, mostly `factory/provider/adapter.rs`, `advisor.rs`,
`module_model.rs`, `delegation.rs` and `factory/construction.rs`. So
`cli-agents` has the wider seam. The type that says how a turn runs
(`cli_agent::TurnExecution`) is used by the advisor, delegation and the module
model; it moves out of the gated module and only its installed-agent case is
gated.

**How `mcp` and `cli-agents` depend on each other.** They do not, in source:
nothing under `cli_agent*` or `cli_bridge*` names `crate::mcp`,
`agent_runtime_mcp` or `smith_config::mcp`, and nothing under `mcp*` names the
CLI code. They share one package, `rmcp`. MCP uses its client side through
`agent-runtime-mcp` and directly in `mcp/stdio.rs`. The bridge uses its server
side in `cli_bridge/server.rs`, `transport.rs` and `endpoint.rs` to serve
Smith's tools to a CLI on a private socket. So:

- The two features are independent, and `rmcp` leaves only when both are off.
- Each feature names the `rmcp` features it needs. Today the workspace line
  asks for `server` only, and the client code compiles because
  `agent-runtime-mcp` happens to switch `client` on.
- `cli-agents` without `mcp` still gives a `cli/*` model Smith's agent,
  advisor, skills and module tools. It only has no MCP server tools to offer.
- `wasm-modules` turns `mcp` on: the WASM host and
  `smith-runtime/src/factory/modules.rs:127` use `agent-runtime-mcp`'s effect
  policy.
- Two small uses of `agent_runtime_mcp::naming` in
  `smith-runtime/src/abilities.rs` are gated with `mcp`; no `mcp__` tool can
  exist without it.

**`command-jsonl` is inside `cli-agents`.** It is the other way to run a
local program as the model, and the audit counted it in the same block. On its
own it is about 0.5% of code on the 0.8.0 build, under the bar of decision 8,
so it does not get a feature of its own. Alternative: leave it always
compiled. Not chosen, because a minimal build then keeps the runtime's
`command-provider` code and the process library for a provider nobody in that
build asked for.

**The journal.** A runtime feature `journal`, on by default in the runtime,
off in Smith. Smith gets no feature for it: Smith has no journal store, so
there is nothing for a user to switch on. Up to about 16,700 runtime lines
stop compiling (decision 7). No package leaves.

**The other always-compiled blocks of WGT-5.**

| block | lines | in this change | why |
|---|---:|---|---|
| Plugins | 4,522 | no | no packages; it is the customizing surface and waits for the owner's choice of one extension path (REPORT C6) |
| ChatGPT login, accounts, rotation | 6,761 | no | no packages; four of the owner's profiles use it |
| Keep-alive | 1,912 | no | the owner keeps it; it is off at run time already |
| Images and video | 3,010 | later | 22 packages, but used, and the owner wants video built in; price it from the baseline build first |
| Setup wizard | 6,976 | no | no packages; the first-run rework (UX-1, UX-7) will rewrite it |
| Clipboard | | never | 0.38% of code, and it carries the copy of selected text |
| JSON Schema validator | runtime | later, maybe | 22 packages forced by the runtime; not part of the owner's answer |

### 2. Where the features live

- `smith-cli` owns what a user types, as today. `smith-runtime` gets the same
  two names because the gated code and dependencies are there.

  ```toml
  # smith-cli
  default = ["module-…", "mcp", "cli-agents"]     # the five modules as today
  mcp = ["smith-runtime/mcp"]
  cli-agents = ["smith-runtime/cli-agents"]
  wasm-modules = ["dep:smith-wasm-host", "mcp"]

  # smith-runtime
  default = ["mcp", "cli-agents"]
  mcp = ["dep:agent-runtime-mcp", "dep:rmcp", "rmcp/client", "rmcp/transport-async-rw"]
  cli-agents = ["dep:rmcp", "rmcp/server", "agent-runtime/external-agent", "agent-runtime/command-provider"]
  ```

- `smith-runtime` keeps both in its own default so `cargo test -p
  smith-runtime` tests everything. The workspace line for `smith-runtime` gets
  `default-features = false`, so only `smith-cli` decides. Three crates depend
  on it (`smith-cli`, `smith-client`, `smith-tui`); the other two use none of
  the gated modules.
- `smith-config`, `smith-client`, `smith-tui`, `smith-tools` and `smith-host`
  get no feature. They hold the config tables, the `cli/*` catalog and the
  reports, and Smith needs those in every build to name what is missing. They
  name no item the runtime gates (checked: in core only
  `TurnState::ExternalToolCall` is behind `external-agent`, and no Smith crate
  names it).
- `smith-cli` tells them what is built, the way it already passes
  `compiled_in` for modules (`smith-cli/src/modules.rs`, `plugins.rs:111`).
- **The six runtime lines** in the root `Cargo.toml` (`agent-runtime`,
  `-ability`, `-core`, `-mcp`, `-registry`, `-testkit`) all get
  `default-features = false`, and each Smith crate names what it uses. Today
  this changes one thing: `agent-runtime-mcp`'s `stdio` must be named, because
  it is that crate's only default. Later it is what keeps a new runtime
  default, such as `journal`, out of Smith. The key goes on the workspace
  lines; a member cannot turn defaults off under `workspace = true`.

Alternative: features on every crate that touches MCP. Not chosen: it adds
cfg to four more crates and removes the config reading Smith needs for its
answer.

### 3. What a user does

```sh
# default, same as a released binary
cargo build --release --locked -p smith-cli
# minimal: core tools and HTTP providers; no modules, MCP or CLI agents
cargo build --release --locked -p smith-cli --no-default-features
# minimal plus MCP
cargo build --release --locked -p smith-cli --no-default-features --features mcp
# minimal plus several
cargo build --release --locked -p smith-cli --no-default-features --features "cli-agents,module-web"
```

`cargo install --locked --path crates/smith-cli` takes the same flags.

- `smith config modules` and `/modules` list the build's features under the
  modules: `mcp · built`, `cli-agents · not built`.
  `scripts/smoke-minimal.sh` checks those two lines.
- Cargo cannot subtract one default. "Everything but MCP" is
  `--no-default-features` plus the other seven names; `docs/modules.md` gives
  that line to copy. Alternative: an umbrella feature `modules`. Not chosen:
  it changes an architecture test to save typing once.
- The owner's config has a profile on `cli/claude-code`. A default build
  runs it as today; a minimal build needs `--features cli-agents`.

### 4. What Smith says when something is not built

Today there are four wordings and none names a feature: "not built"
(`smith-client/src/modules_report.rs:66`), "module `x` is not in this build"
(`smith-cli/src/modules/switch.rs:37`), "not supported in this build" (WASM)
and "not compiled into this build" (feedback). New messages reuse the second
and add the feature, from one helper beside `state_label`:

```
<what> is not in this build; build with --features <name>
```

The module refusal gains the same ending. The WASM and feedback wordings stay.

| situation | what happens |
|---|---|
| `[mcp]` declares servers, no `mcp` | the session starts; one notice with the line through the existing MCP notice path (`runtime_host.rs`, `mcp_trust_notices`); no server starts |
| `/mcp`, no `mcp` | the line |
| a plugin ships MCP servers, no `mcp` | the plugin installs, its skills and commands work, its servers are listed with the line |
| the selected profile (default, `--profile`, `--model`) uses a `cli/*` model or a `command-jsonl` provider, no `cli-agents` | Smith stops before the terminal starts, exits non-zero, and prints the profile, the model and the line, in the TUI and in `smith -p` |
| another profile in the file uses one | nothing at start; the user's profile stays listed, and choosing it in `/profile` or `/model` shows the line and keeps the current one |
| the model picker, no `cli-agents` | Smith's own `cli/*` rows are not offered |
| a profile usable as a child uses one | the `agent` tool does not offer it to the model; a call that names it anyway fails with the line, and the turn goes on |
| the advisor is set to one | one notice with the line at start; the session runs without an advisor |
| `smith mcp-watchdog`, `mcp-relay`, `harness-supervise` without their feature | exit non-zero with the line |

Config reading does not change with the build: `[mcp]`, `[harness.<kind>]`,
`cli/*` ids and `kind = "command-jsonl"` are never "unknown". This is the
module rule ("on but not compiled in" is reported and the session starts,
`configuration` spec) applied to the new features.

The rule behind the rows: a person is shown what they wrote and told which
feature is missing; a model is not offered what it cannot use.

Saved sessions: history with MCP tool calls or CLI-agent turns is ordinary
history and opens in any build. A finished CLI-agent turn also leaves the
CLI's session id under the state name `agent.external`; a build without
`external-agent` carries that as opaque state (read in
`runtime/engine/restore.rs:84-146`, which checks no owner; not run, so task
3.3 tests it). The one exception is a session that stopped inside a CLI
agent's call to a Smith tool. Its checkpoint holds the state
`external_tool_call`, which exists only with `external-agent`. A build without
`cli-agents` refuses that resume with the line and leaves the files alone.

Alternative: fail the start on any config that names an unbuilt block. Not
chosen: a shared project file with an `[mcp]` table would stop every minimal
build, and one broken profile must not stop the others (the audit's UX-3 is
that bug for logins).

### 5. Release builds

Published binaries carry all default features, as today: `release.yml`
builds `-p smith-cli` with no feature flag (lines 98 and 164). A test reads the
workflow and fails if a build command there gains `--features` or
`--no-default-features`.

No second "minimal" artifact in this change. It would double six build
targets and their smoke runs, the npm bootstrapper picks one archive per
platform, and nobody has asked. A source build is one command. Look again
when the measured minimal binary is known.

### 6. CI

Kept: the workspace run with defaults on all three legs, the minimal build,
test and smoke on all three legs, the full minimal CLI tests and the WASM run
on the dependency-policy leg.

Added:

- The minimal step on all legs runs every test named `minimal_build_…`
  instead of one, and asserts that `cargo tree --locked -p smith-cli
  --no-default-features -e normal` has no `rmcp`.
- On the dependency-policy leg only, check without building a binary:
  `cargo check --locked -p smith-cli --no-default-features --features mcp` and
  the same with `cli-agents`. `rmcp`'s feature set differs in each, and this
  is the only place a block that compiles only beside the other is caught.

What guards a gated block against breaking the other build:

- Code in a block breaks the default build: the workspace run.
- Shared code breaks the minimal build: the minimal step, on every leg.
- One block needs the other: the two checks.
- A gated dependency becomes unconditional, a default loses a feature, a
  runtime line loses `default-features = false`: architecture tests that read
  the manifests, like the ones for modules and the WASM engine
  (`smith-runtime/tests/architecture/modules.rs`).

Not added: a leg per combination, or tests of `smith-runtime` alone without
features. The refusals are tested from `smith-cli`, which is what ships.
Warnings in the minimal build are not denied today and that stays.

### 7. The runtime prerequisite for the journal

The verifier is right that it is not a one-line gate. The save path Smith
uses is written on types that live in the journal module:

- `agent/driver/turn.rs:103-163`: `capture_view` and `acceptance_view`
  return `journal::JournalSnapshotView`.
- `agent-runtime-core/src/checkpoint/view.rs:28`: `JournalCheckpoint` wraps
  that view.
- `agent-runtime/src/runtime/journal.rs`: `SessionPersistence` holds both
  modes. The materialized arms call `.materialize()` and `store.save`
  (`:671-683`, `:729-731`, `:779-781`); the rest is the native mode.
- `runtime/snapshot.rs`, `runtime/manifests.rs:144-152`,
  `runtime/session/lifecycle.rs:278-290` and `session/recovery.rs` pass the
  view around.

What one runtime change has to do:

1. **Move, unchanged,** out of `agent-runtime-core/src/journal/` into a
   module that is always compiled: `semantic.rs` (651 lines: the view, its
   mutation, `Sequence`, `Extensions`), `persistent.rs` (314: the `Map`), the
   length and equality helpers of `encoding.rs` (about 150 of 532), and
   `profile.rs` (223, test support). About 1,340 lines. Re-export them at
   their old paths when the feature is on.
2. **Put behind `journal`:** the rest of `journal/` (about 15,450 of 16,790
   lines: engine, writer, reader, memory, storage, model); `journal()` and
   `require_journal()` on both store traits (`store.rs:246-260`,
   `checkpoint/store.rs:11-26`); `state_shape` in
   `checkpoint/validation.rs:731-765`; the native half of `runtime/journal.rs`
   (about 1,250 of 1,693 lines), which means splitting that file; the three
   `store.journal()` lookups in `runtime/engine.rs:192-257`; the import check
   in `runtime/engine/restore.rs:300`.
3. **Manifests:** `journal` in `agent-runtime-core` and `agent-runtime`, in
   both defaults; every edge from another runtime crate to core gets
   `default-features = false` (nine crates depend on core), or one of them
   turns it back on for every host.
4. **Tests:** the testkit's journal suites (nine files and one folder), three
   integration tests and four core test files go behind the feature. The
   testkit gets `journal` and `lcm` features of its own. Without that, the ten
   Smith crates that take the testkit would switch the journal back on under
   `cargo test`, as they do with LCM today (RT-10), and the build Smith ships
   would never be tested. The runtime's CI gains one run without default
   features.
5. **Rules:** code motion only. No change to a saved byte, and no change to
   the two checkpoint constants, which are compared for equality on every
   resume. A default build of the runtime keeps every public path, so
   open-forge changes nothing.

Size: about 1,340 lines moved, about 1,250 split out, cfg or import edits in
about 29 source files, ten manifests, about 20 test files. It is medium-sized
work in the code every turn saves through, and larger than both Smith gates
together.

Worth doing now? Not before the baseline. Smith has no implementation of
`SessionJournal`, the build uses fat LTO, and the verifier found only 6 of the
34 journal source files named in today's binary. So the linker may already
drop most of it, and the gate would then save compile time and little else.
The baseline build prices it before any runtime work (decision 8). It is the
second step either way: the Smith gates need no runtime change.

If it goes ahead, all of it is one runtime change with its own folder under
the runtime's `docs/spec/changes` and its own approval, and one runtime
version.

### 8. Order and the stop rule

1. **Baseline.** The size-by-crate build of `findings/weight-smith.md` 3.4 on
   the unchanged commit, tallied by crate (`symsize.py`) and by module path
   for the three blocks (`symsize.py` counts per crate; the journal is a
   module).
2. **Runtime lines and `mcp`.** Measure a default build without `mcp`.
3. **`cli-agents`.** Measure a default build without both, and the minimal
   build.
4. **Journal go or no-go** from the baseline tally, then the runtime change,
   the new pin, and one more measurement.

**The bar is 1% of the default build**: 275 KB of the 27,496,928-byte
stripped binary for a before-and-after pair, and 1% of `__text` for the
journal's tally.

- Why 1%: it sits between what was already judged not worth a switch
  (clipboard, 0.38%) and the smallest block the owner asked for (the MCP
  crates, about 3%). A gate costs cfg at its seams (decision 1), a refusal
  path, a CI check, and a second build that every later change to that block
  has to keep working.
- `mcp` and `cli-agents` are judged together, on the build with both off,
  because `rmcp` leaves only then. `mcp` alone is expected near the bar (about
  1.3% on the 0.8.0 build) and is recorded as a part, not used as a stop.
- If the pair is under the bar, it is reported to the owner with its numbers
  before it merges; the recommendation is then to leave the code always
  compiled.
- The journal's tally is an upper bound for what its gate can remove. Under
  1%, the runtime change is not started and its requirement leaves the delta.

## Expected saving

- Lines and packages: the table in decision 1, from source and the package
  graph.
- Bytes, both Smith gates: on the 0.8.0 build (2026-10-25, default release
  profile, older runtime) the blocks are between roughly 5.7% of machine code
  (the MCP crates' own code, 3.1%, plus Smith's and the runtime's own
  modules, 2.6%) and 8.2% (every symbol that names one of them, an upper
  bound). If the shares held, that is 1.1 to 1.7 MB of today's 20.2 MB of
  code. Estimated; my tally of `nm -n` on that build, same method as the
  audit's `symsize.py`.
- Bytes, journal: symbols that name it are 3.9% on that build, but that build
  holds an older engine and no size profile. Unknown until the baseline.

## Risks / Trade-offs

- cfg spreading through shared code. Gate at `mod` lines and at the call
  sites in the factory; split a function instead of putting cfg inside it.
- A new workspace crate that takes `smith-runtime` with defaults would switch
  both features back on in a minimal build. The manifest test covers it.
- `cargo test -p smith-runtime --no-default-features` is not run in CI, so a
  unit test there can depend on a gated item unnoticed. Accepted.
- A host that today takes `agent-runtime` with `default-features = false` and
  uses the journal would have to name the feature after the runtime change.
  It fails at compile time, not at run time.

## Migration Plan

None for users of released or default builds. People who build with
`--no-default-features` today lose MCP and CLI agents and add the feature
names to keep them; the changelog says so.

## Open Questions

- Today's bytes per block. Every byte figure here is from the 0.8.0 build;
  task 0.1 replaces them.
- Whether the linker already drops most of the journal engine. Task 0.1.
- `command-jsonl` inside `cli-agents` is my choice. The owner may prefer it
  always compiled.
- The JSON Schema validator needs runtime work too. If the owner wants it, it
  is cheapest to decide before the runtime change starts, so both fit in one
  runtime version.
- open-forge's use of the journal is taken from the brief. Locally,
  `open-forge-p3` (runtime 0.10.0) has session-journal code; I did not check
  its current pin.
- `add-antigravity-cli-harness-2026-12-10` adds a third CLI agent. Its code
  lands under `cli_agent/`, inside the gate, in either order.
