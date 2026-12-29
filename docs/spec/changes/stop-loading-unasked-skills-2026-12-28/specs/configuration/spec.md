## ADDED Requirements

### Requirement: Shared skill folders can be left out

Smith SHALL provide `skills.shared`, a Boolean that decides whether
`<home>/.agents/skills` and `<project>/.agents/skills` are read. It SHALL default
to `true`. When it is `false`, their skills MUST NOT appear in `/skills`, in
search, or in any request, and the `.smith` folders SHALL be read as before.

#### Scenario: Shared folders are off

- **GIVEN** `skills.shared = false` and a skill in both `~/.smith/skills` and
  `~/.agents/skills`
- **WHEN** a session starts
- **THEN** only the skill from `~/.smith/skills` is available
