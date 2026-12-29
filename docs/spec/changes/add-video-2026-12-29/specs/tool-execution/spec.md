## ADDED Requirements

### Requirement: Video tool

Smith SHALL provide a `video_view` tool that reads one local video file and returns
pictures from it with the time of each, and its sound when the active model accepts
audio. The call SHALL name the file and MAY name a start, an end, a frame rate and a
picture size. Smith MUST NOT send the video file itself anywhere. Reading SHALL
follow the workspace confinement and approval rules of `read`.

The tool SHALL be part of the read-only tool set: `plan` posture, read-only profiles
and read-only subagents SHALL have it, and it MUST NOT write a file to the workspace.
Frames SHALL be returned as sheets of at most 12 frames, so that the bounded image
window does not drop part of a result, and the text of the result SHALL give the time
of every frame in sheet order.

One call SHALL stay within fixed limits for pictures, bytes and seconds of sound.
When the requested range exceeds them, the result SHALL say which part it covers and
how to ask for the rest.

#### Scenario: Overview, then a closer look

- **GIVEN** a three-minute clip
- **WHEN** the agent calls `video_view` with only the path
- **THEN** it gets the duration, the size, whether there is sound, and 12 frames spread
  over the whole clip on one sheet, each with its time
- **AND** a second call for two seconds at 10 frames per second returns 20 frames on
  two sheets

#### Scenario: Plan mode

- **GIVEN** a session in `plan` posture
- **WHEN** the agent calls `video_view` on a clip in the project
- **THEN** it gets the frames without an approval that `read` would not ask for

#### Scenario: The agent tries to read a video

- **WHEN** the agent calls `read` on a video file
- **THEN** the refusal names `video_view`

#### Scenario: A model that cannot hear

- **GIVEN** a clip with speech and a model that accepts pictures only
- **WHEN** the agent calls `video_view`
- **THEN** the result has pictures and says that the clip has sound this model cannot
  hear

#### Scenario: ffmpeg is missing

- **WHEN** `video_view` runs on a machine without `ffmpeg`
- **THEN** the result says so and how to install it
