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

pub fn classify_ext(ext: &str) -> &'static str {
    match usual_ext(ext) {
        ".jpg" | ".png" | ".gif" | ".tif" | ".heic" | ".avif" | ".webp" | ".bmp" | ".tga"
        | ".ico" | ".pnm" | ".jxl" | ".jp2" | ".psd" | ".xcf" | ".exr" | ".hdr" | ".dds"
        | ".pcx" => "photo",
        raw if RAW_EXTS.contains(&raw) => "photo",
        ".mp4" | ".mov" | ".insv" | ".mkv" | ".avi" | ".m4v" | ".mts" | ".webm" => "video",
        _ => "other",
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
    pub fn unverified(
        code: &str,
        message: impl Into<String>,
        details: serde_json::Value,
    ) -> Self {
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
    let media_kind = classify_ext(ext);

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
            format!("Non-media file ({})", if ext.is_empty() { "no ext" } else { ext }),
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
    let t2 = match media_kind {
        "photo" => t1.clone().unless_warned(check_photo_tier2(path, ext, cfg, t1)),
        "video" => t1.clone().unless_warned(check_video_tier2(path, ext, cfg)),
        _ => t1,
    };

    if t2.status == "error" || cfg.tier == AuditTier::Tier2 || media_kind != "video" {
        return t2;
    }

    // Tier 3: Full-stream ffmpeg decode for videos
    check_video_tier3(path, cfg, t2)
}

fn check_tier1(file: &mut File, ext: &str, size_bytes: u64, head: &[u8]) -> CheckResult {
    match usual_ext(ext) {
        ".jpg" => check_jpeg_tier1(file, size_bytes, head),
        ".png" => check_png_tier1(file, size_bytes, head),
        ".gif" => check_gif_tier1(file, size_bytes, head),
        ".tif" | ".arw" | ".cr2" | ".dng" | ".nef" | ".nrw" | ".pef" | ".srw" => {
            check_tiff_tier1(head, ext)
        }
        ".mp4" | ".mov" | ".insv" | ".m4v" => check_isobmff_video_tier1(file, size_bytes, head, ext),
        ".heic" | ".avif" => check_heic_tier1(file, size_bytes, head),
        ".psd" => check_psd_tier1(file, size_bytes, head),
        ".mkv" | ".webm" => check_mkv_tier1(head),
        ".webp" => {
            if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
                CheckResult::ok("ok", "Valid WebP header", json!({ "format": "webp" }))
            } else {
                CheckResult::error("bad_header", "Invalid WebP RIFF header", json!({ "detected": detect_magic(head) }))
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
            CheckResult::ok("ok", format!("Readable {ext} file"), json!({ "detected": detected }))
        }
    }
}

/// Photoshop files say how long each of their parts is. ImageMagick fills in what
/// is missing from a file cut short, so that is found here.
fn check_psd_tier1(file: &mut File, size_bytes: u64, head: &[u8]) -> CheckResult {
    if head.len() < 26 || &head[0..4] != b"8BPS" {
        return CheckResult::error(
            "bad_header",
            format!("Invalid Photoshop header (looks like {})", detect_magic(head)),
            json!({ "detected": detect_magic(head) }),
        );
    }
    match psd_missing_bytes(file, size_bytes, head) {
        Ok(0) => CheckResult::ok("ok", "Valid Photoshop file structure", json!({ "format": "psd" })),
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
            format!(
                "Invalid JPEG header (looks like {})",
                detect_magic(head)
            ),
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
        return CheckResult::ok("ok", "Valid JPEG SOI + EOI markers", json!({ "format": "jpeg" }));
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
        Err(e) => return CheckResult::error("io_error", format!("Read error at PNG tail: {e}"), json!({})),
    };
    if contains_subslice(&tail, b"IEND") {
        CheckResult::ok("ok", "Valid PNG signature + IEND chunk", json!({ "format": "png" }))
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
        CheckResult::ok("ok", "Valid GIF header + trailer", json!({ "format": "gif" }))
    } else {
        CheckResult::warn("truncated_gif", "GIF missing 0x3B trailer byte", json!({}))
    }
}

fn check_tiff_tier1(head: &[u8], ext: &str) -> CheckResult {
    if head.len() >= 4
        && (&head[0..4] == b"II*\0" || &head[0..4] == b"MM\0*" || &head[0..4] == b"II+\0")
    {
        CheckResult::ok("ok", format!("Valid TIFF/RAW header ({ext})"), json!({ "format": ext }))
    } else {
        CheckResult::error(
            "bad_header",
            format!("Invalid {ext} header (looks like {})", detect_magic(head)),
            json!({ "detected": detect_magic(head) }),
        )
    }
}

fn check_mkv_tier1(head: &[u8]) -> CheckResult {
    if head.len() >= 4 && head[0..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        CheckResult::ok("ok", "Valid Matroska/EBML header", json!({ "format": "mkv" }))
    } else {
        CheckResult::error(
            "bad_header",
            format!("Invalid MKV header (looks like {})", detect_magic(head)),
            json!({ "detected": detect_magic(head) }),
        )
    }
}

/// Walks top-level ISO BMFF boxes using Seek (reads only box headers, even for multi-GB MP4/MOV/INSV).
fn walk_isobmff_boxes(file: &mut File, size_bytes: u64) -> Result<(Vec<String>, bool, String), String> {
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
            return Err(format!("invalid box size {box_size} for '{box_type}' at offset {offset}"));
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

fn check_isobmff_video_tier1(file: &mut File, size_bytes: u64, head: &[u8], ext: &str) -> CheckResult {
    match walk_isobmff_boxes(file, size_bytes) {
        Ok((boxes, truncated, brand)) => {
            let has_ftyp = boxes.iter().any(|b| b == "ftyp");
            let has_moov = boxes.iter().any(|b| b == "moov");
            let has_mdat = boxes.iter().any(|b| b == "mdat");

            if !has_ftyp && !has_moov {
                return CheckResult::error(
                    "bad_header",
                    format!("Not a valid MP4/MOV container (looks like {})", detect_magic(head)),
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
                    format!("Invalid HEIC/AVIF container (looks like {})", detect_magic(head)),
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
        ".png" | ".gif" | ".tif" | ".webp" | ".bmp" | ".tga" | ".ico" | ".pnm" => match open_image(path, ext) {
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
            Err(image::ImageError::Unsupported(_) | image::ImageError::Limits(_)) if cfg.tools.magick => {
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
        },
        _ if cfg.tools.magick => check_with_magick(path),
        ".heic" | ".avif" => {
            let p = path.to_string_lossy();
            if cfg.tools.ffmpeg {
                match run_tool_output("ffmpeg", &["-v", "error", "-i", &p, "-frames:v", "1", "-f", "null", "-"]) {
                    Ok(out) if out.status.success() => {
                        CheckResult::ok("ok", "FFmpeg single-frame decode OK", json!({}))
                    }
                    Ok(out) => {
                        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        CheckResult::error("decode_error", format!("FFmpeg decode failed: {}", first_line(&err)), json!({ "stderr": err }))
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
    match run_tool_output("magick", &["identify", "-regard-warnings", "-format", "%w %h %m\n", &p]) {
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
                    format!("ImageMagick cannot read this kind of image: {}", first_line(&err)),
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

fn check_video_tier2(path: &Path, ext: &str, cfg: &CheckConfig) -> CheckResult {
    let p = path.to_string_lossy();
    let mut probe_details = json!({});

    if cfg.tools.ffprobe {
        match run_tool_output(
            "ffprobe",
            &[
                "-v",
                "error",
                "-print_format",
                "json",
                "-show_format",
                "-show_streams",
                &p,
            ],
        ) {
            Ok(out) if out.status.success() => {
                let raw = String::from_utf8_lossy(&out.stdout);
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) {
                    let streams = parsed
                        .get("streams")
                        .and_then(|s| s.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let vstream = streams
                        .iter()
                        .find(|s| s.get("codec_type").and_then(|v| v.as_str()) == Some("video"));
                    let duration = parsed
                        .pointer("/format/duration")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<f64>().ok())
                        .unwrap_or(0.0);

                    if let Some(vs) = vstream {
                        let w = vs.get("width").and_then(|v| v.as_u64()).unwrap_or(0);
                        let h = vs.get("height").and_then(|v| v.as_u64()).unwrap_or(0);
                        let codec = vs
                            .get("codec_name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("unknown");
                        if w == 0 || h == 0 {
                            return CheckResult::error(
                                "ffprobe_error",
                                "Video stream reports 0x0 resolution",
                                json!({ "codec": codec, "duration": duration }),
                            );
                        }
                        if duration <= 0.0 {
                            return CheckResult::warn(
                                "zero_duration",
                                format!("Video reports 0s duration ({w}×{h} {codec})"),
                                json!({ "width": w, "height": h, "codec": codec, "duration": duration }),
                            );
                        }
                        probe_details = json!({
                            "width": w,
                            "height": h,
                            "codec": codec,
                            "duration_sec": (duration * 100.0).round() / 100.0,
                            "ext": ext,
                        });
                    } else {
                        return CheckResult::error(
                            "ffprobe_error",
                            "No readable video stream found in container",
                            json!({ "stream_count": streams.len() }),
                        );
                    }
                }
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return CheckResult::error(
                    "ffprobe_error",
                    format!("ffprobe failed: {}", first_line(&err)),
                    json!({ "stderr": err }),
                );
            }
            Err(e) => {
                return tool_failed("ffprobe", &e);
            }
        }
    } else {
        return tool_missing("ffprobe");
    }

    // Fast head + tail frame decode via ffmpeg (ignores unknown proprietary tracks such as Insta360 gyro streams).
    if !cfg.tools.ffmpeg {
        return tool_missing("ffmpeg");
    }
    let parts: [(&str, &[&str], &[&str]); 2] = [
        ("Head", &[], &["-t", "1"]),
        ("Tail", &["-sseof", "-1.5"], &[]),
    ];
    for (part, before, after) in parts {
        let mut args = vec!["-v", "error"];
        args.extend(before);
        args.extend(["-i", &p, "-map", "0:v:0", "-map", "0:a:0?", "-ignore_unknown"]);
        args.extend(after);
        args.extend(["-f", "null", "-"]);
        match run_tool_output("ffmpeg", &args) {
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                if !out.status.success() || !err.is_empty() {
                    return CheckResult::error(
                        "video_stream_error",
                        format!("{part} decode error: {}", first_line(&err)),
                        json!({ "probe": probe_details, "stderr": err }),
                    );
                }
            }
            Err(e) => return tool_failed("ffmpeg", &e),
        }
    }

    let w = probe_details.get("width").and_then(|v| v.as_u64()).unwrap_or(0);
    let h = probe_details.get("height").and_then(|v| v.as_u64()).unwrap_or(0);
    let dur = probe_details.get("duration_sec").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let codec = probe_details.get("codec").and_then(|v| v.as_str()).unwrap_or("video");
    CheckResult::ok(
        "ok",
        format!("Container + head/tail OK ({w}×{h} {codec}, {dur:.1}s)"),
        probe_details,
    )
}

fn check_video_tier3(path: &Path, cfg: &CheckConfig, t2: CheckResult) -> CheckResult {
    if !cfg.tools.ffmpeg {
        return t2;
    }
    let p = path.to_string_lossy();
    match run_ffmpeg_decode(&[
            "-v",
            "error",
            "-progress",
            "pipe:1",
            "-i",
            &p,
            "-map",
            "0:v:0",
            "-map",
            "0:a:0?",
            "-ignore_unknown",
            "-f",
            "null",
            "-",
    ]) {
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if !out.status.success() || !err.is_empty() {
                CheckResult::error(
                    "video_stream_error",
                    format!("Full-stream decode error: {}", first_line(&err)),
                    json!({ "stderr": err, "tier2": t2.details_json }),
                )
            } else if t2.status == "unverified" {
                // Without ffprobe, decoding the whole stream still checks all of it.
                CheckResult::ok("ok", "Full stream decode OK", json!({}))
            } else {
                t2.clone().unless_warned(CheckResult::ok(
                    "ok",
                    format!("Full stream decode OK ({})", t2.message),
                    serde_json::from_str(&t2.details_json).unwrap_or_else(|_| json!({})),
                ))
            }
        }
        Err(e) => tool_failed("ffmpeg", &e),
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
    if head.len() >= 4 && head[0..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        return "Matroska/WebM";
    }
    if head.len() >= 4 && (&head[0..4] == b"II*\0" || &head[0..4] == b"MM\0*") {
        return "TIFF/RAW";
    }
    if head.len() >= 5 && (&head[0..5] == b"<!DOC" || &head[0..5] == b"<html" || &head[0..5] == b"<HTML") {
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
    "unknown binary"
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
        assert_eq!(check("a.jpg", &good, AuditTier::Tier2, NO_TOOLS).status, "ok");
        let damaged = check("a.jpg", &blank_middle(good), AuditTier::Tier2, NO_TOOLS);
        assert_eq!((damaged.status.as_str(), damaged.code.as_str()), ("error", "decode_error"));
    }

    #[test]
    fn finds_damage_inside_a_png() {
        let good = noisy(ImageFormat::Png);
        assert_eq!(check("a.png", &good, AuditTier::Tier2, NO_TOOLS).status, "ok");
        let damaged = check("a.png", &blank_middle(good), AuditTier::Tier2, NO_TOOLS);
        assert_eq!(damaged.code, "decode_error");
    }

    #[test]
    fn knows_the_images_an_archive_can_hold() {
        for ext in [".jfif", ".avif", ".jxl", ".psd", ".tga", ".dng", ".cr3", ".raf", ".x3f"] {
            assert_eq!(classify_ext(ext), "photo", "{ext}");
        }
        assert_eq!(classify_ext(".txt"), "other");

        let damaged = blank_middle(noisy_jpeg());
        assert_eq!(check("a.jfif", &damaged, AuditTier::Tier2, NO_TOOLS).status, "error");
        for (name, format) in [
            ("a.bmp", ImageFormat::Bmp),
            ("a.tga", ImageFormat::Tga),
            ("a.ppm", ImageFormat::Pnm),
        ] {
            let good = noisy(format);
            let cut = &good[..good.len() / 2];
            assert_eq!(check(name, &good, AuditTier::Tier2, NO_TOOLS).status, "ok", "{name}");
            assert_eq!(check(name, cut, AuditTier::Tier2, NO_TOOLS).status, "error", "{name}");
        }
        // Nothing here can read these, and that is said.
        let raw = check("a.x3f", &[7; 4096], AuditTier::Tier2, NO_TOOLS);
        assert_eq!((raw.status.as_str(), raw.code.as_str()), ("unverified", "tool_missing"));
        let page = check("a.orf", &b"<html>".repeat(400), AuditTier::Tier1, NO_TOOLS);
        assert_eq!(page.code, "bad_header");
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
        assert!(result.message.contains("cannot show damage"), "{}", result.message);
    }

    #[test]
    fn a_missing_tool_is_not_a_healthy_file() {
        let video = container(&[b"ftyp", b"moov", b"mdat"]);
        let heic = container(&[b"ftyp", b"meta"]);
        let only_ffprobe = ToolAvailability { ffprobe: true, ..NO_TOOLS };
        assert_eq!(check("a.mp4", &video, AuditTier::Tier1, NO_TOOLS).status, "ok");
        for tier in [AuditTier::Tier2, AuditTier::Tier3] {
            for (name, data) in [("a.mp4", &video), ("a.heic", &heic)] {
                let result = check(name, data, tier, NO_TOOLS);
                assert_eq!((result.status.as_str(), result.code.as_str()), ("unverified", "tool_missing"));
            }
        }
        // ffprobe may not be installed here, or may reject this file, but it is never healthy.
        assert_ne!(check("a.mp4", &video, AuditTier::Tier2, only_ffprobe).status, "ok");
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
