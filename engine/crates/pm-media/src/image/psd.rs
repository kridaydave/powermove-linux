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

const MAX_DECODED_BYTES: usize = 1 << 30;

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

    fn u64(&mut self) -> Result<u64> {
        let b = self.take(8)?;
        Ok(u64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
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

fn allocated<T>(capacity: usize, bytes: usize) -> Result<Vec<T>> {
    let mut out = Vec::new();
    out.try_reserve(capacity)
        .map_err(|_| MediaError::OutOfMemory(bytes))?;
    Ok(out)
}

fn copied(slice: &[u8]) -> Result<Vec<u8>> {
    let mut out = allocated(slice.len(), slice.len())?;
    out.extend_from_slice(slice);
    Ok(out)
}

fn usize_len(n: u64) -> Result<usize> {
    usize::try_from(n).map_err(|_| corrupt())
}

/// PackBits (macintosh RLE) to exactly `expected` bytes.
fn packbits(packed: &[u8], expected: usize) -> Result<Vec<u8>> {
    let mut out = allocated(expected, expected)?;
    let mut at = 0;
    while out.len() < expected {
        let control = *packed.get(at).ok_or_else(corrupt)? as i8;
        at += 1;
        match control {
            0..=127 => {
                let count = control as usize + 1;
                if count > expected - out.len() {
                    return Err(corrupt());
                }
                let end = at.checked_add(count).ok_or_else(corrupt)?;
                out.extend_from_slice(packed.get(at..end).ok_or_else(corrupt)?);
                at = end;
            }
            -127..=-1 => {
                let value = *packed.get(at).ok_or_else(corrupt)?;
                at += 1;
                let count = (1 - i16::from(control)) as usize;
                if count > expected - out.len() {
                    return Err(corrupt());
                }
                out.extend(std::iter::repeat_n(value, count));
            }
            _ => {}
        }
    }
    out.truncate(expected);
    Ok(out)
}

/// The image-resource block, of which resource 1039 is the ICC profile.
fn image_resources(cursor: &mut Cursor) -> Result<Option<Vec<u8>>> {
    let len = cursor.u32()? as usize;
    let block = cursor.take(len)?;
    let mut c = Cursor {
        bytes: block,
        at: 0,
    };
    let mut profile = None;
    while c.at < block.len() {
        if c.take(4)? != b"8BIM" {
            return Err(corrupt());
        }
        let id = c.u16()?;
        let name_len = c.take(1)?[0] as usize;
        c.skip(name_len)?;
        if !(name_len + 1).is_multiple_of(2) {
            c.skip(1)?;
        }
        let data_len = c.u32()? as usize;
        let data = c.take(data_len)?;
        if id == 1039 {
            profile = Some(copied(data)?);
        }
        if !data_len.is_multiple_of(2) {
            c.skip(1)?;
        }
    }
    Ok(profile)
}

/// Whether the merged image's first extra channel is transparency. Photoshop
/// marks that with a negative layer count, or with a Saving Merged
/// Transparency block (`Mtrn`, `Mt16` or `Mt32`); otherwise extra channels
/// are saved selections or masks and the composite is opaque.
fn merged_transparency(cursor: &mut Cursor, version: u16) -> Result<bool> {
    let len = if version == 2 {
        usize_len(cursor.u64()?)?
    } else {
        cursor.u32()? as usize
    };
    let section = cursor.take(len)?;
    if section.is_empty() {
        return Ok(false);
    }
    let mut c = Cursor {
        bytes: section,
        at: 0,
    };
    let layer_len = if version == 2 {
        usize_len(c.u64()?)?
    } else {
        c.u32()? as usize
    };
    let layer_info = c.take(layer_len)?;
    let mut merged = layer_info
        .get(..2)
        .is_some_and(|n| i16::from_be_bytes([n[0], n[1]]) < 0);
    // The global mask length field is absent when tagged blocks follow the
    // layer info directly.
    if section.len() - c.at >= 4 && !matches!(&section[c.at..c.at + 4], b"8BIM" | b"8B64") {
        let mask_len = c.u32()? as usize;
        c.skip(mask_len)?;
    }
    const WIDE_KEYS: &[&[u8; 4]] = &[
        b"LMsk", b"Lr16", b"Lr32", b"Layr", b"Mt16", b"Mt32", b"Mtrn", b"Alph", b"FMsk", b"lnk2",
        b"lnk3", b"lnkE", b"FEid", b"FXid", b"PxSD", b"cinf", b"pths",
    ];
    while c.at < section.len() {
        if section.len() - c.at < 12 {
            return Err(corrupt());
        }
        if !matches!(c.take(4)?, b"8BIM" | b"8B64") {
            return Err(corrupt());
        }
        let key = c.take(4)?;
        let wide = version == 2 && WIDE_KEYS.iter().any(|k| key == &k[..]);
        let data_len = if wide {
            usize_len(c.u64()?)?
        } else {
            c.u32()? as usize
        };
        let data = c.take(data_len)?;
        if matches!(key, b"Mtrn" | b"Mt16" | b"Mt32")
            || (matches!(key, b"Layr" | b"Lr16" | b"Lr32")
                && data
                    .get(..2)
                    .is_some_and(|n| i16::from_be_bytes([n[0], n[1]]) < 0))
        {
            merged = true;
        }
        c.skip((4 - data_len % 4) % 4)?;
    }
    Ok(merged)
}

// The plane loops below read the same (x, y) out of several channel planes
// and into an RGBA buffer in one pass; iterating one plane's row would only
// move the other planes' indexing into the body.
#[allow(clippy::needless_range_loop)]
fn decode(bytes: &[u8]) -> Result<(DynamicImage, Option<Vec<u8>>)> {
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
    let sample_bytes = usize::from(depth / 8);
    let plane_bytes = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(sample_bytes))
        .ok_or_else(|| MediaError::invalid("Photoshop dimensions"))?;
    let decoded_bytes = plane_bytes
        .checked_mul(channels)
        .ok_or_else(|| MediaError::invalid("Photoshop channel data size"))?;
    let rgba_bytes = plane_bytes
        .checked_mul(4)
        .ok_or_else(|| MediaError::invalid("Photoshop pixel size"))?;
    if decoded_bytes > MAX_DECODED_BYTES || rgba_bytes > MAX_DECODED_BYTES {
        return Err(MediaError::invalid("Photoshop dimensions"));
    }
    cursor.skip_block()?; // colour mode data
    let profile = image_resources(&mut cursor)?;
    let merged = merged_transparency(&mut cursor, version)?;
    let compression = cursor.u16()?;
    if compression > 1 {
        return Err(unsupported(&format!("compression {compression}")));
    }
    let row_bytes = width
        .checked_mul(sample_bytes)
        .ok_or_else(|| MediaError::invalid("Photoshop row size"))?;
    let rows = height
        .checked_mul(channels)
        .ok_or_else(|| MediaError::invalid("Photoshop row count"))?;
    let lengths = if compression == 1 {
        let mut lengths = allocated(rows, rows.checked_mul(4).unwrap_or(rows))?;
        for _ in 0..rows {
            lengths.push(if version == 2 {
                cursor.u32()? as usize
            } else {
                cursor.u16()? as usize
            });
        }
        lengths
    } else {
        Vec::new()
    };
    let mut channel_data: Vec<Vec<Vec<u8>>> = allocated(
        channels,
        channels
            .checked_mul(std::mem::size_of::<Vec<Vec<u8>>>())
            .unwrap_or(channels),
    )?;
    for channel in 0..channels {
        let mut scanlines = allocated(
            height,
            height
                .checked_mul(std::mem::size_of::<Vec<u8>>())
                .unwrap_or(height),
        )?;
        for y in 0..height {
            let row = if compression == 0 {
                copied(cursor.take(row_bytes)?)?
            } else {
                let len = lengths[channel * height + y];
                packbits(cursor.take(len)?, row_bytes)?
            };
            scanlines.push(row);
        }
        channel_data.push(scanlines);
    }
    let alpha = channels > planes && merged;
    let image = match depth {
        8 => {
            let mut pixels = allocated(width * height * 4, rgba_bytes)?;
            for y in 0..height {
                for x in 0..width {
                    let get = |plane: usize| channel_data[if gray { 0 } else { plane }][y][x];
                    let alpha = if alpha {
                        channel_data[planes][y][x]
                    } else {
                        255
                    };
                    pixels.extend_from_slice(&[get(0), get(1), get(2), alpha]);
                }
            }
            let buffer: ImageBuffer<image::Rgba<u8>, _> =
                ImageBuffer::from_raw(width as u32, height as u32, pixels).ok_or_else(corrupt)?;
            DynamicImage::ImageRgba8(buffer)
        }
        16 => {
            let mut pixels: Vec<u16> = allocated(width * height * 4, rgba_bytes)?;
            for y in 0..height {
                for x in 0..width {
                    let get = |plane: usize| {
                        let data = &channel_data[if gray { 0 } else { plane }][y];
                        let at = x * 2;
                        u16::from_be_bytes([data[at], data[at + 1]])
                    };
                    let alpha = if alpha {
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
            DynamicImage::ImageRgba16(buffer)
        }
        32 => {
            let mut pixels: Vec<f32> = allocated(width * height * 4, rgba_bytes)?;
            for y in 0..height {
                for x in 0..width {
                    let get = |plane: usize| {
                        let data = &channel_data[if gray { 0 } else { plane }][y];
                        let at = x * 4;
                        f32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
                    };
                    let alpha = if alpha {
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
            DynamicImage::ImageRgba32F(buffer)
        }
        _ => unreachable!(),
    };
    Ok((image, profile))
}

pub fn read(path: &Path, pool: &FramePool) -> Result<StillImage> {
    let bytes = std::fs::read(path)?;
    let (decoded, profile) = decode(&bytes)?;
    raster::finish(
        path,
        decoded,
        pool,
        ImageFormat::Psd,
        None,
        profile,
        1,
        ImageBackend::ImageCrate,
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // One field per PSD header field the fixtures vary.
    #[allow(clippy::too_many_arguments)]
    fn document(
        version: u16,
        channels: u16,
        width: u32,
        height: u32,
        depth: u16,
        mode: u16,
        resources: &[u8],
        layers: &[u8],
        compression: u16,
        payload: &[u8],
    ) -> Vec<u8> {
        let mut out = b"8BPS".to_vec();
        out.extend_from_slice(&version.to_be_bytes());
        out.extend_from_slice(&[0; 6]);
        out.extend_from_slice(&channels.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&depth.to_be_bytes());
        out.extend_from_slice(&mode.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&(resources.len() as u32).to_be_bytes());
        out.extend_from_slice(resources);
        if version == 2 {
            out.extend_from_slice(&(layers.len() as u64).to_be_bytes());
        } else {
            out.extend_from_slice(&(layers.len() as u32).to_be_bytes());
        }
        out.extend_from_slice(layers);
        out.extend_from_slice(&compression.to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn rgba8(img: &DynamicImage) -> Vec<u8> {
        img.to_rgba8().into_raw()
    }

    #[test]
    fn packbits_control_minus_one_repeats_twice() {
        assert_eq!(packbits(&[255, 7], 2).unwrap(), [7, 7]);
    }

    #[test]
    fn rle_row_length_table_is_read_before_payloads() {
        let payload = [
            0, 2, 0, 2, // two row lengths
            0, 10, // first row: one literal byte, 10
            0, 20, // second row: one literal byte, 20
        ];
        let bytes = document(1, 1, 1, 2, 8, 1, &[], &[], 1, &payload);
        let (img, _) = decode(&bytes).unwrap();
        assert_eq!(rgba8(&img), [10, 10, 10, 255, 20, 20, 20, 255]);
    }

    #[test]
    fn psb_uses_an_eight_byte_empty_layer_section_length() {
        let payload = [9, 8, 7];
        let bytes = document(2, 3, 1, 1, 8, 3, &[], &[], 0, &payload);
        let (img, _) = decode(&bytes).unwrap();
        assert_eq!(rgba8(&img), [9, 8, 7, 255]);
    }

    #[test]
    fn saved_selection_channel_does_not_become_transparency() {
        let payload = [9, 8, 7, 0];
        let bytes = document(1, 4, 1, 1, 8, 3, &[], &[], 0, &payload);
        let (img, _) = decode(&bytes).unwrap();
        assert_eq!(rgba8(&img), [9, 8, 7, 255]);
    }

    #[test]
    fn psb_cinf_and_pths_blocks_use_eight_byte_lengths() {
        let mut layers = 0u64.to_be_bytes().to_vec();
        layers.extend_from_slice(&0u32.to_be_bytes());
        for key in [b"cinf", b"pths"] {
            layers.extend_from_slice(b"8B64");
            layers.extend_from_slice(key);
            layers.extend_from_slice(&1u64.to_be_bytes());
            layers.extend_from_slice(&[0, 0, 0, 0]);
        }
        let bytes = document(2, 3, 1, 1, 8, 3, &[], &layers, 0, &[9, 8, 7]);
        let (img, _) = decode(&bytes).unwrap();
        assert_eq!(rgba8(&img), [9, 8, 7, 255]);
    }

    #[test]
    fn icc_resource_1039_is_returned() {
        let icc = b"tiny-icc";
        let mut resources = b"8BIM".to_vec();
        resources.extend_from_slice(&1039u16.to_be_bytes());
        resources.extend_from_slice(&[0, 0]);
        resources.extend_from_slice(&(icc.len() as u32).to_be_bytes());
        resources.extend_from_slice(icc);
        let bytes = document(1, 3, 1, 1, 8, 3, &resources, &[], 0, &[9, 8, 7]);
        let (_, profile) = decode(&bytes).unwrap();
        assert_eq!(profile.as_deref(), Some(&icc[..]));
    }
}
