//! TGA (Truevision) stills.
//!
//! ImageIO reads these on macOS; Linux decodes the stored truecolor and
//! grayscale forms itself, raw or run-length encoded.

use super::{ImageBackend, ImageFormat, StillImage, raster};
use crate::error::{MediaError, Result};
use crate::pool::FramePool;
use image::{DynamicImage, ImageBuffer};
use std::path::Path;

fn corrupt() -> MediaError {
    MediaError::Image("truncated TGA".into())
}

fn unsupported(what: &str) -> MediaError {
    MediaError::Image(format!("unsupported TGA: {what}"))
}

fn read_pixels(bytes: &[u8], at: &mut usize, count: usize, bpp: usize) -> Result<Vec<u8>> {
    let end = at.checked_add(count * (bpp / 8)).ok_or_else(corrupt)?;
    let slice = bytes.get(*at..end).ok_or_else(corrupt)?;
    *at = end;
    Ok(slice.to_vec())
}

fn rgba(pixel: &[u8], bpp: usize, gray: bool) -> [u8; 4] {
    match (gray, bpp) {
        (true, 8) => [pixel[0], pixel[0], pixel[0], 255],
        (true, 16) => [pixel[0], pixel[0], pixel[0], pixel[1]],
        (false, 24) => [pixel[2], pixel[1], pixel[0], 255],
        (false, 32) => [pixel[2], pixel[1], pixel[0], pixel[3]],
        _ => [0, 0, 0, 255],
    }
}

fn decode(bytes: &[u8]) -> Result<DynamicImage> {
    if bytes.len() < 18 {
        return Err(corrupt());
    }
    let kind = bytes[2];
    let (rle, gray) = match kind {
        2 => (false, false),
        3 => (false, true),
        10 => (true, false),
        11 => (true, true),
        other => return Err(unsupported(&format!("image type {other}"))),
    };
    let width = u16::from_le_bytes([bytes[12], bytes[13]]) as usize;
    let height = u16::from_le_bytes([bytes[14], bytes[15]]) as usize;
    let bpp = bytes[16] as usize;
    let descriptor = bytes[17];
    let expected = if gray { 8 } else { 24 };
    if width == 0
        || height == 0
        || bpp < expected
        || !matches!(bpp, 8 | 16 | 24 | 32)
    {
        return Err(unsupported("dimensions or depth"));
    }
    let mut at = 18 + bytes[0] as usize;
    let mut pixels = Vec::with_capacity(width * height * 4);
    if rle {
        let mut left = width * height;
        while left > 0 {
            let control = *bytes.get(at).ok_or_else(corrupt)?;
            at += 1;
            let count = usize::from(control & 0x7f) + 1;
            if count > left {
                return Err(corrupt());
            }
            if control & 0x80 != 0 {
                let raw = read_pixels(bytes, &mut at, 1, bpp)?;
                let px = rgba(&raw, bpp, gray);
                for _ in 0..count {
                    pixels.extend_from_slice(&px);
                }
            } else {
                let raw = read_pixels(bytes, &mut at, count, bpp)?;
                for px in raw.chunks_exact(bpp / 8) {
                    pixels.extend_from_slice(&rgba(px, bpp, gray));
                }
            }
            left -= count;
        }
    } else {
        let raw = read_pixels(bytes, &mut at, width * height, bpp)?;
        for px in raw.chunks_exact(bpp / 8) {
            pixels.extend_from_slice(&rgba(px, bpp, gray));
        }
    }
    if descriptor & 0x20 == 0 {
        let stride = width * 4;
        for y in 0..height / 2 {
            let (a, b) = (y * stride, (height - 1 - y) * stride);
            for x in 0..stride {
                pixels.swap(a + x, b + x);
            }
        }
    }
    let buffer: ImageBuffer<image::Rgba<u8>, _> =
        ImageBuffer::from_raw(width as u32, height as u32, pixels).ok_or_else(corrupt)?;
    Ok(DynamicImage::ImageRgba8(buffer))
}

pub fn read(path: &Path, pool: &FramePool) -> Result<StillImage> {
    let bytes = std::fs::read(path)?;
    let decoded = decode(&bytes)?;
    raster::finish(
        path,
        decoded,
        pool,
        ImageFormat::Tga,
        None,
        None,
        1,
        ImageBackend::ImageCrate,
        false,
    )
}
