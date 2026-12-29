//! Local video decoding. Only the approved file handle crosses the process
//! boundary; the two pipes carry bounded output, never filenames for later I/O.

use std::fs::File;
use std::io::Seek;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use image::{GenericImage, ImageBuffer, Rgb, RgbImage, codecs::jpeg::JpegEncoder};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::image_preparation::{fitted_dimensions, image_fits};
use crate::{ImageLimits, prepare_image};

const EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "avi", "webm", "mpeg", "mpg", "flv", "wmv", "ogv", "3gp", "mts",
    "m2ts",
];
const FORMATS: &str = "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,mpeg,mpegts,flv,ogg,asf";
const MAX_LOG: usize = 256 * 1024;
const MAX_RAW: usize = 108 * 1024 * 1024; // four 3072² RGB sheets
// Four sheets, less the space used by sound, fit within a 20 MB base64
// request with room for text.
const MAX_JPEG: usize = 3_500_000;
const MAX_SHEETS: usize = 4;
const AUDIO_HZ: u32 = 16_000;
const MAX_AUDIO_SECONDS: f64 = 60.0;
const PCM_BYTES_PER_SECOND: u32 = AUDIO_HZ * 2; // mono signed 16-bit samples
pub(crate) const DEFAULT_SIZE: u32 = 320;
const DEFAULT_PER_SHEET: usize = 12;
const MAX_PER_SHEET: usize = 48;
const COMPACT_EDGE: u32 = 1536;
const SECOND: u64 = 1_000_000;
const US: f64 = SECOND as f64;
const BROKEN: &str = "Cannot decode video. Check the file or export it as a self-contained MP4.";
const SMALLER: &str = "Video exceeds image limits. Retry with a smaller size.";
const INSTALL: &str = "Missing ffmpeg or ffprobe. Install FFmpeg (brew install ffmpeg or apt install ffmpeg) on PATH.";

type Result<T> = std::result::Result<T, &'static str>;

/// A hint for refused binary reads, never authority to open a file.
pub(crate) fn looks_like_video(path: &Path, prefix: &[u8]) -> bool {
    if prefix.starts_with(b"\x1a\x45\xdf\xa3") {
        return true; // Matroska / WebM
    }
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    crate::support::looks_binary(prefix)
        && (matches!(prefix.get(4..8), Some(b"ftyp" | b"moov" | b"mdat"))
            || prefix.get(8..12) == Some(b"AVI ")
            || EXTENSIONS.iter().any(|name| ext.eq_ignore_ascii_case(name)))
}

pub(crate) struct Request {
    pub start: f64,
    pub end: Option<f64>,
    pub fps: Option<f64>,
    pub size: u32,
    pub audio: bool,
}

pub(crate) struct Clip {
    pub width: u32,
    pub height: u32,
    pub duration: f64,
    pub sound: bool,
    stream: u64,
    frame_period: f64,
}

pub(crate) struct Sheet {
    pub columns: u32,
    pub rows: u32,
    pub times: Vec<f64>,
    pub data_url: String,
}

pub(crate) struct Audio {
    pub wav: Vec<u8>,
    pub duration: f64,
    pub resume: Option<f64>,
}

pub(crate) struct Overview {
    pub clip: Clip,
    pub sheets: Vec<Sheet>,
    pub audio: Option<Audio>,
    pub resume: Option<f64>,
    pub changes: Changes,
}

async fn bounded(pipe: impl AsyncRead + Unpin, max: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| BROKEN)?;
    if bytes.len() > max {
        return Err("Video decoder output limit reached. Try a shorter range or smaller size.");
    }
    Ok(bytes)
}

fn spawn(file: File, program: &str, before: &[&str], after: &[&str]) -> Result<Child> {
    // No inherited FFREPORT (would create a log), credentials or project-relative executables.
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(std::env::split_paths(&path).filter(|p| p.is_absolute()))
        .map_err(|_| INSTALL)?;
    if path.is_empty() {
        return Err(INSTALL);
    }
    Command::new(program)
        .env_clear()
        .env("PATH", path)
        .args(before)
        // A seekable absolute file path on Linux and macOS. Reopening the
        // workspace path here would race symlink swaps after approval.
        .args([
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            FORMATS,
            "-i",
            "/dev/fd/0",
        ])
        .args(after)
        .stdin(Stdio::from(file))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| INSTALL)
}

async fn run(mut child: Child, max: usize) -> Result<(Vec<u8>, Vec<u8>)> {
    // Drain both pipes concurrently. Any error, timeout or dropped call also
    // drops the child, even if the decoder has filled the other pipe.
    let (bytes, log, status) = tokio::try_join!(
        bounded(child.stdout.take().ok_or(BROKEN)?, max),
        bounded(child.stderr.take().ok_or(BROKEN)?, MAX_LOG),
        async { child.wait().await.map_err(|_| BROKEN) }
    )?;
    if !status.success() {
        return Err(BROKEN);
    }
    Ok((bytes, log))
}

fn metadata(data: &[u8]) -> Result<Clip> {
    let probe: Value = serde_json::from_slice(data).map_err(|_| BROKEN)?;
    let streams = probe["streams"].as_array().ok_or(BROKEN)?;
    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1)
        .ok_or("No video stream. Choose a file with a video track, not audio or cover art.")?;
    let dimension = |key: &str| {
        video[key]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or(BROKEN)
    };
    let (mut width, mut height) = (dimension("width")?, dimension("height")?);
    // ffmpeg autorotates before the scale filter.
    let rotation = video["side_data_list"]
        .as_array()
        .and_then(|items| items.iter().find_map(|item| item["rotation"].as_i64()))
        .unwrap_or(0);
    if rotation.rem_euclid(180) == 90 {
        std::mem::swap(&mut width, &mut height);
    }
    let duration = [&video["duration"], &probe["format"]["duration"]]
        .into_iter()
        .filter_map(|v| v.as_str()?.parse::<f64>().ok())
        .find(|n| *n > 0.0 && *n < i64::MAX as f64 / US)
        .ok_or(BROKEN)?;
    let frame_period = video["avg_frame_rate"]
        .as_str()
        .and_then(|rate| {
            let (num, den) = rate.split_once('/')?;
            Some(den.parse::<f64>().ok()? / num.parse::<f64>().ok()?)
        })
        .filter(|n| n.is_finite() && *n > 0.0)
        .unwrap_or(0.0);
    Ok(Clip {
        width,
        height,
        duration,
        sound: streams.iter().any(|s| s["codec_type"] == "audio"),
        stream: video["index"].as_u64().ok_or(BROKEN)?,
        frame_period,
    })
}

struct Samples {
    step: f64,
    until: f64,
    resume: Option<f64>,
}

impl Samples {
    fn new(clip: &Clip, request: &Request, capacity: usize) -> Result<Self> {
        let start = request.start;
        let end = request.end.unwrap_or(clip.duration).min(clip.duration);
        let span = end - start;
        if span <= 0.0 {
            return Err("Empty video range. Set start before the clip ends and end after start.");
        }
        // Leave room for the last real frame. Never stretch a short clip by
        // duplicating frames, or redistribute an oversized request to fit.
        let step = match request.fps {
            Some(fps) => 1.0 / fps,
            None => {
                let tail = clip
                    .frame_period
                    .max(span * 0.02)
                    .min(span / capacity as f64);
                (span - tail) / (capacity - 1) as f64
            }
        };
        let next = start + capacity as f64 * step;
        let resume = (next + 0.5 / US < end).then_some(next);
        Ok(Self {
            step,
            until: resume.unwrap_or(end),
            resume,
        })
    }

    fn filter(&self, start: f64, w: u32, h: u32) -> String {
        // Keep the first actual frame in each nonempty time bucket. Unlike
        // `fps`, select neither synthesizes timestamps nor fills VFR gaps.
        let first = (start * US).round() as u64;
        let end = (self.until * US).round() as u64;
        let step = (self.step * US).clamp(1.0, i64::MAX as f64);
        format!(
            "settb=AVTB,trim=start_pts={first}:end_pts={end},\
             select='isnan(prev_pts)+gt(floor((pts-{first}+0.5)/{step}),\
             floor((prev_pts-{first}+0.5)/{step}))',scale={w}:{h},showinfo=checksum=0"
        )
    }
}

// Both filters use AVTB, so the integer pts is an absolute microsecond time.
fn timestamp(line: &str) -> Option<u64> {
    line.strip_prefix("[Parsed_showinfo_")?
        .split_once(" pts:")?
        .1
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn timestamps(log: &[u8]) -> Vec<f64> {
    String::from_utf8_lossy(log)
        .lines()
        .filter_map(timestamp)
        .map(|pts| pts as f64 / US)
        .collect()
}

const MAX_CHANGES: usize = 40;
const SCAN_FRAMES: usize = 65_536;
const SCAN_TIME: Duration = Duration::from_secs(15);

pub(crate) struct Changes {
    pub times: Vec<f64>,
    pub total: usize,
    pub stopped_at: Option<f64>,
}

// Each of the three planes contains one mean per 10×10 block. Do not
// average the differences across channels: equal-luma changes matter too.
const BLOCKS: usize = 16 * 9 * 3;
fn difference(previous: &[u8; BLOCKS], current: &[u8; BLOCKS]) -> u8 {
    previous
        .iter()
        .zip(current)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0)
}

// Twice the median preserves the half step for even-sized neighborhoods.
fn twice_median(counts: &[usize; 256], len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let mut seen = 0;
    let mut lower = 0;
    for (value, count) in counts.iter().enumerate() {
        if seen <= (len - 1) / 2 {
            lower = value;
        }
        seen += count;
        if seen > len / 2 {
            return lower + value;
        }
    }
    unreachable!("histogram length mismatch")
}

fn detect(pts: &[u64], scores: &[u8], stopped_at: Option<f64>) -> Changes {
    // Slide a histogram over real time, not frame indices. Even a burst of
    // thousands of frames in a second costs constant work per frame.
    let mut counts = [0; 256];
    let (mut left, mut right) = (0, 0);
    let mut peaks: Vec<(u64, u8)> = Vec::new();
    for (&time, &score) in pts.iter().zip(scores) {
        while right < pts.len() && pts[right] <= time.saturating_add(SECOND) {
            counts[scores[right] as usize] += 1;
            right += 1;
        }
        while pts[left] < time.saturating_sub(SECOND) {
            counts[scores[left] as usize] -= 1;
            left += 1;
        }
        if score < 6 {
            continue;
        }
        counts[score as usize] -= 1;
        let median_twice = twice_median(&counts, right - left - 1);
        counts[score as usize] += 1;
        if 2 * usize::from(score) < 3 * median_twice + 6 {
            continue;
        }
        if let Some(last) = peaks.last_mut().filter(|last| time - last.0 < SECOND / 10) {
            if score > last.1 {
                *last = (time, score);
            }
        } else {
            peaks.push((time, score));
        }
    }
    let total = peaks.len();
    if total > MAX_CHANGES {
        peaks.sort_by_key(|&(_, score)| std::cmp::Reverse(score));
        peaks.truncate(MAX_CHANGES);
        peaks.sort_unstable_by_key(|&(time, _)| time);
    }
    Changes {
        times: peaks.into_iter().map(|(t, _)| t as f64 / US).collect(),
        total,
        stopped_at,
    }
}

async fn scan(file: File, start: f64, end: f64, stream: u64) -> Result<Changes> {
    // Area sampling avoids aliasing smooth motion into sudden jumps. A second
    // exact 10:1 area reduction averages each block in planar RGB before the
    // pipe. Keep only two 432-byte grids plus scalar scores and timestamps.
    let filter = format!(
        "settb=AVTB,trim=start_pts={:.0}:end_pts={:.0},\
        scale=160:90:flags=area,format=gbrp,scale=16:9:flags=area,showinfo=checksum=0",
        start * US,
        end * US
    );
    let mut child = decoder(file, start, end, stream, &filter, SCAN_FRAMES + 1, "gbrp")?;
    let mut frames = BufReader::new(child.stdout.take().ok_or(BROKEN)?);
    let log = child.stderr.take().ok_or(BROKEN)?.take(32 * 1024 * 1024);
    let mut lines = BufReader::new(log).lines();
    let mut pts = Vec::new();
    let mut scores = Vec::new();
    // Read independently: stdout may buffer several grids while showinfo
    // is already logging the next timestamp. Only use complete pairs.
    let read = async {
        tokio::try_join!(
            async {
                let (mut prev, mut next) = ([0; BLOCKS], [0; BLOCKS]);
                for i in 0..=SCAN_FRAMES {
                    if frames.fill_buf().await?.is_empty() {
                        break;
                    }
                    frames.read_exact(&mut next).await?;
                    if i != 0 {
                        scores.push(difference(&prev, &next));
                    }
                    std::mem::swap(&mut prev, &mut next);
                }
                Ok::<_, std::io::Error>(())
            },
            async {
                while let Some(line) = lines.next_line().await? {
                    if let Some(time) = timestamp(&line) {
                        if pts.last().is_some_and(|&previous| time < previous)
                            || pts.len() > SCAN_FRAMES
                        {
                            return Err(std::io::ErrorKind::InvalidData.into());
                        }
                        pts.push(time);
                    }
                }
                Ok(())
            },
            child.wait()
        )
    };
    let complete = matches!(tokio::time::timeout(SCAN_TIME, read).await, Ok(Ok((_, _, status))) if status.success());
    drop(child); // kill_on_drop on timeout or a pipe error
    Ok(finish_scan(start, &pts, &scores, complete))
}

fn finish_scan(start: f64, pts: &[u64], scores: &[u8], complete: bool) -> Changes {
    // The first frame has no score. Read one extra to distinguish hitting
    // the cap exactly at EOF from stopping with more frames to inspect.
    let stopped = !complete || pts.len() > SCAN_FRAMES || scores.len() + 1 != pts.len();
    let n = pts.len().min(scores.len() + 1).min(SCAN_FRAMES);
    let paired = &pts[..n];
    let until = stopped.then(|| paired.last().map_or(start, |t| *t as f64 / US));
    let times = paired.get(1..).unwrap_or_default();
    detect(times, &scores[..times.len()], until)
}

#[derive(Clone, Copy, Debug)]
struct Layout {
    count: usize,
    columns: u32,
    rows: u32,
    width: u32,
    height: u32,
}

fn layout(w: u32, h: u32, count: usize, limits: &ImageLimits) -> Result<Layout> {
    // Prefer full rows, then the most nearly square sheet. One black pixel
    // separates adjacent cells; no labels cover the source pixels.
    let compact = w.max(h) < DEFAULT_SIZE;
    let max_count = if compact {
        MAX_PER_SHEET
    } else {
        DEFAULT_PER_SHEET
    };
    for n in (1..=count.min(max_count) as u32).rev() {
        let best = (1..=n)
            .filter_map(|columns| {
                let rows = n.div_ceil(columns);
                let width = columns * (w + 1) - 1;
                let height = rows * (h + 1) - 1;
                if compact && width.max(height) > COMPACT_EDGE {
                    return None;
                }
                (fitted_dimensions(width, height, limits).ok()? == (width, height)).then_some(
                    Layout {
                        count: n as usize,
                        columns,
                        rows,
                        width,
                        height,
                    },
                )
            })
            .min_by_key(|l| (l.columns * l.rows, l.width.abs_diff(l.height)));
        if let Some(best) = best {
            return Ok(best);
        }
    }
    Err(SMALLER)
}

fn sheets(
    pixels: Vec<u8>,
    times: Vec<f64>,
    w: u32,
    h: u32,
    limits: &ImageLimits,
    max_jpeg: usize,
) -> Result<(Vec<Sheet>, Option<f64>)> {
    let stride = (w * h * 3) as usize;
    if times.is_empty() || times.len() * stride != pixels.len() {
        return Err(BROKEN);
    }
    let mut sheets = Vec::new();
    let mut offset = 0;
    let mut per_sheet = MAX_PER_SHEET;
    while offset < times.len() && sheets.len() < MAX_SHEETS {
        let grid = layout(w, h, per_sheet.min(times.len() - offset), limits)?;
        let mut sheet = RgbImage::new(grid.width, grid.height);
        for i in 0..grid.count {
            let at = (offset + i) * stride;
            let frame = ImageBuffer::<Rgb<u8>, _>::from_raw(w, h, &pixels[at..at + stride])
                .ok_or(BROKEN)?;
            sheet
                .copy_from(
                    &frame,
                    i as u32 % grid.columns * (w + 1),
                    i as u32 / grid.columns * (h + 1),
                )
                .map_err(|_| BROKEN)?;
        }
        let mut bytes = Vec::new();
        JpegEncoder::new_with_quality(&mut bytes, 85)
            .encode_image(&sheet)
            .map_err(|_| BROKEN)?;
        // Check encoded bytes before preparation can shrink the cells.
        if bytes.len() > max_jpeg || !image_fits(&bytes, limits) {
            per_sheet = grid.count / 2;
            continue;
        }
        let image = prepare_image(&bytes, limits).map_err(|_| SMALLER)?;
        sheets.push(Sheet {
            columns: grid.columns,
            rows: grid.rows,
            times: times[offset..offset + grid.count].to_vec(),
            data_url: image.data_url,
        });
        offset += grid.count;
    }
    Ok((sheets, times.get(offset).copied()))
}

fn decoder(
    file: File,
    start: f64,
    until: f64,
    stream: u64,
    filter: &str,
    frames: usize,
    format: &str,
) -> Result<Child> {
    spawn(
        file,
        "ffmpeg",
        &[
            "-nostdin",
            "-hide_banner",
            "-nostats",
            "-copyts",
            "-start_at_zero",
            "-filter_threads",
            "1",
            "-threads",
            "8",
            "-ss",
            &format!("{start:.6}"),
            "-t",
            &format!("{:.6}", until - start),
        ],
        &[
            "-map",
            &format!("0:{stream}"),
            "-vf",
            filter,
            "-frames:v",
            &frames.to_string(),
            "-fps_mode",
            "passthrough",
            "-threads",
            "1",
            "-pix_fmt",
            format,
            "-f",
            "rawvideo",
            "pipe:1",
        ],
    )
}

async fn extract_audio(file: &File, start: f64, end: f64) -> Result<Audio> {
    let span = (end - start).min(MAX_AUDIO_SECONDS);
    let samples = (span * f64::from(AUDIO_HZ)).round() as usize;
    // Input seeking rebases timestamps to the requested start. Preserve delays
    // as silence and cap the resampled output independently of packet sizes.
    let filter = format!("aresample={AUDIO_HZ}:async=1:first_pts=0,atrim=end_sample={samples}");
    let child = spawn(
        file.try_clone().map_err(|_| BROKEN)?,
        "ffmpeg",
        &[
            "-nostdin",
            "-v",
            "error",
            "-ss",
            &format!("{start:.6}"),
            "-t",
            &format!("{span:.6}"),
        ],
        &[
            "-map", "0:a:0", "-af", &filter, "-ac", "1", "-f", "s16le", "pipe:1",
        ],
    )?;
    let (pcm, _) = run(child, samples * 2).await?;
    if pcm.is_empty() || !pcm.len().is_multiple_of(2) {
        return Err(BROKEN);
    }

    // ffmpeg cannot backpatch RIFF lengths on a pipe. Wrap the bounded PCM
    // here so the header and the reported duration use the actual byte count.
    let len = pcm.len() as u32;
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&AUDIO_HZ.to_le_bytes());
    wav.extend_from_slice(&PCM_BYTES_PER_SECOND.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes()); // block alignment
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&len.to_le_bytes());
    wav.extend_from_slice(&pcm);
    Ok(Audio {
        wav,
        duration: f64::from(len) / f64::from(PCM_BYTES_PER_SECOND),
        resume: (end - start > MAX_AUDIO_SECONDS).then_some(start + MAX_AUDIO_SECONDS),
    })
}

pub(crate) async fn cut(
    mut file: File,
    scan_file: File,
    request: &Request,
    limits: ImageLimits,
    audio_input: bool,
) -> Result<Overview> {
    // ffprobe has no -nostdin option or interactive command reader.
    let fields = "format=duration:stream=index,codec_type,width,height,duration,avg_frame_rate:\
                  stream_disposition=attached_pic:stream_side_data=rotation";
    let probe = spawn(
        file.try_clone().map_err(|_| BROKEN)?,
        "ffprobe",
        &["-v", "error", "-of", "json", "-show_entries", fields],
        &[],
    )?;
    let (data, _) = run(probe, MAX_LOG).await?;
    file.rewind().map_err(|_| BROKEN)?;
    let clip = metadata(&data)?;
    let scale = f64::from(request.size) / f64::from(clip.width.max(clip.height));
    let scaled = |n| (f64::from(n) * scale).round().max(1.0) as u32;
    let (w, h) = (scaled(clip.width), scaled(clip.height));
    let per_sheet = layout(w, h, MAX_PER_SHEET, &limits)?.count;
    let mut capacity = per_sheet * MAX_SHEETS;
    if request.fps.is_none() {
        // Fill one sheet for an overview. Large cells may need several sheets
        // for the usual 12 samples, but never exceed the four-sheet limit.
        capacity = capacity.min(per_sheet.max(DEFAULT_PER_SHEET));
    }
    let samples = Samples::new(&clip, request, capacity)?;
    let end = request.end.unwrap_or(clip.duration).min(clip.duration);
    // Reuse the approved handle sequentially: dup shares the seek position
    // on macOS. An undecodable sound track must not cost us the pictures.
    let audio = if request.audio && audio_input && clip.sound {
        let audio = extract_audio(&file, request.start, end).await.ok();
        file.rewind().map_err(|_| BROKEN)?;
        audio
    } else {
        None
    };
    let max_jpeg = MAX_JPEG
        - audio
            .as_ref()
            .map_or(0, |a| a.wav.len().div_ceil(MAX_SHEETS));
    let frames = async {
        let child = decoder(
            file,
            request.start,
            samples.until,
            clip.stream,
            &samples.filter(request.start, w, h),
            capacity,
            "rgb24",
        )?;
        let (pixels, log) = run(child, MAX_RAW.min(capacity * (w * h * 3) as usize)).await?;
        let times = timestamps(&log);
        tokio::task::spawn_blocking(move || sheets(pixels, times, w, h, &limits, max_jpeg))
            .await
            .map_err(|_| BROKEN)?
    };
    // The change search covers the requested interval, not just the prefix
    // that fits on the sheets. A failed cut drops both decoder futures.
    let ((sheets, next), changes) =
        tokio::try_join!(frames, scan(scan_file, request.start, end, clip.stream))?;
    Ok(Overview {
        clip,
        sheets,
        audio,
        resume: next.or(samples.resume),
        changes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EncodedSizeLimit, ImageProvider};

    fn clip() -> Clip {
        metadata(br#"{"streams":[{"index":2,"codec_type":"video","width":1920,"height":1080,"avg_frame_rate":"30/1","side_data_list":[{"rotation":-90}]},{"codec_type":"audio"}],"format":{"duration":"180.0"}}"#).unwrap()
    }

    #[test]
    fn changes_use_the_largest_channel_delta_and_a_two_sided_time_window() {
        let mut a = [100; BLOCKS];
        let mut b = a;
        a[144] = 255;
        b[288] = 255;
        assert_eq!(difference(&a, &b), 155);
        let pts = [0, 200_000, 700_000, 800_000, 1_700_000];
        // Other scores within ±1 s have median 2.5. 10 is below
        // 3 * 2.5 + 3, but 11 passes. Reaching 6 is also mandatory.
        assert!(detect(&pts, &[1, 2, 10, 3, 4], None).times.is_empty());
        assert_eq!(detect(&pts, &[1, 2, 11, 3, 4], None).times, [0.7]);
        assert!(detect(&pts, &[0, 0, 5, 0, 0], None).times.is_empty());
        assert_eq!(detect(&pts, &[1, 1, 6, 1, 1], None).times, [0.7]);
        assert!(detect(&pts, &[26; 5], None).times.is_empty());
    }

    #[test]
    fn nearby_peaks_merge_before_keeping_the_strongest_in_time_order() {
        let pts = [
            0, 100_000, 150_000, 250_000, 300_000, 400_000, 500_000, 600_000,
        ];
        assert_eq!(
            detect(&pts, &[0, 90, 100, 80, 0, 0, 0, 0], None).times,
            [0.15, 0.25]
        );
        let pts: Vec<_> = (0..42).map(|i| i * SECOND * 2).collect();
        let mut scores = vec![50; pts.len()];
        scores[1] = 6;
        scores[27] = 7;
        scores[41] = 250;
        let changes = detect(&pts, &scores, Some(82.0));
        assert_eq!(changes.total, 42);
        assert_eq!(changes.times.len(), 40);
        assert_eq!(changes.times.last(), Some(&82.0));
        assert!(changes.times.windows(2).all(|w| w[0] < w[1]));
        assert!(!changes.times.contains(&2.0) && !changes.times.contains(&54.0));
    }

    #[test]
    fn a_stopped_scan_keeps_only_timestamps_with_complete_frames() {
        let pts = [10_000_000, 10_015_000, 10_320_000, 10_400_000, 10_910_000];
        let partial = finish_scan(10., &pts, &[0, 90, 0], false);
        assert_eq!(partial.times, [10.32]);
        assert_eq!(partial.stopped_at, Some(10.4));
        assert_eq!(finish_scan(10., &[], &[], false).stopped_at, Some(10.));
        let pts: Vec<_> = (0..=SCAN_FRAMES as u64).map(|n| n * 10_000).collect();
        let capped = finish_scan(0., &pts, &vec![0; SCAN_FRAMES], true);
        assert_eq!(capped.stopped_at, Some(655.35));
    }

    #[test]
    fn overview_and_range_include_the_start_and_reach_the_tail() {
        let clip = clip();
        assert_eq!(
            (clip.width, clip.height, clip.stream, clip.sound),
            (1080, 1920, 2, true)
        );
        let mut req = Request {
            start: 0.,
            end: None,
            fps: None,
            size: 320,
            audio: false,
        };
        let full = Samples::new(&clip, &req, 12).unwrap();
        assert!(full.resume.is_none());
        assert!((175.0..180.).contains(&(11.0 * full.step)));
        req.start = 32.0;
        req.end = Some(34.0);
        let range = Samples::new(&clip, &req, 12).unwrap();
        assert!((33.9..34.0).contains(&(req.start + 11.0 * range.step)));
        req.fps = Some(10.0);
        let close = Samples::new(&clip, &req, 48).unwrap();
        assert_eq!((close.step, close.until, close.resume), (0.1, 34.0, None));
        req.end = None;
        for capacity in [4, 16, 48, 192] {
            let first = Samples::new(&clip, &req, capacity).unwrap();
            assert_eq!(first.resume, Some(32.0 + capacity as f64 / 10.));
        }
        req.start = 180.0;
        assert!(Samples::new(&clip, &req, 48).is_err());
    }

    #[test]
    fn real_pts_not_inferred_rate_and_no_private_diagnostics() {
        assert_eq!(timestamps(b"[Parsed_showinfo_3 @ x] n: 0 pts: 100000 pts_time:0.1\nother pts: 9\n[Parsed_showinfo_3 @ x] n: 1 pts: 433333 pts_time:0.433333"), [0.1,0.433333]);
        assert_eq!(metadata(b"broken /private/path").err(), Some(BROKEN));
        assert!(metadata(br#"{"streams":[{"codec_type":"audio"},{"codec_type":"video","disposition":{"attached_pic":1}}]}"#).err().unwrap().contains("No video stream"));
        assert!(INSTALL.contains("install ffmpeg"));
    }

    #[test]
    fn grid_respects_separators_orientation_edge_and_tile_budgets() {
        let mut limits = ImageLimits::for_provider(ImageProvider::OpenAi);
        let g = layout(320, 180, 48, &limits).unwrap();
        assert_eq!(
            (g.count, g.columns, g.rows, g.width, g.height),
            (12, 3, 4, 962, 723)
        );
        let g = layout(180, 320, 12, &limits).unwrap();
        assert_eq!((g.columns, g.rows), (4, 3));
        limits.max_long_edge = 640; // two frames plus the gap cannot fit
        assert_eq!(layout(320, 180, 12, &limits).unwrap().count, 3);
        limits.tile_budget = Some(60);
        assert_eq!(layout(320, 180, 12, &limits).unwrap().count, 1);
        limits.tile_budget = Some(59);
        assert_eq!(layout(320, 180, 12, &limits).unwrap_err(), SMALLER);
    }

    #[test]
    fn smaller_cells_fill_the_sheet_without_exceeding_its_edge_or_provider_limits() {
        let mut limits = ImageLimits::for_provider(ImageProvider::OpenAi);
        for (w, h, expected) in [
            (160, 90, 48),
            (90, 160, 48),
            (256, 144, 48),
            (256, 256, 25),
            (319, 319, 16),
            (320, 320, 12),
            (400, 200, 12),
        ] {
            let g = layout(w, h, 192, &limits).unwrap();
            assert_eq!(g.count, expected, "{w}×{h}");
            assert!(g.width.max(g.height) <= 1536, "{g:?}");
        }
        limits.max_long_edge = 480;
        assert_eq!(layout(160, 90, 48, &limits).unwrap().count, 10);
        limits.tile_budget = Some(30);
        assert_eq!(layout(160, 90, 48, &limits).unwrap().count, 2);
    }

    #[test]
    fn four_sheets_retain_order_and_report_the_first_omitted_time() {
        let limits = ImageLimits::for_provider(ImageProvider::Other);
        let times: Vec<_> = (0..193).map(|n| n as f64 / 5.).collect();
        let (sheets, next) = sheets(
            vec![0; 193 * 8 * 4 * 3],
            times.clone(),
            8,
            4,
            &limits,
            MAX_JPEG,
        )
        .unwrap();
        assert_eq!(sheets.len(), 4);
        for (i, s) in sheets.iter().enumerate() {
            assert_eq!(s.times, times[i * 48..i * 48 + 48]);
        }
        assert_eq!(next, Some(38.4));
    }

    #[test]
    fn a_byte_limit_splits_instead_of_downsampling() {
        let mut limits = ImageLimits::for_provider(ImageProvider::Other);
        let pixels = (0..12 * 64 * 64 * 3).map(|i| (i * 47) as u8).collect();
        limits.max_encoded_bytes = Some(EncodedSizeLimit::Bytes(10_000));
        let (sheets, _) = sheets(
            pixels,
            (0..12).map(f64::from).collect(),
            64,
            64,
            &limits,
            MAX_JPEG,
        )
        .unwrap();
        assert!(sheets.len() > 1);
        for sheet in sheets {
            let header = crate::describe_image_url(&sheet.data_url);
            assert_eq!(
                header.dimensions,
                Some((sheet.columns * 65 - 1, sheet.rows * 65 - 1))
            );
        }
    }

    #[tokio::test]
    async fn decoder_pipe_rejects_one_byte_over_budget() {
        assert_eq!(bounded(&b"abc"[..], 3).await.unwrap(), b"abc");
        assert!(
            bounded(&b"abcd"[..], 3)
                .await
                .unwrap_err()
                .contains("limit")
        );
    }
}
