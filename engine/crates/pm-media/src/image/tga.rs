//! TGA (Truevision) stills.
//!
//! ImageIO reads these on macOS; Linux decodes the stored truecolor and
//! grayscale forms itself, raw or run-length encoded.

use super::{ImageBackend, ImageFormat, StillImage, raster};
use crate::error::{MediaError, Result};
use crate::pool::FramePool;
use image::{DynamicImage, ImageBuffer};
use std::path::Path;

const MAX_RGBA_BYTES: usize = 1 << 30;

fn corrupt() -> MediaError {
    MediaError::Image("truncated TGA".into())
}

fn unsupported(what: &str) -> MediaError {
    MediaError::Image(format!("unsupported TGA: {what}"))
}

fn allocated<T>(capacity: usize, bytes: usize) -> Result<Vec<T>> {
    let mut out = Vec::new();
    out.try_reserve(capacity)
        .map_err(|_| MediaError::OutOfMemory(bytes))?;
    Ok(out)
}

fn read_pixels<'a>(bytes: &'a [u8], at: &mut usize, count: usize, bpp: usize) -> Result<&'a [u8]> {
    let len = count.checked_mul(bpp / 8).ok_or_else(corrupt)?;
    let end = at.checked_add(len).ok_or_else(corrupt)?;
    let slice = bytes.get(*at..end).ok_or_else(corrupt)?;
    *at = end;
    Ok(slice)
}

fn rgba(pixel: &[u8], bpp: usize, gray: bool, alpha: bool) -> [u8; 4] {
    match (gray, bpp) {
        (true, 8) => [pixel[0], pixel[0], pixel[0], 255],
        (true, 16) => [pixel[0], pixel[0], pixel[0], pixel[1]],
        (false, 24) => [pixel[2], pixel[1], pixel[0], 255],
        (false, 32) => [
            pixel[2],
            pixel[1],
            pixel[0],
            if alpha { pixel[3] } else { 255 },
        ],
        _ => [0, 0, 0, 255],
    }
}

/// Whether a 32-bit pixel's fourth byte is declared alpha. The extension
/// area's Attributes Type is authoritative when present; without one the
/// descriptor's attribute-bit count is the declaration.
fn declared_alpha(bytes: &[u8], descriptor: u8) -> bool {
    if bytes.len() >= 26 {
        let footer = &bytes[bytes.len() - 26..];
        if &footer[8..] == b"TRUEVISION-XFILE.\0" {
            let at = u32::from_le_bytes([footer[0], footer[1], footer[2], footer[3]]) as usize;
            if at != 0
                && let Some(extension) = at.checked_add(495).and_then(|end| bytes.get(at..end))
                && u16::from_le_bytes([extension[0], extension[1]]) == 495
            {
                return matches!(extension[494], 3..=4);
            }
        }
    }
    descriptor & 0x0f != 0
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
    let count = width
        .checked_mul(height)
        .ok_or_else(|| MediaError::invalid("TGA dimensions"))?;
    let rgba_bytes = count
        .checked_mul(4)
        .ok_or_else(|| MediaError::invalid("TGA pixel size"))?;
    if rgba_bytes > MAX_RGBA_BYTES {
        return Err(MediaError::invalid("TGA dimensions"));
    }
    let alpha = bpp == 32 && declared_alpha(bytes, descriptor);
    let mut at = 18 + bytes[0] as usize;
    let mut pixels = allocated(rgba_bytes, rgba_bytes)?;
    if rle {
        let mut left = count;
        while left > 0 {
            let control = *bytes.get(at).ok_or_else(corrupt)?;
            at += 1;
            let count = usize::from(control & 0x7f) + 1;
            if count > left {
                return Err(corrupt());
            }
            if control & 0x80 != 0 {
                let raw = read_pixels(bytes, &mut at, 1, bpp)?;
                let px = rgba(raw, bpp, gray, alpha);
                for _ in 0..count {
                    pixels.extend_from_slice(&px);
                }
            } else {
                let raw = read_pixels(bytes, &mut at, count, bpp)?;
                for px in raw.chunks_exact(bpp / 8) {
                    pixels.extend_from_slice(&rgba(px, bpp, gray, alpha));
                }
            }
            left -= count;
        }
    } else {
        let raw = read_pixels(bytes, &mut at, count, bpp)?;
        for px in raw.chunks_exact(bpp / 8) {
            pixels.extend_from_slice(&rgba(px, bpp, gray, alpha));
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
    if descriptor & 0x10 != 0 {
        let stride = width * 4;
        for row in pixels.chunks_exact_mut(stride) {
            for x in 0..width / 2 {
                for c in 0..4 {
                    row.swap(x * 4 + c, (width - 1 - x) * 4 + c);
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn tga32_without_alpha() -> Vec<u8> {
        let mut out = vec![0u8; 18];
        out[2] = 2;
        out[12..14].copy_from_slice(&1u16.to_le_bytes());
        out[14..16].copy_from_slice(&1u16.to_le_bytes());
        out[16] = 32;
        out[17] = 0x20;
        out.extend_from_slice(&[3, 2, 1, 0]);
        out
    }

    #[test]
    fn tga32_without_declared_alpha_is_opaque() {
        let img = decode(&tga32_without_alpha()).unwrap();
        assert_eq!(img.to_rgba8().into_raw(), [1, 2, 3, 255]);
    }

    #[test]
    fn right_origin_rows_are_reversed() {
        let mut out = vec![0u8; 18];
        out[2] = 2;
        out[12..14].copy_from_slice(&2u16.to_le_bytes());
        out[14..16].copy_from_slice(&1u16.to_le_bytes());
        out[16] = 24;
        out[17] = 0x30;
        // Stored right-to-left: the right green pixel first, then the left red one.
        out.extend_from_slice(&[3, 2, 1, 30, 20, 10]);
        let img = decode(&out).unwrap();
        assert_eq!(
            img.to_rgba8().into_raw(),
            [10, 20, 30, 255, 1, 2, 3, 255]
        );
    }
}
