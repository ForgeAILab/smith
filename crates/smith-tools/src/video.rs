//! Local video decoding. Only the approved file handle crosses the process
//! boundary; the two pipes carry bounded output, never filenames for later I/O.

use std::fs::File;
use std::io::Seek;
use std::path::Path;
use std::process::Stdio;

use image::{GenericImage, ImageBuffer, Rgb, RgbImage, codecs::jpeg::JpegEncoder};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use crate::image_preparation::{fitted_dimensions, image_fits};
use crate::{ImageLimits, prepare_image};

const EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "avi", "webm", "mpeg", "mpg", "flv", "wmv", "ogv", "3gp", "mts",
    "m2ts",
];
const FORMATS: &str = "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,mpeg,mpegts,flv,ogg,asf";
const MAX_LOG: usize = 256 * 1024;
const MAX_RAW: usize = 108 * 1024 * 1024; // four 3072² RGB sheets
// Even four sheets fit within a 20 MB base64 request with room for text.
const MAX_JPEG: usize = 3_500_000;
const MAX_SHEETS: usize = 4;
const PER_SHEET: usize = 12;
const US: f64 = 1_000_000.0;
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

pub(crate) struct Overview {
    pub clip: Clip,
    pub sheets: Vec<Sheet>,
    pub resume: Option<f64>,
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

async fn run(
    file: File,
    program: &str,
    before: &[&str],
    after: &[&str],
    max: usize,
) -> Result<(Vec<u8>, Vec<u8>)> {
    // No inherited FFREPORT (would create a log), credentials or project-relative executables.
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(std::env::split_paths(&path).filter(|p| p.is_absolute()))
        .map_err(|_| INSTALL)?;
    if path.is_empty() {
        return Err(INSTALL);
    }
    let mut child = Command::new(program)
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
        .map_err(|_| INSTALL)?;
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
        let tail = clip
            .frame_period
            .max(span * 0.02)
            .min(span / PER_SHEET as f64);
        let step = request
            .fps
            .map_or((span - tail) / (PER_SHEET - 1) as f64, |fps| 1.0 / fps);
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

fn timestamps(log: &[u8]) -> Vec<f64> {
    String::from_utf8_lossy(log)
        .lines()
        .filter(|line| line.starts_with("[Parsed_showinfo_"))
        .filter_map(|line| {
            line.split_once(" pts:")?
                .1
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
        })
        .map(|pts| pts as f64 / US)
        .collect()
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
    for n in (1..=count.min(PER_SHEET) as u32).rev() {
        let best = (1..=n)
            .filter_map(|columns| {
                let rows = n.div_ceil(columns);
                let width = columns * (w + 1) - 1;
                let height = rows * (h + 1) - 1;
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
) -> Result<(Vec<Sheet>, Option<f64>)> {
    let stride = (w * h * 3) as usize;
    if times.is_empty() || times.len() * stride != pixels.len() {
        return Err(BROKEN);
    }
    let mut sheets = Vec::new();
    let mut offset = 0;
    let mut per_sheet = PER_SHEET;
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
        if bytes.len() > MAX_JPEG || !image_fits(&bytes, limits) {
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

pub(crate) async fn cut(mut file: File, request: Request, limits: ImageLimits) -> Result<Overview> {
    // ffprobe has no -nostdin option or interactive command reader.
    let fields = "format=duration:stream=index,codec_type,width,height,duration,avg_frame_rate:\
                  stream_disposition=attached_pic:stream_side_data=rotation";
    let (data, _) = run(
        file.try_clone().map_err(|_| BROKEN)?,
        "ffprobe",
        &["-v", "error", "-of", "json", "-show_entries", fields],
        &[],
        MAX_LOG,
    )
    .await?;
    file.rewind().map_err(|_| BROKEN)?;
    let clip = metadata(&data)?;
    let scale = f64::from(request.size) / f64::from(clip.width.max(clip.height));
    let scaled = |n| (f64::from(n) * scale).round().max(1.0) as u32;
    let (w, h) = (scaled(clip.width), scaled(clip.height));
    let capacity = layout(w, h, PER_SHEET, &limits)?.count * MAX_SHEETS;
    let capacity = if request.fps.is_none() {
        capacity.min(PER_SHEET)
    } else {
        capacity
    };
    let samples = Samples::new(&clip, &request, capacity)?;
    let (pixels, log) = run(
        file,
        "ffmpeg",
        &[
            "-nostdin",
            "-hide_banner",
            "-nostats",
            "-copyts",
            "-start_at_zero",
            "-threads",
            "2",
            "-ss",
            &format!("{:.6}", request.start),
            "-t",
            &format!("{:.6}", samples.until - request.start),
        ],
        &[
            "-map",
            &format!("0:{}", clip.stream),
            "-vf",
            &samples.filter(request.start, w, h),
            "-frames:v",
            &capacity.to_string(),
            "-fps_mode",
            "passthrough",
            "-threads",
            "1",
            "-pix_fmt",
            "rgb24",
            "-f",
            "rawvideo",
            "pipe:1",
        ],
        MAX_RAW.min(capacity * (w * h * 3) as usize),
    )
    .await?;
    let times = timestamps(&log);
    let (sheets, next) = tokio::task::spawn_blocking(move || sheets(pixels, times, w, h, &limits))
        .await
        .map_err(|_| BROKEN)??;
    Ok(Overview {
        clip,
        sheets,
        resume: next.or(samples.resume),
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
        };
        let full = Samples::new(&clip, &req, 48).unwrap();
        assert!(full.resume.is_none());
        assert!((175.0..180.).contains(&(11.0 * full.step)));
        req.start = 32.0;
        req.end = Some(34.0);
        let range = Samples::new(&clip, &req, 48).unwrap();
        assert!((33.9..34.0).contains(&(req.start + 11.0 * range.step)));
        req.fps = Some(10.0);
        let close = Samples::new(&clip, &req, 48).unwrap();
        assert_eq!((close.step, close.until, close.resume), (0.1, 34.0, None));
        req.end = None;
        for capacity in [4, 16, 48] {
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
    fn four_sheets_retain_order_and_report_the_first_omitted_time() {
        let limits = ImageLimits::for_provider(ImageProvider::Other);
        let times: Vec<_> = (0..50).map(|n| n as f64 / 5.).collect();
        let (sheets, next) = sheets(vec![0; 50 * 8 * 4 * 3], times.clone(), 8, 4, &limits).unwrap();
        assert_eq!(sheets.len(), 4);
        for (i, s) in sheets.iter().enumerate() {
            assert_eq!(s.times, times[i * 12..i * 12 + 12]);
        }
        assert_eq!(next, Some(9.6));
    }

    #[test]
    fn a_byte_limit_splits_instead_of_downsampling() {
        let mut limits = ImageLimits::for_provider(ImageProvider::Other);
        let pixels = (0..12 * 64 * 64 * 3).map(|i| (i * 47) as u8).collect();
        limits.max_encoded_bytes = Some(EncodedSizeLimit::Bytes(10_000));
        let (sheets, _) =
            sheets(pixels, (0..12).map(f64::from).collect(), 64, 64, &limits).unwrap();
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
