//! The frame a stream hands over: when it was taken, where its pixels sit in the
//! buffer, and what colour those pixels are in.
//!
//! None of this needs a display or a PipeWire session to be checked, which is why
//! it lives apart from the portal and the `dlopen` layer: a chunk and a colour
//! block are numbers, and the arithmetic that turns them into a frame is the part
//! worth holding to a test. The codes are the ones `spa/param/video/color.h`
//! defines; a code this crate does not know is kept as it arrived rather than
//! flattened to "unknown", because a colour space guessed wrong is a picture
//! guessed wrong.

use std::time::Duration;

/// `SPA_CHUNK_FLAG_CORRUPTED`: the producer marked this chunk's data broken.
const CHUNK_FLAG_CORRUPTED: i32 = 1;

/// Where one plane's pixels sit inside the buffer it arrived in, mirroring
/// `spa_chunk`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chunk {
    /// Offset of the valid data within the buffer.
    pub offset: u32,
    /// Length of the valid data.
    pub size: u32,
    /// Distance between rows, in bytes.
    pub stride: i32,
    /// `spa_chunk` flags.
    pub flags: i32,
}

/// A chunk that cannot be read as a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Import {
    /// The chunk's offset and size fall outside the buffer.
    OutOfRange,
    /// The producer flagged the data as broken.
    Corrupted,
    /// The chunk has no usable row stride.
    NoStride,
}

impl std::fmt::Display for Import {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::OutOfRange => "the frame's bytes fall outside the buffer it arrived in",
            Self::Corrupted => "the producer flagged the frame's bytes as broken",
            Self::NoStride => "the frame arrived with no row stride",
        })
    }
}

/// One frame, borrowed from the buffer it arrived in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    /// Presentation time, in nanoseconds from the stream's start. `None` when the
    /// stream's clock has not started, which the producer signals with a negative
    /// reading.
    pub pts: Option<Duration>,
    /// The plane's pixels, without the buffer's padding.
    pub pixels: &'a [u8],
    /// Distance between rows, in bytes.
    pub stride: usize,
    /// Frame size in pixels.
    pub size: (i32, i32),
    /// The colour space the frame reports.
    pub colour: ColorMetadata,
}

impl<'a> Frame<'a> {
    /// Reads one plane out of `buffer`: `pts_ns` is `spa_buffer::pts`, `chunk` is
    /// the plane's `spa_chunk`, and `size` and `colour` come from the stream's
    /// `spa_video_info_raw`.
    pub fn import(
        buffer: &'a [u8],
        pts_ns: i64,
        chunk: Chunk,
        size: (i32, i32),
        colour: ColorMetadata,
    ) -> Result<Self, Import> {
        if chunk.flags & CHUNK_FLAG_CORRUPTED != 0 {
            return Err(Import::Corrupted);
        }
        let start = usize::try_from(chunk.offset).map_err(|_| Import::OutOfRange)?;
        let len = usize::try_from(chunk.size).map_err(|_| Import::OutOfRange)?;
        let end = start.checked_add(len).ok_or(Import::OutOfRange)?;
        let pixels = buffer.get(start..end).ok_or(Import::OutOfRange)?;
        let stride = usize::try_from(chunk.stride).map_err(|_| Import::NoStride)?;
        if stride == 0 {
            return Err(Import::NoStride);
        }
        Ok(Self {
            pts: pts(pts_ns),
            pixels,
            stride,
            size,
            colour,
        })
    }
}

/// `spa_buffer::pts` in nanoseconds, as a time from the stream's start. A
/// negative reading is the producer's "no time stamp yet", and stays `None`
/// rather than wrapping into a huge one.
pub fn pts(nanoseconds: i64) -> Option<Duration> {
    u64::try_from(nanoseconds).ok().map(Duration::from_nanos)
}

/// The colour space a frame reports, as `spa_video_info_raw` carries it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorMetadata {
    pub range: Range,
    pub matrix: Matrix,
    pub transfer: Transfer,
    pub primaries: Primaries,
}

impl ColorMetadata {
    /// Reads the four codes `spa_video_info_raw` carries, in its own order.
    pub fn from_spa(primaries: u32, transfer: u32, matrix: u32, range: u32) -> Self {
        Self {
            range: Range::from_spa(range),
            matrix: Matrix::from_spa(matrix),
            transfer: Transfer::from_spa(transfer),
            primaries: Primaries::from_spa(primaries),
        }
    }

    /// The BT.709 set a desktop screen recording almost always arrives in, with
    /// limited range, which is what a stream that reports nothing is treated as.
    pub const BT709: Self = Self {
        range: Range::Limited,
        matrix: Matrix::Bt709,
        transfer: Transfer::Bt709,
        primaries: Primaries::Bt709,
    };
}

/// `spa_video_color_range`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Range {
    Unspecified,
    /// `[0..255]` for 8 bit components.
    Full,
    /// `[16..235]` for 8 bit components.
    Limited,
    Unrecognized(u32),
}

impl Range {
    pub fn from_spa(code: u32) -> Self {
        match code {
            0 => Self::Unspecified,
            1 => Self::Full,
            2 => Self::Limited,
            other => Self::Unrecognized(other),
        }
    }
}

/// `spa_video_color_matrix`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Matrix {
    Unspecified,
    /// Identity: the pixels are already RGB.
    Rgb,
    Fcc,
    Bt709,
    Bt601,
    Smpte240M,
    Bt2020,
    Unrecognized(u32),
}

impl Matrix {
    pub fn from_spa(code: u32) -> Self {
        match code {
            0 => Self::Unspecified,
            1 => Self::Rgb,
            2 => Self::Fcc,
            3 => Self::Bt709,
            4 => Self::Bt601,
            5 => Self::Smpte240M,
            6 => Self::Bt2020,
            other => Self::Unrecognized(other),
        }
    }
}

/// `spa_video_transfer_function`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    Unspecified,
    Gamma10,
    Gamma18,
    Gamma20,
    Gamma22,
    Bt709,
    Smpte240M,
    Srgb,
    Gamma28,
    Log100,
    Log316,
    Bt2020_12,
    AdobeRgb,
    Bt2020_10,
    Smpte2084,
    AribStdB67,
    Bt601,
    Unrecognized(u32),
}

impl Transfer {
    pub fn from_spa(code: u32) -> Self {
        match code {
            0 => Self::Unspecified,
            1 => Self::Gamma10,
            2 => Self::Gamma18,
            3 => Self::Gamma20,
            4 => Self::Gamma22,
            5 => Self::Bt709,
            6 => Self::Smpte240M,
            7 => Self::Srgb,
            8 => Self::Gamma28,
            9 => Self::Log100,
            10 => Self::Log316,
            11 => Self::Bt2020_12,
            12 => Self::AdobeRgb,
            13 => Self::Bt2020_10,
            14 => Self::Smpte2084,
            15 => Self::AribStdB67,
            16 => Self::Bt601,
            other => Self::Unrecognized(other),
        }
    }
}

/// `spa_video_color_primaries`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primaries {
    Unspecified,
    Bt709,
    Bt470M,
    Bt470Bg,
    Smpte170M,
    Smpte240M,
    /// Generic film.
    Film,
    Bt2020,
    AdobeRgb,
    /// SMPTE ST 428, CIE 1931 XYZ.
    SmpteSt428,
    /// SMPTE RP 431, DCI P3.
    SmpteRp431,
    /// SMPTE EG 432, P3 D65.
    SmpteEg432,
    /// EBU 3213, JEDEC P22 phosphors.
    Ebu3213,
    Unrecognized(u32),
}

impl Primaries {
    pub fn from_spa(code: u32) -> Self {
        match code {
            0 => Self::Unspecified,
            1 => Self::Bt709,
            2 => Self::Bt470M,
            3 => Self::Bt470Bg,
            4 => Self::Smpte170M,
            5 => Self::Smpte240M,
            6 => Self::Film,
            7 => Self::Bt2020,
            8 => Self::AdobeRgb,
            9 => Self::SmpteSt428,
            10 => Self::SmpteRp431,
            11 => Self::SmpteEg432,
            12 => Self::Ebu3213,
            other => Self::Unrecognized(other),
        }
    }
}
