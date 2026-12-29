## ADDED Requirements

### Requirement: Video tool

Smith SHALL provide a `video_view` tool that reads one local video file and returns
pictures from it with the time of each, and its sound when the active model accepts
audio. The call SHALL name the file and MAY name a start, an end, a frame rate and a
picture size. Smith MUST NOT send the video file itself anywhere. Reading SHALL
follow the workspace confinement and approval rules of `read`.

One call SHALL stay within fixed limits for pictures, bytes and seconds of sound.
When the requested range exceeds them, the result SHALL say which part it covers and
how to ask for the rest.

#### Scenario: Overview, then a closer look

- **GIVEN** a three-minute clip
- **WHEN** the agent calls `video_view` with only the path
- **THEN** it gets the duration, the size, whether there is sound, and pictures spread
  over the whole clip
- **AND** a second call for two seconds at 10 frames per second returns 20 pictures

#### Scenario: A model that cannot hear

- **GIVEN** a clip with speech and a model that accepts pictures only
- **WHEN** the agent calls `video_view`
- **THEN** the result has pictures and says that the clip has sound this model cannot
  hear

#### Scenario: ffmpeg is missing

- **WHEN** `video_view` runs on a machine without `ffmpeg`
- **THEN** the result says so and how to install it

### Requirement: Native video reading

Smith SHALL offer the connection's own video tool instead of `video_view` where the
active connection has one that the application can answer. It SHALL answer that
tool's requests with the same cutter, limits and approval rules, and the video file
SHALL stay on the machine.

#### Scenario: OpenAI API key

- **GIVEN** GPT-6.3 Astra on `openai-responses` and `video = "auto"`
- **WHEN** the model asks for seconds 1 to 3 at two frames per second with sound
- **THEN** Smith returns four pictures and two seconds of sound for that request
- **AND** `video_view` is not in the tool list

#### Scenario: ChatGPT login

- **GIVEN** GPT-6.3 Astra on `chatgpt-responses` and `video = "auto"`
- **WHEN** the tool list is built
- **THEN** it contains `video_view`
- **AND** the request does not contain `video_read`
