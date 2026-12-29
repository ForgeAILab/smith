---
created_at: 2026-12-29T06:35:08Z
updated_at: 2026-12-29T06:35:08Z
completed_at:
---

## 1. Sound in agent-runtime

- [ ] 1.1 An audio content part: size estimate, storage, compaction, redaction
- [ ] 1.2 Send it on the Responses wire; leave a placeholder for models that cannot hear

## 2. The tool

- [ ] 2.1 The cutter: metadata, frames at a rate and size, sound for a time range
- [ ] 2.2 `video_view` with limits for frames, bytes and time
- [ ] 2.3 Know which models can hear
- [ ] 2.4 The tool row, `@clip.mp4`, and `smith -p --video`

## 3. Native

- [ ] 3.1 `video_read` in client mode for `openai-responses`
- [ ] 3.2 The `video` setting

## 4. Checks

- [ ] 4.1 Live: the talking clip on `visual`, `sol` and GLM with a vision model
- [ ] 4.2 Live: native with an API key
