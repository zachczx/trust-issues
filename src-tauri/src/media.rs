use crate::video::{
    Container, DecodeLog, MARKS, MARKS_LOG, Manner, Verdict, dv_ends_in_a_picture, is_about_sound,
    missing_bytes,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use zune_core::bytestream::ZCursor;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;
use zune_jpeg::errors::DecodeErrors;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// How long a probe or short decode may take in all.
const TOOL_TIMEOUT: Duration = Duration::from_secs(180);
/// How long a full video decode may go without getting any further. A long
/// video may take hours in all.
const DECODE_STALL: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuditTier {
    Tier1,
    Tier2,
    Tier3,
}

impl AuditTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            AuditTier::Tier1 => "tier1",
            AuditTier::Tier2 => "tier2",
            AuditTier::Tier3 => "tier3",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "tier2" => AuditTier::Tier2,
            "tier3" => AuditTier::Tier3,
            _ => AuditTier::Tier1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolAvailability {
    pub ffmpeg: bool,
    pub ffprobe: bool,
    pub magick: bool,
    pub exiftool: bool,
}

impl ToolAvailability {
    pub fn detect() -> Self {
        Self {
            ffmpeg: cmd_exists("ffmpeg", &["-version"]),
            ffprobe: cmd_exists("ffprobe", &["-version"]),
            magick: cmd_exists("magick", &["-version"]),
            exiftool: cmd_exists("exiftool", &["-ver"]),
        }
    }
}

fn cmd_exists(bin: &str, args: &[&str]) -> bool {
    let mut cmd = Command::new(bin);
    cmd.args(args);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.output().map(|o| o.status.success()).unwrap_or(false)
}

/// Runs a tool that should end soon, and stops it after `TOOL_TIMEOUT`.
pub fn run_tool_output(bin: &str, args: &[&str]) -> std::io::Result<Output> {
    run_tool(bin, args, TOOL_TIMEOUT, |_| false)
}

/// Runs a full ffmpeg decode, and stops it once `DECODE_STALL` passes without
/// the decode moving forward. `args` must include `-progress pipe:1`.
fn run_ffmpeg_decode(args: &[&str]) -> std::io::Result<Output> {
    let mut line = Vec::new();
    let mut position = Vec::new();
    // ffmpeg reports on a timer even when it is stuck, so only a new position counts.
    run_tool("ffmpeg", args, DECODE_STALL, move |chunk| {
        let mut moved = false;
        for &byte in chunk {
            if byte != b'\n' {
                line.push(byte);
                continue;
            }
            if line.starts_with(b"out_time_us=") && line != position {
                position = std::mem::take(&mut line);
                moved = true;
            }
            line.clear();
        }
        moved
    })
}

enum ToolEvent {
    Out(Vec<u8>),
    Err(Vec<u8>),
    Closed,
    Failed(std::io::Error),
}

/// Runs a tool and collects its output. It is killed when `limit` passes
/// without `advanced` saying that a piece of its standard output is progress.
fn run_tool(
    bin: &str,
    args: &[&str],
    limit: Duration,
    mut advanced: impl FnMut(&[u8]) -> bool,
) -> std::io::Result<Output> {
    fn pump(
        mut pipe: impl Read + Send + 'static,
        wrap: fn(Vec<u8>) -> ToolEvent,
        tx: mpsc::Sender<ToolEvent>,
    ) {
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 65_536];
            let last = loop {
                match pipe.read(&mut buf) {
                    Ok(0) => break ToolEvent::Closed,
                    Ok(n) => {
                        if tx.send(wrap(buf[..n].to_vec())).is_err() {
                            return;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => break ToolEvent::Failed(e),
                }
            };
            let _ = tx.send(last);
        });
    }

    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd.spawn()?;

    let (tx, rx) = mpsc::channel();
    if let Some(pipe) = child.stdout.take() {
        pump(pipe, ToolEvent::Out, tx.clone());
    }
    if let Some(pipe) = child.stderr.take() {
        pump(pipe, ToolEvent::Err, tx.clone());
    }
    drop(tx);

    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let mut open = 2;
    let mut deadline = Instant::now() + limit;
    let failure = loop {
        if open == 0 {
            break None;
        }
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(ToolEvent::Out(chunk)) => {
                if advanced(&chunk) {
                    deadline = Instant::now() + limit;
                }
                stdout.extend(chunk);
            }
            Ok(ToolEvent::Err(chunk)) => stderr.extend(chunk),
            Ok(ToolEvent::Closed) => open -= 1,
            Ok(ToolEvent::Failed(e)) => break Some(e),
            Err(RecvTimeoutError::Timeout) => {
                break Some(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("{bin} made no progress for {} seconds", limit.as_secs()),
                ));
            }
            Err(RecvTimeoutError::Disconnected) => break None,
        }
    };
    if let Some(e) = failure {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    Ok(Output {
        status: child.wait()?,
        stdout,
        stderr,
    })
}

/// Camera RAW files, which ImageMagick reads.
const RAW_EXTS: [&str; 28] = [
    ".3fr", ".arw", ".cr2", ".cr3", ".crw", ".dcr", ".dng", ".erf", ".fff", ".iiq", ".k25", ".kdc",
    ".mdc", ".mef", ".mos", ".mrw", ".nef", ".nrw", ".orf", ".pef", ".raf", ".raw", ".rw2", ".rwl",
    ".sr2", ".srf", ".srw", ".x3f",
];

/// The usual extension of a format that goes by several.
pub fn usual_ext(ext: &str) -> &str {
    match ext {
        ".jpeg" | ".jpe" | ".jfif" | ".jif" | ".mpo" | ".insp" => ".jpg",
        ".apng" => ".png",
        ".tiff" => ".tif",
        ".heif" | ".hif" | ".heics" | ".heifs" => ".heic",
        ".avifs" => ".avif",
        ".dib" => ".bmp",
        ".ppm" | ".pgm" | ".pbm" | ".pam" => ".pnm",
        ".j2k" | ".j2c" | ".jpf" | ".jpx" | ".jpm" => ".jp2",
        ".psb" => ".psd",
        _ => ext,
    }
}

/// What an extension stands for. [`media_kind`] also knows the ones with two meanings.
fn classify_ext(ext: &str) -> &'static str {
    match usual_ext(ext) {
        ".jpg" | ".png" | ".gif" | ".tif" | ".heic" | ".avif" | ".webp" | ".bmp" | ".tga"
        | ".ico" | ".pnm" | ".jxl" | ".jp2" | ".psd" | ".xcf" | ".exr" | ".hdr" | ".dds"
        | ".pcx" => "photo",
        raw if RAW_EXTS.contains(&raw) => "photo",
        ".mp4" | ".mov" | ".insv" | ".mkv" | ".avi" | ".m4v" | ".mts" | ".webm" => "video",
        // Phones, and other names for MP4 and MOV.
        ".3gp" | ".3gpp" | ".3g2" | ".3gp2" | ".mp4v" | ".f4v" | ".lrv" | ".qt" => "video",
        // MPEG files, DVDs, TV recordings and camcorders.
        ".mpg" | ".mpeg" | ".mpe" | ".m2p" | ".m1v" | ".m2v" | ".vob" | ".evo" | ".tod"
        | ".m2ts" | ".m2t" | ".dv" | ".dif" | ".mxf" | ".wtv" | ".dvr-ms" => "video",
        // Computers, the web and small players.
        ".wmv" | ".asf" | ".wm" | ".divx" | ".flv" | ".ogv" | ".ogm" | ".rm" | ".rmvb" | ".amv" => {
            "video"
        }
        _ => "other",
    }
}

/// Whether a file is a photo, a video or something else. `.ts` is also TypeScript and
/// `.mod` also music and source code, so those are looked into. A video is never small.
pub fn media_kind(path: &Path, ext: &str, size_bytes: u64) -> &'static str {
    if !matches!(ext, ".ts" | ".mod") {
        return classify_ext(ext);
    }
    if size_bytes < 65_536 {
        return "other";
    }
    match File::open(path).and_then(|mut file| read_slice(&mut file, 0, 4096)) {
        Ok(head) if !is_all_zero(&head) && Container::detect(&head).is_none() => "other",
        // One that cannot be read or is blank is checked, and that says so.
        _ => "video",
    }
}

#[derive(Debug, Clone)]
pub struct CheckConfig {
    pub tier: AuditTier,
    pub tiny_photo_bytes: u64,
    pub tiny_video_bytes: u64,
    pub tools: ToolAvailability,
}

#[derive(Debug, Clone)]
pub struct CheckResult {
    pub status: String, // "ok" | "warn" | "error" | "unverified"
    pub code: String,
    pub message: String,
    pub details_json: String,
}

impl CheckResult {
    fn ok(code: &str, message: impl Into<String>, details: serde_json::Value) -> Self {
        Self {
            status: "ok".to_string(),
            code: code.to_string(),
            message: message.into(),
            details_json: details.to_string(),
        }
    }

    fn warn(code: &str, message: impl Into<String>, details: serde_json::Value) -> Self {
        Self {
            status: "warn".to_string(),
            code: code.to_string(),
            message: message.into(),
            details_json: details.to_string(),
        }
    }

    /// The check the run asked for could not be done, so the file is neither
    /// healthy nor known to be damaged.
    pub fn unverified(code: &str, message: impl Into<String>, details: serde_json::Value) -> Self {
        Self {
            status: "unverified".to_string(),
            code: code.to_string(),
            message: message.into(),
            details_json: details.to_string(),
        }
    }

    /// Keeps this result's warning when a deeper check finds nothing wrong.
    fn unless_warned(self, deeper: CheckResult) -> CheckResult {
        if self.status == "warn" && deeper.status == "ok" {
            self
        } else {
            deeper
        }
    }

    fn error(code: &str, message: impl Into<String>, details: serde_json::Value) -> Self {
        Self {
            status: "error".to_string(),
            code: code.to_string(),
            message: message.into(),
            details_json: details.to_string(),
        }
    }
}

/// Strictly read-only file integrity check. Never modifies, creates, or deletes target files.
pub fn check_file(path: &Path, ext: &str, size_bytes: u64, cfg: &CheckConfig) -> CheckResult {
    let media_kind = media_kind(path, ext, size_bytes);

    if size_bytes == 0 {
        return CheckResult::error(
            "zero_byte",
            "File is 0 bytes (empty)",
            json!({ "size_bytes": 0 }),
        );
    }

    if media_kind == "other" {
        return CheckResult::warn(
            "non_media",
            format!(
                "Non-media file ({})",
                if ext.is_empty() { "no ext" } else { ext }
            ),
            json!({ "size_bytes": size_bytes }),
        );
    }

    if media_kind == "photo" && size_bytes < cfg.tiny_photo_bytes {
        return CheckResult::warn(
            "tiny_media",
            format!("Suspiciously tiny photo ({size_bytes} bytes)"),
            json!({ "size_bytes": size_bytes, "threshold": cfg.tiny_photo_bytes }),
        );
    }

    if media_kind == "video" && size_bytes < cfg.tiny_video_bytes {
        return CheckResult::warn(
            "tiny_media",
            format!("Suspiciously tiny video ({size_bytes} bytes)"),
            json!({ "size_bytes": size_bytes, "threshold": cfg.tiny_video_bytes }),
        );
    }

    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) => {
            return CheckResult::error(
                "io_error",
                format!("Cannot open file read-only: {e}"),
                json!({ "os_error": e.to_string() }),
            );
        }
    };

    // Sample head, middle, and tail to detect null/zero-filled corruption fast.
    let head = match read_slice(&mut file, 0, 65_536.min(size_bytes as usize)) {
        Ok(b) => b,
        Err(e) => {
            return CheckResult::error(
                "io_error",
                format!("Read error at start of file: {e}"),
                json!({ "offset": 0 }),
            );
        }
    };

    if is_all_zero(&head) {
        let len = 65_536.min(size_bytes as usize);
        let mut all_zero = true;
        for offset in [size_bytes / 2, size_bytes - len as u64] {
            match read_slice(&mut file, offset, len) {
                Ok(sample) => all_zero &= sample.iter().all(|&b| b == 0),
                Err(e) => {
                    return CheckResult::error(
                        "io_error",
                        format!("Read error inside the file: {e}"),
                        json!({ "offset": offset }),
                    );
                }
            }
        }
        if all_zero {
            return CheckResult::error(
                "all_zero",
                "File appears filled with null (0x00) bytes",
                json!({ "size_bytes": size_bytes }),
            );
        }
    }

    // Tier 1 structural check
    let t1 = check_tier1(&mut file, ext, size_bytes, &head);
    if t1.status == "error" || cfg.tier == AuditTier::Tier1 {
        return t1;
    }

    // Tier 2: Full photo pixel decode + video ffprobe & start/end decode
    if media_kind == "photo" {
        return t1
            .clone()
            .unless_warned(check_photo_tier2(path, ext, cfg, t1));
    }
    let video = Video {
        path,
        ext,
        size_bytes,
        cfg,
    };
    let (t2, probe) = video.check_tier2();
    let t2 = t1.unless_warned(t2);
    if t2.status == "error" || cfg.tier == AuditTier::Tier2 {
        return t2;
    }

    // Tier 3: Full-stream ffmpeg decode for videos
    video.check_tier3(probe, t2)
}

fn check_tier1(file: &mut File, ext: &str, size_bytes: u64, head: &[u8]) -> CheckResult {
    match usual_ext(ext) {
        ".jpg" => check_jpeg_tier1(file, size_bytes, head),
        ".png" => check_png_tier1(file, size_bytes, head),
        ".gif" => check_gif_tier1(file, size_bytes, head),
        ".tif" | ".arw" | ".cr2" | ".dng" | ".nef" | ".nrw" | ".pef" | ".srw" => {
            check_tiff_tier1(head, ext)
        }
        _ if classify_ext(ext) != "photo"
            && !matches!(ext, ".mp4" | ".mov" | ".insv" | ".m4v" | ".mkv" | ".webm") =>
        {
            check_video_tier1(file, size_bytes, head, ext)
        }
        ".mp4" | ".mov" | ".insv" | ".m4v" => {
            check_isobmff_video_tier1(file, size_bytes, head, ext)
        }
        ".heic" | ".avif" => check_heic_tier1(file, size_bytes, head),
        ".psd" => check_psd_tier1(file, size_bytes, head),
        ".mkv" | ".webm" => check_mkv_tier1(head),
        ".webp" => {
            if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
                CheckResult::ok("ok", "Valid WebP header", json!({ "format": "webp" }))
            } else {
                CheckResult::error(
                    "bad_header",
                    "Invalid WebP RIFF header",
                    json!({ "detected": detect_magic(head) }),
                )
            }
        }
        _ => {
            let detected = detect_magic(head);
            let expected: &[&[u8]] = match usual_ext(ext) {
                ".bmp" => &[b"BM"],
                ".dds" => &[b"DDS "],
                ".exr" => &[&[0x76, 0x2F, 0x31, 0x01]],
                ".hdr" => &[b"#?"],
                ".jp2" => &[b"\0\0\0\x0CjP  ", &[0xFF, 0x4F, 0xFF, 0x51]],
                ".jxl" => &[&[0xFF, 0x0A], b"\0\0\0\x0CJXL "],
                ".raf" => &[b"FUJIFILM"],
                ".xcf" => &[b"gimp xcf"],
                _ => &[],
            };
            let wrong = if usual_ext(ext) == ".cr3" {
                head.get(4..8) != Some(b"ftyp")
            } else if expected.is_empty() {
                // These have no fixed start, but they never look like one of the others.
                ["JPEG", "PNG", "GIF", "HTML text", "PDF", "ZIP archive"].contains(&detected)
            } else {
                !expected.iter().any(|start| head.starts_with(start))
            };
            if wrong {
                return CheckResult::error(
                    "bad_header",
                    format!("Invalid {ext} header (looks like {detected})"),
                    json!({ "detected": detected, "head_hex": hex_prefix(head, 16) }),
                );
            }
            CheckResult::ok(
                "ok",
                format!("Readable {ext} file"),
                json!({ "detected": detected }),
            )
        }
    }
}

/// Photoshop files say how long each of their parts is. ImageMagick fills in what
/// is missing from a file cut short, so that is found here.
fn check_psd_tier1(file: &mut File, size_bytes: u64, head: &[u8]) -> CheckResult {
    if head.len() < 26 || &head[0..4] != b"8BPS" {
        return CheckResult::error(
            "bad_header",
            format!(
                "Invalid Photoshop header (looks like {})",
                detect_magic(head)
            ),
            json!({ "detected": detect_magic(head) }),
        );
    }
    match psd_missing_bytes(file, size_bytes, head) {
        Ok(0) => CheckResult::ok(
            "ok",
            "Valid Photoshop file structure",
            json!({ "format": "psd" }),
        ),
        Ok(missing) => CheckResult::error(
            "truncated_psd",
            format!("Photoshop file is cut short by at least {missing} bytes"),
            json!({ "missing_bytes": missing }),
        ),
        Err(e) => CheckResult::error(
            "io_error",
            format!("Read error inside the file: {e}"),
            json!({}),
        ),
    }
}

fn psd_missing_bytes(file: &mut File, size_bytes: u64, head: &[u8]) -> std::io::Result<u64> {
    let number = |bytes: &[u8]| bytes.iter().fold(0u64, |n, &b| n << 8 | b as u64);
    let big = number(&head[4..6]) == 2;
    let rows = number(&head[12..14]) * number(&head[14..18]);
    let row_bytes = (number(&head[18..22]) * number(&head[22..24])).div_ceil(8);

    // The colour table, the resources and the layers, each after its own length.
    let mut at = 26u64;
    for len_bytes in [4, 4, if big { 8 } else { 4 }] {
        if at + len_bytes > size_bytes {
            return Ok(at + len_bytes - size_bytes);
        }
        let len = number(&read_slice(file, at, len_bytes as usize)?);
        at = at.saturating_add(len_bytes).saturating_add(len);
    }
    if at.saturating_add(2) > size_bytes {
        return Ok(at.saturating_add(2) - size_bytes);
    }
    // Then the whole picture, plain or with the packed length of every row before it.
    let packing = number(&read_slice(file, at, 2)?);
    at += 2;
    let end = match packing {
        0 => at.saturating_add(rows.saturating_mul(row_bytes)),
        1 => {
            let count_bytes = if big { 4 } else { 2 };
            let counts = at.saturating_add(rows.saturating_mul(count_bytes));
            if counts > size_bytes {
                counts
            } else {
                read_slice(file, at, (counts - at) as usize)?
                    .chunks(count_bytes as usize)
                    .fold(counts, |end, len| end.saturating_add(number(len)))
            }
        }
        _ => at,
    };
    Ok(end.saturating_sub(size_bytes))
}

fn check_jpeg_tier1(file: &mut File, size_bytes: u64, head: &[u8]) -> CheckResult {
    if head.len() < 3 || head[0] != 0xFF || head[1] != 0xD8 || head[2] != 0xFF {
        return CheckResult::error(
            "bad_header",
            format!("Invalid JPEG header (looks like {})", detect_magic(head)),
            json!({ "detected": detect_magic(head), "head_hex": hex_prefix(head, 16) }),
        );
    }

    // Check tail for EOI marker (FF D9). Allow small trailing padding or Android/Samsung Motion Photo MP4 trailers.
    let tail_len = 65_536.min(size_bytes as usize);
    let tail = match read_slice(file, size_bytes - tail_len as u64, tail_len) {
        Ok(t) => t,
        Err(e) => {
            return CheckResult::error(
                "io_error",
                format!("Read error at end of JPEG: {e}"),
                json!({}),
            );
        }
    };

    // Trim trailing zero padding (up to 64 bytes)
    let mut end = tail.len();
    while end > 0 && tail[end - 1] == 0x00 && tail.len() - end < 64 {
        end -= 1;
    }

    if end >= 2 && tail[end - 2] == 0xFF && tail[end - 1] == 0xD9 {
        return CheckResult::ok(
            "ok",
            "Valid JPEG SOI + EOI markers",
            json!({ "format": "jpeg" }),
        );
    }

    // Motion photos (Pixel/Samsung) append an MP4 container after FF D9.
    if contains_subslice(&tail, b"ftyp") || contains_subslice(&tail, b"moov") {
        return CheckResult::ok(
            "ok",
            "Valid JPEG (Motion Photo with embedded video trailer)",
            json!({ "format": "jpeg", "motion_photo": true }),
        );
    }

    // Insta360 photos (.insp) end with sensor data that closes with this text.
    if contains_subslice(&tail, b"8db42d694ccc418790edff439fe026bf") {
        return CheckResult::ok(
            "ok",
            "Valid JPEG (Insta360 photo with sensor data after it)",
            json!({ "format": "jpeg", "insta360": true }),
        );
    }

    // Check if FF D9 exists within the last 4 KB (e.g., trailing XMP/MPF metadata)
    let recent_start = tail.len().saturating_sub(4096);
    if contains_subslice(&tail[recent_start..], &[0xFF, 0xD9]) {
        return CheckResult::ok(
            "ok",
            "Valid JPEG (EOI followed by trailing metadata)",
            json!({ "format": "jpeg", "trailing_metadata": true }),
        );
    }

    CheckResult::error(
        "truncated_jpeg",
        "JPEG missing end-of-image (FF D9) marker — likely truncated",
        json!({ "tail_hex": hex_suffix(&tail, 16) }),
    )
}

fn check_png_tier1(file: &mut File, size_bytes: u64, head: &[u8]) -> CheckResult {
    const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if head.len() < 8 || head[0..8] != PNG_SIG {
        return CheckResult::error(
            "bad_header",
            format!("Invalid PNG header (looks like {})", detect_magic(head)),
            json!({ "detected": detect_magic(head) }),
        );
    }
    let tail_len = 128.min(size_bytes as usize);
    let tail = match read_slice(file, size_bytes - tail_len as u64, tail_len) {
        Ok(t) => t,
        Err(e) => {
            return CheckResult::error(
                "io_error",
                format!("Read error at PNG tail: {e}"),
                json!({}),
            );
        }
    };
    if contains_subslice(&tail, b"IEND") {
        CheckResult::ok(
            "ok",
            "Valid PNG signature + IEND chunk",
            json!({ "format": "png" }),
        )
    } else {
        CheckResult::error(
            "truncated_png",
            "PNG missing IEND chunk — likely truncated",
            json!({ "tail_hex": hex_suffix(&tail, 16) }),
        )
    }
}

fn check_gif_tier1(file: &mut File, size_bytes: u64, head: &[u8]) -> CheckResult {
    if head.len() < 6 || (&head[0..6] != b"GIF87a" && &head[0..6] != b"GIF89a") {
        return CheckResult::error(
            "bad_header",
            format!("Invalid GIF header (looks like {})", detect_magic(head)),
            json!({ "detected": detect_magic(head) }),
        );
    }
    let tail = read_slice(file, size_bytes - 1, 1).unwrap_or_default();
    if tail.first() == Some(&0x3B) {
        CheckResult::ok(
            "ok",
            "Valid GIF header + trailer",
            json!({ "format": "gif" }),
        )
    } else {
        CheckResult::warn("truncated_gif", "GIF missing 0x3B trailer byte", json!({}))
    }
}

fn check_tiff_tier1(head: &[u8], ext: &str) -> CheckResult {
    if head.len() >= 4
        && (&head[0..4] == b"II*\0" || &head[0..4] == b"MM\0*" || &head[0..4] == b"II+\0")
    {
        CheckResult::ok(
            "ok",
            format!("Valid TIFF/RAW header ({ext})"),
            json!({ "format": ext }),
        )
    } else {
        CheckResult::error(
            "bad_header",
            format!("Invalid {ext} header (looks like {})", detect_magic(head)),
            json!({ "detected": detect_magic(head) }),
        )
    }
}

/// Checks a video by what it is, since these are often named after something else.
fn check_video_tier1(file: &mut File, size_bytes: u64, head: &[u8], ext: &str) -> CheckResult {
    let detected = detect_magic(head);
    let Some(container) = Container::detect(head) else {
        let details = json!({ "detected": detected, "head_hex": hex_prefix(head, 16) });
        // A recording can start with a stray piece, but not with nothing or a web page.
        if detected != "unknown binary" || is_all_zero(&head[..head.len().min(16)]) {
            let looks = if detected == "unknown binary" {
                "blank at the start"
            } else {
                detected
            };
            return CheckResult::error(
                "bad_header",
                format!("Invalid {ext} header (looks like {looks})"),
                details,
            );
        }
        return CheckResult::warn(
            "bad_header",
            format!("Does not start like any video this knows ({ext})"),
            details,
        );
    };
    if container == Container::Iso {
        return check_isobmff_video_tier1(file, size_bytes, head, ext);
    }

    let details = json!({ "detected": container.name() });
    let missing = match missing_bytes(file, size_bytes, head, container) {
        Ok(0) if container == Container::Dv => dv_ends_in_a_picture(file, size_bytes, head)
            .map(|whole| if whole { 0 } else { u64::MAX }),
        missing => missing,
    };
    match missing {
        Ok(0) => CheckResult::ok("ok", format!("Readable {} file", container.name()), details),
        Ok(u64::MAX) => CheckResult::error(
            "bad_container",
            "DV video ends in something that is not a picture",
            details,
        ),
        Ok(missing) => CheckResult::error(
            "truncated_video",
            format!("Video is cut short by {}", amount(missing)),
            json!({ "detected": container.name(), "missing_bytes": missing }),
        ),
        Err(e) => CheckResult::error(
            "io_error",
            format!("Read error inside the file: {e}"),
            details,
        ),
    }
}

/// A size as people say it.
fn amount(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} bytes"),
        1_000..1_000_000 => format!("{} KB", bytes / 1_000),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

fn check_mkv_tier1(head: &[u8]) -> CheckResult {
    if head.len() >= 4 && head[0..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        CheckResult::ok(
            "ok",
            "Valid Matroska/EBML header",
            json!({ "format": "mkv" }),
        )
    } else {
        CheckResult::error(
            "bad_header",
            format!("Invalid MKV header (looks like {})", detect_magic(head)),
            json!({ "detected": detect_magic(head) }),
        )
    }
}

/// Walks top-level ISO BMFF boxes using Seek (reads only box headers, even for multi-GB MP4/MOV/INSV).
fn walk_isobmff_boxes(
    file: &mut File,
    size_bytes: u64,
) -> Result<(Vec<String>, bool, String), String> {
    let mut offset: u64 = 0;
    let mut boxes = Vec::new();
    let mut truncated = false;
    let mut brand = String::new();
    let mut hdr = [0u8; 16];

    for _ in 0..512 {
        if offset >= size_bytes {
            break;
        }
        if size_bytes - offset < 8 {
            // Trailing padding < 8 bytes (Insta360 sometimes appends custom trailers after standard atoms)
            break;
        }
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| format!("seek failed at {offset}: {e}"))?;
        let to_read = (size_bytes - offset).min(16) as usize;
        file.read_exact(&mut hdr[..to_read])
            .map_err(|e| format!("read failed at {offset}: {e}"))?;

        let box_size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let box_type = String::from_utf8_lossy(&hdr[4..8]).to_string();

        // If we encounter non-ASCII box type after already seeing ftyp+moov+mdat, it's likely a proprietary trailer (e.g., Insta360 INSV footer).
        let is_ascii_fourcc = hdr[4..8].iter().all(|&b| (0x20..=0x7E).contains(&b));
        if !is_ascii_fourcc {
            if boxes.iter().any(|b| b == "moov") {
                break;
            }
            return Err(format!("invalid box fourcc at offset {offset}"));
        }

        let box_size = if box_size32 == 1 {
            if to_read < 16 {
                truncated = true;
                break;
            }
            u64::from_be_bytes([
                hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15],
            ])
        } else if box_size32 == 0 {
            size_bytes - offset
        } else {
            box_size32
        };

        if box_size < 8 {
            if boxes.iter().any(|b| b == "moov") {
                break;
            }
            return Err(format!(
                "invalid box size {box_size} for '{box_type}' at offset {offset}"
            ));
        }

        if box_type == "ftyp" && to_read >= 12 {
            brand = String::from_utf8_lossy(&hdr[8..12]).trim().to_string();
        }

        boxes.push(box_type);
        if offset.saturating_add(box_size) > size_bytes {
            truncated = true;
            break;
        }
        offset += box_size;
    }

    Ok((boxes, truncated, brand))
}

fn check_isobmff_video_tier1(
    file: &mut File,
    size_bytes: u64,
    head: &[u8],
    ext: &str,
) -> CheckResult {
    match walk_isobmff_boxes(file, size_bytes) {
        Ok((boxes, truncated, brand)) => {
            let has_ftyp = boxes.iter().any(|b| b == "ftyp");
            let has_moov = boxes.iter().any(|b| b == "moov");
            let has_mdat = boxes.iter().any(|b| b == "mdat");

            if !has_ftyp && !has_moov {
                return CheckResult::error(
                    "bad_header",
                    format!(
                        "Not a valid MP4/MOV container (looks like {})",
                        detect_magic(head)
                    ),
                    json!({ "detected": detect_magic(head), "boxes": boxes }),
                );
            }
            if !has_moov {
                return CheckResult::error(
                    "missing_moov",
                    format!("Missing 'moov' atom in {ext} — unfinalized or truncated video"),
                    json!({ "brand": brand, "boxes": boxes, "truncated": truncated }),
                );
            }
            if truncated {
                return CheckResult::error(
                    "truncated_video",
                    format!("Container box extends past end of file ({ext})"),
                    json!({ "brand": brand, "boxes": boxes }),
                );
            }
            if !has_mdat {
                return CheckResult::warn(
                    "missing_mdat",
                    format!("Container has 'moov' but no 'mdat' media payload ({ext})"),
                    json!({ "brand": brand, "boxes": boxes }),
                );
            }
            CheckResult::ok(
                "ok",
                format!("Valid ISO BMFF container ({brand}) with moov + mdat"),
                json!({ "brand": brand, "boxes": boxes }),
            )
        }
        Err(reason) => CheckResult::error(
            "bad_container",
            format!("Broken {ext} container structure: {reason}"),
            json!({ "detected": detect_magic(head) }),
        ),
    }
}

fn check_heic_tier1(file: &mut File, size_bytes: u64, head: &[u8]) -> CheckResult {
    match walk_isobmff_boxes(file, size_bytes) {
        Ok((boxes, truncated, brand)) => {
            let has_ftyp = boxes.iter().any(|b| b == "ftyp");
            let has_meta = boxes.iter().any(|b| b == "meta");
            if !has_ftyp {
                return CheckResult::error(
                    "bad_header",
                    format!(
                        "Invalid HEIC/AVIF container (looks like {})",
                        detect_magic(head)
                    ),
                    json!({ "detected": detect_magic(head) }),
                );
            }
            if truncated || !has_meta {
                return CheckResult::error(
                    "truncated_heic",
                    format!("HEIC/AVIF container truncated or missing 'meta' box (brand: {brand})"),
                    json!({ "brand": brand, "boxes": boxes, "truncated": truncated }),
                );
            }
            CheckResult::ok(
                "ok",
                format!("Valid HEIC/AVIF container ({brand})"),
                json!({ "brand": brand, "boxes": boxes }),
            )
        }
        Err(reason) => CheckResult::error(
            "bad_container",
            format!("Broken HEIC/AVIF container: {reason}"),
            json!({ "detected": detect_magic(head) }),
        ),
    }
}

/// Decodes every pixel of a JPEG. The usual lenient decoding fills damaged parts
/// with garbage and reports success, so this one is strict.
fn check_jpeg_pixels(path: &Path) -> CheckResult {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) => {
            return CheckResult::error(
                "io_error",
                format!("Cannot read the whole file: {e}"),
                json!({ "os_error": e.to_string() }),
            );
        }
    };
    let options = DecoderOptions::default()
        .set_strict_mode(true)
        .set_max_width(usize::from(u16::MAX))
        .set_max_height(usize::from(u16::MAX));
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data.as_slice()), options);
    match decoder.decode() {
        Ok(_) => {
            let (w, h) = decoder.dimensions().unwrap_or_default();
            CheckResult::ok(
                "ok",
                format!("Full pixel decode OK ({w}×{h})"),
                json!({ "width": w, "height": h }),
            )
        }
        Err(e @ (DecodeErrors::Unsupported(_) | DecodeErrors::LargeDimensions(_))) => {
            CheckResult::unverified(
                "unsupported_format",
                format!("This kind of JPEG cannot be decoded here: {e:?}"),
                json!({ "error": format!("{e:?}") }),
            )
        }
        Err(e) => CheckResult::error(
            "decode_error",
            format!("JPEG picture data is damaged: {e:?}"),
            json!({ "error": format!("{e:?}") }),
        ),
    }
}

fn check_photo_tier2(path: &Path, ext: &str, cfg: &CheckConfig, t1: CheckResult) -> CheckResult {
    let ext = usual_ext(ext);
    match ext {
        ".jpg" => check_jpeg_pixels(path),
        ".png" | ".gif" | ".tif" | ".webp" | ".bmp" | ".tga" | ".ico" | ".pnm" => {
            match open_image(path, ext) {
                Ok(img) => {
                    let (w, h) = (img.width(), img.height());
                    if w == 0 || h == 0 {
                        return CheckResult::error(
                            "decode_error",
                            "Decoded image has 0x0 dimensions",
                            json!({}),
                        );
                    }
                    // Only PNG carries checksums. The others can decode to a wrong picture.
                    let note = if ext == ".png" {
                        ""
                    } else {
                        "; this format cannot show damage inside the picture"
                    };
                    CheckResult::ok(
                        "ok",
                        format!("Full pixel decode OK ({w}×{h}){note}"),
                        json!({ "width": w, "height": h, "detects_pixel_damage": ext == ".png" }),
                    )
                }
                // ImageMagick knows more kinds of these, such as a TIFF in CMYK.
                Err(image::ImageError::Unsupported(_) | image::ImageError::Limits(_))
                    if cfg.tools.magick =>
                {
                    check_with_magick(path)
                }
                Err(e @ (image::ImageError::Unsupported(_) | image::ImageError::Limits(_))) => {
                    CheckResult::unverified(
                        "unsupported_format",
                        format!("This kind of image cannot be decoded here: {e}"),
                        json!({ "error": e.to_string() }),
                    )
                }
                Err(e) => CheckResult::error(
                    "decode_error",
                    format!("Image pixel decode failed: {e}"),
                    json!({ "error": e.to_string(), "tier1_code": t1.code }),
                ),
            }
        }
        _ if cfg.tools.magick => check_with_magick(path),
        ".heic" | ".avif" => {
            let p = path.to_string_lossy();
            if cfg.tools.ffmpeg {
                match run_tool_output(
                    "ffmpeg",
                    &["-v", "error", "-i", &p, "-frames:v", "1", "-f", "null", "-"],
                ) {
                    Ok(out) if out.status.success() => {
                        CheckResult::ok("ok", "FFmpeg single-frame decode OK", json!({}))
                    }
                    Ok(out) => {
                        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        CheckResult::error(
                            "decode_error",
                            format!("FFmpeg decode failed: {}", first_line(&err)),
                            json!({ "stderr": err }),
                        )
                    }
                    Err(e) => tool_failed("ffmpeg", &e),
                }
            } else {
                tool_missing("ImageMagick or ffmpeg")
            }
        }
        _ => tool_missing("ImageMagick"),
    }
}

/// Opens a picture as what its extension says, since some formats cannot be told
/// apart by their contents.
fn open_image(path: &Path, usual_ext: &str) -> image::ImageResult<image::DynamicImage> {
    use image::ImageFormat::*;
    let format = match usual_ext {
        ".png" => Png,
        ".gif" => Gif,
        ".tif" => Tiff,
        ".webp" => WebP,
        ".bmp" => Bmp,
        ".tga" => Tga,
        ".ico" => Ico,
        _ => Pnm,
    };
    let mut reader = image::ImageReader::open(path)?;
    reader.set_format(format);
    reader.decode()
}

/// Decodes a picture with ImageMagick, which reads all of it and with
/// `-regard-warnings` fails on damage that it could work around.
fn check_with_magick(path: &Path) -> CheckResult {
    let p = path.to_string_lossy();
    match run_tool_output(
        "magick",
        &["identify", "-regard-warnings", "-format", "%w %h %m\n", &p],
    ) {
        Ok(out) if out.status.success() => {
            let all = String::from_utf8_lossy(&out.stdout).trim().to_string();
            CheckResult::ok(
                "ok",
                format!(
                    "ImageMagick decode OK ({}); some damage inside the picture may not show",
                    first_line(&all)
                ),
                json!({ "identify": all, "detects_pixel_damage": false }),
            )
        }
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            // It says this of cameras it does not know as well as of a file that is not RAW.
            if err.contains("Unsupported file format") || err.contains("no decode delegate") {
                return CheckResult::unverified(
                    "unsupported_format",
                    format!(
                        "ImageMagick cannot read this kind of image: {}",
                        first_line(&err)
                    ),
                    json!({ "stderr": err }),
                );
            }
            CheckResult::error(
                "decode_error",
                format!("ImageMagick check failed: {}", first_line(&err)),
                json!({ "stderr": err }),
            )
        }
        Err(e) => tool_failed("ImageMagick", &e),
    }
}

/// The file passed the structure check, but a tool the tier needs is not there.
fn tool_missing(tool: &str) -> CheckResult {
    CheckResult::unverified(
        "tool_missing",
        format!("Only the structure was checked: {tool} is not installed"),
        json!({ "missing": tool }),
    )
}

/// A tool did not start, or was stopped because it hung.
fn tool_failed(tool: &str, e: &std::io::Error) -> CheckResult {
    CheckResult::unverified(
        "tool_error",
        format!("Only partly checked: {tool} did not finish ({e})"),
        json!({ "tool": tool, "error": e.to_string() }),
    )
}

/// What ffprobe says about a video.
struct Probe {
    format: String,
    codec: String,
    width: u64,
    height: u64,
    /// Of the whole file. 0 when it does not say.
    duration: f64,
    /// Of the picture alone, when it says.
    picture_duration: f64,
    fps: f64,
}

impl Probe {
    fn details(&self, ext: &str) -> serde_json::Value {
        json!({
            "width": self.width,
            "height": self.height,
            "codec": self.codec,
            "container": self.format,
            "duration_sec": (self.duration * 100.0).round() / 100.0,
            "ext": ext,
        })
    }
}

struct Video<'a> {
    path: &'a Path,
    ext: &'a str,
    size_bytes: u64,
    cfg: &'a CheckConfig,
}

impl Video<'_> {
    fn check_tier2(&self) -> (CheckResult, Option<Probe>) {
        if !self.cfg.tools.ffprobe {
            return (tool_missing("ffprobe"), None);
        }
        let probe = match self.probe() {
            Ok(probe) => probe,
            Err(result) => return (result, None),
        };
        // Fast head + tail frame decode via ffmpeg.
        let result = if self.cfg.tools.ffmpeg {
            self.check_ends(&probe).unwrap_or_else(|result| result)
        } else {
            tool_missing("ffmpeg")
        };
        (result, Some(probe))
    }

    fn probe(&self) -> Result<Probe, CheckResult> {
        let p = self.path.to_string_lossy();
        let args = [
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            &p,
        ];
        let out = run_tool_output("ffprobe", &args).map_err(|e| tool_failed("ffprobe", &e))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(CheckResult::error(
                "ffprobe_error",
                format!("ffprobe failed: {}", first_line(&err)),
                json!({ "stderr": err }),
            ));
        }
        let parsed: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&out.stdout))
            .map_err(|e| {
                CheckResult::unverified(
                    "tool_error",
                    format!("Only partly checked: ffprobe's answer could not be read ({e})"),
                    json!({ "tool": "ffprobe" }),
                )
            })?;
        let streams = parsed["streams"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let Some(stream) = streams.iter().find(|s| s["codec_type"] == "video") else {
            if streams.iter().any(|s| s["codec_type"] == "audio") {
                return Err(CheckResult::warn(
                    "sound_only",
                    "Has sound but no picture, so nothing in it was decoded",
                    json!({ "stream_count": streams.len() }),
                ));
            }
            return Err(CheckResult::error(
                "ffprobe_error",
                "No readable video stream found in container",
                json!({ "stream_count": streams.len() }),
            ));
        };
        let number = |value: &serde_json::Value| {
            value
                .as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        let fps = stream["avg_frame_rate"]
            .as_str()
            .and_then(|rate| rate.split_once('/'))
            .and_then(|(n, d)| Some(n.parse::<f64>().ok()? / d.parse::<f64>().ok()?))
            .filter(|fps| fps.is_finite())
            .unwrap_or(0.0);
        let probe = Probe {
            format: parsed["format"]["format_name"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            codec: stream["codec_name"]
                .as_str()
                .unwrap_or("unknown")
                .to_string(),
            width: stream["width"].as_u64().unwrap_or(0),
            height: stream["height"].as_u64().unwrap_or(0),
            duration: number(&parsed["format"]["duration"]),
            picture_duration: number(&stream["duration"]),
            fps,
        };
        if probe.width == 0 || probe.height == 0 {
            return Err(CheckResult::error(
                "ffprobe_error",
                "Video stream reports 0x0 resolution",
                probe.details(self.ext),
            ));
        }
        Ok(probe)
    }

    fn manner(&self, probe: Option<&Probe>) -> Manner {
        Manner::of(probe.map(|probe| probe.format.as_str()), self.ext)
    }

    /// Decodes the start and the end, so a long video does not take long.
    fn check_ends(&self, probe: &Probe) -> Result<CheckResult, CheckResult> {
        let manner = self.manner(Some(probe));
        let size = format!("{}×{} {}", probe.width, probe.height, probe.codec);
        let healthy = |what: &str| {
            CheckResult::ok(
                "ok",
                format!("Container + {what} OK ({size}, {:.1}s)", probe.duration),
                probe.details(self.ext),
            )
        };
        let end_not_checked = |why: &str| {
            CheckResult::unverified(
                "end_not_checked",
                format!("Only the start was checked: {why}. Deep Video checks all of it"),
                probe.details(self.ext),
            )
        };

        if manner == Manner::Recording {
            if probe.duration > 0.0 && probe.duration < 10.0 {
                let log = self.decode(&[], &[], manner, Some(probe))?;
                self.judge(&log, true, true, Some(probe))?;
                return Ok(healthy("full decode"));
            }
            let start = self.decode(&[], &["-t", "4"], manner, Some(probe))?;
            self.judge(&start, true, false, Some(probe))?;
            if probe.duration <= 0.0 {
                return Ok(end_not_checked("the file does not say how long it is"));
            }
            let end = self.decode(&["-sseof", "-6"], &[], manner, Some(probe))?;
            if end.marks.is_empty() {
                return Ok(end_not_checked("its end could not be found"));
            }
            self.judge(&end, false, true, Some(probe))?;
            return Ok(healthy("head/tail"));
        }

        let start = self.decode(&[], &["-t", "1"], manner, Some(probe))?;
        self.no_errors("Head", &start)?;
        if probe.duration <= 0.0 {
            // AMV never says, but in other files it is a sign of trouble.
            return Ok(if probe.codec == "amv" {
                end_not_checked("the file does not say how long it is")
            } else {
                CheckResult::warn(
                    "zero_duration",
                    format!("Video reports 0s duration ({size})"),
                    probe.details(self.ext),
                )
            });
        }
        // The picture can be meant to end before the sound does.
        let sound_after = match probe.picture_duration {
            picture if picture > 0.0 => (probe.duration - picture).max(0.0),
            _ => 0.0,
        };
        let shown = if probe.fps > 0.0 {
            (3.0 / probe.fps).max(1.5)
        } else {
            1.5
        };
        let from = match manner {
            Manner::Silent => format!("-{:.2}", shown + sound_after),
            _ => "-1.5".to_string(),
        };
        let end = self.decode(&["-sseof", &from], &[], manner, Some(probe))?;
        if probe.format == "rm" && end.first_error().is_some() {
            // RealMedia starts decoding in the middle, so give it time to settle.
            let from = format!("-{:.2}", shown + sound_after + 4.0);
            let settled = self.decode(&["-sseof", &from], &[], manner, Some(probe))?;
            if let Some(error) = settled.first_settled_error() {
                return Err(self.damaged("Tail decode", error, &settled));
            }
        } else {
            self.no_errors("Tail", &end)?;
        }
        if manner == Manner::Silent && end.marks.is_empty() {
            return Err(CheckResult::warn(
                "missing_picture",
                "No picture at the end of the video, so its end may be blank or missing",
                probe.details(self.ext),
            ));
        }
        Ok(healthy("head/tail"))
    }

    fn check_tier3(&self, probe: Option<Probe>, t2: CheckResult) -> CheckResult {
        if !self.cfg.tools.ffmpeg || t2.code == "sound_only" {
            return t2;
        }
        let deeper = self
            .check_whole(probe.as_ref())
            .unwrap_or_else(|result| result);
        if deeper.status != "ok" {
            return deeper;
        }
        if t2.status == "unverified" {
            // Decoding the whole stream checks all of what could not be before.
            let details = probe.map_or(json!({}), |probe| probe.details(self.ext));
            return CheckResult::ok("ok", "Full stream decode OK", details);
        }
        let message = format!("Full stream decode OK ({})", t2.message);
        let details = serde_json::from_str(&t2.details_json).unwrap_or_else(|_| json!({}));
        t2.unless_warned(CheckResult::ok("ok", message, details))
    }

    fn check_whole(&self, probe: Option<&Probe>) -> Result<CheckResult, CheckResult> {
        let manner = self.manner(probe);
        let log = self.decode_with(
            &["-progress", "pipe:1"],
            &[],
            manner,
            probe,
            run_ffmpeg_decode,
        )?;
        if manner == Manner::Recording {
            self.judge(&log, true, true, probe)?;
        } else {
            self.no_errors("Full-stream", &log)?;
        }
        if let Some(probe) = probe.filter(|_| manner == Manner::Silent) {
            let duration = match probe.picture_duration {
                picture if picture > 0.0 => picture,
                _ => probe.duration,
            };
            if let Some(missing) = log.missing_seconds(duration, probe.fps, probe.format != "avi") {
                return Err(CheckResult::warn(
                    "missing_picture",
                    format!("About {missing:.0} s of picture out of {duration:.0} s is missing"),
                    probe.details(self.ext),
                ));
            }
        }
        Ok(CheckResult::ok("ok", "Full stream decode OK", json!({})))
    }

    fn decode(
        &self,
        before: &[&str],
        after: &[&str],
        manner: Manner,
        probe: Option<&Probe>,
    ) -> Result<DecodeLog, CheckResult> {
        self.decode_with(before, after, manner, probe, |args| {
            run_tool_output("ffmpeg", args)
        })
    }

    /// Decodes the picture and the sound, and ignores other tracks such as the motion
    /// data of an Insta360 camera.
    fn decode_with(
        &self,
        before: &[&str],
        after: &[&str],
        manner: Manner,
        probe: Option<&Probe>,
        run: impl Fn(&[&str]) -> std::io::Result<Output>,
    ) -> Result<DecodeLog, CheckResult> {
        let p = self.path.to_string_lossy();
        let marked = manner != Manner::Strict;
        let mut args = if marked {
            MARKS_LOG.to_vec()
        } else {
            vec!["-v", "error"]
        };
        args.extend(before);
        args.extend([
            "-i",
            &p,
            "-map",
            "0:v:0",
            "-map",
            "0:a:0?",
            "-ignore_unknown",
        ]);
        if marked {
            args.extend(MARKS);
        }
        args.extend(after);
        args.extend(["-f", "null", "-"]);
        let out = run(&args).map_err(|e| tool_failed("ffmpeg", &e))?;
        let log = DecodeLog::parse(&out.stderr, marked);
        let is_theora = probe.is_some_and(|probe| probe.codec == "theora");
        if is_theora && log.error_text().contains("unpack_block_qpis") {
            return Err(CheckResult::unverified(
                "unsupported_format",
                "FFmpeg cannot decode this kind of Theora video, so only its structure was checked",
                json!({ "stderr": log.error_text() }),
            ));
        }
        if !out.status.success() && (log.first_error().is_none() || log.marks.is_empty()) {
            return Err(self.damaged("Decode", log.first_error().unwrap_or("unknown error"), &log));
        }
        Ok(log)
    }

    fn damaged(&self, part: &str, error: &str, log: &DecodeLog) -> CheckResult {
        CheckResult::error(
            "video_stream_error",
            format!("{part} error: {}", first_line(error)),
            json!({ "ext": self.ext, "stderr": log.error_text() }),
        )
    }

    fn no_errors(&self, part: &str, log: &DecodeLog) -> Result<(), CheckResult> {
        match log.first_error() {
            Some(error) => Err(self.damaged(&format!("{part} decode"), error, log)),
            None => Ok(()),
        }
    }

    fn judge(
        &self,
        log: &DecodeLog,
        from_start: bool,
        to_end: bool,
        probe: Option<&Probe>,
    ) -> Result<(), CheckResult> {
        // A film's last piece of sound is often not whole, and too short to hear. Only in
        // a transport stream it can be all that shows a copy was cut short.
        let sound_can_stop = probe.is_some_and(|probe| probe.format != "mpegts");
        let rough = |message: &str| {
            CheckResult::warn(
                "rough_edge",
                message,
                json!({ "ext": self.ext, "stderr": log.error_text() }),
            )
        };
        match log.judge_recording(from_start, to_end) {
            Verdict::Fine => Ok(()),
            Verdict::Damaged(error) => Err(self.damaged("Decode", error, log)),
            Verdict::NoPicture => Err(self.damaged(
                "Decode",
                log.first_error().unwrap_or("no picture found"),
                log,
            )),
            Verdict::RoughEnd(error) if sound_can_stop && is_about_sound(error) => Ok(()),
            // A DVD holds a film in parts of 1 GB, each of which stops where it is full.
            Verdict::RoughEnd(_)
                if self.ext == ".vob" && (1_073_000_000..=1 << 30).contains(&self.size_bytes) =>
            {
                Ok(())
            }
            Verdict::RoughStart(_) => Err(rough(
                "Errors in the first seconds. A recording can start this way, but so can a damaged one",
            )),
            Verdict::RoughEnd(_) => Err(rough(
                "Stops in the middle of a picture. A recording can end this way, but so does a copy that was cut short",
            )),
        }
    }
}

pub fn read_slice(file: &mut File, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::with_capacity(len);
    file.take(len as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

pub fn is_all_zero(buf: &[u8]) -> bool {
    !buf.is_empty() && buf.iter().all(|&b| b == 0)
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

pub fn detect_magic(head: &[u8]) -> &'static str {
    if head.is_empty() {
        return "empty";
    }
    if head.len() >= 3 && head[0..3] == [0xFF, 0xD8, 0xFF] {
        return "JPEG";
    }
    if head.len() >= 8 && head[0..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return "PNG";
    }
    if head.len() >= 6 && (&head[0..6] == b"GIF87a" || &head[0..6] == b"GIF89a") {
        return "GIF";
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        return "ISO BMFF (MP4/MOV/HEIC)";
    }
    if head.len() >= 4 && (&head[0..4] == b"II*\0" || &head[0..4] == b"MM\0*") {
        return "TIFF/RAW";
    }
    if head.len() >= 5
        && (&head[0..5] == b"<!DOC" || &head[0..5] == b"<html" || &head[0..5] == b"<HTML")
    {
        return "HTML text";
    }
    for (start, name) in [
        (&b"8BPS"[..], "Photoshop"),
        (b"BM", "BMP"),
        (b"FUJIFILM", "Fujifilm RAW"),
        (b"IIRO", "Olympus RAW"),
        (b"IIRS", "Olympus RAW"),
        (b"IIU\0", "Panasonic RAW"),
        (b"FOVb", "Sigma RAW"),
        (b"II\x1A\0\0\0HEAPCCDR", "Canon RAW"),
        (b"\x76\x2F\x31\x01", "OpenEXR"),
        (b"\xFF\x0A", "JPEG XL"),
        (b"\0\0\0\x0CJXL ", "JPEG XL"),
        (b"\0\0\0\x0CjP  ", "JPEG 2000"),
        (b"DDS ", "DDS"),
        (b"gimp xcf", "GIMP"),
    ] {
        if head.starts_with(start) {
            return name;
        }
    }
    if head.len() >= 4 && &head[0..4] == b"%PDF" {
        return "PDF";
    }
    if head.len() >= 2 && &head[0..2] == b"PK" {
        return "ZIP archive";
    }
    if is_all_zero(head) {
        return "all null bytes";
    }
    Container::detect(head).map_or("unknown binary", Container::name)
}

pub fn hex_prefix(buf: &[u8], max: usize) -> String {
    buf.iter()
        .take(max)
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn hex_suffix(buf: &[u8], max: usize) -> String {
    let start = buf.len().saturating_sub(max);
    buf[start..]
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn first_line(s: &str) -> String {
    s.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("unknown error")
        .chars()
        .take(180)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::{TempDir, blank_middle, noisy, noisy_jpeg};
    use image::ImageFormat;
    use std::io::Write;

    const NO_TOOLS: ToolAvailability = ToolAvailability {
        ffmpeg: false,
        ffprobe: false,
        magick: false,
        exiftool: false,
    };

    /// Checks a file of this name and content.
    fn check(name: &str, data: &[u8], tier: AuditTier, tools: ToolAvailability) -> CheckResult {
        let dir = TempDir::new();
        let path = dir.path().join(name);
        std::fs::write(&path, data).unwrap();
        let ext = &name[name.rfind('.').unwrap()..];
        let cfg = CheckConfig {
            tier,
            tiny_photo_bytes: 16,
            tiny_video_bytes: 16,
            tools,
        };
        check_file(&path, ext, data.len() as u64, &cfg)
    }

    fn container(boxes: &[&[u8; 4]]) -> Vec<u8> {
        let mut data = Vec::new();
        for name in boxes {
            data.extend_from_slice(&24u32.to_be_bytes());
            data.extend_from_slice(*name);
            data.extend_from_slice(&[1; 16]);
        }
        data
    }

    #[test]
    fn finds_damage_inside_a_jpeg() {
        let good = noisy_jpeg();
        assert_eq!(
            check("a.jpg", &good, AuditTier::Tier2, NO_TOOLS).status,
            "ok"
        );
        let damaged = check("a.jpg", &blank_middle(good), AuditTier::Tier2, NO_TOOLS);
        assert_eq!(
            (damaged.status.as_str(), damaged.code.as_str()),
            ("error", "decode_error")
        );
    }

    #[test]
    fn finds_damage_inside_a_png() {
        let good = noisy(ImageFormat::Png);
        assert_eq!(
            check("a.png", &good, AuditTier::Tier2, NO_TOOLS).status,
            "ok"
        );
        let damaged = check("a.png", &blank_middle(good), AuditTier::Tier2, NO_TOOLS);
        assert_eq!(damaged.code, "decode_error");
    }

    #[test]
    fn knows_the_images_an_archive_can_hold() {
        for ext in [
            ".jfif", ".avif", ".jxl", ".psd", ".tga", ".dng", ".cr3", ".raf", ".x3f",
        ] {
            assert_eq!(classify_ext(ext), "photo", "{ext}");
        }
        assert_eq!(classify_ext(".txt"), "other");

        let damaged = blank_middle(noisy_jpeg());
        assert_eq!(
            check("a.jfif", &damaged, AuditTier::Tier2, NO_TOOLS).status,
            "error"
        );
        for (name, format) in [
            ("a.bmp", ImageFormat::Bmp),
            ("a.tga", ImageFormat::Tga),
            ("a.ppm", ImageFormat::Pnm),
        ] {
            let good = noisy(format);
            let cut = &good[..good.len() / 2];
            assert_eq!(
                check(name, &good, AuditTier::Tier2, NO_TOOLS).status,
                "ok",
                "{name}"
            );
            assert_eq!(
                check(name, cut, AuditTier::Tier2, NO_TOOLS).status,
                "error",
                "{name}"
            );
        }
        // Nothing here can read these, and that is said.
        let raw = check("a.x3f", &[7; 4096], AuditTier::Tier2, NO_TOOLS);
        assert_eq!(
            (raw.status.as_str(), raw.code.as_str()),
            ("unverified", "tool_missing")
        );
        let page = check("a.orf", &b"<html>".repeat(400), AuditTier::Tier1, NO_TOOLS);
        assert_eq!(page.code, "bad_header");
    }

    #[test]
    fn knows_the_videos_an_archive_can_hold() {
        for ext in [
            ".3gp", ".mpg", ".vob", ".wmv", ".flv", ".rmvb", ".m2ts", ".dv", ".dvr-ms",
        ] {
            assert_eq!(classify_ext(ext), "video", "{ext}");
        }
        let tier1 = |name: &str, data: &[u8]| check(name, data, AuditTier::Tier1, NO_TOOLS);
        assert_eq!(
            tier1("a.3gp", &container(&[b"ftyp", b"moov", b"mdat"])).status,
            "ok"
        );
        assert_eq!(
            tier1("a.3gp", &container(&[b"ftyp", b"mdat"])).code,
            "missing_moov"
        );
        let dvd = [&b"\0\0\x01\xBA"[..], &[7; 4096]].concat();
        assert_eq!(tier1("a.vob", &dvd).status, "ok");
        // One that has the name of another kind still plays.
        assert_eq!(tier1("a.wmv", &dvd).status, "ok");
        assert_eq!(tier1("a.mpg", &b"<html>".repeat(400)).status, "error");
        assert_eq!(
            tier1("a.mpg", &[&[0; 2048][..], &[7; 2048]].concat()).status,
            "error"
        );
        assert_eq!(tier1("a.mpg", &[7; 4096]).status, "warn");
        assert_eq!(
            check("a.vob", &dvd, AuditTier::Tier2, NO_TOOLS).code,
            "tool_missing"
        );
    }

    #[test]
    fn tells_video_from_source_code() {
        let mut packets = vec![7; 188 * 400];
        packets
            .iter_mut()
            .step_by(188)
            .for_each(|byte| *byte = b'G');
        let code = b"export const answer = 42;\n".repeat(4000);
        let tier1 = |name: &str, data: &[u8]| check(name, data, AuditTier::Tier1, NO_TOOLS);
        assert_eq!(tier1("a.ts", &packets).status, "ok");
        assert_eq!(tier1("a.ts", &code).code, "non_media");
        assert_eq!(
            tier1("go.mod", b"module example.com/app\n").code,
            "non_media"
        );
        assert_eq!(tier1("a.mod", &vec![0; 100_000]).code, "all_zero");
    }

    #[test]
    fn finds_a_video_that_is_cut_short() {
        let avi = |size: u32, kind: &[u8]| {
            [
                b"RIFF",
                &size.to_le_bytes()[..],
                kind,
                &vec![7; size as usize - 4],
            ]
            .concat()
        };
        // Over 1 GB there are more parts in a row.
        let two_parts = [avi(3000, b"AVI "), avi(2000, b"AVIX")].concat();
        let mut wmv = b"\x30\x26\xB2\x75\x8E\x66\xCF\x11".to_vec();
        wmv.extend([7; 40]);
        wmv.extend(b"\xA1\xDC\xAB\x8C\x47\xA9\xCF\x11\x8E\xE4\0\xC0\x0C\x20\x53\x65");
        wmv.extend([0; 24]);
        wmv.extend(4000u64.to_le_bytes());
        wmv.extend([0; 48]);
        wmv.resize(4000, 7);
        let mut dv = vec![7; 240_000];
        for picture in dv.chunks_mut(120_000) {
            picture[..4].copy_from_slice(&[0x1F, 0x07, 0, 0x3F]);
        }
        let tier1 = |name: &str, data: &[u8]| check(name, data, AuditTier::Tier1, NO_TOOLS);
        for (name, whole) in [("a.avi", &two_parts), ("a.wmv", &wmv), ("a.dv", &dv)] {
            assert_eq!(tier1(name, whole).status, "ok", "{name}");
            let cut = tier1(name, &whole[..whole.len() - 1000]);
            assert_eq!(cut.code, "truncated_video", "{name}");
        }
        assert_eq!(
            tier1("a.avi", &two_parts[..4000]).message,
            "Video is cut short by 1 KB"
        );
        // A recorder that lost power never fills in the length.
        let mut unfinished = avi(3000, b"AVI ");
        unfinished[4..8].fill(0);
        assert_eq!(tier1("a.avi", &unfinished).status, "ok");
        dv[120_000..].fill(0);
        assert_eq!(tier1("a.dv", &dv).code, "bad_container");
    }

    #[test]
    fn finds_a_photoshop_file_that_is_cut_short() {
        let (width, height, channels) = (60u32, 40u32, 3u16);
        let mut start = b"8BPS\0\x01\0\0\0\0\0\0".to_vec();
        start.extend(channels.to_be_bytes());
        start.extend(height.to_be_bytes());
        start.extend(width.to_be_bytes());
        start.extend([0, 8, 0, 3]);
        start.extend([0; 12]); // no colour table, resources or layers

        let mut plain = start.clone();
        plain.extend([0, 0]);
        plain.extend(vec![9; 60 * 40 * 3]);
        let mut packed = start;
        packed.extend([0, 1]);
        packed.extend([0u8, 20].repeat(40 * 3));
        packed.extend(vec![9; 20 * 40 * 3]);
        for file in [plain, packed] {
            let tier1 = |data: &[u8]| check("a.psd", data, AuditTier::Tier1, NO_TOOLS);
            assert_eq!(tier1(&file).status, "ok");
            assert_eq!(tier1(&file[..file.len() - 1]).code, "truncated_psd");
            assert_eq!(tier1(&file[..1500]).code, "truncated_psd");
        }
    }

    #[test]
    fn says_when_a_format_cannot_show_damage() {
        let tiff = noisy(ImageFormat::Tiff);
        let result = check("a.tif", &tiff, AuditTier::Tier2, NO_TOOLS);
        assert_eq!(result.status, "ok");
        assert!(
            result.message.contains("cannot show damage"),
            "{}",
            result.message
        );
    }

    #[test]
    fn a_missing_tool_is_not_a_healthy_file() {
        let video = container(&[b"ftyp", b"moov", b"mdat"]);
        let heic = container(&[b"ftyp", b"meta"]);
        let only_ffprobe = ToolAvailability {
            ffprobe: true,
            ..NO_TOOLS
        };
        assert_eq!(
            check("a.mp4", &video, AuditTier::Tier1, NO_TOOLS).status,
            "ok"
        );
        for tier in [AuditTier::Tier2, AuditTier::Tier3] {
            for (name, data) in [("a.mp4", &video), ("a.heic", &heic)] {
                let result = check(name, data, tier, NO_TOOLS);
                assert_eq!(
                    (result.status.as_str(), result.code.as_str()),
                    ("unverified", "tool_missing")
                );
            }
        }
        // ffprobe may not be installed here, or may reject this file, but it is never healthy.
        assert_ne!(
            check("a.mp4", &video, AuditTier::Tier2, only_ffprobe).status,
            "ok"
        );
    }

    #[test]
    fn a_deeper_check_keeps_an_earlier_warning() {
        let mut gif = noisy(ImageFormat::Gif);
        assert_eq!(gif.pop(), Some(0x3B));
        let result = check("a.gif", &gif, AuditTier::Tier2, NO_TOOLS);
        assert_ne!(result.status, "ok", "{}", result.message);
    }

    #[cfg(windows)]
    #[test]
    fn stops_a_tool_that_hangs() {
        let started = Instant::now();
        let limit = Duration::from_millis(300);
        let hung = run_tool("ping", &["-n", "20", "127.0.0.1"], limit, |_| false);
        assert_eq!(hung.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));

        // One that keeps getting further may take longer than the limit.
        let limit = Duration::from_millis(2500);
        let slow = run_tool("ping", &["-n", "4", "127.0.0.1"], limit, |_| true).unwrap();
        assert!(slow.status.success() && !slow.stdout.is_empty());
    }

    #[test]
    fn detects_zero_and_all_null_and_truncated_jpeg() {
        let dir = std::env::temp_dir().join("trust_issues_unit_tests");
        let _ = std::fs::create_dir_all(&dir);

        let cfg = CheckConfig {
            tier: AuditTier::Tier1,
            tiny_photo_bytes: 16,
            tiny_video_bytes: 16,
            tools: ToolAvailability {
                ffmpeg: false,
                ffprobe: false,
                magick: false,
                exiftool: false,
            },
        };

        // 0-byte file
        let p0 = dir.join("empty.jpg");
        File::create(&p0).unwrap();
        let r0 = check_file(&p0, ".jpg", 0, &cfg);
        assert_eq!(r0.code, "zero_byte");

        // All-zero file
        let p1 = dir.join("zeros.jpg");
        {
            let mut f = File::create(&p1).unwrap();
            f.write_all(&vec![0u8; 256]).unwrap();
        }
        let r1 = check_file(&p1, ".jpg", 256, &cfg);
        assert_eq!(r1.code, "all_zero");

        // Truncated JPEG (valid SOI, no EOI)
        let p2 = dir.join("trunc.jpg");
        {
            let mut f = File::create(&p2).unwrap();
            let mut data = vec![0xFF, 0xD8, 0xFF, 0xE0];
            data.extend_from_slice(&[0x11; 64]);
            f.write_all(&data).unwrap();
        }
        let r2 = check_file(&p2, ".jpg", 68, &cfg);
        assert_eq!(r2.code, "truncated_jpeg");

        // Valid JPEG SOI + EOI
        let p3 = dir.join("valid.jpg");
        {
            let mut f = File::create(&p3).unwrap();
            let mut data = vec![0xFF, 0xD8, 0xFF, 0xE0];
            data.extend_from_slice(&[0x11; 64]);
            data.extend_from_slice(&[0xFF, 0xD9]);
            f.write_all(&data).unwrap();
        }
        let r3 = check_file(&p3, ".jpg", 70, &cfg);
        assert_eq!(r3.status, "ok");

        // Unfinalized MP4 (ftyp + mdat, missing moov)
        let p4 = dir.join("broken.mp4");
        {
            let mut f = File::create(&p4).unwrap();
            let mut data = Vec::new();
            data.extend_from_slice(&16u32.to_be_bytes());
            data.extend_from_slice(b"ftypisom\0\0\0\0");
            data.extend_from_slice(&16u32.to_be_bytes());
            data.extend_from_slice(b"mdat12345678");
            f.write_all(&data).unwrap();
        }
        let r4 = check_file(&p4, ".mp4", 32, &cfg);
        assert_eq!(r4.code, "missing_moov");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
