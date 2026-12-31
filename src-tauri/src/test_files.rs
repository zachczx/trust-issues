//! Files for the tests, made as they are needed.

use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageFormat, RgbImage};
use std::io::Cursor;
use std::path::{Path, PathBuf};

/// A folder of its own for one test, removed at the end.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> Self {
        let path = std::env::temp_dir().join(format!("trust-issues-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A picture with enough detail that its data fills most of the file.
fn noise() -> RgbImage {
    let mut seed = 1u32;
    RgbImage::from_fn(400, 300, |x, y| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let grain = (seed >> 26) as u8;
        image::Rgb([(x / 3) as u8 + grain, (y / 2) as u8 + grain, 90 + grain])
    })
}

pub fn noisy_jpeg() -> Vec<u8> {
    let picture = noise();
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, 90)
        .encode(&picture, 400, 300, ExtendedColorType::Rgb8)
        .unwrap();
    out
}

pub fn noisy(format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    noise().write_to(&mut out, format).unwrap();
    out.into_inner()
}

/// Blanks a tenth of the file from its middle, as a bad copy can.
pub fn blank_middle(mut data: Vec<u8>) -> Vec<u8> {
    let middle = data.len() / 2;
    let len = data.len() / 10;
    data[middle..middle + len].fill(0);
    data
}
