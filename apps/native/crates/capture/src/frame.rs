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
pub(crate) const CHUNK_FLAG_CORRUPTED: i32 = 1;
/// `SPA_CHUNK_FLAG_EMPTY`: the chunk carries neutral content and no payload.
pub(crate) const CHUNK_FLAG_EMPTY: i32 = 1 << 1;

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
    /// The buffer carries a plane count a packed format does not have.
    NotPacked { planes: usize },
}

impl Import {
    /// Whether this refusal ends the stream rather than one frame. A corrupt or
    /// empty chunk is one picture missing; a plane count the format cannot have
    /// means the stream is sending something this crate does not understand.
    pub fn fatal(self) -> bool {
        matches!(self, Self::NotPacked { .. })
    }
}

impl std::fmt::Display for Import {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Corrupted => f.write_str("the producer flagged the frame's bytes as broken"),
            Self::NoStride => f.write_str("the frame arrived with no row stride"),
            Self::NoMapping => f.write_str("the frame arrived in an empty mapping"),
            Self::NotPacked { planes } => {
                write!(f, "the stream sent {planes} planes for a packed format")
            }
        }
    }
}

/// One frame, borrowed from the buffer it arrived in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    /// `spa_meta_header.pts` exactly as the producer wrote it — the buffer's
    /// `SPA_META_Header` metadata, since `spa_buffer` has no time stamp of its own —
    /// in nanoseconds in the stream's own clock, **not** time since the first frame. A caller that wants
    /// elapsed time subtracts its own origin. `SPA_TIME_INVALID` is `i64::MIN`,
    /// and a producer may write a negative reading before its clock starts.
    pub clock_ns: i64,
    /// What this frame's picture is, and where it lives.
    pub pixels: Pixels<'a>,
    /// Distance between rows, in bytes, of the frame's first plane. A DMA-BUF
    /// plane carries its own stride in [`DmaBufPlane::stride`]; this repeats
    /// plane 0 so a caller that only ever sees packed formats reads one field.
    pub stride: usize,
    /// Frame size in pixels, from the stream's video format.
    pub size: (i32, i32),
    /// The colour space the frame reports.
    pub colour: ColorMetadata,
    /// The DRM format modifier of the frame's planes, `0` when there is none: host
    /// memory has no tiling, and a DMA-BUF producer that tiles its planes — a tiled
    /// or compressed layout — says which one here. A consumer that reads a tiled
    /// buffer as linear gets a scrambled picture, so this travels with the frame
    /// rather than being assumed away.
    pub modifier: u64,
}

/// Where a frame's picture is, which decides how a caller gets at it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pixels<'a> {
    /// Host memory, read out of the buffer the producer filled. Imported without
    /// a copy of its own: the bytes are the producer's buffer, reached through
    /// one mapping per buffer rather than one per frame.
    Bytes(&'a [u8]),
    /// A DMA-BUF the producer still owns: no bytes were mapped and nothing was
    /// copied, and the consumer takes these descriptors to its own GPU path. The
    /// descriptors stay valid only for the call that received the frame.
    DmaBuf(&'a [DmaBufPlane]),
    /// The producer marked the chunk neutral (`SPA_CHUNK_FLAG_EMPTY`, a black
    /// frame for a video stream) or filled no bytes at all. The picture is then
    /// the previous one, and the type says so — an importer has to branch before
    /// it reads pixels, so a neutral frame cannot be drawn as if it were new.
    Neutral,
}

/// One plane of a DMA-BUF, as `spa_data` carries it with `SPA_DATA_DmaBuf`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaBufPlane {
    /// The producer's descriptor for this plane's memory. Borrowed for the call
    /// that received the frame; a consumer that outlives the call must duplicate
    /// it.
    pub fd: i32,
    /// Offset of the valid data inside the plane.
    pub offset: u32,
    /// Distance between rows, in bytes.
    pub stride: i32,
}

impl<'a> Frame<'a> {
    /// Reads one plane out of `buffer`: `clock_ns` is `spa_meta_header.pts`, `chunk`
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
                pixels: Pixels::Neutral,
                stride,
                size,
                colour,
                modifier: 0,
            });
        }
        let maxsize = buffer.len();
        if maxsize == 0 {
            return Err(Import::NoMapping);
        }
        let start = chunk.offset as usize % maxsize;
        let len = (chunk.size as usize).min(maxsize - start);
        // A chunk that clamps to nothing carries no new picture either, so it is
        // the same `Neutral` as the empty flag rather than an empty slice a caller
        // could copy and treat as a frame.
        let pixels = if len > 0 {
            Pixels::Bytes(&buffer[start..start + len])
        } else {
            Pixels::Neutral
        };
        Ok(Self {
            clock_ns,
            pixels,
            stride,
            size,
            colour,
            modifier: 0,
        })
    }

    /// A frame whose picture is the previous one, as a `SPA_META_HEADER_FLAG_GAP`
    /// buffer or a neutral chunk says.
    pub fn unchanged(clock_ns: i64, size: (i32, i32), colour: ColorMetadata) -> Self {
        Self {
            clock_ns,
            pixels: Pixels::Neutral,
            stride: 0,
            size,
            colour,
            modifier: 0,
        }
    }

    /// A frame whose picture is the producer's DMA-BUF, still on the GPU: nothing
    /// was mapped and nothing was copied. `stride` repeats plane 0's, for the same
    /// reason [`Pixels::DmaBuf`] carries strides at all.
    pub fn dma(
        clock_ns: i64,
        planes: &'a [DmaBufPlane],
        size: (i32, i32),
        colour: ColorMetadata,
    ) -> Self {
        Self {
            clock_ns,
            pixels: Pixels::DmaBuf(planes),
            stride: usize::try_from(planes.first().map_or(0, |plane| plane.stride)).unwrap_or(0),
            size,
            colour,
            modifier: 0,
        }
    }

    /// Whether the producer sent this chunk as neutral content, so there are no
    /// pixels to draw and the picture stays the previous one.
    pub fn neutral(&self) -> bool {
        matches!(self.pixels, Pixels::Neutral)
    }

    /// The host-memory pixels, when there are any.
    pub fn bytes(&self) -> Option<&'a [u8]> {
        match self.pixels {
            Pixels::Bytes(bytes) => Some(bytes),
            Pixels::DmaBuf(_) | Pixels::Neutral => None,
        }
    }

    /// The presentation time as a duration inside the stream's clock, or `None`
    /// when the producer wrote `SPA_TIME_INVALID` — and for a negative reading,
    /// which has no `Duration`; `clock_ns` keeps the signed value for a caller
    /// that needs it.
    pub fn pts(&self) -> Option<Duration> {
        pts(self.clock_ns)
    }
}

/// `spa_meta_header.pts` in nanoseconds, as a duration in the stream's clock. A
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
