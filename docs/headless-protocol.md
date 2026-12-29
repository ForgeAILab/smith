# Headless protocol

`smith -p` uses the same resolved runtime, session, tools, authorization,
checkpoints, and persistence as the TUI. Ordinary prompts retain one-turn
behavior. If that turn explicitly creates an active persistent goal, the host
remains subscribed through attributed internal continuations until the goal
stops.

Profiles can opt into ordered model fallback and a first-response timeout.
Switches appear as `model_fallback` stream events and stderr notices. The final
result names the last selected provider/model and includes
`usage.current_run_bindings` for that invocation; unreported attempts retain
unknown usage. See [Model fallback](guides/profiles-and-advisor.md#model-fallback).

## Input and output modes

```sh
smith -p "inspect this repository"
smith -p "compare these pictures" --image ./before.png --image ./after.jpg
printf '%s' "run the focused tests" | smith -p -
smith -p "summarize" --output-format json
smith -p "inspect" --output-format stream-json
smith -p "continue" --resume session-...
```

Prompt stdin is read once, as bounded UTF-8, before the turn. It is never used
as an asynchronous approval or questionnaire channel.

`--image <PATH>` attaches a PNG, JPEG, GIF or WebP image and may be repeated.
Paths resolve against the process working directory, independently of `--project`.
These caller-authorized files need no approval and may be outside the project.
Images are detected by signature, fitted to the active provider's limits, and
sent with a short size/format description. Invalid or unreadable images fail
before session startup, naming the path. `--image` requires `-p`; installed
coding-agent (`cli/*`) profiles fail with
`--image is not supported for installed coding agents yet`. Text-only models
receive the runtime's image placeholder, which `view_image` can inspect when
configured.

Both argument and stdin prompts expand discovered
[file commands](skills.md#file-commands) before host startup.
`smith -p "/audit src/lib.rs"` uses the `audit` template;
`smith -p "//audit the plan"` sends `/audit the plan` literally. Other prompts,
including built-in command names, pass through unchanged. Untrusted or changed
project commands fail before any provider request, with a `smith:` diagnostic
on stderr, empty stdout, and exit 1 in every output format.

| Format | stdout | stderr |
| --- | --- | --- |
| `text` | Final committed assistant text only | Workspace and bounded lifecycle/authority diagnostics |
| `json` | Exactly one schema-v3 result plus newline | Workspace and any startup diagnostics |
| `stream-json` | Schema-v3 Smith-client event lines, then one terminal result line | Workspace and any startup diagnostics |

Before the first provider request Smith prints `smith: workspace: <canonical path>`
once on stderr. `--project PATH` fixes the root without searching parents. When
omitted, [discovery](configuration.md#discovery-and-precedence) stops at the
nearest `.git` file or directory. Check `smith config explain workspace` with
the same project option before authorizing an unattended write.

Machine stdout has no ANSI sequences, setup UI, prompt text, progress prose, or
unversioned diagnostics. CLI parsing errors exit 2; startup/protocol failures
that cannot produce a result exit 1.

Text mode keeps the committed answer on stdout. When `cache.miss_notices` is
enabled and a completed turn crosses the significant-miss threshold, the
bounded factual cache notice is written to stderr; it never becomes provider
context. JSON and stream-JSON always carry canonical cache evidence regardless
of that setting.

## Result schema v3

`workspace` is the canonical project root. Every schema-v3 result includes it,
even when the turn fails or is cancelled. It also appears in the terminal
`stream-json` result, not in the preceding events. Other fields, including the
optional goal fields, retain their meanings:

```json
{
  "schema_version": 3,
  "type": "result",
  "status": "ok",
  "workspace": "/canonical/project",
  "session_id": "session-...",
  "turn_id": "turn-...",
  "provider": "configured-name",
  "model": "model-id",
  "output": "committed assistant answer",
  "usage": {
    "current_turn": {},
    "session": {},
    "synthetic_cache": {
      "total": {},
      "by_purpose": {
        "cache_keepalive": {},
        "cache_idle_compaction": {}
      }
    },
    "current_turn_provenance": "provider_reported",
    "session_provenance": "provider_reported"
  },
  "lifecycle": {
    "attempts_committed": 1,
    "attempts_discarded": 0,
    "activation": {
      "epoch": 1,
      "capabilities": ["tool:read", "tool:search"]
    },
    "children": [
      {
        "child_id": "child-1",
        "child_session_id": "session-child-1",
        "durability": "durable",
        "state": "idle",
        "resumable": false,
        "turns_used": 2,
        "max_turns": 4,
        "tokens_used": 1200
      }
    ]
  },
  "goal": {
    "id": "goal-...",
    "generation": 4,
    "objective": "ship the requested change",
    "status": "complete",
    "token_budget": 20000,
    "usage": {
      "charged_tokens": 18342,
      "provenance": "provider_reported",
      "active_elapsed_ms": 9123
    },
    "created_at": 0,
    "updated_at": 0
  },
  "goal_continuation_turns": 3
}
```

`usage` uses `unknown`, never a fabricated zero, when no provider observation
exists. `output` is selected only from assistant history created after this
turn was accepted; an older answer cannot be reused for a reasoning-only or
failed turn.

`usage.current_turn` excludes synthetic cache attempts, while `usage.session`
includes every provider-reported attempt. When synthetic cache work occurred,
the optional `usage.synthetic_cache` bucket reports the same counters once as
`total` and again by typed purpose (`cache_keepalive`,
`cache_handoff_checkpoint`, or `cache_idle_compaction`). It is omitted when
empty, and synthetic attempts never create parent, child, or delegated turns.

When the turn has canonical cache evidence, the result also contains a
`cache` object with `state`, `expected_read_tokens`,
`observed_read_tokens`, `observed_write_tokens`, `missed_tokens`,
`confidence`, and the latest completed root-turn `cache_read_percent`.
`miss_count` and `rebilled_tokens` are derived diagnostics kept separate from
`usage`; `extra_cost_micro_usd` is present only when the serving model's
compatible rates and attempt attribution make the derived value known.
Explicit zero is rendered as `0`/`0%`; omitted evidence remains absent or
unknown. The cache-read percentage is based on provider-reported cached input
over uncached plus cached plus cache-write input across billed attempts,
including failed billed attempts.

The same `cache` object may contain two bounded lifecycle projections. Its
`lifecycle` member is reduced from Agent Runtime's canonical operation and
availability-evidence events. Its `controller` member is Smith's final
redaction-safe lease/scheduler snapshot: requested and effective mode,
authority narrowing, provider contract, exact identity digest, structural
preservation, provider reads/writes, retention guarantee, maintenance budget,
last decision, scheduling/suspension reason, synthetic usage, and a bounded
`synthetic_attempts` list. Each attempt retains its typed purpose, provider,
model, optional exact cache identity, disjoint counters with per-counter
provenance, cost and cost provenance, latency, and bounded status. Idle
compaction also has a separately attributed outcome/latency/model/revision/
usage projection. These fields do not turn elapsed time, structural
eligibility, or estimated economics into a verified cache hit or expiry.

When capsule persistence is enabled, the result also carries
`resume_capsule`. It contains only schema/watermark, exact-state counts and
identities, child recovery states, artifact references, summary provenance,
and persistence diagnostics. Protected summary text, prompts, tool arguments,
credentials, private instructions, and cache content are never serialized to
this machine-output projection. On cold resume provider warmth is unknown and
no prewarm is sent.

`lifecycle.plan`, when present, contains:

```json
{
  "revision": 4,
  "sensitivity": "public",
  "counts": {
    "pending": 1,
    "in_progress": 1,
    "completed": 2,
    "cancelled": 0
  },
  "items": []
}
```

Item text is emitted only for `public`. A sensitive projection is counts-only
even if a corrupt event attempts to attach items.

`artifacts` is omitted when empty. Each value is Agent Runtime's typed
`ArtifactRef`: opaque ID, SHA-256 digest, media type, byte length, sensitivity,
retention, and producing provenance. The reference does not grant another
session read authority.

`lifecycle.children` is omitted when empty. It is a metadata-only snapshot of
the parent coordinator at the result boundary: stable child/session IDs,
durability, lifecycle state, exact-resume availability, cumulative turn/token
usage, and a bounded incompatibility reason when blocked. It never includes a
task, child history, raw result, tool arguments, or checkpoint content.

`goal` and `goal_continuation_turns` are omitted for ordinary runs. Goal usage
charges provider-reported uncached input plus output; cached input is excluded.
Unknown evidence remains `unknown`, never zero. A token budget is an observed
post-response limit, so reported usage may overshoot it by one request.

`recovery` is metadata-only:

```json
{
  "reason": "process_exit",
  "interrupted_children": ["child-1"],
  "interrupted_monitors": ["monitor-1"]
}
```

It reports prior process-owned work and never claims that it restarted.

`diagnostics` is omitted when empty. It is an array of bounded strings for
problems that did not stop the turn, such as an installed coding agent that
never connected to the tools Smith offered it, a declared MCP server left
stopped because it needs interactive trust, or a declared MCP server that
failed, with the last lines it wrote to stderr (a server's stderr itself
never reaches Smith's terminal). A turn that reports
diagnostics still has `status: "ok"`. Text mode writes each one to stderr
with the `smith:` prefix.

For a pooled provider or ChatGPT, `account` reports the final `id`, zero-based
`position`, `reserve_percent`, optional `swap_until_ms` and a `switches` array.
Each switch identifies `from` and `to` by zero-based position and `from_id` and
`to_id` by alias. The CLI accepts **one**-based positions. Human notices go to
stderr, not the JSON stream. Use `--account backup` to pin the login for the
run. See [account selection](configuration.md#choose-a-chatgpt-login).

## Smith client protocol and stream envelopes

Presentation surfaces consume Smith client protocol v1; the minimum supported
revision is also v1. Agent Runtime remains the canonical execution and journal
format behind the adapter. The TUI, headless stream, journal replay, future
GPUI clients, and embedded clients all receive the same Smith projection.
Unknown future payloads retain their envelope identity and sequence as
`unknown` instead of being dropped. The outer `type = "runtime_event"` spelling
is retained for schema-v3 command-line compatibility.

Every nonterminal line is:

```json
{
  "schema_version": 3,
  "type": "runtime_event",
  "event": {
    "schema_version": 10,
    "seq": 12,
    "id": "event-...",
    "session": "session-...",
    "turn": "turn-...",
    "timestamp": 0,
    "payload": {
      "event": "turn_started"
    }
  }
}
```

Smith event envelopes retain the independent canonical event-schema value for
wire compatibility. Smith preserves sequence order, includes
`session_shutdown`, and writes the result last. A
sequence gap turns the result into a failure rather than presenting incomplete
stream output as complete.

`stream-json` retains the attempt-level canonical `cache_state_changed` event
alongside the terminal result, so consumers that need request/attempt/cache
plan correlation can use the runtime event rather than inferring a miss from
usage totals.

At the terminal boundary, a run with an active cache controller emits one
additive envelope after the canonical `session_shutdown` event has drained and
before the terminal result:

```json
{
  "schema_version": 3,
  "type": "cache_controller",
  "controller": {}
}
```

The `controller` value is the same bounded snapshot nested under the terminal
result's `cache.controller`. It is a Smith projection rather than a competing
Runtime event. Consumers must tolerate this additive envelope type and still
use the final `result` line as the terminal record.

Text/reasoning events are attempt-scoped. Failed partial output may appear in
stream events for observability, followed by
`provider_attempt_output_discarded`; only committed output enters the terminal
result and canonical transcript. Attempt usage remains accounted.

Tool events contain sorted argument key names and a fingerprint by default,
not argument values. Prepared approval details travel in the result below, not
as raw runtime arguments.

## Non-success results

| `status` | Exit | Additional field | Meaning |
| --- | ---: | --- | --- |
| `ok` | 0 | — | Turn completed |
| `approval_required` | 4 | `approval_required` | Exact action lacked unattended authority |
| `interaction_required` | 5 | `interaction_required` | Task input must come from an interactive host |
| `failed` | 1 | optional `error` | Turn or lifecycle failed |
| `cancelled` | 1 | — | Turn was cancelled |
| `limit_reached` | 1 | — | A configured limit stopped the turn |

An approval-required payload contains only redaction-safe prepared evidence:

```json
{
  "call_id": "call-...",
  "tool": "edit",
  "argument_keys": ["new_string", "old_string", "operation", "path"],
  "mutates": true,
  "requires_authorization": true,
  "permissions": ["fs.read", "fs.write"],
  "resource": {
    "resource_kind": "filesystem",
    "mount": "/canonical/project",
    "segments": ["src", "lib.rs"]
  },
  "authority_warnings": [],
  "deadline_at_ms": 1750000000000,
  "preparation_fingerprint": "..."
}
```

Argument values, edit bodies, commands, credentials, and tool output are not
included. The call is denied/fails closed unless the process was launched with
an explicit trusted automation policy such as `--approval allow-all`.

A run that receives `SIGINT`, `SIGTERM`, or `SIGHUP` cancels its turn, lets
the normal shutdown save the session, and ends with the `cancelled` result
and exit status 1. One fixed process-wide 10 s exit deadline starts at the first
signal, or when a headless run starts host shutdown. Host shutdown uses the
remaining time with 2 s reserved for MCP cleanup; if it times out, the terminal
result reports `exit deadline reached`. At 10 s a backstop restores the
terminal, kills remaining stdio MCP servers, reports the deadline on stderr,
and exits with status 1. A second signal exits at once with status 1 and no
result.

An interaction-required payload contains `request_id` and `question_count`
only. Prompt text, choices, staged answers, and sensitive content remain in the
protected checkpoint. A restored pending request is returned without accepting
a new prompt turn or advancing that checkpoint.

## Compatibility

Consumers must dispatch on `schema_version` and `type`, tolerate additive
fields inside a supported schema, and treat unknown status/resource/event
variants as unsupported rather than guessing. Schema-v1 fixtures remain only
as migration evidence; new integrations should implement schema 3.
