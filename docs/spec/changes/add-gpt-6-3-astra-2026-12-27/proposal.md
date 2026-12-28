---
created_at: 2026-12-28T04:30:48Z
updated_at: 2026-12-28T05:26:30Z
---

# Proposal: Add GPT-6.3 Astra and the current GPT-6 models

## Why

Smith's compiled ChatGPT and installed Codex model lists stop at GPT-6.1 Sol.
Selecting `chatgpt/gpt-6.3-astra` fails before the first request with
`missing_limits`, although the account can use the model. The installed Codex
catalog also lists GPT-6.2 Astra, GPT-6.2 Sol, and GPT-6.1 Terra, which fail
the same way.

## What Changes

- Add `gpt-6.3-astra`, `gpt-6.2-astra`, `gpt-6.2-sol`, and `gpt-6.1-terra` to
  the direct ChatGPT and installed Codex model lists.
- Give them the existing 272k default and 872k extended windows and the
  16,384-token direct ChatGPT output ceiling.
- Expose the reviewed OpenAI Platform 1m and 272k choices for the same IDs.
- Refresh the embedded Models.dev catalog, which lacks GPT-6.3 Astra.

## Impact

- Affected specs: `configuration`, `client-surfaces`.
- Affected code: trusted setup data, installed-agent model choices, endpoint
  context windows, and the embedded Models.dev snapshot.
- Additive for ChatGPT and Codex users. The refreshed snapshot follows
  Models.dev, so models it now marks deprecated leave the offline catalog.

## Not Included

- The `persistent` effort that Codex lists for GPT-6.3 Astra. The Responses
  endpoint rejects it.
- The `ultra` effort Smith already offers for ChatGPT models. The endpoint
  rejects it for every model tested, old and new. This predates the change and
  needs its own fix against `provider-runtime`.
- The 500k default window that Codex lists for the Sol and Terra models.
- Video input. GPT-6.3 Astra reads video through the `video_read` tool, which
  the ChatGPT endpoint rejects: `Unsupported tool type: video_read` (probed
  2026-12-28 with client and server execution).

## Authorization

The user asked for the new OpenAI model to be usable in Smith.

## Evidence

- Installed Codex 0.180.0 `models_cache.json`, fetched 2026-12-28: all four
  models are listed with a maximum context window of 872,000 tokens.
- Live direct ChatGPT requests on 2026-12-27 with hand-declared limits: all
  four models answered at `medium`.
- Models.dev source: https://models.dev/api.json
