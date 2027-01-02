# Unreleased

- Smith no longer loads tools from words such as `review`, `video`, `json`
  or `text`. Delegating root sessions start with `agent`. For other optional
  tools, use the registry or name the tool exactly. CLI models keep their
  existing bridge. Resumed sessions retain unchanged tools and gain `agent`
  if allowed; the first request may miss the prompt cache.
