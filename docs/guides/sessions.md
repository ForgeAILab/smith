# Sessions, undo, goals, and child agents

Smith saves each session per project under `~/.smith/sessions`, unless
`persistence.enabled = false`.

## Resume and start over

- `smith sessions list` prints this project's session IDs. You may run it.
- The user resumes with `smith --resume <id>`, or `smith --resume` for a
  picker. Inside the TUI, `/resume` opens the picker and `/resume <id>`
  resumes directly.
- `/new` starts a fresh session. The old one stays resumable.
- A headless run resumes with `smith -p "<prompt>" --resume <id>`. It needs
  the exact ID, because there is no picker.

When a session has a pending approval or question, resume it interactively
so the user can answer.

For an agent question, choose an option or use **Other · Type an answer**.
Choose **Chat about this question** to ask for an explanation before deciding.
Type a message and press Enter to send it; Escape returns to the question and
keeps staged answers. Discussion does not select an answer or approve tools.

## Undo changes

The user types these:

- `/undo` reverts the files changed by the last turn. `/redo` reapplies
  them.
- `/revert <path>` reverts one file or hunk.
- `/diff` shows workspace changes; `/diff staged` shows staged ones.
- `/review` runs a read-only review of the changes.

## Goals

`/goal <objective>` sets a multi-turn goal. Smith keeps working on it
across turns until it is done, blocked, or out of budget. `/goal` alone
shows status. Only persisted root sessions have goals.

## Child agents

- With the `agent` tool, you can delegate to a profile whose `use` includes
  `"child"`. The user can do the same with `@<profile> <task>` in the
  composer.
- `/agent` lists child agents, and `/agent <id>` inspects one.
  `/agent resume <id>` continues an interrupted task. For a new follow-up,
  the user types `@<child-id> <message>`.
- The selected child's view shows its retained conversation: the delegated
  task, assistant messages, visible reasoning, tool calls and results, and
  final reply. Older retained work remains available when you scroll back.
  Opening the view does not start or resume the child. Unavailable historical
  content is identified explicitly.
- Children report briefly — about 250 words unless the task asks for another
  form or length. Automatic delivery and `agent wait` carry a reply up to 4 KiB
  and show the beginning of a longer one. Use `result` for the whole reply,
  subject to the output limit. For a missing detail, ask the finished child
  with `follow_up` first: it keeps its conversation.
- If the child cannot answer or is still running, use `agent` action `transcript`
  with `child_id` for an outline of committed steps, not a response still
  streaming. Add `query` for case-insensitive matches with excerpts, or `entry`
  with an ID for one full entry. The first page shows the newest steps or
  matches, with the latest at the bottom. Pass `next_cursor` as `cursor` for
  older entries in the same snapshot, or omit it to see new activity. Outline
  and search pages fit 4 KiB; large entries use `artifact.read`.
  `wait` and `list` show running `activity`: elapsed time, steps so far, the
  last step, and the size of any response in flight.
- Completed child results are delivered automatically. The main agent should
  continue independent work or end its turn and park while the child works,
  instead of repeatedly checking status. Transcript reads are for inspection
  and diagnosis; a running child's partial conversation is not its final result.
- To stop a child, the main agent uses `agent` action `stop` with `child_id`.
  `task_output` and `task_stop` apply to background shell tasks.

## Status and history

- `/status` shows the session, usage, workspace, and active ChatGPT email
  and plan when available. It shows each reported subscription window, for
  example `5h 24% used · resets 14:05` (local time). The footer shows the
  active meters separately from context usage. `/status --verbose` opens
  diagnostics instead.
- `/account` shows your ChatGPT login, or all logins in a pool with usage,
  cooldowns, and the current selection. Pick a row or type `/account 2` to
  use the second account. From a shell, use `smith setup account`.
  Smith sends `GET /wham/usage` in the background at startup and when the
  picker opens, at most about once a minute per login. The reported plan takes
  precedence over the token's plan. Replies can also update the meters.
  Failed checks show the last reading with its age, or `usage unavailable`.
- `/timeline` shows turn, child, and recovery history.
- `/context` shows how much of the context window is used.

Do not delete session files to get past a startup error. A schema,
integrity, or checkpoint-key error is a real recovery boundary; see
`smith.persistence`.
