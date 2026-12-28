## MODIFIED Requirements

### Requirement: Image window setting

Smith SHALL resolve `context.inline_images` through the existing
configuration layers, with range 1..=100. It is the image-window size the
request image projection uses. When no layer sets it, the default SHALL be 100
for the `chatgpt-responses` and `openai-responses` adapters, 50 for
`anthropic-messages`, and 10 for every other adapter. A value out of range
SHALL be rejected at load time and name the key.

#### Scenario: Out-of-range value

- **GIVEN** `[context] inline_images = 0`
- **WHEN** configuration loads
- **THEN** Smith rejects it, naming `context.inline_images` and the range

#### Scenario: A ChatGPT session compares twenty pictures

- **GIVEN** a `chatgpt-responses` provider and no `context.inline_images`
- **WHEN** the agent has read 20 images from the workspace
- **THEN** the next request includes all 20

#### Scenario: An explicit value wins

- **GIVEN** a `chatgpt-responses` provider and `[context] inline_images = 10`
- **WHEN** the agent has read 20 images from the workspace
- **THEN** the next request includes the 10 newest
