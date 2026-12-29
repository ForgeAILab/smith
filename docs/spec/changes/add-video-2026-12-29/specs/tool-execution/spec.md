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

Independently of sheet sampling, Smith SHALL scan every frame of the requested
range (the whole clip by default), streaming at 160×90 without retaining the
frames. For each adjacent pair the score SHALL be the largest absolute change
in any RGB channel mean across corresponding 10×10 blocks. A sudden change
requires a score of at least 6 on a 0–255 scale and at least three times the
median neighboring score within one second on either side, plus 3. Detections
less than 0.1 seconds apart MAY be merged. Times MUST come from the actual
frame timestamps. The scan SHALL stop within 15 seconds. The tool description
SHALL direct the model to take an overview, then inspect short ranges around
listed changes or events the user asked about.

#### Scenario: Overview, then a closer look

- **GIVEN** a three-minute clip
- **WHEN** the agent calls `video_view` with only the path
- **THEN** it gets the duration, the size, whether there is sound, and 12 frames spread
  over the whole clip on one sheet, each with its time
- **AND** a second call for two seconds at 10 frames per second returns 20 frames on
  two sheets

#### Scenario: Find a brief event between samples

- **GIVEN** a clip with steady motion, captions, a brief flash and a change of color
- **WHEN** the agent asks for an overview or a range
- **THEN** it gets one `Sudden changes (s):` line with absolute times to two decimals
  for abrupt events, including those between sampled frames, but not steady motion
- **AND** when no changes stand out, the line is omitted

#### Scenario: Limit the change report

- **GIVEN** more than 40 sudden changes in the requested range
- **WHEN** the agent calls `video_view`
- **THEN** only the strongest 40 are listed, in time order, with notice of omissions
- **AND** if the scan stops early the result gives the time reached, without
  discarding the sheets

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
