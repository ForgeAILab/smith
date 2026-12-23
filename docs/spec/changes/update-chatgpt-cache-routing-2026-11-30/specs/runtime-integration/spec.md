## ADDED Requirements

### Requirement: Cache-sensitive tools are held from the first request

Smith SHALL hold `write_todos`, together with `view_image`,
`harness_feedback`, and `artifact.read`, in every activation epoch from the
first provider request whenever the session registers them, so that reaching
for them never changes the advertised tool list mid-session.

#### Scenario: Todo planning without discovery

- **GIVEN** a build-posture session that registers `write_todos`
- **WHEN** the first provider request is sent
- **THEN** its tool list contains `write_todos`
- **AND** the tool index offered for `registry.activate` does not name it

### Requirement: ChatGPT requests are routed by the session

The ChatGPT Responses adapter SHALL send the session id as `prompt_cache_key`
and as the `session-id` header on every request of a session, whether or not
the request carries a cache identity and whatever that identity is.

#### Scenario: Identity changes within a session

- **GIVEN** a session whose requests carry cache identity A, then none, then B
- **WHEN** the adapter sends them
- **THEN** all three carry the same `prompt_cache_key` and `session-id`, equal
  to the session id
