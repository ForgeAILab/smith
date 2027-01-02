## RENAMED Requirements

- FROM: `### Requirement: Intent-aligned coding capability bootstrap`
- TO: `### Requirement: No tool is loaded by the words of a message`

## MODIFIED Requirements

### Requirement: No tool is loaded by the words of a message
Smith SHALL NOT add a tool to a request because of a word in a user's message. A tool's descriptor SHALL declare no keyword, no input or output kind and no other term that a word of a message can equal, except the tool's own name. The tools of a first request SHALL be the tools Smith always sends to that session: the core tools and the other pinned tools it registers, `agent` under the rule in `child-agents`, and `advisor` when the profile sets an advisor. Any other tool SHALL enter a request only when the agent loads it through the registry, or when the message holds the tool's exact name. The same SHALL hold when the loaded set was rebuilt and a later message is matched. Built-in guides SHALL still load on their authored keywords and installed skills on their full name.

#### Scenario: A word from the old lists
- **GIVEN** a root session of a profile that delegates
- **WHEN** the first message is "Please review this." in one session and "Please check this." in another
- **THEN** both first requests hold the same tools and the same instructions

#### Scenario: json, text or a file name
- **WHEN** the first message is "Reply as json.", "Reply in plain text." or "Look at notes.json please."
- **THEN** the first request holds the same tools as for "Say hi."
- **AND** `artifact.list`, the goal tools, `video_view`, `web_fetch` and `generate_image` are not among them

#### Scenario: A permission word
- **WHEN** the first message holds the word `file-read`
- **THEN** no tool is added

#### Scenario: A tool's exact name
- **GIVEN** `web_fetch` is registered and not loaded
- **WHEN** the first message is "Use web_fetch on this page."
- **THEN** `web_fetch` is in the first request
- **AND** no other tool is added

#### Scenario: The agent loads a tool
- **GIVEN** `video_view` is registered and not loaded
- **WHEN** the agent calls `registry.activate` with `tool:video_view`
- **THEN** the tool can be called in the next request

#### Scenario: The advisor does not depend on words
- **GIVEN** a profile with an advisor
- **WHEN** the first message is "Say hello."
- **THEN** `advisor` is in the first request

#### Scenario: Guides and skills keep their rules
- **WHEN** a first message holds the authored keywords of a built-in guide, or the full name of an installed skill
- **THEN** that guide or skill is loaded as before this change

#### Scenario: A later message after a rebuild
- **GIVEN** a session resumed on a newer build, so that its loaded set was rebuilt
- **WHEN** the next message holds the word `json`
- **THEN** no tool is added
