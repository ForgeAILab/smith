# Configuration reference

Smith resolves one typed run configuration before it constructs a provider,
runtime, session, journal, approval channel, or terminal surface. Unknown
fields, wrong types, conflicting values in one layer, incomplete provider/model
selection, unsupported adapter options, unsafe credentials, and missing model
limits are errors. Smith does not guess through them.

For ordered models and a first-response deadline within one profile, see
[Model fallback](guides/profiles-and-advisor.md#model-fallback).

## Discovery and precedence

`--project PATH` selects that directory as the project root. Smith resolves
symlinks and rejects a missing path or a non-directory before contacting a
provider. It never searches above an explicit root, even for `--project .`.

Without `--project`, Smith looks for the nearest `.smith/` directory, starting
in the current folder and checking the nearest Git root **before** stopping.
A `.git` directory or file marks the boundary, including a worktree or
submodule. Outside Git, the search continues to the filesystem root. If no
project `.smith/` is found, the current folder remains the workspace, not the
Git root. `~/.smith` only supplies user state.

`smith config explain workspace [--project PATH]` prints the canonical root
and the rule that selected it, even without a configured provider. The TUI
shows that root at startup. Sessions, trust decisions and `.smith/commands/`
are scoped to it. Earlier runs that selected a parent still belong to that
parent; use its path to list or resume them. Smith does not migrate data.

Values are layered in this order, from lowest to highest precedence:

1. built-in policy defaults;
2. `~/.smith/config.toml`;
3. `<project>/.smith/config.toml`;
4. `<project>/.smith/config.local.toml`;
5. the selected `[profiles.<name>]`;
6. `SMITH_*` environment variables;
7. command-line flags;
8. explicit in-session selection, such as `/model`.

Named provider, model, and profile tables are declared in files. Higher layers
select or override their active settings; they do not invent missing
declarations. `smith config show` (or `smith config explain` without a key)
lists resolved values and their sources in key order, with secrets redacted.
Use the same selection flags as for a single key, for example
`smith config show --profile work`. Inspect the winner and every overridden
source for one key with:

```sh
smith config explain model
smith config explain context.output_reserve --profile work
```

### Directories beside the configuration

Skills and file commands are read by their fixed paths rather than through
the layered settings, because a setting that relocates them would be a setting that
relocates what Smith trusts:

| Path | Holds |
| --- | --- |
| `~/.smith/skills/<name>/SKILL.md` | User skills, available in every project |
| `<project>/.smith/skills/<name>/SKILL.md` | Project skills, gated by project trust |
| `~/.smith/commands/<name>.md` | User prompt templates, available in every project |
| `<project>/.smith/commands/<name>.md` | Project prompt templates, gated by project trust |

Smith creates none of these directories. See [Skills](skills.md) and
[File commands](skills.md#file-commands) for the file formats, bounds, and
project trust decisions.

Environment names are the uppercased dotted key with `SMITH_` prepended, for
example `SMITH_CONTEXT_REASONING_RESERVE`,
`SMITH_PERSISTENCE_ENABLED`, and `SMITH_APPROVAL_MODE`. List values such as
`agent_order` are comma-separated. Structured `[[approval.auto]]` rules are
documented in TOML rather than encoded as a comma-separated tool-name list.
Environment names are matched case-insensitively; defining two case variants
for one key is an ambiguity and fails.

## Prompt-cache miss notices

Local cache-miss notices are controlled by the explainable layered Boolean
`cache.miss_notices`. It defaults to `true`: a significant miss is money
already spent, and only the local surface can report it while the user can
still act on it. The setting is presentation-only — cache state and machine
output are identical either way. Disable it in a file or for one run with the
matching environment variable:

```toml
[cache]
miss_notices = false
```

```sh
SMITH_CACHE_MISS_NOTICES=false smith -p "inspect this repository"
```

The setting changes only local human-facing presentation. It does not change
provider requests, canonical cache events, usage accounting, or retention.
Smith emits at most one notice for a completed root turn when canonical
re-billed tokens reach 20,000 or known derived extra cost reaches $0.10. Any
idle duration in that notice is factual start-to-start context; it does not
claim that a cache entry expired or became unavailable. In particular,
`after Nm idle` is correlation, not an expiry diagnosis. Smith has no generic
pre-request cache-alive probe: it classifies cache state only after the
provider returns usage/cache evidence for an attempt.

## Conversation compaction

Persisted sessions enable semantic summarization automatically. Smith summarizes
earlier work between steps and after a turn when the estimated request reaches
**200,000 tokens or 85% of the input budget**, whichever comes first. For example, a 196,000-token budget still
triggers at 166,600. `/context` and `/status` show the threshold and its source.
The hard input limit does not change.

Set `context.compaction.compact_above` to `0` to restore the old rule, or to
at least `50000` whole tokens to choose a different threshold. A profile can
override it in `[profiles.<name>.context.compaction]`. Smith waits until it
has planned two requests for the model before applying the token setting in
the main conversation, since the first estimate after a restart can be high.
The window rule still applies during that time. For a fallback during a turn,
the window rule uses the full input budget rather than 85%. Child agents use
the parent's limits without the wait. `cli/*` models manage their own context.

When the default token setting determines the threshold on the primary model,
Smith keeps up to 20,000 tokens of earlier user messages and 23,529 tokens of
recent complete exchanges, always including the last tool batch. The setting
does not affect `/compact`, the idle timer, or summaries on resume or before
a model switch. The old `min_turns` and `retain_turns` settings are ignored.
Each summary includes snapshots of up to eight working files, up to 5,000
estimated tokens each and 25,000 total. The summary model chooses them from the files the conversation
opened; if it names none in the expected form, edits come before reads. Large files show excerpts only.
While a summary is written in the middle of a job, the status line reads
"Summarizing earlier work". One line then reports the tokens before and after.
Headless runs print that line on stderr, leaving the answer on stdout.
If a model switch would overflow the new window Smith tries a summary
before structural trimming. Idle compaction defaults to enabled after one hour
without meaningful activity; `context.cache.idle_compaction = false` disables
that idle timer.

Use `/compact` during an idle turn to request compaction
immediately. The command uses the same protected summary operation and
`cache_idle_compaction` usage attribution, even when the automatic idle timer
is disabled. It does not add a conversation turn. It runs whatever the size of
the conversation or of the model's window: it keeps your recent messages (up to
20,000 tokens) and the latest exchange, and summarizes the rest. Idle
compaction still uses the full window to size recent exchanges. The timer
makes one attempt per idle interval. A completed turn opens a new interval. An
explicit `/compact` may run again in the same interval, for example after a
failed summary or after the timer already ran; with nothing new to summarize
it says so and sends no summary request. The automatic
timer itself never retries. When
compaction cannot run, the notice names the cause (a running turn, a busy
session, a pending request, or missed session events) and when to retry.
Failed summary work preserves original history and the previous committed
summary.

Text after `/compact` tells the summary model what to keep, for one attempt:
`/compact Preserve test failures and next steps`. Set defaults in configuration or save them from an idle session:

| Command | Effect |
| --- | --- |
| `/compact-settings` | Show the settings in effect |
| `/compact-settings model summary` | Use the configured `summary` profile |
| `/compact-settings model zai/glm-4.5-air` | Use an independent provider/model |
| `/compact-settings instructions Preserve decisions and test results` | Save default summary instructions |
| `/compact-settings idle 15m` | Save the current model's inactivity cutoff |
| `/compact-settings model default` | Remove the user-layer model override |
| `/compact-settings instructions default` | Remove the user-layer instruction override |
| `/compact-settings idle default` | Remove this model's user-layer cutoff |

```toml
[context.compaction]
model = "zai/glm-4.5-air"
compact_above = 200000
fallback_compact_above = 100000
instructions = "Preserve decisions, constraints, test results, and next steps."

[models."zai/glm-5.3".cache]
inactivity_limit_ms = 900000
```

Smith tries the configured writer, then a small model of the active login
(`gpt-5.6-terra` on ChatGPT), then the conversation model. Long transcripts
are summarized in parts with the previous notes. When a login is known to
be used up before a message, `fallback_compact_above` sets the token count
above which Smith first tries to summarize for the fallback. Set it to `0`
to disable this proactive step, not the new model's window limit.

Omitting `instructions` uses
Smith's built-in prompt. Setting commands validate and preflight a candidate,
then save it atomically while preserving other settings and comments. The
active session adopts the change at the idle boundary. Higher config layers
can still override a saved user default. Invalid candidates leave the config
unchanged; startup failure rolls the edit back.

Model-specific inactivity follows normal layer precedence and wins over the
shared cutoff within its layer. Durations accept `ms`, `s`, `m`, and `h`, from
1 second through 24 hours. This is Smith's idle cutoff, not a promise or
request for the provider's cache TTL. Live cache measurements describe only
the tested route, prefix, and observed quiet intervals.

## Adaptive cache lifecycle and idle compaction

Cache mechanism policy is profile-scoped. The built-in mode is `off`; Smith
still records provider cache plans and evidence, but sends no synthetic cache
request. `observe` exposes the same lifecycle without dispatch. `adaptive`
requests bounded keepalive or handoff work, but becomes effective only when the
selected model/adapter has passed the matching conformance fixture and the
trusted host was started with `--allow-synthetic-cache-spend`:

```toml
[profiles.work.context.cache]
maintenance = "adaptive"             # off | observe | adaptive
inactivity_limit_ms = 3600000
max_hold_while_child_ms = 3600000
max_maintenance_calls = 1
max_maintenance_input_tokens = 0      # use the exact plan/model input budget
max_maintenance_output_tokens = 256
maintenance_deadline_ms = 30000
keepalive_margin_ms = 120000
keepalive_jitter_percent = 10
handoff_checkpoint = true
idle_compaction = true
resume_capsule = true

[profiles.work.child_agents]
wait_default_timeout_ms = 300000
wait_max_timeout_ms = 300000
```

The authority flag is a host decision, not a TOML or environment setting. A
project can request or narrow adaptive behavior but cannot authorize provider
spend. Without the flag, `adaptive` resolves to `observe` and explain/status
output names the narrowing reason. Unsupported models, custom or unverified
endpoints, rotating credential pools, missing exact identity, exhausted
budgets, and contract violations also fail closed for maintenance while
ordinary provider turns remain available. Cost or price estimates are
presentation-only and never grant dispatch.

The numeric bounds and zero meanings are:

| Key | Default | Accepted values |
| --- | ---: | --- |
| `context.cache.inactivity_limit_ms` | `3600000` | `1000..=86400000`; zero is invalid |
| `context.cache.max_hold_while_child_ms` | `3600000` | `0..=86400000`; zero disables child holding |
| `context.cache.max_maintenance_calls` | `1` | `0..=8`; zero disables synthetic maintenance |
| `context.cache.max_maintenance_input_tokens` | `0` | zero uses the exact resolved plan/model budget; otherwise no greater than the model input limit |
| `context.cache.max_maintenance_output_tokens` | `256` | `1..=4096`, then narrowed to the model output limit |
| `context.cache.maintenance_deadline_ms` | `30000` | `1..=120000` |
| `context.cache.keepalive_margin_ms` | `120000` | `0..=inactivity_limit_ms`; zero removes the early margin |
| `context.cache.keepalive_jitter_percent` | `10` | `0..=50`; zero is deterministic |
| `child_agents.wait_default_timeout_ms` | `300000` | `0..=300000`; zero is an immediate status check |
| `child_agents.wait_max_timeout_ms` | `300000` | `1..=300000`; must be at least the default |

`agent.wait` returns immediately, arming a single-use timer for a running child.
It reports `armed`, `wake_after_ms`, `deadline` (Unix milliseconds), and `clamped`.
The default is five minutes; positive durations are clamped to the configured
maximum. Zero only checks status, including an armed timer.
Re-arming replaces it. Completion joins the running turn or starts one;
expiry starts one. The panel shows `monitor`
with the wake time. Timers never repeat, survive restart, or
extend headless process life; shutdown cancels them.

Expiry admits one `delegation.wait-timeout` turn once any running turn ends;
it carries status and activity, not partial output. Completion supersedes
pending expiry; user input takes priority.
Outcomes already read through `wait` or `result` are not delivered again.
`parked-awaiting-child` requires live child work and holds no provider stream or
tool call. Child activity does not reset parent inactivity or cache-touch clocks.

`context.idle_compaction_ms` remains a deprecated one-release alias for
`context.cache.inactivity_limit_ms`. Equal values in one layer are accepted;
different values in the same layer are ambiguous and fail preflight. Across
layers, normal precedence selects the winner and `config explain` retains the
source. Use the canonical key for new configuration.

At the inactivity limit Smith persists exact state and may attempt semantic
compaction once for that real-turn interval. This is ordinary summary work,
not a cache keepalive, and it has its own `cache_idle_compaction` usage
purpose. Failure keeps the original canonical history and is not retried.
Keepalive and same-model handoff use `cache_keepalive` and
`cache_handoff_checkpoint`; all provider-reported usage counts toward provider
and session limits while remaining separate from user, parent, and child turn
usage.

Status and machine output retain a bounded per-attempt projection for this
work: typed purpose, provider and model, optional exact cache identity,
disjoint usage counters with provider-reported provenance, cost with explicit
provenance, latency, and bounded completion status. A missing provider bill is
reported as unknown rather than derived from an unrelated price table; exact
same-model presentation may calculate cost only when compatible catalog rates
are available.

Cache status separates structural eligibility from provider evidence:
`eligible` does not mean warm, an explicit zero read can prove a miss, omitted
evidence remains unknown, and elapsed time never proves expiry. A provider's
typed expiry/resource evidence can suspend work; Smith does not infer it from
an idle duration. Identity changes retire the old lease instead of transferring
warmth.

When enabled, the versioned resume capsule is stored inside the existing
canonical snapshot and protected checkpoint rather than a sidecar database.
The highest compatible committed watermark wins, with protected exact state
ahead of a same-boundary projection. Generated summary text cannot override
exact state or schedule work. After a process restart live child work is
reconciled as interrupted, provider warmth is unknown, and Smith sends no
prewarm request; the next real continuation creates cache naturally. Human and
machine projections contain only bounded, redaction-safe capsule metadata, not
summary text, prompts, credentials, private instructions, or cache contents.

Interactive `/status` renders one canonical `cache:` block containing the
latest completed root-turn state, `CH`, expected/observed/missed tokens,
confidence, cumulative miss count, re-billed tokens, and known derived extra
cost. Its separate `cache read (session)` line is retained as the cumulative
raw provider-read total for compatibility; it is not the latest-turn `CH`.
The footer shows `CH –` before a root turn completes. After completion it
shows the reported percentage (including `CH 0%`) or `CH ?` when the percentage
cannot be determined. When space allows, `?` explains whether cache reads or
prompt-input totals were not reported. Narrow terminals may omit these
secondary footer fields to preserve actionable keys.

Agent-profile selection follows the same provenance rules. One named profile
can configure the main agent, an explicit direct child, or both:

```toml
default_profile = "work"
profile_order = ["work", "plan", "review"]

[profiles.work]
provider = "remote"
model = "vendor/model-id"
description = "implementation with bounded mutation"
posture = "build"
use = ["main"]
delegation = false
instructions = "Implement, verify, and report concrete evidence."

[profiles.plan]
extends = "work"
posture = "plan"
use = ["main", "child"]
description = "inspect and propose without mutation"
instructions = "Produce an implementation-ready plan without editing."

[profiles.review]
extends = "work"
posture = "review"
use = ["main", "child"]
description = "read-only independent review"
instructions = "Report prioritized evidence-backed findings."
```

`use` accepts `"main"` and `"child"`, and defaults to `["main"]` when omitted. `extends` names one parent; the child replaces inherited fields
rather than concatenating instructions. Smith rejects missing parents, cycles,
inheritance deeper than 16 profiles, invalid
placements, and entries without main placement in `profile_order` before
credential or provider construction. Instructions are nonempty UTF-8 text
bounded to 32 KiB and become an additive developer-instruction fragment after Smith's stable
host policy. Profile text and settings cannot grant a tool, credential, trust,
approval, permission, or larger workspace.

`delegation` defaults to `true` and is inherited like the other profile fields.
Setting it to `false` on a main profile removes both the model-facing `agent`
tool and its delegation instructions. Child surfaces never delegate, even when
their effective profile has `delegation = true`.

`advisor` picks the stronger model the main agent can consult, the same way
a profile or a model is picked elsewhere: `advisor = "<profile>"` names any
configured profile, and `advisor = "<provider>/<model>"` names a model of a
declared provider, as `/model` does. Profile names never contain `/`, so the
first `/` separates the provider from a model id that may itself contain `/`.

A profile advisor uses that profile's provider, model, reasoning, limits, and
instructions; its `use` placements do not matter. A model advisor uses only
the top-level settings and the `[models."<provider>/<model>"]` entry; no
profile's settings or instructions apply to it, including the main profile's.

The top-level `advisor` key is the default for every main-enabled profile. A
profile's own `advisor` key, inherited through `extends`, overrides that
default; `advisor = false` disables it. Top-level `advisor = false` disables
the default, while a profile can still select its own advisor. File layers
use the usual user, project, then project-local precedence; a profile's own
value beats its parent's value, and the effective profile value beats the
top-level default. With no applicable key, the advisor is off.
`smith config explain advisor` reports the winner and every overridden
source, including an explicit `false`.

Smith rejects an unknown profile, an undeclared provider, or a malformed value
before credential or provider construction. Nothing advises itself: a
top-level default naming the active profile is skipped for it, an own or
inherited profile-level self-reference is an error naming the key, and a model
advisor naming the session's own provider and model is skipped. A profile may
select a different advisor for its own main use; that selection is ignored
while it serves as an advisor, because advisor requests carry no tools.

For example, make `sol` the advisor for `code` (using an already declared
`remote` provider); when `sol` runs as main, it has no advisor:

```toml
default_profile = "code"
advisor = "sol"                        # or "remote/vendor/stronger-model"

[profiles.code]
provider = "remote"
model = "vendor/working-model"

[profiles.sol]
provider = "remote"
model = "vendor/stronger-model"
```

The advisor receives the conversation, including tool output and file
contents shown by tools. It may use a different provider from the main
profile, so that conversation is disclosed to the advisor's provider.

When `profile_order` is omitted, Smith derives a deterministic cycle from all
real main-enabled profiles and excludes legacy adapters and profiles without
main placement. Guided setup writes an explicit three-profile order: the selected
build profile plus inherited `-plan` and `-review` variants. Legacy entries
shown by `/profile` route through the deprecated mode override and never become
an invalid `--profile` selection.

For one transition release, `[agent_modes.<name>]` is adapted as a deprecated
main-only profile and `[child_agents.<name>]` as a deprecated child-only
profile. Inventory labels these entries `legacy` with their source; migrate
them to `[profiles.<name>]` with an explicit `posture` and `use`. A legacy and
new declaration claiming the same name is an error—Smith never picks one by
map or file order. Existing `[profiles]` without the new fields remain
main-only build profiles.

## Local video

Mention a video or attach `@clip.mp4` to name it without sending the file.
`video_view` uses `ffmpeg` and `ffprobe` from PATH (install FFmpeg with
`brew install ffmpeg` or `apt install ffmpeg`). It works in plan mode and
read-only children, with the same path approvals as `read`.

- `{"path":"clip.mp4"}` gives duration, display dimensions, whether there is
  a sound track, and an overview of 12 frames. Sound is not sent.
- `{"path":"clip.mp4","start":5,"end":25,"audio":true}` sends the pictures
  and one mono 16 kHz PCM16 WAV to an audio-capable model (GPT-6.3 Astra
  on ChatGPT). Longer requests give the first 60 seconds of sound and the
  next start time. Without a track or a capable model, you still get pictures.
- `{"path":"clip.mp4","fps":1,"size":160}` surveys a 16:9 clip at one frame
  per second. One minute fits on two sheets and three minutes on four.
- `{"path":"clip.mp4","start":5,"end":7,"fps":10,"size":480}` takes a
  closer look from 5 seconds up to, but not including, 7. Without `fps`,
  the overview spans the requested range. `size` is the longer side of
  one frame in pixels (default 320, range 1–2048).

Start with the overview, then inspect short ranges around the listed changes
or the event you care about. `Sudden changes (s)` lists likely cuts, new
captions, flashes or color changes at their absolute times. It scans every
frame in the requested range, even between samples or beyond the sheet limit.
These are leads, not a complete event list: gradual or very small changes may
not stand out from nearby motion. If none stand out, there is no change line.
Smith lists the strongest 40 in time order and notes any omissions. If the
scan hits its 15-second or 65,536-frame limit, use the reported time to
continue the scan.

The text lists actual timestamps in reading order, left to right then down.
At the default `size` or larger, each sheet holds up to 12 frames. Smaller
frames fit up to 48 per sheet within a 1536-pixel long edge, including in
an overview. Short clips and provider limits can reduce these counts. A
call returns at most four sheets (192 frames). Use the reported `start` to
continue if the result stops early. For a timeout, ask for a shorter range.

## Vision model for text-only agents

A vision model answers questions about images for a text-only main model.
It takes the same values as `advisor`: a profile name,
`"<provider>/<model>"`, or `false`. A profile selection uses that profile's
settings; a model reference uses top-level settings and its model entry.
Top-level `vision` supplies the default for main-enabled profiles; a profile's
own value, inherited through `extends`, wins, and `vision = false` disables it.

```toml
vision = "google/gemini-3-flash"

[profiles.code]
provider = "remote"
model = "vendor/working-model"

[profiles.private]
extends = "code"
vision = false
```

The selected model must accept image input from catalog metadata or an
explicit `input_modalities` override. Smith rejects an unusable selection at
load time before credential lookup, even when the main model already accepts
images. Unknown profiles, undeclared providers, and explicit profile
self-references are errors, as for `advisor`; a top-level default naming the
active profile is skipped. `smith config explain vision` reports the winner
and every overridden source. With no selection it prints `vision = unset`, or
`vision = disabled by <source>` after an explicit `false`.

Leaving `vision` unset is not the same as turning it off. With a text-only
main model and no selection, `/modules` shows a setup hint naming the profiles
whose model accepts images. The agent also gets a short note telling it to
mention the gap when a request needs an image, and to point at
`smith.guide.vision`. `vision = false` removes both.

When the main model is text-only, the `vision` module offers `view_image` to
ask about one image and return a text answer. A main model that accepts images
leaves that module inactive. Image bytes are sent to the selected vision
provider, subject to approval.

`[models."<provider>/<model>"] input_modalities` overrides the catalog's
accepted input modalities independently of model limits. The accepted names
are `text`, `image`, `audio`, `video`, and `document`:

```toml
[models."local/qwen-vl"]
input_modalities = ["text", "image"]
```

With no input-modality metadata, Smith treats the model as text-only and
keeps the metadata state unknown. An explicit list without `image`, including
an empty list, excludes images. Command-JSONL providers always remain
text-only, regardless of an override. `smith config explain input_modalities`
reports the active model's winning source; the full
`models."local/qwen-vl".input_modalities` key can also be explained.

## Project instructions and context identity

After configuration resolves the canonical project root, a standard TUI or
headless host examines exactly `<project>/AGENTS.md`. It does not search parent
directories, nested directories, or override filenames in this release. An
absent file contributes nothing. A present file must resolve to a regular UTF-8
file no larger than 32 KiB inside the canonical project root; a symlink such as
`AGENTS.md -> CLAUDE.md` is followed, one leaving the project is not. Otherwise
startup fails before provider construction, session state, or terminal entry
instead of silently skipping or truncating it.

Smith reads the file once per constructed runtime. The immutable snapshot is
activated as its own required developer-instruction fragment and inherited by
direct children; children and later turns do not reread the workspace. Editing
the file therefore does not mutate an active context. A user can explicitly
ask the agent to read it again through the ordinary workspace tool path, while
a newly constructed runtime captures the new body automatically.

The fragment records `AGENTS.md` plus a content-derived revision separately
from Smith's built-in prompt revisions, optional retrieval context, and
canonical conversation history. A changed snapshot creates a different exact
prompt/cache-plan identity, while unchanged Smith policy fragments keep their
own revisions. Repository instructions are sent to the selected provider and
may guide work, but cannot grant a tool, permission, approval, credential,
executable trust, or wider workspace. A direct embedder's complete
`system_prompt` override remains a complete replacement and receives no
implicit project-instruction fragment.

## Complete example

```toml
default_profile = "work"
profile_order = ["work", "review"]

[profiles.work]
provider = "remote"
model = "vendor/model-id"
description = "implementation profile"
posture = "build"
use = ["main", "child"]
instructions = "Implement the requested change and verify it."
max_output_tokens = 4096

[profiles.review]
extends = "work"
description = "read-only independent review"
posture = "review"
use = ["main", "child"]
instructions = "Report prioritized findings with concrete evidence."

[profiles.work.reasoning]
enabled = true
effort = "high"

[profiles.work.context]
tool_output_inline_bytes = 8192
inline_images = 20
output_reserve = 4096
reasoning_reserve = 0
max_estimated_slack = 256
compaction_low_watermark_percent = 60

[profiles.work.context.compaction]
compact_above = 200000

[profiles.work.context.cache]
maintenance = "observe"
inactivity_limit_ms = 3600000
max_hold_while_child_ms = 3600000
max_maintenance_calls = 1
max_maintenance_input_tokens = 0
max_maintenance_output_tokens = 256
maintenance_deadline_ms = 30000
keepalive_margin_ms = 120000
keepalive_jitter_percent = 10
handoff_checkpoint = true
idle_compaction = true
resume_capsule = true

[profiles.work.child_agents]
wait_default_timeout_ms = 300000
wait_max_timeout_ms = 300000

[profiles.work.limits]
max_retries = 5
offline_wait_ms = 1800000
max_tool_steps = 0
turn_time_limit_ms = 0
tool_output_limit_bytes = 65536

[profiles.work.approval]
mode = "ask"

[profiles.work.background]
exit_policy = "error"
max_children = 4
max_monitors = 8

[providers.remote]
kind = "openai-compatible"
base_url = "https://provider.example/v1"
credential = "env:PROVIDER_API_KEY"

[providers.remote.response]
reasoning_only = "reasoning"

[providers.remote.headers]
x-client-name = "smith"

[models."remote/vendor/model-id"]
max_output_tokens = 4096
default_context_window = "128k"

[models."remote/vendor/model-id".context_windows."32k"]
context_tokens = 32768

[models."remote/vendor/model-id".context_windows."128k"]
context_tokens = 128000
# max_input_tokens is optional; when omitted Smith derives it as
# context_tokens minus the model's resolved output ceiling.

[models."remote/vendor/model-id".reasoning]
toggle = true
mandatory = false
efforts = ["none", "low", "medium", "high"]
default_enabled = true
default_effort = "medium"
dialect = "openai-effort"

[persistence]
enabled = true
sessions_dir = "/absolute/user-owned/state/sessions"
journal_events = true
checkpoint_key_credential = "env:SMITH_CHECKPOINT_SECRET"
```

Policy tables may be top-level or profile-scoped as shown. Providers and models
are shared declarations and cannot be nested under a profile. Every TOML
structure rejects unknown fields.

## Providers, credentials, and models

`providers.<name>.kind` selects the wire protocol:

| kind | protocol | `base_url` |
| --- | --- | --- |
| `openai-compatible` | OpenAI Chat Completions | required |
| `openai-responses` | OpenAI Responses, stateless | required |
| `anthropic-messages` | Anthropic Messages | optional, defaults to the public endpoint |
| `chatgpt-responses` | ChatGPT Codex Responses | optional, defaults to the ChatGPT endpoint |
| `xai-responses` | Responses, authenticated by a stored xAI login | required |
| `gemini-interactions` | Google Gemini Interactions, stateless | fixed native endpoint; not configurable |
| `command-jsonl` | Smith command-provider protocol revision 1 | not used |
| `fake` | deterministic local development | not used |

### Installed coding agents

Smith exposes installed coding-agent CLIs in the model picker without a
`[models]` declaration. The current Codex choices include
`cli/codex/gpt-6.3-astra`, `cli/codex/gpt-6.2-astra`, `cli/codex/gpt-6.2-sol`,
`cli/codex/gpt-6-astra`, `cli/codex/gpt-6.1-sol`, `cli/codex/gpt-6.1-terra`,
`cli/codex/gpt-6-sol`, and `cli/codex/gpt-6-luna`. Claude Code is intentionally exposed through its
rolling aliases—`cli/claude-code/opus`, `sonnet`, `fable`, and `haiku`—so an
updated Claude executable resolves the alias to the current Claude release
without requiring a new Smith release for every dated model.

An installed agent runs its own tools without asking by default, and can
also use Smith's own capabilities, such as child agents and the advisor; see
[Smith's tools on installed coding agents](#smiths-tools-on-installed-coding-agents).

### Local command model providers

`command-jsonl` makes a trusted local bridge available through the same model
provider boundary as the native HTTP adapters. It is not an arbitrary stdout
mode: the executable must implement `smith-command-provider` schema revision
1. Smith still owns canonical history, context planning, built-in and MCP tool
execution, approvals, retries, cancellation, usage, journals, persistence, and
both TUI/headless presentation.

Declare the process only in owner-controlled `~/.smith/config.toml`:

```toml
[providers.local-bridge]
kind = "command-jsonl"

[providers.local-bridge.command]
executable = "/Users/me/bin/model-bridge"
args = ["serve-smith"]
cwd = "workspace"

[providers.local-bridge.command.env]
BRIDGE_HOME = "/Users/me/.model-bridge"
BRIDGE_TOKEN = "env:MODEL_BRIDGE_TOKEN"

[models."local-bridge/local-model"]
context_tokens = 32768
max_input_tokens = 28672
max_output_tokens = 4096
```

`executable` is required, absolute, canonicalizable, a regular executable
file, and invoked directly without a shell or `PATH` lookup. `args` are fixed,
bounded, non-secret argv. `cwd` is the exact token `workspace` (also the
default when omitted) or an absolute existing directory. The child inherits no
ambient environment. Every variable must be listed in `command.env`; a value
is either a credential reference using the normal schemes below or a literal
held and displayed as a secret. A user config containing a literal environment
value must be a regular owner-only mode-`0600` file.

Project and project-local configuration may select `local-bridge/local-model`
through a profile, including declaring model limits, but cannot declare or
override `kind = "command-jsonl"`, `command.executable`, fixed arguments, cwd,
or environment. HTTP-only provider settings (`base_url`, top-level
credentials, pools/rotation, headers, and response normalization) are invalid
for this kind. Conversely, a native provider cannot carry a `command` table.

Smith first runs one bounded compatibility process with fixed arguments
`--smith-provider-probe <model>`. It must exit successfully after writing one
strict JSON object:

```json
{"protocol":"smith-command-provider","schema_version":1,"model":"local-model","implementation":"example-bridge","implementation_version":"1.2.3"}
```

Each visible provider attempt then starts a fresh process with
`--smith-provider-attempt`, writes one newline-terminated request envelope on
stdin, and decodes newline-delimited frames from stdout. The request is a
Smith-owned projection rather than a serialized internal runtime type:

```json
{"protocol":"smith-command-provider","schema_version":1,"attempt_id":"attempt-1","purpose":"ordinary","request":{"model":"local-model","messages":[{"role":"user","content":[{"type":"text","text":"hello"}]}],"tools":[{"name":"mcp__docs__lookup","description":"Look up docs","input_schema":{"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}}],"tool_choice":{"type":"auto"},"sampling":{"temperature":0.2,"top_p":0.9},"max_output_tokens":4096,"stop":["DONE"]}}
```

Message roles are `system`, `user`, `assistant`, or `tool`. Content parts are
`text`; assistant `tool_call` with `id`, `name`, and object `arguments`; or
tool `tool_result` with `call_id`, `name`, text-only `content`, and `is_error`.
Tool choice is `auto`, `none`, `required`, or `named` with a `name`. Omitted
optional sampling, output-token, and stop fields mean Smith did not request
them; bridges must not invent hidden defaults that change the declared model
contract.

Every stdout frame repeats `protocol` and `schema_version` and has one of these
exact shapes:

```json
{"protocol":"smith-command-provider","schema_version":1,"type":"text_delta","text":"hello"}
{"protocol":"smith-command-provider","schema_version":1,"type":"tool_call_delta","index":0,"id":"call-1","name":"mcp__docs__lookup","arguments_fragment":"{\"query\":\"smith\"}"}
{"protocol":"smith-command-provider","schema_version":1,"type":"usage","input_tokens":12,"output_tokens":4}
{"protocol":"smith-command-provider","schema_version":1,"type":"finish","reason":"stop"}
{"protocol":"smith-command-provider","schema_version":1,"type":"error","kind":"server","message":"classified safe detail","retryable":true}
```

Revision 1 is text-only streaming with tool calling and mandatory usage. It
does not support reasoning, images, structured output, provider cache
control/evidence, server-side continuation, or vendor extensions. Tool schemas
in the request include the same frozen built-ins and connected MCP tools a
native provider sees. A tool-call frame only asks Smith to run a tool; the
bridge cannot approve, execute, or inject the result. Runtime validates and
executes it through the existing authority path, and a later fresh process
receives the canonical result.

Frames and aggregate stdin/stdout/stderr are bounded. Missing usage, malformed
or unknown frames, protocol drift, malformed tool fragments, duplicate or
post-terminal data, unsuccessful exit, timeout, cancellation, and dropped
streams fail the visible attempt. Raw stderr is drained and discarded. Prompt,
history, tool results, and other request content remain on stdin rather than
argv.

The executable is trusted code with the OS authority of the Smith process and
receives model-visible session data. Environment clearing and Smith tool
approval do not sandbox the executable itself. Review it and its updates as
carefully as any local program receiving private source and prompts.

Codex app-server and similar coding CLIs are deliberately not compatible with
this provider kind: they own agent threads, hidden conversation state, tool/MCP
execution, approvals, retries, or persistence. Integrating one requires a
separately specified external-agent backend, not a shim that presents its agent
events as a stateless model turn.

`openai-responses` is generic over the Responses protocol rather than tied to
one vendor, so the endpoint decides which deployment is being talked to. xAI's
Grok is the first fixture-verified one, and `smith setup` offers it as
**Connect xAI Grok**.

Which kind to write depends on how you sign in, because the two differ in what
the credential *is*. `openai-responses` sends its credential verbatim as the
bearer, which is what an API key is. A browser login is not a bearer but a
bundle — access token, refresh token, and an expiry a few hours out — so it
needs `xai-responses`, which unwraps the bundle and renews it before expiry.
Pointing `openai-responses` at a stored login puts the whole JSON bundle in the
`Authorization` header, and xAI answers `incorrect API key provided`; Smith
refuses that combination at startup and names the fix.

`/connect xai` performs the browser login and writes:

```toml
[providers.xai]
kind = "xai-responses"
base_url = "https://api.x.ai/v1"
credential = "authfile:xai"
```

An API key from console.x.ai — what `smith setup` collects — uses the generic
kind instead. So does reading the session the separate `grok` CLI already
manages, because the JSON pointer extracts the token rather than the bundle:

```toml
[profiles.grok]
provider = "xai"
model = "grok-4.5"

[providers.xai]
kind = "openai-responses"
base_url = "https://api.x.ai/v1"
# An xAI API key from console.x.ai, or the token field of the `grok` CLI's own
# session file — see the credential list below.
credential = "session-json:~/.grok/auth.json#/access_token"

```

No `[models]` block is needed here: Smith's embedded Models.dev catalog
supplies xAI's limits, and the same is true for OpenAI, OpenRouter, and the
Z.AI Coding Plan at their exact published endpoints. Declare `[models]` only
for a model the catalog does not carry, or to override what it says.

Custom endpoint metadata and daily refresh are described under
[Model discovery and daily synchronization](#model-discovery-and-daily-synchronization).

A catalog entry is bound to an exact adapter kind *and* endpoint pair. A
provider you happen to name `xai` pointing somewhere else inherits nothing,
because a catalog describes a model as one deployment serves it. Extra headers are sent unchanged, but authorization
header names such as `Authorization`, `X-API-Key`, and `Api-Key` are refused;
credentials belong in the credential broker.

Choose exactly one credential source:

- `credential = "session-json:<path>#/<field>"` reads one field out of a JSON
  credential file another tool owns, such as the browser-login session the
  `grok` CLI writes to `~/.grok/auth.json`. Smith reads it and never writes
  it: the owning tool refreshes on its own schedule and a second writer would
  race it. The file is re-read on each resolution, so a refreshed token is
  picked up without restarting Smith.
- `credential = "keychain:service/account"` uses the operating-system
  credential service;
- `credential = "env:VARIABLE"` reads a process environment variable;
- `credential = "file:..."` is reserved for an externally unlocked encrypted
  backend and is not treated as plaintext;
- `api_key = "..."` is accepted only in an owner-only, regular, non-symlinked
  user config and is mutually exclusive with `credential`.

Project and project-local files cannot contain `api_key`. Setup masks secret
input and reviews only `[redacted]` before an owner-only atomic write.

Checkpoint protection has explicit, mutually exclusive sources:

- the default OS credential service;
- `SMITH_CHECKPOINT_KEY`, containing exactly 64 hexadecimal characters;
- owner-only `[persistence].checkpoint_key`, containing the same encoding; or
- `[persistence].checkpoint_key_credential = "env:VARIABLE"`, which resolves
  that variable without opening a credential service.

Checkpoint-key settings are forbidden in project configuration. All
explanation/debug surfaces show only `[redacted]` and source provenance. Run
`smith setup checkpoint-key` to choose `Store in config (no future prompts)`,
an environment reference, or OS protected storage. Inline/environment
selection never initializes Keychain or Secret Service. If protected
checkpoints already exist under the selected session root, changing sources
refuses before modifying config; retire or resume that state deliberately
before choosing another key.

## Smith's tools on installed coding agents

By default an installed agent runs its own tools without asking.
That covers reads, edits, shell commands, and web fetch and search. Nothing can
answer a prompt in a non-interactive run, so Claude Code is started with
`--permission-mode bypassPermissions` and Codex with
`--dangerously-bypass-approvals-and-sandbox`. Smith does not approve or record
those calls. To withhold them, set this in
`~/.smith/config.toml`:

```toml
[harness.claude-code]   # or [harness.codex]
allow_own_tools = false
```

With it off, Claude Code runs only what it allows without asking (reads), and
Codex runs with `--sandbox read-only`. A profile with a `plan` or `review`
posture, and a child agent spawned without write tools, always run the CLI
this way. For Claude Code, owner `args` come after Smith's flags, so they can
narrow the default instead: `args = ["--permission-mode", "acceptEdits"]`, or
`args = ["--disallowedTools", "WebFetch"]`. Only the owner's configuration may
set `allow_own_tools`, `args`, `executable`, or `env`.

Smith offers an installed agent what it does not have:
the `agent` tool for child agents, the advisor, tools of the MCP servers
Smith declares, plugin and module tools, skills, and, in an interactive
session, the questionnaire. For
each turn Smith serves these to the CLI as one MCP server named `smith` on a
private Unix socket and declares that server in the CLI's arguments; the
socket exists only while the turn runs. Nothing is added to the CLI's own
configuration, and the CLI's own MCP servers are left alone.

A tool the CLI calls this way is a Smith tool call. It passes the same
approval policy, appears as an ordinary tool row, and is saved in the
session; the CLI's own tools remain labelled as run by the CLI. What is
offered follows the profile exactly as it does for a provider model:
`delegation`, the advisor, posture, the child rules, and
`capabilities.allow` / `capabilities.deny`. Smith's core coding tools
(`read`, `list`, `search`, `edit`, `shell`, `task_output`, `task_stop`), the
todo tool, and the goal tools are never offered; the CLI has its own.

There is no separate switch. To run an installed agent without Smith's
tools, deny them on its profile:

```toml
[profiles.plain-claude]
model = "cli/claude-code/sonnet"

[profiles.plain-claude.capabilities]
deny = ["tool:*", "skill:*"]
```

With nothing left to offer, Smith starts no socket and invokes the CLI
exactly as it did before this feature existed.

Three things differ from a provider model and are worth knowing:

- **Guidance is fixed per Claude Code conversation.** Smith tells the CLI
  how to use its tools through the MCP server's instructions. Claude Code
  records its instructions when a conversation starts, so if the offered
  tools change later in the same conversation the tool list is still exact
  but the guidance text is the one first delivered.
- **Codex requires the bridge.** Smith marks its server required for Codex,
  because Codex would otherwise start a turn without a server that is still
  starting. If the bridge cannot start, the Codex turn fails and says so.
  Claude Code runs the turn without Smith's tools and Smith reports that it
  never connected.
- **A finished turn stops the CLI at once.** Smith stops the CLI and
  everything it started as soon as the turn has its result, and on
  interrupt. Hooks the CLI would run after its final message do not run.
  The CLI also stops if Smith itself exits for any reason, including
  being killed: Smith starts it under a small supervisor that ends the
  CLI's whole process group when Smith goes away. A headless run that
  receives Ctrl-C, `SIGTERM`, or `SIGHUP` cancels its turn and reports
  the `cancelled` result.

## Image generation

The built-in `generate_image` tool is available on the ChatGPT provider or when
an OpenAI-compatible/Responses provider uses the exact OpenAI Platform endpoint
`https://api.openai.com/v1`. It is not enabled for other OpenAI-compatible
services. Availability also requires built-in tools, an enabled setting, and a
writable posture; the tool is omitted in `plan` posture. Provider-side account
eligibility is determined by the Images API response.

Configure it with the layered `[tools.image_generation]` section:

```toml
[tools.image_generation]
enabled = true
model = "gpt-image-2"
quality = "auto"
size = "auto"
```

The default is enabled when a supported provider is active and disabled for
other providers. `config explain tools.image_generation.enabled` (or one of the
other three keys) shows the winning source and any overridden values. The tool
accepts a prompt and either up to five `reference_paths` inside the project or
Smith's generated-image directory, or `recent_images = 1..=5` to edit images
from the current session's conversation. Child agent runs do not register this
tool in v1.

Generated PNGs are saved privately at
`~/.smith/generated_images/<session>/<call>.png` (0600 files on Unix). The tool
returns the image and a text hint with its path and dimensions. Calls use the
active provider credential, including the current credential-pool member, and
pass through the network approval policy. Ineligible accounts receive the
provider's Images API error.

## Runtime connections

`/connect [PROVIDER]` and `/disconnect [PROVIDER]` are idle-only local TUI
actions. They preserve the current Smith session and apply changes only after
the direct runtime has shut down at its safe boundary. Reconnecting a declared
provider changes only `providers.<name>.credential` or its user-only
`api_key`; endpoint, model, limits, profiles, and defaults are not rewritten.
Disconnect removes only those authentication leaves and rolls the config back
if protected-credential cleanup fails.

`openrouter` is a reviewed built-in connection descriptor with fixed provider
identity, `openai-compatible` adapter, and
`https://openrouter.ai/api/v1`. A fresh connection selects exact model limits
from Smith's embedded/last-good OpenRouter catalog without network or provider
I/O during the credential ceremony. Custom endpoints remain a `smith setup
add-provider` operation.

Google AI Studio is a native, stateless Gemini connection. Create an API key in
[Google AI Studio](https://ai.google.dev/gemini-api/docs/api-key), then run
`/connect google` or use this minimal user configuration:

```toml
default_profile = "gemini"

[profiles.gemini]
provider = "google"
model = "gemini-3.6-flash"

[providers.google]
kind = "gemini-interactions"
credential = "env:GEMINI_API_KEY"
```

Smith owns the fixed Google Generative Language endpoint for this adapter and
rejects `base_url`, custom headers, hosted-tool settings, and guessed model
limits. Model capabilities and limits come from the same embedded/last-good
Models.dev snapshot used by `/model` and setup; no `[models]` entry is needed
for catalog-backed Gemini models. The provider sends native Gemini
`thinking_level` values when the selected catalog model advertises them.

The Claude API is a native catalog-backed connection. Create an API key in the
[Claude Console](https://platform.claude.com/settings/keys), then run
`/connect anthropic` or use this minimal user configuration:

```toml
default_profile = "claude"

[profiles.claude]
provider = "anthropic"
model = "claude-opus-5-5"

[providers.anthropic]
kind = "anthropic-messages"
base_url = "https://api.anthropic.com/v1"
credential = "env:ANTHROPIC_API_KEY"
```

At exactly this endpoint (or with `base_url` omitted, which resolves to it),
model limits, modalities, prices, and effort ladders come from the Models.dev
`anthropic` catalog, so no `[models]` entry is needed. Thinking is mandatory:
Smith sends adaptive thinking on every request, at the selected effort or
`high` when none is selected, and `/think off` is rejected. Smith also sets
`thinking.block_binding.prefix_mismatch_behavior = "drop_block"` with the
`thinking-binding-controls-2026-08-01` beta. Current Claude models reject a
replayed thinking block once the earlier history changes, and compaction and
summary calls change it, so mismatched blocks are dropped instead of failing
the request. Summary and other one-shot calls on this provider run at the
lowest advertised effort. Models whose catalog entry advertises no effort
ladder (Claude Haiku 4.5) run without thinking controls.

An Anthropic Messages-compatible gateway must declare native adaptive-effort
support explicitly on the exact provider/model binding. For example, this is
the complete dddai Fable 5.1 declaration (keep the credential in an environment
or another supported secret store):

```toml
[providers.dddai]
kind = "anthropic-messages"
base_url = "https://api.dddai.dev/v1"
credential = "env:DDDAI_API_KEY"

[models."dddai/claude-fable-5-1"]
context_tokens = 1000000
max_input_tokens = 1000000
max_output_tokens = 32768

[models."dddai/claude-fable-5-1".reasoning]
mandatory = true
efforts = ["low", "medium", "high", "xhigh", "max"]
default_enabled = true
default_effort = "high"
dialect = "anthropic-effort"
```

This trusted metadata enables the local `/effort` ladder while keeping
`/think off` unavailable. It does not infer controls from a `claude-*` or
`fable-*` model name, probe the route, or guarantee that the upstream route is
healthy; a 503 remains an ordinary provider failure under the existing retry
policy.

ChatGPT is a fixed experimental direct provider. The first `/connect chatgpt` writes
the trusted declaration below and stores the renewable bundle in the
`chatgpt` entry of the fixed plaintext `~/.smith/auth.json` file:

```toml
[providers.chatgpt]
kind = "chatgpt-responses"
base_url = "https://chatgpt.com/backend-api/codex"
credential = "authfile:chatgpt"

[models."chatgpt/gpt-5.6-terra".reasoning]
mandatory = true
efforts = ["low", "medium", "high", "xhigh", "max", "ultra"]
default_enabled = true
default_effort = "medium"
dialect = "openai-effort"
```

The endpoint, auth file, OAuth issuer/client/scopes, callback ports,
and account header are product constants; project layers cannot redirect them.
Smith creates `~/.smith` as mode `0700` and `auth.json` as a regular mode `0600`
file, uses a cross-process lock and atomic replacement, and refuses symlink,
non-regular, malformed, or oversized storage. This avoids Keychain/Secret
Service prompts but is not encryption at rest: same-user processes and backups
can read or retain the tokens.

Legacy `keychain:smith/chatgpt` entries are not read, migrated, or deleted.
Reconnect from a session running another configured provider to create the new
auth-file entry, then remove the legacy item manually if desired.
Trusted metadata supplies a 272,000-token context window and Smith enforces a
conservative 16,384-token output cap. The underlying subscription-token API is
not a supported public OpenAI Platform contract. No Codex installation or auth
cache is used.

The GPT-5.6 family (`gpt-5.6-sol`, `gpt-5.6-terra`, and `gpt-5.6-luna`) and
the GPT-6 family (`gpt-6.3-astra`, `gpt-6.2-astra`, `gpt-6.2-sol`,
`gpt-6-astra`, `gpt-6.1-sol`, `gpt-6.1-terra`, `gpt-6-sol`, and `gpt-6-luna`)
on ChatGPT offer the default `272k` window and an `872k` option. Usage beyond 272k counts
about twice as much, so the extended window can cost more. On the exact OpenAI
Platform endpoint, those model IDs offer `1m` (1,050,000 tokens) by default
and `272k`; input beyond 272k is billed at the premium tier.

### Choose a ChatGPT login

`smith setup account` lists login ids in order, marks the one in use and shows
any swap expiry, reserve, masked email, plan and usage windows. The list can
request usage for an unexpired login but never refreshes or writes credentials.
`/account` is the in-chat picker. The footer names the current login.

```sh
smith setup account add backup       # opens login, stores authfile:backup
smith setup account rename chatgpt main
smith setup account reserve main 10
smith setup account use backup       # same persistent choice as /account backup
smith --account backup -p 'Review the changes'
```

Adding a login never overwrites an existing entry in `~/.smith/auth.json`.
Use `/connect chatgpt` to replace a chosen login or add a new one by name.
Replacing one leaves its alias, reserve and the other logins intact.

You can also name existing logins in `~/.smith/config.toml`. Keep your other
provider settings, replacing **only** `credential` or `credentials`:

```toml
[providers.chatgpt]
kind = "chatgpt-responses"
base_url = "https://chatgpt.com/backend-api/codex"
rotate = "auto"

[providers.chatgpt.accounts.main]
credential = "authfile:chatgpt"
reserve_percent = 10

[providers.chatgpt.accounts.backup]
credential = "authfile:chatgpt-2"

[profiles.review]
provider = "chatgpt"
model = "gpt-5.6-terra"
account = "backup"
```

The first account is the default. The table names are aliases; renaming one
does not move the login. `credentials = ["authfile:chatgpt", "authfile:chatgpt-2"]`
still works, with ids `chatgpt` and `chatgpt-2`. For an existing account you
can always use its one-based position or full reference instead of its id.
A run flag overrides a profile, which overrides the saved choice. Both the
flag and profile pin the login (no rotation, ignore the reserve) without
changing that choice. Children and one-shot calls on this provider inherit
the selection unless their profile pins a different login.

By default, before output starts, Smith retries a quota or login rejection on the next
available login for **the same model** before trying a model fallback. It
announces each switch in chat or on stderr. A switch can cost a cold prompt
cache. A rejected login is skipped for the turn. A quota switch is shared
until the main login resets. New
sessions then start on the main login; warm sessions wait for a cold turn or
exhaustion. `rotate = "ask"` requires confirmation (unattended runs stop),
and `rotate = "off"` disables rotation. `rotate_at_percent` is an optional
early **prompt**: declining it allows work to continue on the current login.

`reserve_percent` is a **stop** for Smith in any usage window. For example,
10 leaves the last 10% for Codex: at 90% used Smith switches or stops. Smith
checks reply meters before the next request, including between tool steps,
and refreshes reserve readings older than three minutes. If no reading is
available it warns once and continues. To spend the reserve intentionally,
use `--account main` or lower the setting (0 removes it).

Treat the output as private when sharing a terminal or screenshot. The label is a hint
from the stored token and usage response, not proof of identity or subscription access.

## Model limits and reasoning controls

The selected `provider/model` must resolve exact `context_tokens`,
`max_input_tokens`, and `max_output_tokens` from configured values, trusted
embedded metadata, or a validated endpoint-bound catalog. Explicit fields win
independently. `profiles.<name>.max_output_tokens` is the per-request ask and
cannot exceed the model's resolved ceiling.

Named windows can be declared under `[models."provider/model".context_windows]`.
Each named entry requires a positive `context_tokens`; its optional
`max_input_tokens` defaults to the window size minus the resolved model output
ceiling. Set `default_context_window` on the model table to one of those names.
Do not combine named windows with flat `context_tokens` or `max_input_tokens`
in the same config layer. A flat context limit from a higher or equal layer
pins the binding to its single configured window; a named choice then reports
the key that pins it.

Selection precedence is the model's declared default, the selected profile's
`context_window`, `--context-window NAME`, then the session's `/context NAME`
override. `/context default` clears the session choice; `/context` by itself
keeps the context usage report and lists every available window with the active
choice marked. `smith config explain context_window` shows the winning value
and overridden sources. Unknown names fail during startup before credential
lookup or provider I/O. On a model with multiple windows, the active name also
appears in the model picker and status line.

For example, a profile can choose the smaller window while the model table
keeps the larger window as its default:

```toml
[models."remote/vendor/model-id"]
default_context_window = "128k"

[models."remote/vendor/model-id".context_windows."32k"]
context_tokens = 32768

[models."remote/vendor/model-id".context_windows."128k"]
context_tokens = 128000

[profiles.work]
context_window = "32k"
```

An idle-boundary change rebuilds the runtime with the selected limits. Before
the next provider request, Smith compacts the existing transcript when it no
longer fits the smaller input budget.

When the per-request ask is omitted, Smith keeps the resolved model ceiling
unchanged and derives one automatic request budget for the run. The budget is
the smallest of the model output ceiling, 32,768 tokens, one quarter of the
context window, and the space remaining after reasoning while preserving at
least one input token. The same frozen value becomes the default context output
reserve and the provider request cap. An explicit
`profiles.<name>.max_output_tokens` and an explicit `context.output_reserve`
each win for their own setting and are validated rather than silently clamped.
Model resources therefore label the catalog value as `output ceiling` and show
the effective `request` separately as `[automatic]` or `[configured]`.

For the endpoint-bound Z.AI Coding Plan `glm-5.2` catalog entry, Smith keeps
the provider model ceiling (`131072`) separate from its product request budget
and defaults the latter to `32768`. An owner-controlled profile, environment,
CLI, or session source may request a lower value. `smith config explain
max_output_tokens --profile zai-glm-5-2` identifies the winning value and every
overridden source.

`providers.<name>.response.reasoning_only = "text"` is a narrow compatibility
mode for a provider that returns a successful answer solely as non-redacted
reasoning. The omitted/default value, `"reasoning"`, preserves the provider's
classification.

Reasoning presence is separate from reasoning control. On an unknown
OpenAI-compatible endpoint a catalog `reasoning = true` value means only that
reasoning is present and fixed; it does not create a toggle or effort
selector, and rich `[models."provider/model".reasoning]` metadata must name
the exact wire dialect (`openai-effort`, `openrouter`, `zai-thinking`,
`gemini-thinking`, or `anthropic-effort`), switch behavior, and ordered effort
values. The OpenAI endpoint speaks `reasoning_effort`, the xAI Responses
endpoint grants the same OpenAI-effort dialect for catalog-backed Grok
reasoning models, the OpenRouter endpoint speaks the unified `reasoning`
object with an on/off switch, the Z.AI Coding Plan endpoint speaks its
documented thinking toggle, and the native Gemini endpoint speaks
catalog-advertised `thinking_level` values. Anthropic adaptive effort comes
from the Models.dev `anthropic` catalog at the official endpoint and from
trusted exact model metadata elsewhere; Smith does not infer it from a gateway
endpoint or a model name. On those endpoint-bound integrations the frozen
Models.dev snapshot
supplies each model's advertised control shape — its exact effort ladder
(for example `none…xhigh` on newer OpenAI families, `low…high` on Grok and
older OpenAI ones) or a bare toggle. On the OpenAI and xAI endpoints, `off`
exists only where the ladder advertises `none`. A reasoning model the
snapshot has not annotated falls back to the endpoint's universal
`low`/`medium`/`high` ladder. Explicit per-model metadata still overrides
everything; token-budget options are not yet consumed.

`[reasoning]` and `[profiles.<name>.reasoning]` select `enabled` and/or one
advertised `effort`. Omission sends no reasoning option and preserves provider
behavior. Native Gemini reasoning uses the catalog's `thinking_level` values
and is mandatory when the model advertises a ladder; `/think off` is rejected
for that model. Anthropic adaptive reasoning uses the trusted
`anthropic-effort` ladder and is mandatory when its metadata says so, so
`/think off` is rejected for that binding as well. The exact Z.AI Coding Plan
binding exposes its documented thinking toggle but no general effort ladder.
`/think [on|off|default]` and
`/effort [LEVEL|default]` apply session overrides at an idle boundary; omitted
arguments open local bounded selectors and make no provider request. Invalid
or mandatory/fixed choices fail before credential lookup. Higher effort can
increase latency, token use, and cost.

`--effort NAME` selects one advertised effort for a single invocation, so an
effort tier does not have to be deployed as a named profile. The names are the
binding's own, not a fixed set: `smith --effort <NAME>` refuses an unadvertised
value before any credential lookup or provider request and lists what the
binding does advertise. A binding with no adjustable reasoning, and a
toggle-only binding with no ladder, both refuse the flag rather than ignore it.
The flag ranks at the command-line layer — above `[profiles.<name>.reasoning]`,
above `[reasoning]`, above `SMITH_REASONING_EFFORT`, and below an in-session
`/effort` — and `smith config explain reasoning.effort` names it as the source.
It selects an effort only; it never turns reasoning on or off.

On `--resume`, an explicitly supplied `--effort` answers for that run and
*shadows* the session's saved `/effort` choice without replacing it: the saved
value is neither applied nor overwritten, so resuming later without the flag
restores the session's own effort. The saved thinking state (`/think`) is
unaffected either way.

`SMITH_REASONING_EFFORT` addresses the same setting from the environment, one
layer lower; a flag on the same run wins.

## Model discovery and daily synchronization

Custom `openai-compatible` and `openai-responses` endpoints can supply cached
metadata through `GET <base_url>/models` with the same bearer key.
`smith setup add-model --provider NAME` offers discovered IDs and uses their
published limits before asking for manual input.
Incomplete advertisements ask only for missing context, retaining any known
input/output ceilings. An unchanged cached choice needs no generated model
table; explicit overrides retain precedence.

Sources refresh every 24 hours while Smith runs and catch up at startup.
`smith models sync --provider NAME --force` refreshes immediately.
Owner-controlled `~/.smith/config.toml` can change the policy:

```toml
[model_sync]
enabled = true
interval_hours = 24 # integer from 1 through 168
```

Project files cannot set this policy. Background refresh reuses available
credentials; an inactive locked account waits for a normal connection or an
explicit sync instead of opening an unlock prompt. No system scheduler is
installed.

Cache failures retain last-good data. Prices stay unknown when the serving
endpoint publishes none, or when a rotating credential pool cannot attribute
usage to one account's advertised rates. Per-account rates remain cached;
reviewed public catalog rates remain usable. Updates join an idle host rebuild,
keeping active requests and previously recorded price references intact.

## Policy keys and defaults

### The capability budget

`context.capability_budget` bounds what activated tool schemas and skill
instructions may take together. Leave it unset: Smith sizes it from the
model's own input budget, because the same absolute count is a comfortable
allowance on a million-token window and an immediate failure on a small one.
The derived value is 15% of the input budget, clamped to 8,192-65,536 tokens
and never larger than the input budget itself.

Skills take a bounded share of whatever that budget is — roughly a tenth,
floored so one reference section always fits and capped at half so instruction
prose can never crowd out the tool schemas beside it.

Setting the key explicitly overrides the derivation for every model the
profile runs, so a value that suits one window will not suit another. A budget
smaller than the activated capabilities need does not fail the turn: the
overflow is reported on `context_planned` as `capability_overflow`, and
capabilities that do not fit are simply not bound.


Smith's defaults claim no provider, model, model limit, model-dependent output
reserve, or estimated-count slack.

| Key | Built-in default | Meaning |
| --- | ---: | --- |
| `context.tool_output_inline_bytes` | `8192` | Default offload threshold for serialized tool results, range 256–1048576 bytes |
| `context.inline_images` | `20` | Recent images retained at each window advance, range 1–100 |
| `context.reasoning_reserve` | `0` | Continuation/reasoning reserve |
| `context.capability_budget` | derived | Tokens activated tool schemas and skill instructions share |
| `context.compaction.compact_above` | `200000` | Automatic summary threshold in tokens (0 disables the token cap; otherwise at least 50000) |
| `context.compaction_low_watermark_percent` | `60` | Trimming target when a request exceeds the hard input limit (1–99% of the input budget) |
| `context.cache.maintenance` | `"off"` | Requested cache maintenance: `off`, `observe`, or `adaptive` |
| `context.cache.inactivity_limit_ms` | `3600000` | Shared parent inactivity/idle-compaction boundary |
| `context.cache.max_hold_while_child_ms` | `3600000` | Maximum parent cache hold while a child remains active |
| `context.cache.max_maintenance_calls` | `1` | Synthetic calls per parked interval |
| `context.cache.max_maintenance_input_tokens` | `0` | Synthetic input ceiling; `0` uses the exact plan/model budget |
| `context.cache.max_maintenance_output_tokens` | `256` | Synthetic output ceiling |
| `context.cache.maintenance_deadline_ms` | `30000` | Per-synthetic-call deadline |
| `context.cache.keepalive_margin_ms` | `120000` | Early margin before a declared retention boundary |
| `context.cache.keepalive_jitter_percent` | `10` | Bounded scheduling jitter |
| `context.cache.handoff_checkpoint` | `true` | Permit a conformance-gated same-model handoff |
| `context.cache.idle_compaction` | `true` | Attempt ordinary semantic compaction once at inactivity |
| `context.cache.resume_capsule` | `true` | Persist the redaction-safe cold-continuation projection |
| `child_agents.wait_default_timeout_ms` | `300000` | Default single-use `agent.wait` wake timer; zero only checks status |
| `child_agents.wait_max_timeout_ms` | `300000` | Maximum wake timer duration; larger tool requests are clamped |
| `limits.max_retries` | `5` | Retries after the first provider attempt (six attempts total). Exponential backoff with equal jitter: 0.5–1s, 1–2s, 2–4s, 4–8s, 8–16s; later waits cap at 15–30s. Longer provider retry hints take precedence; rate limits without a hint wait at least 2s. |
| `limits.offline_wait_ms` | `1800000` | How long a request keeps trying to get a lost connection back once `max_retries` is used up (30 minutes). An endpoint that never answered in this session fails without the wait. The gap grows from 15 seconds to one minute. `0` turns the wait off. |
| `limits.max_tool_steps` | `0` | Tool-loop ceiling per turn; `0` removes it |
| `limits.turn_time_limit_ms` | `0` | Whole-turn deadline; `0` removes it |
| `limits.tool_output_limit_bytes` | `65536` | Per-call output ceiling in bytes |
| `persistence.enabled` | `true` | Save project-partitioned sessions |
| `persistence.sessions_dir` | `~/.smith/sessions` | User-owned state root |
| `persistence.journal_events` | `true` | Write redacted JSONL events |
| `approval.mode` | `"ask"` | Fail closed until a decision exists |
| `approval.auto` | `[]` | Versioned prepared-call grants; user-controlled configuration only |
| `background.exit_policy` | `"error"` | Refuse to orphan active work |
| `skills.shared` | `true` | Read the skill folders shared with other agents, `~/.agents/skills` and `<project>/.agents/skills` |
| `background.max_children` | `4` | Concurrent child capacity |
| `reasoning.enabled` | provider/model default | Explicit thinking state when supported |
| `reasoning.effort` | provider/model default | Exact advertised effort when supported |
| `background.max_monitors` | `8` | Reserved process-monitor capacity |

`[context] tool_output_inline_bytes` sets the ordinary artifact threshold.
Automatic child replies and `agent wait` use a 4 KiB report cut-off, or this
threshold or `limits.tool_output_limit_bytes` when either is smaller, so a
long reply arrives as an excerpt. `agent result` explicitly requests the full
reply; like `read` and `web_fetch`, it stays inline up to
`limits.tool_output_limit_bytes`. For a longer file or page, Smith
shows the beginning of the result with the artifact reference and an
`artifact.read` continuation offset.

`[context] inline_images` sets how many historical pictures stay at each
advance (default 20, range 1–100). History grows to 60 pictures or 12 MB of
encoded image URLs, then returns to that count. The newest user message is
outside the window. Provider limits still apply to the entire request. A
text-only model receives image placeholders. Both settings support profile overrides
and the usual configuration layers; `smith config explain context.inline_images`
shows the winning source and overridden values. Out-of-range values fail at
load time.

For opaque pictures over 150 KiB Smith tries JPEG quality 85 at the same
resolution. It uses the JPEG only if it at least halves the upload. Existing
provider format, pixel and byte limits still apply. Smith never overwrites
the original.

Reserves must leave a positive input budget. Numeric limits are validated
before any provider request.

Approval modes are `"ask"`, `"deny"`, and `"allow-all"`. Background exit modes
are `"error"`, `"wait"`, and `"stop"`. Non-empty legacy
`approval.auto_approve` lists are rejected because a tool name is not an
authority boundary. A user-owned configuration may instead grant exact,
revisioned prepared `edit` operations:

```toml
[[approval.auto]]
revision = 1
tool = "smith/edit"
operations = ["replace", "create"]
permissions = ["fs.read", "fs.write", "fs.create"]
max_risk = "medium"
mount = "workspace"
paths = ["src/**", "tests/**"]
expires_at = "2026-12-31T23:59:59Z" # optional
max_uses = 50                        # optional
```

For edit rules, operation, mount, path, permissions, and derived risk must all
fit the immutable prepared call. Host filesystem, arbitrary process, credential,
external-service, and unclassified authority are never eligible. Network and
data-egress authority are eligible only for the exact-host `web_fetch` rules
described under [Web tools](#web-tools). There is deliberately no scoped host-shell rule;
already-isolated automation must opt into explicit `allow-all`.

## Command-line selection

The run surface accepts:

```text
--project PATH
--profile NAME
--agent MODE                  # deprecated legacy mode compatibility
--provider NAME
--model ID
--context-window NAME         # select a named model context window
--effort NAME                 # one provider-advertised reasoning effort
--approval ask|deny|allow-all
--yolo                       # explicit alias for --approval allow-all
--allow-synthetic-cache-spend # trusted-host authority for bounded maintenance
--background-exit error|wait|stop
--resume [SESSION_ID]
--output-format text|json|stream-json
```

An omitted `--resume` ID opens a local picker only in an interactive terminal.
Headless or piped use must pass the exact ID. `--output-format` requires `-p`.

Project-controlled configuration cannot grant `allow-all`, add automatic
approval rules, disable/redirect persistence, or choose the user session root.
Those settings require a higher-trust source. Opening a repository is never
authority. `--yolo` is only a shorter explicit spelling of
`--approval allow-all`; it does not add tools or override a profile's
read-only posture. Likewise, only the explicit
`--allow-synthetic-cache-spend` host flag grants adaptive cache-maintenance
spend; no repository setting or environment variable can manufacture it.

## Web tools

Web tools let Smith read public pages and search for current information.

`web_fetch` is available by default. It GETs one HTTP(S) URL, converts the main
HTML content to Markdown, passes through text, JSON and XML, and returns images
as image parts. The Markdown leaves out page chrome (site banners, navigation,
buttons, frames, dialogs, hidden elements), shows images as their alt text, and
drops heading permalinks and other links that lead back into the same page.
Results identify their source and are labelled external, untrusted content.
Downloads are bounded to 5 MiB, 30 seconds and five redirects. A page stays in
the conversation whole up to `limits.tool_output_limit_bytes`; a longer one
shows its beginning, and `artifact.read` continues it. There is no JavaScript
rendering, authenticated browsing or PDF extraction.

Private, loopback, link-local and metadata destinations are refused on every
redirect hop. To read a local documentation server, set this in user config:

```toml
[tools.web_fetch]
allow_private_networks = true # default false; user scope only
```

Search is selected again whenever the runtime is composed, including `/model`
changes. Each child profile uses its own provider's capabilities.

```toml
[tools.web_search]
mode = "auto"          # auto | hosted | backend | off
backend = "duckduckgo" # duckduckgo | brave | tavily | searxng
# api_key = "env:BRAVE_API_KEY" # credential reference, never an inline key
# searxng_url = "https://search.example.org"
```

| Mode | Search route |
| --- | --- |
| `auto` (default) | Hosted when supported; otherwise the configured backend, defaulting to DuckDuckGo |
| `hosted` | Hosted when supported; otherwise no search, with a diagnostic |
| `backend` | Configured backend, defaulting to DuckDuckGo |
| `off` | No search; fetch remains available |

Hosted search is supported by OpenAI and ChatGPT Responses, xAI Responses,
Anthropic Messages and Gemini Interactions. OpenAI-compatible Chat Completions
and command providers use backend search in `auto`, as do installed coding
agents (`cli/...` models), whatever provider their profile names. Hosted searches appear as
`Web Search("query") · hosted` rows with source hosts; citations become links in
the assistant's text. Hosted rows are restored from the session's event journal
when it is enabled and available. Stream-json includes `hosted_search` events.

Hosted search has a separate provider cost: Anthropic charges $10 per 1,000
searches. To opt out of hosted search, set `mode = "backend"`; DuckDuckGo requires
no key. If an organization disables hosted search, Smith reports it once. In
`auto`, the session uses the backend at its next safe runtime rebuild (for
example, `/model`); Smith does not automatically replay the failed turn.

DuckDuckGo is a free, best-effort HTML backend with no official search API. Its
layout can change and requests may be rate-limited or challenged. Such failures
name `brave`, `tavily` and `searxng` as alternatives. Brave and Tavily require a
resolvable `api_key` credential reference. SearXNG requires an absolute HTTP(S)
`searxng_url` and an instance with JSON search enabled. Missing or unresolvable
backend credentials leave search unavailable with a diagnostic; fetch still
works. Keys use the same credential resolver as provider secrets.

The backend, key, SearXNG URL and private-network option are user-scoped;
repository configuration cannot redirect requests or grant network authority.
The route `mode` may be set by repository configuration.

Read-only postures keep reviewed network-read tools from these user-selected
modules, still subject to approval:

```toml
[agent]
read_only_network_modules = ["web", "vision"] # default
# read_only_network_modules = [] # strict read-only tools only
```

This allows `web_fetch`, backend search and `view_image` while planning. Hosted
search follows the `web` entry too. MCP and plugin tools cannot use this list to
admit network access. Filesystem and external writes remain excluded.

The same list governs read-only child agents: a child spawned with read-only
tools, or into the read-only workspace view, holds exactly what a read-only
posture would, including these network reads and its own `artifact.read` and
`artifact.list`. It is denied only tools that write or run commands, and its
calls go through the same approval policy.

A prepared-call rule can approve one fetch host without approving others:

```toml
[[approval.auto]]
revision = 1
tool = "smith/web_fetch"
resource = "web:docs.rs"
operations = []
permissions = ["net.http", "data.egress"]
max_risk = "low"
mount = "workspace"
paths = []
```

The resource is an exact host identity, not a URL or wildcard. Requests for
other hosts continue through the ordinary approval policy.
