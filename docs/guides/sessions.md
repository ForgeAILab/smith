# Sessions, undo, goals, and child agents

Smith saves each session per project under `~/.smith/sessions`, unless
`persistence.enabled = false`.

## Resume and start over

`smith config explain workspace` shows the root. `--project .` now stays here.
If older sessions used a parent, pass `--project /path/to/parent` to both
`smith sessions list` and `smith --resume`. Nothing moved.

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

- Delegate with `agent` or type `@<profile> <task>`. The profile's `use` must
  include `"child"`. `/agent` lists children; `/agent <id>` inspects one.
- Type `@<child-id> <message>` or write in the child's view. The parent model
  uses `agent follow_up` with `child_id` and `task`. Check the result's `mode`:
  - `running_task`: the child gets the message at its next step, after any
    tool result. Its wait deadline stays armed and it reports once.
  - `new_task`: the child was idle or finished first. A new task started in
    the same conversation.
- Installed coding agents cannot take messages while running. Wait for the
  outcome or stop the child. Only `/agent resume <id>` (action `resume`)
  continues an interrupted checkpoint.
- Inspecting never starts or resumes work. Scroll through retained messages,
  visible reasoning, tool calls, results and replies. Gaps are marked.
- Reports default to about 250 words. Automatic delivery and `wait` excerpt
  replies over 4 KiB; `result` requests the whole reply up to the output limit.
  For missing detail, ask the finished child with `follow_up` first.
- Use `agent transcript` with `child_id` for committed steps, `query` for
  case-insensitive matches or `entry` for one full entry by ID. The first page
  shows the newest steps or matches, latest at the bottom. Pass `next_cursor`
  as `cursor` for older pages in the same snapshot; omit it to refresh. Outline
  and search pages fit 4 KiB. Read large entries with `artifact.read`.
- `wait` and `list` show elapsed time, step count, last step and streaming
  size. Progress is not a result. Do independent work, then end your turn;
  outcomes arrive automatically. Don't poll.
- `agent stop` takes `child_id`. `task_output` and `task_stop` are for shell tasks.

## Status and history

- `/status` shows the session, usage, workspace, and active ChatGPT email
  and plan when available. It shows each reported subscription window, for
  example `5h 24% used · resets 14:05` (local time). The footer shows the
  active meters separately from context usage. `/status --verbose` opens
  diagnostics instead.
- `/account` shows your ChatGPT login, or all logins in a pool with usage,
  reserves, cooldowns, and the current selection. Pick a row or type `/account backup`
  to save a choice. Use `smith setup account use backup` from a shell, or
  `--account backup` to [pin a single run](setup.md#choose-a-chatgpt-login).
  Smith sends `GET /wham/usage` in the background at startup and when the
  picker opens, at most about once a minute per login. The reported plan takes
  precedence over the token's plan. Replies can also update the meters.
  Failed checks show the last reading with its age, or `usage unavailable`.
- `/timeline` shows turn, child, and recovery history.
- `/context` shows how much of the context window is used.

Do not delete session files to get past a startup error. A schema,
integrity, or checkpoint-key error is a real recovery boundary; see
`smith.persistence`.
