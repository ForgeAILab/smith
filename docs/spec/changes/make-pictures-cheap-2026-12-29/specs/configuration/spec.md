## MODIFIED Requirements

### Requirement: Image window setting

Smith SHALL resolve `context.inline_images` through existing layers as the
retained count, default 20, range 1..=100, naming the key on rejection.

#### Scenario: Out-of-range value

- **WHEN** `context.inline_images = 0` loads
- **THEN** the diagnostic names the setting and range
