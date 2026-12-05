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
//!
//! Two things about a chunk are defined by `spa/buffer/buffer.h` and easy to miss:
//! its `offset` is taken **modulo the mapping's `maxsize`** and its `size` is
//! **clamped** to it, so an offset past the end of a wrapped ring is a valid
//! payload rather than a bad chunk; and a producer may mark a chunk `EMPTY` with
//! neutral content — black, for a video stream — while filling no bytes at all.

use std::time::Duration;

/// `SPA_CHUNK_FLAG_CORRUPTED`: the producer marked this chunk's data broken.
const CHUNK_FLAG_CORRUPTED: i32 = 1;
/// `SPA_CHUNK_FLAG_EMPTY`: the chunk carries neutral content and no payload.
const CHUNK_FLAG_EMPTY: i32 = 1 << 1;

/// Where one plane's pixels sit inside the buffer it arrived in, mirroring
/// `spa_chunk`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chunk {
    /// Offset of the valid data, taken modulo the mapping's size.
    pub offset: u32,
    /// Length of the valid data, clamped to the mapping's size.
    pub size: u32,
    /// Distance between rows, in bytes.
    pub stride: i32,
    /// `spa_chunk` flags.
    pub flags: i32,
}

/// A chunk that cannot be read as a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Import {
    /// The producer flagged the data as broken.
    Corrupted,
    /// The chunk has no usable row stride.
    NoStride,
    /// The mapping holds no bytes, so there is nothing to index.
    NoMapping,
}

impl std::fmt::Display for Import {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Corrupted => "the producer flagged the frame's bytes as broken",
            Self::NoStride => "the frame arrived with no row stride",
            Self::NoMapping => "the frame arrived in an empty mapping",
        })
    }
}

/// One frame, borrowed from the buffer it arrived in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    /// `spa_buffer::pts` exactly as the producer wrote it: nanoseconds in the
    /// stream's own clock, **not** time since the first frame. A caller that wants
    /// elapsed time subtracts its own origin. `SPA_TIME_INVALID` is `i64::MIN`,
    /// and a producer may write a negative reading before its clock starts.
    pub clock_ns: i64,
    /// The pixels this frame carries, or `None` when there are none to read: the
    /// producer marked the chunk neutral (`SPA_CHUNK_FLAG_EMPTY`, a black frame
    /// for a video stream) or filled no bytes at all. The picture is then the
    /// previous one, and the type says so — an importer has to branch before it
    /// reads pixels, so a neutral frame cannot be drawn as if it were new.
    pub pixels: Option<&'a [u8]>,
    /// Distance between rows, in bytes.
    pub stride: usize,
    /// Frame size in pixels, from the stream's video format.
    pub size: (i32, i32),
    /// The colour space the frame reports.
    pub colour: ColorMetadata,
}

impl<'a> Frame<'a> {
    /// Reads one plane out of `buffer`: `clock_ns` is `spa_buffer::pts`, `chunk`
    /// is the plane's `spa_chunk` as the producer wrote it, and `size` and
    /// `colour` come from the stream's `spa_video_info_raw`.
    ///
    /// The chunk's offset is taken modulo the mapping's length and its size is
    /// clamped to what is left, which is what the header asks of a consumer and is
    /// why an offset at `buffer.len()` is not an error.
    pub fn import(
        buffer: &'a [u8],
        clock_ns: i64,
        chunk: Chunk,
        size: (i32, i32),
        colour: ColorMetadata,
    ) -> Result<Self, Import> {
        if chunk.flags & CHUNK_FLAG_CORRUPTED != 0 {
            return Err(Import::Corrupted);
        }
        let stride = usize::try_from(chunk.stride).map_err(|_| Import::NoStride)?;
        if stride == 0 {
            return Err(Import::NoStride);
        }
        if chunk.flags & CHUNK_FLAG_EMPTY != 0 {
            return Ok(Self {
                clock_ns,
                pixels: None,
                stride,
                size,
                colour,
            });
        }
        let maxsize = buffer.len();
        if maxsize == 0 {
            return Err(Import::NoMapping);
        }
        let start = chunk.offset as usize % maxsize;
        let len = (chunk.size as usize).min(maxsize - start);
        // A chunk that clamps to nothing carries no new picture either, so it is
        // the same `None` as the empty flag rather than an empty slice a caller
        // could copy and treat as a frame.
        let pixels = (len > 0).then(|| &buffer[start..start + len]);
        Ok(Self {
            clock_ns,
            pixels,
            stride,
            size,
            colour,
        })
    }

    /// Whether the producer sent this chunk as neutral content, so there are no
    /// pixels to draw and the picture stays the previous one.
    pub fn neutral(&self) -> bool {
        self.pixels.is_none()
    }

    /// The presentation time as a duration inside the stream's clock, or `None`
    /// when the producer wrote `SPA_TIME_INVALID` — and for a negative reading,
    /// which has no `Duration`; `clock_ns` keeps the signed value for a caller
    /// that needs it.
    pub fn pts(&self) -> Option<Duration> {
        pts(self.clock_ns)
    }
}

/// `spa_buffer::pts` in nanoseconds, as a duration in the stream's clock. A
/// negative reading — `SPA_TIME_INVALID` is `i64::MIN` — is the producer's "no
/// time stamp yet", and stays `None` rather than wrapping into a huge one.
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
    /// Reads the four colour codes, in this order:
    /// `(primaries, transfer, matrix, range)`.
    ///
    /// That is not the order `struct spa_video_info_raw` lists them in — that
    /// struct is `range, matrix, transfer, primaries` (`spa/param/video/raw.h`)
    /// — and all four are `u32`, so a
    /// caller who reads them across in spa's order would compile and draw the
    /// wrong colour silently. Name the order at every call site.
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
