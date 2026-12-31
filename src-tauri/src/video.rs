//! Knows video files by their content, and tells damage from what decoders say
//! about any recording that starts or stops in the middle of a picture.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

const MXF_START: &[u8] = b"\x06\x0E\x2B\x34\x02\x05\x01\x01\x0D\x01\x02\x01";

/// What ffmpeg calls an error in files that play from start to end.
const HARMLESS: [&str; 5] = [
    // About its own output: DVDs often have two sounds at one time.
    "[null @",
    // An index in RealMedia files that decoding goes without.
    "for index at pos",
    // Empty pieces that some programs put in Windows Media files. Damage reads differently.
    "packet fragment position invalid 0,0 not in 0",
    // A setting in DivX files that it puts right.
    "low_delay flag set incorrectly, clearing it",
    // The line before it was already counted.
    "Last message repeated",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Container {
    Iso,
    Matroska,
    Avi,
    Asf,
    Flash,
    Ogg,
    RealMedia,
    MpegProgram,
    MpegTransport,
    MpegVideo,
    Dv,
    Mxf,
    Wtv,
}

impl Container {
    pub fn name(self) -> &'static str {
        match self {
            Self::Iso => "ISO BMFF (MP4/MOV/3GP)",
            Self::Matroska => "Matroska/WebM",
            Self::Avi => "AVI",
            Self::Asf => "Windows Media (ASF/WMV)",
            Self::Flash => "Flash Video",
            Self::Ogg => "Ogg",
            Self::RealMedia => "RealMedia",
            Self::MpegProgram => "MPEG program stream",
            Self::MpegTransport => "MPEG transport stream",
            Self::MpegVideo => "MPEG video",
            Self::Dv => "DV",
            Self::Mxf => "MXF",
            Self::Wtv => "Windows TV recording",
        }
    }

    /// What a file is by its first bytes. The more of them, the surer.
    pub fn detect(head: &[u8]) -> Option<Self> {
        const ISO_BOXES: [&[u8]; 7] = [
            b"ftyp", b"moov", b"mdat", b"wide", b"free", b"skip", b"pnot",
        ];
        if head.get(4..8).is_some_and(|name| ISO_BOXES.contains(&name)) {
            return Some(Self::Iso);
        }
        if head.starts_with(b"RIFF") {
            let kind = head.get(8..11);
            return (kind == Some(b"AVI") || kind == Some(b"AMV")).then_some(Self::Avi);
        }
        for (start, container) in [
            (&b"\x1A\x45\xDF\xA3"[..], Self::Matroska),
            (b"\x30\x26\xB2\x75\x8E\x66\xCF\x11", Self::Asf),
            (b"FLV", Self::Flash),
            (b"OggS", Self::Ogg),
            (b".RMF", Self::RealMedia),
            (b"\0\0\x01\xBA", Self::MpegProgram),
            (b"\0\0\x01\xB3", Self::MpegVideo),
            (b"\x1F\x07\0", Self::Dv),
            (b"\xB7\xD8\0\x20\x37\x49\xDA\x11", Self::Wtv),
        ] {
            if head.starts_with(start) {
                return Some(container);
            }
        }
        if is_transport_stream(head) {
            return Some(Self::MpegTransport);
        }
        // These two may have something in front.
        let has = |start: &[u8]| head.windows(start.len()).any(|bytes| bytes == start);
        if has(MXF_START) {
            return Some(Self::Mxf);
        }
        has(b"\0\0\x01\xBA").then_some(Self::MpegProgram)
    }
}

/// Transport streams are packets of one length, each with a "G" at the same place.
fn is_transport_stream(head: &[u8]) -> bool {
    [188, 192, 204].into_iter().any(|packet| {
        (0..packet).any(|first| (0..8).all(|i| head.get(first + i * packet) == Some(&b'G')))
    })
}

/// How many bytes the file lacks of what it says about its own length, for the
/// kinds that say it.
pub fn missing_bytes(
    file: &mut File,
    size_bytes: u64,
    head: &[u8],
    container: Container,
) -> std::io::Result<u64> {
    let end = match container {
        Container::Avi => avi_end(file, size_bytes)?,
        Container::Asf => asf_end(head),
        Container::Dv => dv_end(size_bytes, head),
        Container::Mxf => mxf_end(head),
        _ => None,
    };
    Ok(end.map_or(0, |end| end.saturating_sub(size_bytes)))
}

/// An AVI over 1 GB is several parts in a row, each with its own length.
fn avi_end(file: &mut File, size_bytes: u64) -> std::io::Result<Option<u64>> {
    let mut end = 0;
    let mut part = [0u8; 8];
    while end + 8 <= size_bytes {
        file.seek(SeekFrom::Start(end))?;
        file.read_exact(&mut part)?;
        let length = u32::from_le_bytes([part[4], part[5], part[6], part[7]]);
        // A recorder that was stopped short leaves the length empty, and AMV never has one.
        if &part[..4] != b"RIFF" || length == 0 || length >= 0xFFFF_FFF0 {
            break;
        }
        end += 8 + u64::from(length) + u64::from(length % 2);
    }
    // The last byte only evens out the length, and some programs leave it out.
    Ok((end > size_bytes + 1).then_some(end))
}

fn asf_end(head: &[u8]) -> Option<u64> {
    const FILE_PROPERTIES: [u8; 16] = [
        0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11, 0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53,
        0x65,
    ];
    let at = head
        .windows(16)
        .position(|bytes| bytes == FILE_PROPERTIES)?;
    let length = u64::from_le_bytes(head.get(at + 40..at + 48)?.try_into().ok()?);
    // A live broadcast does not know its length.
    let live = head.get(at + 88)? & 1 == 1;
    (!live).then_some(length)
}

/// Where the last part of an MXF file starts. How long that part is, is not said.
fn mxf_end(head: &[u8]) -> Option<u64> {
    let start = head
        .windows(MXF_START.len())
        .position(|bytes| bytes == MXF_START)?;
    let length = start + 16;
    let long = *head.get(length)?;
    let content = length
        + 1
        + if long & 0x80 != 0 {
            usize::from(long & 0x7F)
        } else {
            0
        };
    // 0 when the recorder did not come back to fill it in.
    Some(u64::from_be_bytes(
        head.get(content + 24..content + 32)?.try_into().ok()?,
    ))
}

/// DV is pictures of one length and nothing else.
fn dv_end(size_bytes: u64, head: &[u8]) -> Option<u64> {
    let picture = dv_picture(head)?;
    Some(size_bytes.div_ceil(picture) * picture)
}

fn dv_picture(head: &[u8]) -> Option<u64> {
    let pal = head.get(3)? & 0x80 != 0;
    Some(if pal { 144_000 } else { 120_000 })
}

/// Whether the last picture of a DV file starts as one. Decoders make a picture of
/// anything, so they do not notice an end that was blanked.
pub fn dv_ends_in_a_picture(
    file: &mut File,
    size_bytes: u64,
    head: &[u8],
) -> std::io::Result<bool> {
    let Some(picture) = dv_picture(head).filter(|picture| size_bytes >= *picture) else {
        return Ok(true);
    };
    let mut start = [0u8; 3];
    file.seek(SeekFrom::Start((size_bytes / picture - 1) * picture))?;
    file.read_exact(&mut start)?;
    Ok(start == [0x1F, 0x07, 0x00])
}

/// How much a decoder's words say about a kind of video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manner {
    /// Anything it says is damage.
    Strict,
    /// It also steps over damage without a word, so the pictures are timed.
    Silent,
    /// Recordings and parts of a DVD start and stop in the middle of a picture. What
    /// it says there is not damage by itself.
    Recording,
}

impl Manner {
    /// `format` is what ffprobe calls the container, if it was there to ask.
    pub fn of(format: Option<&str>, ext: &str) -> Self {
        match (format, ext) {
            (_, ".dvr-ms") | (Some("mpeg" | "mpegts" | "mpegvideo" | "wtv"), _) => Self::Recording,
            (Some("avi" | "mxf" | "rm" | "dv"), _) => Self::Silent,
            (Some(_), _) => Self::Strict,
            (
                None,
                ".mpg" | ".mpeg" | ".mpe" | ".m2p" | ".m1v" | ".m2v" | ".vob" | ".evo" | ".mod"
                | ".tod" | ".ts" | ".mts" | ".m2ts" | ".m2t" | ".wtv",
            ) => Self::Recording,
            (None, _) => Self::Strict,
        }
    }
}

/// Makes ffmpeg log a picture each half second, which dates the errors between them.
pub const MARKS: [&str; 2] = [
    "-vf",
    "select='isnan(prev_selected_t)+gte(abs(t-prev_selected_t),0.5)',showinfo=checksum=0",
];
/// Needed for [`MARKS`] to be logged, with the level of each line to tell them apart.
pub const MARKS_LOG: [&str; 4] = ["-hide_banner", "-nostats", "-v", "level+info"];

/// Two seconds of marks, by when a decoder that started in the middle is settled.
const SETTLED: usize = 4;
/// About the last second and a half of marks.
const EDGE: usize = 3;

/// What ffmpeg said while it decoded.
#[derive(Debug, Default)]
pub struct DecodeLog {
    /// When each marked picture is shown, in seconds.
    pub marks: Vec<f64>,
    /// Each error, with how many marks came before it.
    errors: Vec<(usize, String)>,
}

#[derive(Debug, PartialEq)]
pub enum Verdict<'a> {
    Fine,
    NoPicture,
    RoughStart(&'a str),
    RoughEnd(&'a str),
    Damaged(&'a str),
}

impl DecodeLog {
    pub fn parse(stderr: &[u8], marked: bool) -> Self {
        let mut log = Self::default();
        for line in String::from_utf8_lossy(stderr).lines().map(str::trim) {
            if line.is_empty() || HARMLESS.iter().any(|text| line.contains(text)) {
                continue;
            }
            if !marked {
                log.errors.push((0, without_addresses(line)));
            } else if let Some((_, time)) = line
                .split_once("pts_time:")
                .filter(|_| line.starts_with("[Parsed_showinfo"))
            {
                let time = time
                    .split_whitespace()
                    .next()
                    .and_then(|t| t.parse::<f64>().ok());
                log.marks.extend(time);
            } else if let Some(level) = ["[error] ", "[fatal] ", "[panic] "]
                .iter()
                .find(|level| line.contains(**level))
                && line.starts_with('[')
            {
                log.errors.push((
                    log.marks.len(),
                    without_addresses(&line.replacen(level, "", 1)),
                ));
            }
        }
        log
    }

    pub fn first_error(&self) -> Option<&str> {
        self.errors.first().map(|(_, text)| text.as_str())
    }

    /// The first error once a decoder that started somewhere inside has settled.
    pub fn first_settled_error(&self) -> Option<&str> {
        self.errors
            .iter()
            .find(|(at, _)| *at >= SETTLED)
            .map(|(_, text)| text.as_str())
    }

    /// The errors for the report, but not all of the thousands there may be.
    pub fn error_text(&self) -> String {
        let lines: Vec<_> = self
            .errors
            .iter()
            .take(40)
            .map(|(_, text)| text.as_str())
            .collect();
        lines.join("\n")
    }

    /// Judges a recording by where its errors are. `from_start` is false when decoding
    /// began somewhere inside, and `to_end` is false when it was stopped early.
    pub fn judge_recording(&self, from_start: bool, to_end: bool) -> Verdict<'_> {
        let marks = self.marks.len();
        if marks == 0 {
            return Verdict::NoPicture;
        }
        let mut verdict = Verdict::Fine;
        for (at, text) in &self.errors {
            // Nothing can be shown before the first whole picture.
            if *at == 0 || (!from_start && *at < SETTLED) {
                continue;
            }
            if to_end && at + EDGE >= marks {
                // What it says about the picture matters more than what it says about the sound.
                if !matches!(verdict, Verdict::RoughEnd(_)) || !is_about_sound(text) {
                    verdict = Verdict::RoughEnd(text);
                }
            } else if *at < SETTLED {
                verdict = Verdict::RoughStart(text);
            } else {
                return Verdict::Damaged(text);
            }
        }
        verdict
    }

    /// Seconds of picture that are not there, out of `duration`, when it is more than
    /// a second: an end that comes too early, and `with_gaps` also what is between the
    /// marks. An AVI has gaps where the recorder skipped pictures, and not where they are
    /// damaged.
    pub fn missing_seconds(&self, duration: f64, fps: f64, with_gaps: bool) -> Option<f64> {
        let (first, last) = (self.marks.first()?, self.marks.last()?);
        // The marks of a slow video are further apart.
        let step = if fps > 0.0 { (1.0 / fps).max(0.5) } else { 0.5 };
        let gaps = self.marks.windows(2).map(|pair| pair[1] - pair[0]);
        let gaps = gaps
            .filter(|gap| with_gaps && *gap > 3.0 * step)
            .map(|gap| gap - step)
            .sum::<f64>();
        let missing = gaps + (duration - (last - first) - step).max(0.0);
        (missing > 1.0).then_some(missing)
    }
}

/// Takes out where in memory ffmpeg keeps each part, as in `[ac3 @ 000001e8a01d9100]`.
fn without_addresses(line: &str) -> String {
    let mut parts = line.split(" @ ");
    let mut text = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let address = part
            .find(|c: char| !c.is_ascii_hexdigit())
            .unwrap_or(part.len());
        if address == 0 || !part[address..].starts_with(']') {
            text.push_str(" @ ");
            text.push_str(part);
        } else {
            text.push_str(&part[address..]);
        }
    }
    text
}

pub fn is_about_sound(error: &str) -> bool {
    const DECODERS: [&str; 8] = [
        "[ac3", "[eac3", "[mp2]", "[mp3", "[dca", "[aac", "[truehd", "[pcm",
    ];
    error.contains("[aist#") || DECODERS.iter().any(|decoder| error.starts_with(decoder))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_a_video_by_its_content() {
        let mut packets = vec![b'x'; 188 * 12];
        for start in (50..packets.len()).step_by(188) {
            packets[start] = b'G';
        }
        assert_eq!(Container::detect(&packets), Some(Container::MpegTransport));
        assert_eq!(
            Container::detect(b"\0\0\x01\xBA\x44\0"),
            Some(Container::MpegProgram)
        );
        assert_eq!(
            Container::detect(b"RIFF\0\0\0\0AMV LIST"),
            Some(Container::Avi)
        );
        for other in [
            &b"RIFF\0\0\0\0WEBPVP8 "[..],
            b"export const GGGG = 1;",
            &[0; 4096],
            b"",
        ] {
            assert_eq!(Container::detect(other), None);
        }
    }

    #[test]
    fn tells_damage_from_where_a_recording_stops() {
        let log = |errors: &[usize]| DecodeLog {
            marks: (0..20).map(|i| f64::from(i) / 2.0).collect(),
            errors: errors
                .iter()
                .map(|at| (*at, "ac-tex damaged".to_string()))
                .collect(),
        };
        let damaged = Verdict::Damaged("ac-tex damaged");
        assert_eq!(log(&[0, 0]).judge_recording(true, true), Verdict::Fine);
        assert_eq!(
            log(&[2]).judge_recording(true, true),
            Verdict::RoughStart("ac-tex damaged")
        );
        assert_eq!(log(&[2]).judge_recording(false, true), Verdict::Fine);
        assert_eq!(
            log(&[0, 19]).judge_recording(true, true),
            Verdict::RoughEnd("ac-tex damaged")
        );
        assert_eq!(log(&[19]).judge_recording(true, false), damaged);
        assert_eq!(log(&[0, 10, 20]).judge_recording(true, true), damaged);
        assert_eq!(
            DecodeLog::default().judge_recording(true, true),
            Verdict::NoPicture
        );

        let sound = |at| DecodeLog {
            errors: vec![(at, "[ac3] incomplete frame".into())],
            ..log(&[])
        };
        assert!(matches!(
            sound(19).judge_recording(true, true),
            Verdict::RoughEnd(_)
        ));
        assert!(matches!(
            sound(10).judge_recording(true, true),
            Verdict::Damaged(_)
        ));
    }

    #[test]
    fn reads_what_ffmpeg_logs() {
        let marked = b"[Parsed_showinfo_1 @ 01] [info] n:   0 pts:  0 pts_time:0.52 duration: 1\n\
            [mpeg2video @ 02] [error] ac-tex damaged at 1 2\n\
            [null @ 03] [error] Application provided invalid, non monotonically increasing dts\n\
            \x20   title : [error] is a song\n\
            [Parsed_showinfo_1 @ 01] [info] n:   1 pts: 25 pts_time:1.04 duration: 1\n";
        let log = DecodeLog::parse(marked, true);
        assert_eq!(log.marks, [0.52, 1.04]);
        assert_eq!(
            log.errors,
            [(1, "[mpeg2video] ac-tex damaged at 1 2".to_string())]
        );

        let plain = b"[in#0 @ 01] Invalid stream index 2 for index at pos 528425\r\n\r\nbroken\r\n";
        assert_eq!(DecodeLog::parse(plain, false).first_error(), Some("broken"));
    }

    #[test]
    fn notices_pictures_that_are_not_there() {
        let marks = |times: &[f64]| DecodeLog {
            marks: times.to_vec(),
            errors: Vec::new(),
        };
        let whole: Vec<f64> = (0..20).map(|i| f64::from(i) / 2.0).collect();
        assert_eq!(marks(&whole).missing_seconds(10.0, 25.0, true), None);
        assert!(
            marks(&whole[..15])
                .missing_seconds(10.0, 25.0, false)
                .is_some()
        );
        let gap = [&whole[..8], &whole[14..]].concat();
        assert!(marks(&gap).missing_seconds(10.0, 25.0, true).is_some());
        assert_eq!(marks(&gap).missing_seconds(10.0, 25.0, false), None);
        // One picture every 4 seconds.
        assert_eq!(
            marks(&[0.0, 4.0, 8.0, 12.0]).missing_seconds(16.0, 0.25, true),
            None
        );
    }
}
