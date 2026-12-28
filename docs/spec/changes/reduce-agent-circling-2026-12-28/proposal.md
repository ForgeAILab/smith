---
created_at: 2026-12-28T05:10:50Z
updated_at: 2026-12-28T05:40:22Z
---

# Proposal: Reduce agent circling and wasted requests

Status: The owner approved only the `read` line separator and inline output
changes. The rest of this proposal remains a draft.

## Why

The owner reported that Smith sometimes works for a long time in circles. The
521 sessions recorded between 2026-12-01 and 2026-12-27 show four causes that
Smith controls. (A fifth, `task_stop` failing on every call, was a plain bug
and is fixed separately.)

1. **Images drop out and get re-read forever.** Session 01211b76 had 20
   pictures to compare. Smith keeps 10 to 19 images per request, so the model
   re-read the missing ones, which pushed out the others. It made 1,151 tool
   calls, 1,120 of them exact repeats, and spent 5.7M uncached input tokens in
   45 minutes. It never finished.
2. **`edit` fails on indentation `read` made ambiguous.** `read` prints
   `12  text` with two spaces after the line number. Of 355 edits that did not
   match, 293 differed only in whitespace, and 199 were exactly two columns too
   deep.
3. **`read` answers with a pointer.** Output over 8 KiB becomes an artifact
   reference. 1,088 of 5,118 reads (21%) returned no file text and led to 970
   `artifact.read` calls, at most 4 KiB each.
4. **Nothing tells the model to stop.** Session bd52a248 reached its goal at
   message 91, made 139 more requests on optional work, and never wrote the
   report it was asked for. An independent reading of five long sessions judged
   13-31% of requests avoidable in four of them (an estimate, not a
   measurement).

## What Changes

- **Image window by provider.** Without an explicit `context.inline_images`,
  ChatGPT and OpenAI use 100 and Anthropic uses 50, which keeps at most 99
  images and stays under its 100-image cap for 200k-context models. Smith
  already sizes Anthropic images below the 3,000 px limit that applies above 20
  images. Other providers keep 10; Gemini limits inline requests to 20 MB. The `read` description says that only recent
  images stay visible and to note findings before opening more.
- **A tab after the line number** in `read` output, and a line in the tool
  description saying the text starts after it.
- **`read` stays inline up to `limits.tool_output_limit_bytes`** (64 KiB),
  the rule `web_fetch` and child replies already follow.
- **An actionable `edit` miss.** When `old_string` matches one place apart
  from leading whitespace, the error gives that place's line number and exact
  text. The edit is still refused.
- **A stopping rule in the system prompt.** After repeated attempts at one
  objective without new evidence, change approach or report the blocker. Once
  the main goal is met, deliver what was asked before optional work.

## Not Included

- A hard request limit or automatic interruption. A 247-request session in the
  same sample was long and productive.
- Changes to agent-runtime. Everything above is in Smith.
- Raising the window for Gemini, which first needs a request byte budget.

## Impact

- Affected specs: `tool-execution`, `context-working-set`, `configuration`,
  `agent-session`.
- Larger inline reads add input tokens to a request and remove whole requests.
  The first task measures this before the change lands.
- The tool and prompt text changes once, so each session's prompt cache misses
  once after the upgrade.
