# Process extensions (`smith-ext/1`)

Process extensions run in a separate subprocess managed by Smith and adapt onto
the same `smith_module::Module` contract as compiled Rust modules and sandboxed
WASM components. They exist to give TypeScript (and any other language speaking
newline-delimited JSON-RPC 2.0) fast, zero-compile authoring and in-session
reload without embedding a JavaScript VM in Smith's Rust core.

## Trust tier and process hygiene

Process extensions are labelled as the **process** tier (`BrokeredProcess`),
never as syscall-sandboxed WASM:

- **Explicit trust**:
  - Installed plugin bundles bind the process entry/command and requested Smith
    capabilities to the bundle's SHA-256 digest and install/update review.
  - Project extensions under `.smith/extensions/` stay inert until confirmed
    with `/extensions trust <name>` (and remain inert in `smith -p` when
    untrusted).
  - Single-file user extensions under `~/.smith/extensions/<name>.ts` default
    to zero Smith broker capabilities unless a companion manifest requests
    them.
- **Watchdog**: On Unix, every extension process runs under Smith's watchdog so
  it is terminated and reaped even if Smith receives `SIGKILL`. It leads a
  process group of its own that is stopped as a whole, so what `npx`, `uv`, or
  a shell wrapper started stops with it; a process that moves itself to another
  group escapes. Without its watchdog an extension does not start.
- **Credential scrubbing**: Every `CredentialRef::Env` variable the session
  resolves is removed from the child environment with `Command::env_remove`:
  provider, search, checkpoint, and MCP secrets of the main, child, advisor,
  vision, compaction, and fallback profiles.
- **Off-terminal stderr**: Extension stderr never touches the TUI. Smith drains
  it continuously, strips ANSI escapes, redacts passed env values, logs lines
  to the session log, and keeps a bounded tail (64 lines / 16 KiB) for
  `/extensions` diagnostics.

## Protocol (`smith-ext/1`)

Extensions communicate over stdin/stdout using newline-delimited JSON-RPC 2.0
frames (UTF-8, 1 MiB aggregate frame limit).

### Handshake

1. Smith sends `initialize` with `{ protocol_version: "1", mount_context }`.
2. The extension replies with `{ protocol_version: "1", descriptor, mounted }`,
   where `mounted` is either `{ kind: "contributions", contributions: [...] }`
   or `{ kind: "inactive", reason }`.

### Supported contributions

- **Tools** (`tool/call`, 5s compute deadline): Registered through Agent
  Runtime's shared ability registry under the conservative unreviewed tool
  authority floor and Smith's ordinary approval policy.
- **Executable slash commands** (`command/run`, 5s deadline): Registered in
  `smith-client`'s single command registry as `<extension>:<command>` (never
  shadowing built-ins). Returns `message` (rendered inline, excluded from
  canonical model history), `submit_prompt` (submitted as an ordinary user
  turn), or `no_op`.
- **All six Agent Runtime harness pipeline phases** (500 ms deadline each,
  including the wait while another call holds the extension; a hook skipped for
  that reason is named in `/extensions`, and the turn goes on without it):
  - `pipeline/history_project` (`HistoryProjector` — reads the view; Smith
    ignores replacement messages, because only its own summaries may replace
    canonical history)
  - `pipeline/contribute_context` (`ContextContributor`)
  - `pipeline/resolve_tool_view` (`ToolViewResolver` — narrowing only; cannot
    re-enable tools denied by posture, capability limits, or user denials)
  - `pipeline/intercept_model` (`ModelInterceptor` — bounded non-context option
    allowlist only: temperature and a lower output ceiling; stop sequences are
    ignored; cannot override provider, model, credentials, or ceilings)
  - `pipeline/process_tool_output` (`ToolOutputProcessor`)
  - `pipeline/turn_commit` (`TurnCommitHook`)
- **Push event observer** (`observer/event` notification): Receives the
  redaction-safe `SmithEvent` v1 projection over a bounded asynchronous queue
  so slow extensions never stall runtime emission.
- **Watcher** (`watcher/poll`, >=5s host-owned interval, 500 ms deadline):
  Requires `session_notify`; delivers bounded notices through the session
  inbox.
- **Status item** (`status/read`, 5 ms cached refresh): Rendering reads Smith's
  cache and never blocks on IPC.

### Brokered host services

Extensions invoke Smith host services via bidirectional JSON-RPC requests
(`host/log`, `host/fs.read`, `host/fs.write`, `host/kv.get`, `host/kv.set`,
`host/http`, `host/session.history`, `host/model.complete`). Every call passes
through `smith-ext-broker` (the exact same capability, payload-bound, and spend
enforcement used by WASM modules). Users may narrow any capability or lower
model caps in user configuration; project and profile layers cannot widen
grants.

## TypeScript SDK and local reload

Use the zero-dependency first-party SDK in `packages/smith-ext-sdk`:

```ts
import { defineExtension } from "@smith/ext-sdk";

export const extension = defineExtension({
  id: "my-ext",
  revision: "1",
  description: "Example local extension",
  setup(ctx) {
    ctx.registerCommand({
      name: "hello",
      description: "Print a local greeting",
      execute(input) {
        return {
          kind: "message",
          title: "my-ext",
          body: `Hello ${input.args || "world"}!`,
          state: "info",
        };
      },
    });
  },
});
```

Smith resolves `.ts` / `.js` entrypoints using `bun`, `node` (>= 22.6), or
`deno` (configurable in user config as `runtime = "..."` under `[extensions]`).
Only absolute `PATH` entries are searched. Runtime configuration beside the
extension or in the project is ignored, because it could run code or change
settings the review did not cover: `bunfig.toml`, `tsconfig.json`, and `.env`
for Bun, and `deno.json` for Deno. Smith asks the runtime which one it is, so
the file's name does not matter, and refuses one that does not say it is Bun,
Node.js, or Deno. Bun may still
install a missing package while running, in a version a `package.json` above the
script chooses; ship `node_modules` or avoid package imports to prevent that.

The runner sends `console` output to standard error, which `/extensions`
shows. Never write to `process.stdout`: it carries the protocol.

The SDK runner ships inside the `smith` binary and is written to
`~/.smith/extensions/.runner/` on first use, so an installed Smith runs `.ts`
extensions without a checkout or package install. A local extension cannot
resolve the bare `@smith/ext-sdk` specifier; export a plain
`{ descriptor, setup }` object, or import the materialized copy
(`./.runner/index.ts` from `~/.smith/extensions/`). For SDK development,
`SMITH_EXT_RUNNER=/path/to/runner.ts` selects another runner. Smith never
resolves the runner from the session's project, because repository content
would then run inside every trusted extension.

## Local extensions

Smith discovers local extensions in two layers:

| Layer | Directory | Runs when |
| --- | --- | --- |
| user | `~/.smith/extensions/` | immediately if it requests no capabilities; otherwise after `/extensions trust <name>` confirms exactly this content |
| project | `<project>/.smith/extensions/` | only after `/extensions trust <name>` records hash-bound trust for this project |

- An untrusted, refused, or changed extension is never started, in the
  terminal or in `smith -p`. Startup names it (a terminal notice, and
  `diagnostics` in headless results) with the command that reviews it.
- Any edit changes the digest, so a trusted extension that changes waits for a
  new review. The digest of a single script covers the script and its
  `.ext.json`; the digest of a directory covers every file in it except `.git`
  and `node_modules` at any depth. The review names each one it skips. Code
  loaded from anywhere else, and the program of a `command` extension, are not
  covered, so keep a project extension self-contained. A user decision holds in every project; a project decision holds
  only in that project.
- **Name collisions**: when both layers hold an extension with the same name,
  the user extension wins. The project extension is listed as shadowed, never
  runs, and cannot be trusted until one of them is renamed, so
  `/<name>:<command>` always means one extension.
- The module id, and the qualifier of the extension's commands, is the
  lowercased name (`~/.smith/extensions/relay.ts` contributes `/relay:ping`).
  Names equal to a built-in module id, or differing from another extension's
  name only in case, are refused.
- `modules.<name>.enabled = false` switches a local extension off. In a project
  without that extension the setting does nothing. Smith says so in the startup
  notice and in headless `diagnostics`, and suggests the closest known id.
- Builds without the `process-extensions` feature list local and plugin
  process extensions as not supported in this build and never start them.

User configuration may narrow a local extension under
`[extensions.modules."<name>"]` (or a plugin process module under
`[plugins.<plugin>.modules."<id>"]`) with the same keys as WASM modules:
`false` withholds a capability, and `model_max_output_tokens` /
`model_max_calls_per_turn` can only lower the 4096 / 4 ceilings. Project and
profile layers cannot widen grants, raise limits, or change the runner.

## Commands, listing, trust, and reload

Executable extension commands appear in `/` completion, `Ctrl+P`, and `/help`
as `/<extension>:<command>`. A `message` result renders locally and never
enters model history; `submit_prompt` is submitted as an ordinary user turn
(steering a running turn, like a file command); `no_op` changes nothing
visible. In `smith -p "/<extension>:<command> [args]"`, a `message` or `no_op`
writes a local result (`text`, `json`, or `stream-json`) with an empty
`turn_id`, makes no provider request, and exits 0; only a command that fails
to run exits 1. A `submit_prompt` runs the returned prompt as the turn. A
`//`-escaped prompt is literal text, and file commands keep their names.

During an interactive session:

- `/extensions` lists local and plugin extensions with tier, health,
  capabilities, withheld capabilities, commands, and stderr tails, plus
  discovery problems, the script runtime, and ignored settings.
- `/extensions trust <name>` shows the extension's layer, requested
  capabilities, and digest first, then its launch command, the hosts it may
  contact, what the digest covers, and its paths. Unusual characters are
  escaped, long commands are cut in the middle with a count of what is missing,
  only the first few hosts are named, and wrapped rows are marked with `↳`. It
  records trust only for the content shown. The extension starts at the next idle boundary.
- `/extensions reload` re-scans local extensions and plugins and rebuilds at
  the next safe idle boundary, cleanly shutting down replaced subprocesses. If
  the rebuilt session cannot start, Smith keeps the session with every process
  extension withheld until the next reload, and says why.

See working examples in
[`examples/ext-review-mode`](../examples/ext-review-mode/README.md) and
[`examples/ext-second-opinion-ts`](../examples/ext-second-opinion-ts/README.md).
