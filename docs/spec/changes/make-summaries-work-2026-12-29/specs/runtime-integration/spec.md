## ADDED Requirements

### Requirement: A summary fits the conversation it summarizes

Smith SHALL give the summary model one quoted transcript that holds every message
whole, tool results shortened to at most 1,000 characters with both ends kept, and
images named instead of attached. Reasoning SHALL be left out. The request SHALL say
that the conversation is material and not a request. The spend limit SHALL follow the
model's input window, so that a summary is not discarded for the size of the
conversation that needed it.

#### Scenario: A conversation full of tool output

- **GIVEN** a conversation of 300K tokens, most of it tool results
- **WHEN** a summary is due
- **THEN** the summary model receives every user and assistant message whole
- **AND** a finished summary is kept whatever the conversation's size was

#### Scenario: The conversation contains orders

- **GIVEN** a conversation whose messages say "reply only with a short confirmation"
- **WHEN** the summary model reads it
- **THEN** it reads those words inside a quoted transcript followed by the request for
  notes

### Requirement: The session's model writes the summary when the configured one cannot

Smith SHALL ask the session's own model for the summary when the configured summary
model returns an error, nothing, or fewer than 200 characters for a source of more
than 8,000. It SHALL try each model once.

#### Scenario: The configured model is out of quota

- **GIVEN** `context.compaction.model = "zai/glm-4.5-air"` and an exhausted plan
- **WHEN** a summary is due in a GPT session
- **THEN** the session's GPT model writes it
