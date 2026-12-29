---
created_at: 2026-12-29T06:35:08Z
updated_at: 2026-12-29T06:35:08Z
---

# Proposal: Let the agent watch and hear a video

Status: direction from the owner on 2026-12-29: "visual should support video
natively", "we still want to support like codex login and api ... user can choose
to use native or something like that".

## Why

`visual` and `sol` can look at a video today by running `ffmpeg` in the shell and
reading the pictures. They cannot hear it, a profile without a shell cannot do it,
and it takes more steps than needed.

What was measured on 2026-12-29:

- The ChatGPT login refuses `video_read` in both modes, and accepts pictures and
  sound (`input_audio`) for GPT-6.3 Astra, also in tool results.
- 40 timestamped frames plus 20 seconds of sound in one tool result: every event
  and both sentences with correct times, 12 seconds, 7.3K tokens. The shell way
  took 46 seconds and 13K tokens on a similar clip, without sound.
- Codex does the same with a plugin that uploads the file to OpenAI. It works from
  Smith too, but its README marks it as internal, so Smith does not use it.

## What Changes

- **One cutter.** Smith cuts frames and sound out of a local video with the
  installed `ffmpeg`. The file never leaves the machine; only what the model asks
  for is sent.
- **A tool for every model that sees pictures.** `video_view` returns frames with
  their times, and sound when the model can hear. This is what a ChatGPT login,
  Claude, Gemini, and others get.
- **Native where the connection has it.** With an OpenAI API key, GPT-6.3 Astra gets
  OpenAI's `video_read` in client mode: OpenAI's model asks, Smith's cutter answers.
- **A choice.** `video = "auto"` uses native where it exists and the tool elsewhere.
  `"native"`, `"tool"` and `false` pick one or none.
- agent-runtime learns to carry sound in messages and tool results.

## Not Included

- Uploading videos, web links, and editing or making videos.
- Gemini's own video input. The tool covers it first.
- Shipping `ffmpeg`. Without it the tool says how to install it.

## Impact

- Affected specs: `tool-execution`, `configuration`; in agent-runtime
  `provider-adapters` and `context-management`.
- Order: sound in agent-runtime, the tool, then native.
- Native needs an OpenAI API key, or a provider that passes `video_read` on, for a
  live test. The owner has no OpenAI key configured.
