---
created_at: 2026-12-29T05:00:46Z
updated_at: 2026-12-29T05:00:46Z
---

# Proposal: Give a working agent its subagents' results

Status: approved by the owner on 2026-12-28 ("fix sub agent then video").

## Why

The main agent received a subagent's result only after its own turn ended. In a
four-part investigation the subagents finished after 60 to 117 seconds while the
main agent worked on, unaware, for 237 to 345 seconds. One real job with six
subagents took 47 minutes.

## What Changes

- Smith turns on `deliver_during_turn` in agent-runtime: a finished subagent's
  result is appended after the main agent's next tool step.
- The guidance says so. The main agent still ends its turn when it has nothing
  else to do.
- The main agent is told to build on a report instead of reading its sources
  again. In the measured runs it re-read all three subagents' files.
- `child_outcomes_delivered` becomes a Smith client event.

## Not Included

- Turns that run on an external program (`cli/*`), and interrupting an answer.

## Impact

- Affected spec: `child-agents`.
- Affected code: `smith-runtime` delegation, prompt and client.
