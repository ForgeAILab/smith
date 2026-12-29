## MODIFIED Requirements

### Requirement: Ordered model fallback within a profile

Smith SHALL accept an optional `[profiles.<name>.fallback]` table whose
`models` array contains ordered provider/model entries after the profile's
primary `provider` and `model`. Each entry SHALL require a declared provider
and model, and MAY override reasoning, context window, output request, and
first-response timeout. The profile's instructions and authority policy SHALL
remain the same for every candidate. Optional top-level `fallback_profile`
SHALL supply one named model binding only where no list (including inherited
or empty) exists. Skip the active route. Never infer a paid alternative.

#### Scenario: Cross-provider chain

- **GIVEN** a profile selects `zai/glm-5.3` and lists ChatGPT and Anthropic model entries in `fallback.models`
- **WHEN** Smith resolves the profile
- **THEN** the primary remains first and the other bindings retain declaration order
- **AND** each binding resolves its own model limits, capabilities, credential source, and reasoning dialect

#### Scenario: No fallback configured

- **WHEN** an existing profile has no list and no shared fallback
- **THEN** it retains the current single-model retry and credential-rotation behavior

#### Scenario: Candidate controls differ

- **GIVEN** a fallback model requires different reasoning controls and a different named context window
- **WHEN** its entry explicitly overrides those controls
- **THEN** the candidate resolves using those values and its own catalog metadata
- **AND** unsupported explicit controls fail preflight rather than being silently changed

#### Scenario: One default for several profiles

- **WHEN** a user names a shared fallback profile
- **THEN** its own route does not fall back to itself and explicit lists still win
