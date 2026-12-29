---
created_at: 2026-12-29T06:35:08Z
updated_at: 2026-12-29T17:34:43Z
---

# Proposal: Let the agent watch and hear a video

Status: direction from the owner on 2026-12-29: "visual should support video
natively", "we still want to support like codex login and api ... user can choose
to use native or something like that". Later the same day: "just stick with the
chatgpt login for now", so the native part waits.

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

A later live test asked for every caption and unusual event in three minutes.
GPT-6.3 and 6.1 timed out after 45 and 23 calls respectively. The shell workflow
first measured where the picture changed. Give the model those times directly
so it can inspect short ranges instead of stepping through the whole video.

## What Changes

- **One cutter.** Smith cuts frames and sound out of a local video with the
  installed `ffmpeg`. The file never leaves the machine; only what the model asks
  for is sent.
- **A tool for every model that sees pictures.** `video_view` returns frames with
  their times, and sound when the model can hear. This is what a ChatGPT login,
  Claude, Gemini, and others get.
- **It is a read.** Plan mode, read-only profiles and read-only subagents have it,
  with the approval rules of `read`. The owner asked for this on 2026-12-29.
- **Frames come as sheets.** With change times available, GPT-6.3 without a
  shell still timed out after 104 calls, revisiting ranges as older sheets left
  the default 10-picture window. Keep 12 frames per sheet at the default size,
  but pack up to 48 smaller frames together. Each sheet counts as one picture.
  Give each frame's time and remind the model to take notes before moving on
  when it gets multiple sheets or views only part of the clip.
- **Notice short events.** Scan the requested range locally for sudden changes in
  small blocks of color. Return up to 40 timestamps, not more images. The scan
  has its own 15-second deadline and reports how far it got if cut short.
- agent-runtime learns to carry sound in messages and tool results.

## Not Included

- OpenAI's native `video_read`, which needs an API key. In its client mode the same
  cutter could answer it later, with a setting to choose between the two.
- Uploading videos, web links, and editing or making videos.
- Gemini's own video input. The tool covers it first.
- Shipping `ffmpeg`. Without it the tool says how to install it.

## Impact

- Affected specs: `tool-execution`; in agent-runtime
  `provider-adapters` and `context-management`.
- Order: the tool with pictures, then sound, which needs a new content part in
  agent-runtime.
