## ADDED Requirements

### Requirement: Video setting

Smith SHALL provide `video`, for all profiles or one, with the values `"auto"`,
`"native"`, `"tool"` and `false`. It SHALL default to `"auto"`: the connection's own
video tool where it has one, `video_view` elsewhere. `"native"` on a connection
without one SHALL fail when the session starts, with a message that names `"tool"`.
`false` SHALL offer neither.

#### Scenario: Native is not available

- **GIVEN** `video = "native"` and a ChatGPT login
- **WHEN** a session starts
- **THEN** Smith says that this connection has no video tool of its own
- **AND** names `video = "tool"`
