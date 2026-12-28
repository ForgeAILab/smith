## ADDED Requirements

### Requirement: Earlier requests stay a prefix of later ones

Within a session, starting a turn or loading a tool SHALL NOT change what an
earlier request already sent, except where the provider's own tool form is
measured to keep its cache. Compaction, a model or profile change, and an edited
system prompt MAY change it. Where a provider requires earlier thinking to be
returned, Smith SHALL return it complete and unmodified until compaction removes
it.

#### Scenario: A new message on the Z.ai Coding Plan endpoint

- **GIVEN** a finished GLM turn with thinking and tool calls
- **WHEN** the user sends another message
- **THEN** the request repeats the earlier messages unchanged, with their
  `reasoning_content`

#### Scenario: A tool loads mid-session

- **GIVEN** a GLM session that has made several requests
- **WHEN** the model loads a tool
- **THEN** the next request has the same `tools` and only adds messages
