# Trust Issues

A strictly read-only Windows desktop media backup integrity auditor written in **Rust (Tauri v2)** with a **Svelte 5** UI inspired by [Little Taps](https://github.com/zachczx/little-taps) (Material 3 Tonal Spot `#1d5c49` + Windows 11 Mica).

Because you don't truly know your backup is healthy until you check it—without touching a single byte.

## Safety Guarantees

- **Zero destructive operations:** No delete, move, rename, overwrite, or repair commands exist; Tauri capabilities allow only folder open & CSV save dialogs.
- **Read-only archive access:** Backup files are only opened read-only; previews render via a confined `preview://` custom protocol in memory.
- **External state:** SQLite audit history & resume checkpoints live in `%LOCALAPPDATA%\trust-issues\audit.db`. CSV exports refuse to save inside the backup folder.
- **HDD-safe concurrency:** Defaults to 2 sequential workers in deterministic folder order (adjustable 1–8).

## Audit Tiers

- **Structure (Tier 1):** 0-byte, suspiciously tiny media, null/all-zero sampling, JPEG `FF D8`/`FF D9` (Motion Photo aware), PNG + `IEND`, ISO BMFF `ftyp`/`moov`/`mdat` box walk (`.mp4`/`.mov`/`.3gp`/`.insv`/`.heic`), the length that AVI, WMV, MXF and DV files claim, MKV/EBML and other video headers, TIFF/RAW headers, and non-media file flagging.
- **Photos + Probes (Tier 2):** Everything in Tier 1 + full in-process Rust pixel decode (`image` / `zune-jpeg`) for JPG/PNG/GIF/TIFF/WebP/BMP/TGA/ICO/PNM, ImageMagick check for the other images below, plus `ffprobe` validation & `ffmpeg` first-1s / last-1.5s decode (ignoring Insta360 `.insv` custom data streams).
- **Deep Video (Tier 3):** Everything in Tier 2 + full-stream `ffmpeg` decode across entire video files.

## Image Formats

- **Built in:** JPEG (also `.jfif`, `.mpo`, `.insp`), PNG, GIF, TIFF, WebP, BMP, TGA, ICO and PPM/PGM/PBM.
- **With ImageMagick:** HEIC, AVIF, JPEG XL, JPEG 2000, Photoshop (`.psd`, `.psb`), GIMP, OpenEXR, HDR, DDS, PCX and camera RAW, such as DNG, CR2, CR3, NEF, ARW, RAF, ORF, RW2, PEF and SRW. Without it these are reported as not fully checked.
- **What can be missed:** files that are cut short are nearly always found. Damage in the middle is found in JPEG, PNG and most compressed RAW files, but often not in uncompressed ones such as BMP, TIFF, PSD, ORF, RAF and RW2, or in CR3. Sigma X3F cannot be read by current ImageMagick versions, so it is reported as not fully checked.

## Video Formats

- **Known:** MP4, MOV, MKV, WebM, AVI (also DivX and AMV), 3GP, MPEG (`.mpg`, `.m2v`), DVD and HD DVD (`.vob`, `.evo`), camcorder files (`.mts`, `.m2ts`, `.mod`, `.tod`, `.dv`, `.mxf`), Windows Media (`.wmv`, `.asf`), Flash, RealMedia, Ogg and TV recordings (`.ts`, `.wtv`, `.dvr-ms`). A `.ts` or `.mod` file is looked into first, since it can also be source code or music.
- **Recordings and DVD parts:** these often start and stop in the middle of a picture. Decoder errors at the start or end of one are at most a warning, and errors in between mean damage.
- **What can be missed:** a cut-short MPEG, DV or AMV file can look like one that was meant to end there. Small damage inside AVI, DV, MXF and RealMedia files is sometimes skipped without an error, so only a loss of more than about a second of picture is sure to be noticed, and in Deep Video alone. Some Theora videos cannot be decoded by current FFmpeg versions, so those are reported as not fully checked.
- `.m1v`, `.m2v` and `.amv` files do not say how long they are, so only Deep Video checks their end.

## Keyboard

`Ctrl+K` lists every command. `Ctrl+Enter` starts an audit and `Ctrl+.` stops it, `Ctrl+B` shows the options, `Ctrl+F` searches the files, `F5` reads the backup folder again. In the results, the arrow keys go from file to file and `Enter` opens the viewer. On the line between two panes, the left and right arrow keys move it and `Home` puts it back. Files, folders, log lines and past audits have a right-click menu.

## Results

- **Healthy:** the checks of the chosen tier all ran and found nothing wrong. They judge a file on its own, so they cannot notice one that is missing or was replaced by another good file.
- **Warning** and **Error:** something looks off, or is damaged.
- **Not fully checked:** a folder could not be opened, or a decoder is missing, hung, crashed or does not know the format, or the end of a video could not be found. Resuming a stopped run tries these again.

JPEGs are decoded strictly, so damage in the middle of a picture is found. WebP, TIFF, GIF and BMP hold no checksums, so a damaged picture can still decode; their result says so. A single changed bit in a JPEG can also go unnoticed.

A video tool that makes no progress for 3 minutes is stopped, and an audit stops if its results cannot be saved.

When an audit finishes, a summary shows what was found by kind and by folder, and each row opens the files behind it. The log can be filtered to errors, warnings or files not fully checked. The viewer steps through the listed pictures and video frames with the arrow keys, zooms with the wheel, and says so when a file is too damaged to show.

## Build & Run

```powershell
# 1. Build Svelte frontend
cd frontend
pnpm install
pnpm build

# 2. Build native Tauri v2 desktop binary
cd ..\src-tauri
cargo build --release --features tauri/custom-protocol
# Runs: src-tauri\target\release\trust-issues.exe
```
