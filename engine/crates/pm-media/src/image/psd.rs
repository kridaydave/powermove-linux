//! PSD (Photoshop document) stills.
//!
//! The Linux backend has no ImageIO, so a flattened Photoshop document is
//! decoded here: raw (uncompressed) and PackBits rows, RGB or grayscale, at
//! 8, 16 or 32 bits per component (32-bit documents hold floats).

use super::{ImageBackend, ImageFormat, StillImage, raster};
use crate::error::{MediaError, Result};
use crate::pool::FramePool;
use image::{DynamicImage, ImageBuffer};
use std::path::Path;

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(n).ok_or_else(corrupt)?;
        let slice = self.bytes.get(self.at..end).ok_or_else(corrupt)?;
        self.at = end;
        Ok(slice)
    }

    fn u16(&mut self) -> Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn skip(&mut self, n: usize) -> Result<()> {
        self.take(n).map(|_| ())
    }

    fn skip_block(&mut self) -> Result<()> {
        let len = self.u32()? as usize;
        self.skip(len)
    }
}

fn corrupt() -> MediaError {
    MediaError::Image("truncated Photoshop document".into())
}

fn unsupported(what: &str) -> MediaError {
    MediaError::Image(format!("unsupported Photoshop document: {what}"))
}

/// PackBits (macintosh RLE) to exactly `expected` bytes.
fn packbits(packed: &[u8], expected: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(expected);
    let mut at = 0;
    while out.len() < expected {
        let control = *packed.get(at).ok_or_else(corrupt)? as i8;
        at += 1;
        match control {
            0..=127 => {
                let count = control as usize + 1;
                let end = at.checked_add(count).ok_or_else(corrupt)?;
                out.extend_from_slice(packed.get(at..end).ok_or_else(corrupt)?);
                at = end;
            }
            -127..=-1 => {
                let value = *packed.get(at).ok_or_else(corrupt)?;
                at += 1;
                out.extend(std::iter::repeat_n(value, 1 - control as usize));
            }
            _ => {}
        }
    }
    out.truncate(expected);
    Ok(out)
}

fn row(cursor: &mut Cursor, width: usize, depth: u16, compression: u16) -> Result<Vec<u8>> {
    let expected = width * depth as usize / 8;
    match compression {
        0 => Ok(cursor.take(expected)?.to_vec()),
        1 => {
            let len = cursor.u16()? as usize;
            packbits(cursor.take(len)?, expected)
        }
        other => Err(unsupported(&format!("compression {other}"))),
    }
}

fn decode(bytes: &[u8]) -> Result<DynamicImage> {
    let mut cursor = Cursor { bytes, at: 0 };
    if cursor.take(4)? != b"8BPS" {
        return Err(unsupported("signature"));
    }
    let version = cursor.u16()?;
    if !(1..=2).contains(&version) {
        return Err(unsupported("version"));
    }
    cursor.skip(6)?;
    let channels = cursor.u16()? as usize;
    let height = cursor.u32()? as usize;
    let width = cursor.u32()? as usize;
    let depth = cursor.u16()?;
    let mode = cursor.u16()?;
    if width == 0 || height == 0 || !matches!(depth, 8 | 16 | 32) {
        return Err(unsupported("dimensions or depth"));
    }
    let gray = match mode {
        1 => true,
        3 => false,
        _ => return Err(unsupported("color mode")),
    };
    let planes = if gray { 1 } else { 3 };
    if channels < planes || channels > 56 {
        return Err(unsupported("channels"));
    }
    cursor.skip_block()?; // colour mode data
    cursor.skip_block()?; // image resources
    cursor.skip_block()?; // layer and mask info
    let compression = cursor.u16()?;
    if compression > 1 {
        return Err(unsupported(&format!("compression {compression}")));
    }
    let mut channel_data: Vec<Vec<Vec<u8>>> = Vec::with_capacity(channels);
    for channel in 0..channels {
        let mut scanlines = Vec::with_capacity(height);
        for _ in 0..height {
            let _ = channel;
            scanlines.push(row(&mut cursor, width, depth, compression)?);
        }
        channel_data.push(scanlines);
    }
    match depth {
        8 => {
            let mut pixels = Vec::with_capacity(width * height * 4);
            for y in 0..height {
                for x in 0..width {
                    let get = |plane: usize| {
                        channel_data[if gray { 0 } else { plane }][y][x]
                    };
                    let alpha = if channels > planes {
                        channel_data[planes][y][x]
                    } else {
                        255
                    };
                    pixels.extend_from_slice(&[get(0), get(1), get(2), alpha]);
                }
            }
            let buffer: ImageBuffer<image::Rgba<u8>, _> =
                ImageBuffer::from_raw(width as u32, height as u32, pixels).ok_or_else(corrupt)?;
            Ok(DynamicImage::ImageRgba8(buffer))
        }
        16 => {
            let mut pixels: Vec<u16> = Vec::with_capacity(width * height * 4);
            for y in 0..height {
                for x in 0..width {
                    let get = |plane: usize| {
                        let data = &channel_data[if gray { 0 } else { plane }][y];
                        let at = x * 2;
                        u16::from_be_bytes([data[at], data[at + 1]])
                    };
                    let alpha = if channels > planes {
                        let data = &channel_data[planes][y];
                        let at = x * 2;
                        u16::from_be_bytes([data[at], data[at + 1]])
                    } else {
                        u16::MAX
                    };
                    pixels.extend_from_slice(&[get(0), get(1), get(2), alpha]);
                }
            }
            let buffer: ImageBuffer<image::Rgba<u16>, _> =
                ImageBuffer::from_raw(width as u32, height as u32, pixels).ok_or_else(corrupt)?;
            Ok(DynamicImage::ImageRgba16(buffer))
        }
        32 => {
            let mut pixels: Vec<f32> = Vec::with_capacity(width * height * 4);
            for y in 0..height {
                for x in 0..width {
                    let get = |plane: usize| {
                        let data = &channel_data[if gray { 0 } else { plane }][y];
                        let at = x * 4;
                        f32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
                    };
                    let alpha = if channels > planes {
                        let data = &channel_data[planes][y];
                        let at = x * 4;
                        f32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
                    } else {
                        1.0
                    };
                    pixels.extend_from_slice(&[get(0), get(1), get(2), alpha]);
                }
            }
            let buffer: ImageBuffer<image::Rgba<f32>, _> =
                ImageBuffer::from_raw(width as u32, height as u32, pixels).ok_or_else(corrupt)?;
            Ok(DynamicImage::ImageRgba32F(buffer))
        }
        _ => unreachable!(),
    }
}

pub fn read(path: &Path, pool: &FramePool) -> Result<StillImage> {
    let bytes = std::fs::read(path)?;
    let decoded = decode(&bytes)?;
    raster::finish(
        path,
        decoded,
        pool,
        ImageFormat::Psd,
        None,
        None,
        1,
        ImageBackend::ImageCrate,
        false,
    )
}
