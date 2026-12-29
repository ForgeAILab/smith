//! Read timestamped sheets and optional sound under the same authority as `read`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_runtime_core::content::ContentPart;
use agent_runtime_core::error::{ErrorKind, RuntimeError};
use agent_runtime_core::event::{EventEnvelope, RuntimeEvent};
use agent_runtime_core::ids::SessionId;
use agent_runtime_core::observer::EventObserver;
use agent_runtime_core::security::PermissionSet;
use agent_runtime_core::tool::{
    InvocationContext, PreparationContext, PreparedToolCall, Tool, ToolCallDisplay, ToolEffects,
    ToolOutcome, ToolSpec,
};
use agent_runtime_registry::Permission;
use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use crate::ImageLimits;
use crate::support::{
    check_stop, display_path, invalid, prepare_path_argument, project_workspace, require_str,
    resolve,
};
use crate::video::{self, Overview, Request};

const NAME: &str = "video_view";
const TIMEOUT_MS: u64 = 60_000;

/// Tools outlive the model that started the turn. Inheriting children also
/// share the route, so track only the sessions currently on an alternative.
#[derive(Debug, Default)]
pub struct VideoAudioInput {
    primary: bool,
    alternatives: Vec<bool>,
    active: Mutex<BTreeMap<SessionId, bool>>,
}

impl VideoAudioInput {
    /// Record audio support in the same order as the configured model routes.
    pub fn new(primary: bool, alternatives: Vec<bool>) -> Self {
        Self {
            primary,
            alternatives,
            ..Self::default()
        }
    }

    fn accepts(&self, session: &SessionId) -> bool {
        self.active
            .lock()
            .expect("audio routes")
            .get(session)
            .copied()
            .unwrap_or(self.primary)
    }
}

impl EventObserver for VideoAudioInput {
    fn observe(&self, event: &EventEnvelope) {
        match &event.payload {
            RuntimeEvent::ModelFallback {
                candidate_index, ..
            } => {
                // Index zero is the primary.
                let enabled = self
                    .alternatives
                    .get(candidate_index.saturating_sub(1))
                    .copied()
                    .unwrap_or(false);
                self.active
                    .lock()
                    .expect("audio routes")
                    .insert(event.session.clone(), enabled);
            }
            RuntimeEvent::TurnCompleted { .. } | RuntimeEvent::SessionShutdown => {
                self.active
                    .lock()
                    .expect("audio routes")
                    .remove(&event.session);
            }
            _ => {}
        }
    }
}

/// Reads a project's video files using the serving provider's image limits.
#[derive(Debug, Clone)]
pub struct VideoViewTool {
    image_limits: ImageLimits,
    audio_input: Arc<VideoAudioInput>,
}

impl VideoViewTool {
    /// Constructs a reader for the active provider, with sound disabled.
    pub fn new(image_limits: ImageLimits) -> Self {
        Self {
            image_limits,
            audio_input: Default::default(),
        }
    }

    /// Enables opt-in sound only when the serving model accepts audio input.
    #[must_use]
    pub fn with_audio_input(mut self, audio_input: Arc<VideoAudioInput>) -> Self {
        self.audio_input = audio_input;
        self
    }
}

fn request(args: &Value) -> Result<Request, RuntimeError> {
    let number = |key: &str| {
        args.get(key)
            .map(|n| {
                n.as_f64()
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .ok_or_else(|| invalid(format!("`{key}` must be a nonnegative number")))
            })
            .transpose()
    };
    let start = number("start")?.unwrap_or(0.0);
    let end = number("end")?;
    if end.is_some_and(|end| end <= start) {
        return Err(invalid("`end` must be after `start`"));
    }
    let fps = number("fps")?;
    if fps == Some(0.0) {
        return Err(invalid("`fps` must be positive"));
    }
    let size = match args.get("size") {
        None => video::DEFAULT_SIZE,
        Some(n) => n
            .as_u64()
            .filter(|s| (1..=2048).contains(s))
            .ok_or_else(|| invalid("`size` must be an integer from 1 to 2048"))?
            as u32,
    };
    let audio = match args.get("audio") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(invalid("`audio` must be a boolean")),
    };
    Ok(Request {
        start,
        end,
        fps,
        size,
        audio,
    })
}

fn seconds(time: f64) -> String {
    format!("{time:.6}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

fn append_changes(text: &mut String, changes: &video::Changes) {
    if !changes.times.is_empty() {
        let times = changes
            .times
            .iter()
            .map(|t| format!("{t:.2}"))
            .collect::<Vec<_>>()
            .join(", ");
        text.push_str(&format!("\nSudden changes (s): {times}"));
        if changes.total > changes.times.len() {
            text.push_str(&format!(
                " (strongest {} of {})",
                changes.times.len(),
                changes.total
            ));
        }
    }
    if let Some(until) = changes.stopped_at {
        text.push_str(&format!("\nChanges searched only through {until:.2}s."));
    }
}

fn outcome(path: String, overview: Overview, request: &Request, audio_input: bool) -> ToolOutcome {
    let (start, end) = (request.start, request.end);
    let clip = overview.clip;
    let sound = if !clip.sound {
        "no"
    } else if !audio_input {
        "yes (not sent; this model cannot hear it)"
    } else if !request.audio {
        "yes (not sent; set audio=true to listen)"
    } else if overview.audio.is_none() {
        "yes (could not decode audio in this range)"
    } else {
        "yes"
    };
    let mut text = format!(
        "{}s · {}×{} · sound: {sound}",
        seconds(clip.duration),
        clip.width,
        clip.height
    );
    if request.audio && !clip.sound {
        text.push_str("\nThis video has no audio track.");
    }
    let audio = overview.audio.map(|audio| {
        text.push_str(&format!(
            "\nAudio: {}s ({}–{}s).",
            seconds(audio.duration),
            seconds(start),
            seconds(start + audio.duration)
        ));
        if let Some(next) = audio.resume {
            text.push_str(&format!(
                " Continue sound with video_view start={} and audio=true.",
                seconds(next)
            ));
        }
        let mut url = String::from("data:audio/wav;base64,");
        STANDARD.encode_string(audio.wav, &mut url);
        ContentPart::Audio {
            url,
            // Runtime sizing counts whole seconds; the row above uses PCM duration.
            duration_seconds: audio.duration.ceil() as _,
            transcript: None,
        }
    });
    append_changes(&mut text, &overview.changes);
    if overview.sheets.len() > 1
        || start > 0.0
        || end.is_some_and(|t| t < clip.duration)
        || overview.resume.is_some()
    {
        text.push_str(
            "\nOnly the newest pictures stay visible; note what you see before continuing.",
        );
    }
    text.push_str("\nFrame times (s), left to right then down:");
    let mut parts = Vec::new();
    for (i, sheet) in overview.sheets.into_iter().enumerate() {
        let times = sheet
            .times
            .into_iter()
            .map(seconds)
            .collect::<Vec<_>>()
            .join(", ");
        text.push_str(&format!(
            "\nSheet {} ({} columns × {} rows): {times}",
            i + 1,
            sheet.columns,
            sheet.rows
        ));
        parts.push(ContentPart::Image {
            url: sheet.data_url,
            detail: Some("high".to_owned()),
        });
    }
    if let Some(next) = overview.resume {
        let next = seconds(next);
        text.push_str(&format!("\nLimit reached: frames cover {}–{next}s. Continue with video_view start={next} and the same other options.", seconds(start)));
    }
    parts.extend(audio);
    parts.push(ContentPart::text(text));
    ToolOutcome {
        value: json!({"path": path}),
        content: parts.into(),
        is_error: false,
    }
}

#[async_trait]
impl Tool for VideoViewTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            NAME,
            "Overview, then short ranges (s) at listed changes or requested events. Size: long edge px.",
            json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "start": {"type": "number", "minimum": 0},
                    "end": {"type": "number", "minimum": 0},
                    "fps": {"type": "number", "exclusiveMinimum": 0},
                    "size": {"type": "integer", "minimum": 1, "maximum": 2048, "default": video::DEFAULT_SIZE},
                    "audio": {"type": "boolean"}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
            ToolEffects::read_only(),
        )
        .with_permission_upper_bound(PermissionSet::single(Permission::FsRead))
    }

    async fn prepare(
        &self,
        mut arguments: Value,
        ctx: &PreparationContext,
    ) -> Result<PreparedToolCall, RuntimeError> {
        let path = prepare_path_argument(&mut arguments, "path", None, ctx)?;
        Ok(PreparedToolCall::new(
            ctx.call_id.clone(),
            NAME,
            arguments,
            PermissionSet::single(Permission::FsRead),
            path.resource,
            ToolEffects::read_only(),
            ToolCallDisplay::new(format!("View Video {}", path.display)),
        ))
    }

    async fn invoke(
        &self,
        prepared: PreparedToolCall,
        ctx: &InvocationContext,
    ) -> Result<ToolOutcome, RuntimeError> {
        check_stop(ctx)?;
        let arguments = prepared.into_arguments();
        let path = resolve(ctx, require_str(&arguments, "path")?)?;
        let options = request(&arguments)?;
        let audio_input = self.audio_input.accepts(&ctx.session);
        let display = display_path(ctx, &path);
        let workspace = project_workspace(ctx)?.clone();
        let work = async {
            let (file, scan) = tokio::task::spawn_blocking(move || {
                // dup/try_clone shares the seek position on macOS. Open both
                // through the capability and reject a swap between the opens.
                let file = workspace.open_read(&path).ok()?;
                let scan = workspace.open_read(&path).ok()?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    let a = file.metadata().ok()?;
                    let b = scan.metadata().ok()?;
                    if (a.dev(), a.ino()) != (b.dev(), b.ino()) {
                        return None;
                    }
                }
                Some((file, scan))
            })
            .await
            .ok()
            .flatten()
            .ok_or("Cannot open video. Check the path and choose a readable local file.")?;
            video::cut(file, scan, &options, self.image_limits.clone(), audio_input)
                .await
                .map(|view| outcome(display, view, &options, audio_input))
        };
        let ms = ctx
            .deadline
            .remaining_millis(ctx.clock.as_ref())
            .unwrap_or(TIMEOUT_MS)
            .min(TIMEOUT_MS);
        tokio::select! {
            () = ctx.cancel.cancelled() => Err(RuntimeError::new(ErrorKind::Cancelled, "Video read cancelled")),
            result = tokio::time::timeout(Duration::from_millis(ms), work) => {
                check_stop(ctx)?;
                match result {
                    Ok(Ok(view)) => Ok(view),
                    Ok(Err(message)) => Ok(ToolOutcome::error(message)),
                    Err(_) => Ok(ToolOutcome::error("Video read timed out. Try a shorter range.")),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{call, project, text_of};
    use std::process::Command;

    fn reader() -> VideoViewTool {
        VideoViewTool::new(ImageLimits::for_provider(crate::ImageProvider::OpenAi))
    }

    fn hearing_reader() -> VideoViewTool {
        reader().with_audio_input(Arc::new(VideoAudioInput::new(true, vec![])))
    }

    fn installed() -> bool {
        for bin in ["ffmpeg", "ffprobe"] {
            if Command::new(bin).arg("-version").output().is_err() {
                eprintln!("skipping video cut: {bin} is not installed");
                return false;
            }
        }
        true
    }

    #[test]
    fn invalid_arguments_do_not_reach_the_decoder() {
        for bad in [
            json!({"start":-1}),
            json!({"start":2,"end":1}),
            json!({"fps":0}),
            json!({"size":2049}),
            json!({"size":1.1}),
            json!({"fps":"5"}),
            json!({"audio":"true"}),
            json!({"audio":1}),
            json!({"audio":null}),
        ] {
            assert!(request(&bad).is_err());
        }
        assert_eq!(request(&json!({})).unwrap().size, 320);
    }

    #[test]
    fn audio_is_optional_and_disabled_by_default() {
        let tool = reader();
        assert!(!tool.audio_input.primary);
        assert_eq!(
            tool.spec().input_schema["properties"]["audio"]["type"],
            "boolean"
        );
        assert!(!request(&json!({})).unwrap().audio);
        assert!(request(&json!({"audio":true})).unwrap().audio);
    }

    #[tokio::test]
    async fn the_read_only_view_rejects_escapes_and_guides_binary_reads_including_large_files() {
        let (dir, ctx) = project();
        let tools = crate::read_only();
        let file = std::fs::File::create(dir.path().join("clip.mp4")).unwrap();
        file.set_len(crate::support::MAX_READ_BYTES + 1).unwrap();
        let err = call(&tools, "read", json!({"path":"clip.mp4"}), &ctx)
            .await
            .unwrap_err();
        assert!(err.message.contains(NAME));
        let err = call(&tools, NAME, json!({"path":"../outside.mp4"}), &ctx)
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Workspace);
        let missing = call(&tools, NAME, json!({"path":"private.mov"}), &ctx)
            .await
            .unwrap();
        assert!(missing.is_error && !text_of(&missing).contains("private"));
    }

    #[tokio::test]
    async fn lavfi_overview_rate_continuation_and_sound() {
        if !installed() {
            return;
        }
        let (dir, ctx) = project();
        let path = dir.path().join("-clip.mp4");
        assert!(
            Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=128x72:rate=30:duration=6",
                    "-f",
                    "lavfi",
                    "-i",
                    "anullsrc=d=6",
                    "-c:v",
                    "mpeg4",
                    "-c:a",
                    "aac"
                ])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let tools = crate::read_only();
        for (args, sheets, frames, reminder) in [
            (json!({"path":"-clip.mp4"}), 1, 12, false),
            (
                json!({"path":"-clip.mp4","start":0,"end":7,"size":160}),
                1,
                48,
                false,
            ),
            (json!({"path":"-clip.mp4","start":1}), 1, 12, true),
            (json!({"path":"-clip.mp4","end":3}), 1, 12, true),
            (
                json!({"path":"-clip.mp4","start":1,"end":3,"fps":10}),
                2,
                20,
                true,
            ),
            (json!({"path":"-clip.mp4","fps":10}), 4, 48, true),
            (json!({"path":"-clip.mp4","fps":10,"size":48}), 2, 60, true),
        ] {
            let view = call(&tools, NAME, args, &ctx).await.unwrap();
            let text = text_of(&view);
            assert!(!view.is_error, "{text}");
            assert!(text.contains("128×72 · sound: yes"), "{text}");
            assert_eq!(
                view.content.as_inline().unwrap().len(),
                sheets + 1,
                "{text}"
            );
            assert_eq!(
                text.lines()
                    .filter(|line| line.starts_with("Sheet"))
                    .map(|line| line.split(", ").count())
                    .sum::<usize>(),
                frames,
                "{text}"
            );
            assert_eq!(
                text.matches("Only the newest pictures stay visible")
                    .count(),
                usize::from(reminder),
                "{text}"
            );
            assert_eq!(text.contains("start=4.8"), sheets == 4, "{text}");
            if frames == 20 {
                assert!(text.contains("1, 1.1, 1.2"), "{text}");
            }
        }
        let capable = hearing_reader();
        for (tool, args, reason) in [
            (
                reader(),
                json!({"path":"-clip.mp4", "audio":true}),
                "this model cannot hear it",
            ),
            (
                capable.clone(),
                json!({"path":"-clip.mp4"}),
                "set audio=true",
            ),
            (
                capable,
                json!({"path":"-clip.mp4", "audio":false}),
                "set audio=true",
            ),
        ] {
            let view = call(&[Arc::new(tool)], NAME, args, &ctx).await.unwrap();
            let text = text_of(&view);
            assert!(matches!(
                view.content.as_inline().unwrap(),
                [ContentPart::Image { .. }, ContentPart::Text { .. }]
            ));
            assert!(
                text.contains("sound: yes") && text.contains(reason),
                "{text}"
            );
            assert!(!text.contains("Audio:"), "{text}");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        // Remux the same source to exercise the actual display matrix, and a
        // container with an audio stream but no usable video track.
        // New ffmpeg versions no longer convert the rotate tag to a matrix.
        let help = Command::new("ffmpeg")
            .args(["-h", "full"])
            .output()
            .unwrap();
        let rotation = if String::from_utf8_lossy(&help.stdout).contains("-display_rotation") {
            &["-display_rotation:v:0", "90"][..]
        } else {
            &[]
        };
        for (name, input, options, expected) in [
            (
                "phone.mov",
                rotation,
                &["-metadata:s:v:0", "rotate=90"][..],
                "72×128",
            ),
            ("audio.m4a", &[][..], &["-vn"][..], "No video stream"),
        ] {
            let status = Command::new("ffmpeg")
                .args(["-nostdin", "-v", "error"])
                .args(input)
                .arg("-i")
                .arg(&path)
                .args(["-c", "copy"])
                .args(options)
                .arg(dir.path().join(name))
                .status()
                .unwrap();
            assert!(status.success());
            let view = call(&tools, NAME, json!({"path":name}), &ctx)
                .await
                .unwrap();
            let text = text_of(&view);
            assert!(text.contains(expected), "{text}");
        }
    }

    fn wav_samples(view: &ToolOutcome, count: usize) -> Vec<i16> {
        let [
            ContentPart::Image { .. },
            ContentPart::Audio {
                url,
                duration_seconds,
                transcript: None,
            },
            ContentPart::Text { .. },
        ] = view.content.as_inline().unwrap()
        else {
            panic!("expected one sheet and a WAV: {}", text_of(view));
        };
        assert_eq!(*duration_seconds as usize, count.div_ceil(16_000));
        let wav = STANDARD
            .decode(url.strip_prefix("data:audio/wav;base64,").unwrap())
            .unwrap();
        let word = |i: usize| u16::from_le_bytes(wav[i..i + 2].try_into().unwrap());
        let dword = |i: usize| u32::from_le_bytes(wav[i..i + 4].try_into().unwrap());
        assert_eq!(wav.len(), 44 + count * 2);
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(dword(4) as usize, wav.len() - 8);
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!((dword(16), word(20), word(22)), (16, 1, 1));
        assert_eq!((dword(24), dword(28)), (16_000, 32_000));
        assert_eq!((word(32), word(34)), (2, 16));
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(dword(40) as usize, count * 2);
        wav[44..]
            .chunks_exact(2)
            .map(|s| i16::from_le_bytes([s[0], s[1]]))
            .collect()
    }

    #[tokio::test]
    async fn lavfi_audio_seeks_resamples_and_caps_sound_independently_of_frames() {
        if !installed() {
            return;
        }
        let (dir, ctx) = project();
        // Only the middle of the stereo track has a tone. Starting the audio
        // at zero, dropping the track or failing to resample must all fail.
        let status = Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error"])
            .args(["-f", "lavfi", "-i", "color=blue:s=64x64:r=1:d=90"])
            .args([
                "-f", "lavfi", "-i",
                "sine=frequency=440:sample_rate=48000:duration=90,volume=0:enable='lt(t,9)+gte(t,71)'",
            ])
            .args(["-c:v", "mpeg4", "-c:a", "pcm_s16le", "-ac", "2"])
            .arg(dir.path().join("tone.mov"))
            .status()
            .unwrap();
        assert!(status.success());
        let tools: &[Arc<dyn Tool>] = &[Arc::new(hearing_reader())];
        let view = call(
            tools,
            NAME,
            json!({"path":"tone.mov", "start":10, "end":90, "audio":true}),
            &ctx,
        )
        .await
        .unwrap();
        let text = text_of(&view);
        assert!(!view.is_error && text.contains("sound: yes"), "{text}");
        assert!(text.contains("Audio: 60s (10–70s)."), "{text}");
        assert!(text.contains("start=70 and audio=true"), "{text}");
        assert!(
            text.contains("rows): 10, ") && text.ends_with(", 89"),
            "{text}"
        );
        let samples = wav_samples(&view, 60 * 16_000);
        for second in samples.chunks_exact(16_000) {
            let cycles = second.windows(2).filter(|s| s[0] <= 0 && s[1] > 0).count();
            assert!(cycles.abs_diff(440) <= 1, "{cycles} Hz");
            assert!(second.iter().any(|s| s.unsigned_abs() > 1_000));
        }

        // A real but silent track is different from no track. Report the
        // precise sample duration even when runtime sizing rounds up.
        let view = call(
            tools,
            NAME,
            json!({"path":"tone.mov", "start":72, "end":73.25, "audio":true}),
            &ctx,
        )
        .await
        .unwrap();
        let text = text_of(&view);
        assert!(text.contains("Audio: 1.25s (72–73.25s)."), "{text}");
        assert!(!text.contains("Continue sound"), "{text}");
        assert!(wav_samples(&view, 20_000).iter().all(|&s| s == 0));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn lavfi_small_frames_cover_three_minutes_in_four_pictures() {
        if !installed() {
            return;
        }
        let (dir, ctx) = project();
        let path = dir.path().join("survey.mkv");
        assert!(
            Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=160x90:rate=1:duration=193",
                    "-c:v",
                    "ffv1"
                ])
                .arg(path)
                .status()
                .unwrap()
                .success()
        );
        for (end, counts) in [
            (60, vec![48, 12]),
            (180, vec![48, 48, 48, 36]),
            (193, vec![48; 4]),
        ] {
            let view = call(
                &crate::read_only(),
                NAME,
                json!({"path":"survey.mkv", "size":160, "fps":1, "end":end}),
                &ctx,
            )
            .await
            .unwrap();
            let text = text_of(&view);
            assert!(!view.is_error, "{text}");
            assert_eq!(view.content.as_inline().unwrap().len(), counts.len() + 1);
            let mut time = 0;
            let mut lines = text.lines().filter(|line| line.starts_with("Sheet "));
            for count in counts {
                let expected = (time..time + count)
                    .map(|t| t.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                assert_eq!(lines.next().unwrap().split_once(": ").unwrap().1, expected);
                time += count;
            }
            assert!(lines.next().is_none());
            assert_eq!(text.contains("Limit reached"), end > 192, "{text}");
            assert_eq!(text.contains("start=192"), end > 192, "{text}");
        }
    }

    #[tokio::test]
    async fn lavfi_short_still_and_variable_frame_times_are_real() {
        if !installed() {
            return;
        }
        let (dir, ctx) = project();
        for (filter, expected) in [
            ("select=eq(n\\,0)", "rows): 0"),
            ("select=eq(n\\,0)+eq(n\\,3)+eq(n\\,7)", "rows): 0, 0.3, 0.7"),
        ] {
            assert!(
                Command::new("ffmpeg")
                    .args([
                        "-nostdin",
                        "-v",
                        "error",
                        "-y",
                        "-f",
                        "lavfi",
                        "-i",
                        "color=blue:size=64x64:rate=10:duration=1",
                        "-vf",
                        filter,
                        "-fps_mode",
                        "vfr",
                        "-c:v",
                        "mpeg4"
                    ])
                    .arg(dir.path().join("still.mp4"))
                    .status()
                    .unwrap()
                    .success()
            );
            let view = call(
                &[Arc::new(hearing_reader())],
                NAME,
                json!({"path":"still.mp4", "audio":true}),
                &ctx,
            )
            .await
            .unwrap();
            let text = text_of(&view);
            assert!(matches!(
                view.content.as_inline().unwrap(),
                [ContentPart::Image { .. }, ContentPart::Text { .. }]
            ));
            assert!(
                text.contains("sound: no")
                    && text.contains("no audio track")
                    && text.ends_with(expected),
                "{text}"
            );
        }
    }

    #[test]
    fn change_report_omits_empty_lists_and_distinguishes_limits() {
        let mut text = String::new();
        let mut changes = video::Changes {
            times: vec![],
            total: 0,
            stopped_at: None,
        };
        append_changes(&mut text, &changes);
        assert!(text.is_empty());
        changes.times = (0..40).map(|n| f64::from(n) + 0.1251).collect();
        changes.total = 42;
        changes.stopped_at = Some(50.3451);
        append_changes(&mut text, &changes);
        assert_eq!(text.trim().lines().count(), 2);
        assert!(text.contains("Sudden changes (s): 0.13, 1.13"));
        assert!(
            text.ends_with("39.13 (strongest 40 of 42)\nChanges searched only through 50.35s.")
        );
    }

    #[tokio::test]
    async fn lavfi_finds_brief_events_not_constant_motion() {
        if !installed() {
            return;
        }
        let (dir, ctx) = project();
        // Draw HI without depending on fonts or the optional drawtext filter.
        // A square moves two pixels per frame and changes between colors of
        // nearly identical luma (dark red and blue). A VFR gap before the
        // ten-frame flash shifts it 100 ms later than its frame index suggests.
        let filter = "[0][1]overlay=x='abs(mod(n*2,280)-140)':y=60,\
            drawbox=x=20:y=10:w=10:h=30:t=fill:c=white:enable='between(n,30,59)',\
            drawbox=x=30:y=20:w=10:h=10:t=fill:c=white:enable='between(n,30,59)',\
            drawbox=x=40:y=10:w=10:h=30:t=fill:c=white:enable='between(n,30,59)',\
            drawbox=x=60:y=10:w=10:h=30:t=fill:c=white:enable='between(n,30,59)',\
            drawbox=c=white:t=fill:enable='between(n,90,99)',\
            setpts='PTS+if(gte(N,75),3,0)'";
        let status = Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error"])
            .args(["-f", "lavfi", "-i", "color=gray:s=160x90:r=30:d=6"])
            .args([
                "-f",
                "lavfi",
                "-i",
                "color=0x610000:s=20x20:r=30:d=6,drawbox=c=blue:t=fill:enable='gte(n,135)'",
            ])
            .args([
                "-filter_complex",
                filter,
                "-fps_mode",
                "vfr",
                "-c:v",
                "ffv1",
            ])
            .arg(dir.path().join("events.mkv"))
            .status()
            .unwrap();
        assert!(status.success());
        for (args, expected) in [
            (
                json!({"path":"events.mkv"}),
                Some("Sudden changes (s): 1.00, 2.00, 3.10, 3.43, 4.60"),
            ),
            // The sheets stop after 48 frames. The scan still reaches 4.6 s.
            (
                json!({"path":"events.mkv", "start":2.5, "end":5, "fps":30}),
                Some("Sudden changes (s): 3.10, 3.43, 4.60"),
            ),
            (json!({"path":"events.mkv", "end":0.9}), None),
        ] {
            let view = call(&crate::read_only(), NAME, args, &ctx).await.unwrap();
            let text = text_of(&view);
            assert!(!view.is_error && !text.contains("searched only"), "{text}");
            let line = text.lines().find(|line| line.starts_with("Sudden changes"));
            assert_eq!(line, expected, "{text}");
        }
    }

    #[tokio::test]
    async fn playlists_and_corrupt_files_are_not_decoder_instructions_or_diagnostics() {
        if !installed() {
            return;
        }
        let (dir, ctx) = project();
        for bytes in [
            "ffconcat version 1.0\nfile '/private/hidden'\n",
            "#EXTM3U\n/private/hidden\n",
            "broken bytes",
        ] {
            std::fs::write(dir.path().join("private.mp4"), bytes).unwrap();
            let view = call(
                &crate::read_only(),
                NAME,
                json!({"path":"private.mp4"}),
                &ctx,
            )
            .await
            .unwrap();
            assert!(view.is_error);
            let text = text_of(&view);
            assert!(!text.contains("private") && text.contains("MP4"), "{text}");
        }
    }
}
