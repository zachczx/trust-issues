use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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

pub fn run_tool_output(bin: &str, args: &[&str]) -> std::io::Result<std::process::Output> {
    let mut cmd = Command::new(bin);
    cmd.args(args);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.output()
}

pub fn classify_ext(ext: &str) -> &'static str {
    match ext {
        ".jpg" | ".jpeg" | ".png" | ".gif" | ".tif" | ".tiff" | ".heic" | ".heif" | ".webp"
        | ".arw" | ".cr2" | ".nef" | ".dng" | ".bmp" => "photo",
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
    pub status: String, // "ok" | "warn" | "error"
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
        let mut all_zero = true;
        if size_bytes > 65_536 {
            let mid_off = size_bytes / 2;
            if let Ok(mid) = read_slice(&mut file, mid_off, 65_536.min((size_bytes - mid_off) as usize)) {
                if !is_all_zero(&mid) {
                    all_zero = false;
                }
            }
            let tail_len = 65_536.min(size_bytes as usize);
            if all_zero {
                if let Ok(tail) = read_slice(&mut file, size_bytes - tail_len as u64, tail_len) {
                    if !is_all_zero(&tail) {
                        all_zero = false;
                    }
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
        "photo" => check_photo_tier2(path, ext, cfg, t1),
        "video" => check_video_tier2(path, ext, cfg, t1),
        _ => t1,
    };

    if t2.status == "error" || cfg.tier == AuditTier::Tier2 || media_kind != "video" {
        return t2;
    }

    // Tier 3: Full-stream ffmpeg decode for videos
    check_video_tier3(path, cfg, t2)
}

fn check_tier1(file: &mut File, ext: &str, size_bytes: u64, head: &[u8]) -> CheckResult {
    match ext {
        ".jpg" | ".jpeg" => check_jpeg_tier1(file, size_bytes, head),
        ".png" => check_png_tier1(file, size_bytes, head),
        ".gif" => check_gif_tier1(file, size_bytes, head),
        ".tif" | ".tiff" | ".arw" => check_tiff_tier1(head, ext),
        ".mp4" | ".mov" | ".insv" | ".m4v" => check_isobmff_video_tier1(file, size_bytes, head, ext),
        ".heic" | ".heif" => check_heic_tier1(file, size_bytes, head),
        ".mkv" | ".webm" => check_mkv_tier1(head),
        ".webp" => {
            if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
                CheckResult::ok("ok", "Valid WebP header", json!({ "format": "webp" }))
            } else {
                CheckResult::error("bad_header", "Invalid WebP RIFF header", json!({ "detected": detect_magic(head) }))
            }
        }
        _ => CheckResult::ok("ok", "Readable file", json!({ "detected": detect_magic(head) })),
    }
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
                    format!("Invalid HEIC container (looks like {})", detect_magic(head)),
                    json!({ "detected": detect_magic(head) }),
                );
            }
            if truncated || !has_meta {
                return CheckResult::error(
                    "truncated_heic",
                    format!("HEIC container truncated or missing 'meta' box (brand: {brand})"),
                    json!({ "brand": brand, "boxes": boxes, "truncated": truncated }),
                );
            }
            CheckResult::ok(
                "ok",
                format!("Valid HEIC container ({brand})"),
                json!({ "brand": brand, "boxes": boxes }),
            )
        }
        Err(reason) => CheckResult::error(
            "bad_container",
            format!("Broken HEIC container: {reason}"),
            json!({ "detected": detect_magic(head) }),
        ),
    }
}

fn check_photo_tier2(path: &Path, ext: &str, cfg: &CheckConfig, t1: CheckResult) -> CheckResult {
    match ext {
        ".jpg" | ".jpeg" | ".png" | ".gif" | ".tif" | ".tiff" | ".webp" | ".bmp" => {
            match image::open(path) {
                Ok(img) => {
                    let w = img.width();
                    let h = img.height();
                    if w == 0 || h == 0 {
                        CheckResult::error("decode_error", "Decoded image has 0x0 dimensions", json!({}))
                    } else {
                        CheckResult::ok(
                            "ok",
                            format!("Full pixel decode OK ({w}×{h})"),
                            json!({ "width": w, "height": h }),
                        )
                    }
                }
                Err(e) => CheckResult::error(
                    "decode_error",
                    format!("Image pixel decode failed: {e}"),
                    json!({ "error": e.to_string(), "tier1_code": t1.code }),
                ),
            }
        }
        ".heic" | ".heif" | ".arw" | ".cr2" | ".nef" | ".dng" => {
            let p = path.to_string_lossy();
            if cfg.tools.magick {
                match run_tool_output("magick", &["identify", "-regard-warnings", "-format", "%w %h %m", &p]) {
                    Ok(out) if out.status.success() => {
                        let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
                        CheckResult::ok(
                            "ok",
                            format!("ImageMagick decode OK ({txt})"),
                            json!({ "identify": txt }),
                        )
                    }
                    Ok(out) => {
                        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        CheckResult::error(
                            "decode_error",
                            format!("ImageMagick check failed: {}", first_line(&err)),
                            json!({ "stderr": err }),
                        )
                    }
                    Err(e) => CheckResult::warn("tool_error", format!("Failed to launch magick: {e}"), json!({})),
                }
            } else if cfg.tools.ffmpeg {
                match run_tool_output("ffmpeg", &["-v", "error", "-i", &p, "-frames:v", "1", "-f", "null", "-"]) {
                    Ok(out) if out.status.success() => {
                        CheckResult::ok("ok", "FFmpeg single-frame decode OK", json!({}))
                    }
                    Ok(out) => {
                        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        CheckResult::error("decode_error", format!("FFmpeg decode failed: {}", first_line(&err)), json!({ "stderr": err }))
                    }
                    Err(e) => CheckResult::warn("tool_error", format!("Failed to launch ffmpeg: {e}"), json!({})),
                }
            } else {
                t1
            }
        }
        _ => t1,
    }
}

fn check_video_tier2(path: &Path, ext: &str, cfg: &CheckConfig, t1: CheckResult) -> CheckResult {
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
                return CheckResult::warn("tool_error", format!("Failed to launch ffprobe: {e}"), json!({}));
            }
        }
    } else {
        return t1;
    }

    // Fast head + tail frame decode via ffmpeg (ignores unknown proprietary tracks such as Insta360 gyro streams).
    if cfg.tools.ffmpeg {
        // Head 1s
        if let Ok(out) = run_tool_output(
            "ffmpeg",
            &[
                "-v",
                "error",
                "-i",
                &p,
                "-map",
                "0:v:0",
                "-map",
                "0:a:0?",
                "-ignore_unknown",
                "-t",
                "1",
                "-f",
                "null",
                "-",
            ],
        ) {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if !out.status.success() || !err.is_empty() {
                return CheckResult::error(
                    "video_stream_error",
                    format!("Head decode error: {}", first_line(&err)),
                    json!({ "probe": probe_details, "stderr": err }),
                );
            }
        }

        // Tail 1.5s
        if let Ok(out) = run_tool_output(
            "ffmpeg",
            &[
                "-v",
                "error",
                "-sseof",
                "-1.5",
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
            ],
        ) {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if !out.status.success() || !err.is_empty() {
                return CheckResult::error(
                    "video_stream_error",
                    format!("Tail decode error: {}", first_line(&err)),
                    json!({ "probe": probe_details, "stderr": err }),
                );
            }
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
    match run_tool_output(
        "ffmpeg",
        &[
            "-v",
            "error",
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
        ],
    ) {
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if !out.status.success() || !err.is_empty() {
                CheckResult::error(
                    "video_stream_error",
                    format!("Full-stream decode error: {}", first_line(&err)),
                    json!({ "stderr": err, "tier2": t2.details_json }),
                )
            } else {
                CheckResult::ok(
                    "ok",
                    format!("Full stream decode OK ({})", t2.message),
                    serde_json::from_str(&t2.details_json).unwrap_or_else(|_| json!({})),
                )
            }
        }
        Err(e) => CheckResult::warn("tool_error", format!("Failed to run ffmpeg: {e}"), json!({})),
    }
}

pub fn read_slice(file: &mut File, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len];
    let n = file.read(&mut buf)?;
    buf.truncate(n);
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
    use std::io::Write;

    #[test]
    fn detects_zero_and_all_null_and_truncated_jpeg() {
        let dir = std::env::temp_dir().join("archive_auditor_unit_tests");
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
