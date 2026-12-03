//! PNG, JPEG, TIFF, BMP, ICO, GIF, and WebP through the `image` crate, at
//! their stored depth: 8-bit formats to RGBA8, 16-bit to RGBA16, float TIFF
//! to RGBA32F. No color management; the ICC profile is classified.

use super::{ImageBackend, ImageColor, ImageFormat, Rgba, StillImage, orient, pool_rgba};
use crate::error::{MediaError, Result};
use crate::pool::FramePool;
use image::{DynamicImage, ImageDecoder, metadata::Orientation};
use pm_protocol::color::{AlphaMode, Transfer};
use std::path::Path;

fn exif_number(o: Orientation) -> u8 {
    match o {
        Orientation::NoTransforms => 1,
        Orientation::FlipHorizontal => 2,
        Orientation::Rotate180 => 3,
        Orientation::FlipVertical => 4,
        Orientation::Rotate90FlipH => 5,
        Orientation::Rotate90 => 6,
        Orientation::Rotate270FlipH => 7,
        Orientation::Rotate270 => 8,
    }
}

/// The first image's `PhotometricInterpretation` (tag 262) of a classic or
/// Big TIFF, None when the file has no such tag or is not a TIFF.
pub(crate) fn tiff_photometric(path: &Path) -> Result<Option<u16>> {
    tiff_short(path, 262)
}

pub(crate) fn tiff_short(path: &Path, tag: u16) -> Result<Option<u16>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let mut head = [0u8; 16];
    if f.read(&mut head)? < 8 {
        return Ok(None);
    }
    let le = match &head[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return Ok(None),
    };
    let u16_at = |b: &[u8]| {
        let b = [b[0], b[1]];
        if le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        }
    };
    let u32_at = |b: &[u8]| {
        let b = [b[0], b[1], b[2], b[3]];
        if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        }
    };
    let u64_at = |b: &[u8]| {
        let b: [u8; 8] = b[..8].try_into().unwrap();
        if le {
            u64::from_le_bytes(b)
        } else {
            u64::from_be_bytes(b)
        }
    };
    // (IFD offset, entry-count size, entry size)
    let (ifd, count_size, entry_size) = match u16_at(&head[2..]) {
        42 => (u64::from(u32_at(&head[4..])), 2, 12),
        43 => (u64_at(&head[8..]), 8, 20),
        _ => return Ok(None),
    };
    f.seek(SeekFrom::Start(ifd))?;
    let mut count = [0u8; 8];
    f.read_exact(&mut count[..count_size])?;
    let n = if count_size == 2 {
        u64::from(u16_at(&count))
    } else {
        u64_at(&count)
    };
    // Tags are sorted, and 262 comes early; a bounded read covers it.
    let mut entries = vec![0u8; n.min(64) as usize * entry_size];
    f.read_exact(&mut entries)?;
    Ok(entries
        .chunks_exact(entry_size)
        .find(|e| u16_at(e) == tag)
        .map(|e| u16_at(&e[if entry_size == 12 { 8 } else { 12 }..])))
}

pub fn read(path: &Path, pool: &FramePool, format: ImageFormat) -> Result<StillImage> {
    read_scaled(path, pool, format, None)
}

pub(super) fn read_scaled(
    path: &Path,
    pool: &FramePool,
    format: ImageFormat,
    max_edge: Option<u32>,
) -> Result<StillImage> {
    let err = |e: image::ImageError| MediaError::Image(e.to_string());
    let reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let mut decoder = reader.into_decoder().map_err(err)?;
    let profile = decoder.icc_profile().map_err(err)?;
    let profile = if format == ImageFormat::Tiff && profile.is_none() {
        tiff_icc(path)?
    } else {
        profile
    };
    // Blink's WebP decoder reads no EXIF: a WebP is shown as stored, in
    // the box today's import measured. Other formats apply it as Blink does.
    let orientation = if format == ImageFormat::WebP {
        1
    } else {
        decoder.orientation().map(exif_number).unwrap_or(1)
    };
    let img = DynamicImage::from_decoder(decoder).map_err(err)?;
    let associated = format == ImageFormat::Tiff && tiff_short(path, 338)? == Some(1);
    finish(
        path,
        img,
        pool,
        format,
        max_edge,
        profile,
        orientation,
        ImageBackend::ImageCrate,
        associated,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finish(
    path: &Path,
    mut img: DynamicImage,
    pool: &FramePool,
    format: ImageFormat,
    max_edge: Option<u32>,
    profile: Option<Vec<u8>>,
    orientation: u8,
    backend: ImageBackend,
    associated: bool,
) -> Result<StillImage> {
    let color_type = img.color();
    if let Some(edge) = max_edge
        && img.width().max(img.height()) > edge
    {
        img = img.resize(edge, edge, image::imageops::FilterType::Triangle);
    }
    let (w, h) = (img.width() as usize, img.height() as usize);
    let label = format!("{format:?} {color_type:?}").to_lowercase();
    let (frame, bits, float) = match &img {
        DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_) => {
            let px = img.to_rgba32f().into_raw();
            let (px, ow, oh) = orient(&px, w, h, 4, orientation);
            (
                pool_rgba(pool, ow, oh, Rgba::F32(&px), false, 32, label)?,
                32,
                true,
            )
        }
        DynamicImage::ImageLuma16(_)
        | DynamicImage::ImageLumaA16(_)
        | DynamicImage::ImageRgb16(_)
        | DynamicImage::ImageRgba16(_) => {
            let px = img.to_rgba16().into_raw();
            let (px, ow, oh) = orient(&px, w, h, 4, orientation);
            (
                pool_rgba(pool, ow, oh, Rgba::U16(&px), false, 16, label)?,
                16,
                false,
            )
        }
        _ => {
            let px = img.to_rgba8().into_raw();
            let (px, ow, oh) = orient(&px, w, h, 4, orientation);
            (
                pool_rgba(pool, ow, oh, Rgba::U8(&px), false, 8, label)?,
                8,
                false,
            )
        }
    };
    let color = ImageColor::plain(
        // Float TIFF is scene-linear by convention; 8 and 16-bit stills are
        // display-encoded.
        if float {
            Transfer::Linear
        } else {
            Transfer::DisplayE
        },
        if color_type.has_alpha() && associated {
            AlphaMode::Premultiplied
        } else if color_type.has_alpha() {
            AlphaMode::Straight
        } else {
            AlphaMode::Opaque
        },
    )
    .with_icc(profile);
    let color = match format {
        ImageFormat::Png => match super::png_color::PngChunks::read(path)? {
            Some(chunks) => chunks.apply(color),
            None => color,
        },
        _ => color,
    };
    Ok(StillImage {
        frame,
        format,
        backend,
        bit_depth: bits,
        float,
        color,
        orientation,
        oriented: true,
    })
}

/// TIFF models the generic image adapter cannot expose at native precision.
#[cfg(target_os = "linux")]
pub(super) fn read_linux_tiff(
    path: &Path,
    pool: &FramePool,
    max_edge: Option<u32>,
) -> Result<StillImage> {
    let photo = tiff_photometric(path)?;
    let (img, backend) = if photo == Some(3) {
        use crate::ff::{Input, PacketReader, decoder::FfDecoder};

        let palette =
            tiff_palette(path)?.ok_or_else(|| MediaError::invalid("TIFF without a color table"))?;
        let input = Input::open(path)?;
        let stream = input
            .best_video()
            .ok_or_else(|| MediaError::invalid("no TIFF stream"))?;
        let index = crate::index::build(path, &input, stream)?;
        let mut decoder = FfDecoder::new(&input, stream, None, pool.clone(), 1)?;
        let packets =
            PacketReader::new(path, stream)?.read(&index, &index.decode_plan_for_frame(0))?;
        (
            decoder.tiff_palette(&packets, &palette)?,
            ImageBackend::Ffmpeg,
        )
    } else {
        (read_extended_tiff(path, photo)?, ImageBackend::ImageCrate)
    };
    let orientation = tiff_short(path, 274)?
        .filter(|n| (1..=8).contains(n))
        .unwrap_or(1) as u8;
    let associated = tiff_short(path, 338)? == Some(1);
    finish(
        path,
        img,
        pool,
        ImageFormat::Tiff,
        max_edge,
        tiff_icc(path)?,
        orientation,
        backend,
        associated,
    )
}

#[cfg(target_os = "linux")]
fn read_extended_tiff(path: &Path, photo: Option<u16>) -> Result<DynamicImage> {
    use tiff::decoder::{Decoder, DecodingResult};
    let err = |e: tiff::TiffError| MediaError::Image(e.to_string());
    let mut decoder =
        Decoder::new(std::io::BufReader::new(std::fs::File::open(path)?)).map_err(err)?;
    let (w, h) = decoder.dimensions().map_err(err)?;
    let (channels, gray) = match decoder.colortype().map_err(err)? {
        tiff::ColorType::RGB(_) => (3, false),
        tiff::ColorType::RGBA(_) => (4, false),
        tiff::ColorType::Gray(_) => (1, true),
        tiff::ColorType::Multiband { num_samples: 2, .. } if matches!(photo, Some(0 | 1)) => {
            (2, true)
        }
        _ => return Err(MediaError::unsupported("TIFF color model")),
    };
    let pixels = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| MediaError::invalid("TIFF dimensions overflow"))?;
    let count = pixels
        .checked_mul(channels)
        .ok_or_else(|| MediaError::invalid("TIFF sample count overflow"))?;
    let mut samples = DecodingResult::U8(Vec::new());
    let layout = decoder.read_image_to_buffer(&mut samples).map_err(err)?;
    if !matches!(layout.planes, 1) && layout.planes != channels {
        return Err(MediaError::unsupported("TIFF sample layout"));
    }
    let into_rgba = |len| {
        if len != count {
            return Err(MediaError::decode("incomplete TIFF planes"));
        }
        Ok((0..pixels).map(|i| {
            let index = |ch| {
                if layout.planes == 1 {
                    i * channels + ch
                } else {
                    ch * pixels + i
                }
            };
            [
                Some(index(0)),
                Some(index(if gray { 0 } else { 1 })),
                Some(index(if gray { 0 } else { 2 })),
                (channels == 2 || channels == 4).then(|| index(channels - 1)),
            ]
        }))
    };
    let invalid_size = || MediaError::invalid("TIFF dimensions do not match its samples");
    match samples {
        DecodingResult::F16(values) => {
            let rgba = into_rgba(values.len())?
                .flat_map(|indices| indices.map(|i| i.map_or(1.0, |i| values[i].to_f32())))
                .collect();
            image::ImageBuffer::from_raw(w, h, rgba)
                .map(DynamicImage::ImageRgba32F)
                .ok_or_else(invalid_size)
        }
        DecodingResult::F32(values) => {
            let rgba = into_rgba(values.len())?
                .flat_map(|indices| indices.map(|i| i.map_or(1.0, |i| values[i])))
                .collect();
            image::ImageBuffer::from_raw(w, h, rgba)
                .map(DynamicImage::ImageRgba32F)
                .ok_or_else(invalid_size)
        }
        DecodingResult::U16(values) => {
            let rgba = into_rgba(values.len())?
                .flat_map(|indices| indices.map(|i| i.map_or(u16::MAX, |i| values[i])))
                .collect();
            image::ImageBuffer::from_raw(w, h, rgba)
                .map(DynamicImage::ImageRgba16)
                .ok_or_else(invalid_size)
        }
        DecodingResult::U8(values) => {
            let rgba = into_rgba(values.len())?
                .flat_map(|indices| indices.map(|i| i.map_or(u8::MAX, |i| values[i])))
                .collect();
            image::ImageBuffer::from_raw(w, h, rgba)
                .map(DynamicImage::ImageRgba8)
                .ok_or_else(invalid_size)
        }
        _ => Err(MediaError::unsupported("TIFF sample format")),
    }
}

/// ICC's TIFF tag is UNDEFINED, which some versions of the TIFF decoder's
/// `get_tag_u8_vec` reject. Read that bounded first-IFD payload directly so
/// native-depth/level-2 color management retains the original profile.
pub(crate) fn tiff_icc(path: &Path) -> Result<Option<Vec<u8>>> {
    Ok(tiff_field(path, 34675, &[1, 7], 1)?.map(|(bytes, _)| bytes))
}

/// Original 16-bit RGB palette entries, without ImageIO's 8-bit rounding.
pub(crate) fn tiff_palette(path: &Path) -> Result<Option<Vec<[u16; 3]>>> {
    let Some((bytes, le)) = tiff_field(path, 320, &[3], 2)? else {
        return Ok(None);
    };
    if bytes.is_empty() || !bytes.len().is_multiple_of(6) {
        return Err(MediaError::invalid("TIFF RGB color table length"));
    }
    let values: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|b| {
            let b = [b[0], b[1]];
            if le {
                u16::from_le_bytes(b)
            } else {
                u16::from_be_bytes(b)
            }
        })
        .collect();
    let count = values.len() / 3;
    Ok(Some(
        (0..count)
            .map(|i| [values[i], values[i + count], values[i + count * 2]])
            .collect(),
    ))
}

fn tiff_field(
    path: &Path,
    tag: u64,
    types: &[u64],
    component_bytes: u64,
) -> Result<Option<(Vec<u8>, bool)>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let mut h = [0u8; 16];
    f.read_exact(&mut h)?;
    let le = &h[..2] == b"II";
    let n = |b: &[u8]| -> u64 {
        if le {
            b.iter().rev().fold(0, |v, b| (v << 8) | u64::from(*b))
        } else {
            b.iter().fold(0, |v, b| (v << 8) | u64::from(*b))
        }
    };
    let (ifd, count_size, entry_size, inline) = match n(&h[2..4]) {
        42 => (n(&h[4..8]), 2, 12, 4),
        43 => (n(&h[8..16]), 8, 20, 8),
        _ => return Ok(None),
    };
    f.seek(SeekFrom::Start(ifd))?;
    let mut count = [0u8; 8];
    f.read_exact(&mut count[..count_size])?;
    let count = n(&count[..count_size]);
    if count > 65536 {
        return Err(MediaError::invalid("TIFF IFD exceeds metadata limit"));
    }
    let mut entry = vec![0u8; entry_size];
    for _ in 0..count {
        f.read_exact(&mut entry)?;
        if n(&entry[..2]) != tag {
            continue;
        }
        if !types.contains(&n(&entry[2..4])) {
            return Err(MediaError::invalid(format!("TIFF tag {tag} type")));
        }
        let size = n(&entry[4..entry_size - inline])
            .checked_mul(component_bytes)
            .ok_or_else(|| MediaError::invalid("TIFF field size overflow"))?;
        if size > 1 << 20 {
            return Err(MediaError::invalid("TIFF field exceeds 1 MiB"));
        }
        let value = &entry[entry_size - inline..];
        if size <= inline as u64 {
            return Ok(Some((value[..size as usize].to_vec(), le)));
        }
        f.seek(SeekFrom::Start(n(value)))?;
        let mut bytes = vec![0; size as usize];
        f.read_exact(&mut bytes)?;
        return Ok(Some((bytes, le)));
    }
    Ok(None)
}
