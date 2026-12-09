//! One source's stream, kept as a state machine that never touches PipeWire.
//!
//! The driver lives behind `unsafe` C callbacks and cannot be checked in CI; this
//! is the part underneath it that can be. A stream tells a session three things —
//! the format it settled on, the buffers it created, and the chunk it filled —
//! and the session answers with a [`Frame`] or with the reason there is none. All
//! the bookkeeping B4 asks for sits here: one mapping per buffer, a pool that
//! knows which ids exist, time stamps carried through in the producer's own clock
//! and never allowed to run backwards into an encoder, and colour metadata read
//! off the format rather than assumed.
//!
//! Two rules the compositors make necessary:
//!
//! - A format is only accepted when this crate can read it. A planar format is
//!   refused rather than read as if it were packed, because a wrong guess here is
//!   a picture full of garbage rather than a failure somebody can see.
//! - A single unreadable buffer is not a broken stream. A chunk the producer
//!   flagged, or one that clamped to no bytes, is counted and skipped; only
//!   something the stream could not have meant — a buffer id it never created, or
//!   a plane count the format does not have — fails the call.

use crate::frame::{
    CHUNK_FLAG_CORRUPTED, CHUNK_FLAG_EMPTY, Chunk, ColorMetadata, DmaBufPlane, Frame, Import,
    Pixels,
};
use crate::mapped::Mapping;

/// The format a stream settled on, as `spa_video_info_raw` reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoInfo {
    pub format: VideoFormat,
    /// Pixel size, from the negotiated format — not the portal's compositor-space
    /// rectangle, which differs on a scaled monitor.
    pub size: (i32, i32),
    pub colour: ColorMetadata,
    /// `SPA_FORMAT_VIDEO_modifier`: the DRM modifier of a DMA-BUF format, `0` when
    /// the stream declared none. A tiled buffer read as linear is a scrambled
    /// picture, so it is carried rather than dropped.
    pub modifier: u64,
}

impl VideoInfo {
    /// A format with no DRM modifier, which is what every host-memory format has.
    pub fn new(format: VideoFormat, size: (i32, i32), colour: ColorMetadata) -> Self {
        Self {
            format,
            size,
            colour,
            modifier: 0,
        }
    }
}

/// The pixel formats this crate reads. `spa_video_format` numbers are kept, so a
/// format that is not here is reported with the code the producer used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoFormat {
    /// `SPA_VIDEO_FORMAT_BGRx`, `0x08`.
    Bgrx,
    /// `SPA_VIDEO_FORMAT_RGBx`, `0x07`.
    Rgbx,
    /// `SPA_VIDEO_FORMAT_xRGB`, `0x09`.
    Xrgb,
    /// `SPA_VIDEO_FORMAT_xBGR`, `0x0a`.
    Xbgr,
    /// `SPA_VIDEO_FORMAT_BGRA`, `0x0c`.
    Bgra,
    /// `SPA_VIDEO_FORMAT_RGBA`, `0x0b`.
    Rgba,
    /// `SPA_VIDEO_FORMAT_ARGB`, `0x0d`.
    Argb,
    /// `SPA_VIDEO_FORMAT_ABGR`, `0x0e`.
    Abgr,
    /// `SPA_VIDEO_FORMAT_BGR`, `0x10`.
    Bgr,
    /// `SPA_VIDEO_FORMAT_RGB`, `0x0f`.
    Rgb,
    /// A code this crate cannot read, kept so the report names what arrived.
    Unknown(u32),
}

impl VideoFormat {
    /// `spa_video_format` as `spa/param/video/raw.h` defines it.
    pub fn from_spa(code: u32) -> Self {
        match code {
            7 => Self::Rgbx,
            8 => Self::Bgrx,
            9 => Self::Xrgb,
            10 => Self::Xbgr,
            11 => Self::Rgba,
            12 => Self::Bgra,
            13 => Self::Argb,
            14 => Self::Abgr,
            15 => Self::Rgb,
            16 => Self::Bgr,
            other => Self::Unknown(other),
        }
    }

    /// The `spa_video_format` code, for a report or an error.
    pub fn code(self) -> u32 {
        match self {
            Self::Rgbx => 7,
            Self::Bgrx => 8,
            Self::Xrgb => 9,
            Self::Xbgr => 10,
            Self::Rgba => 11,
            Self::Bgra => 12,
            Self::Argb => 13,
            Self::Abgr => 14,
            Self::Rgb => 15,
            Self::Bgr => 16,
            Self::Unknown(code) => code,
        }
    }

    /// Whether this crate can read the format at all.
    pub fn readable(self) -> bool {
        !matches!(self, Self::Unknown(_))
    }

    /// The bytes one row of pixels takes, which is what a shorter final row is
    /// padded out to.
    pub fn row_bytes(self, width: i32) -> Option<usize> {
        let width = usize::try_from(width).ok()?;
        let per_pixel = match self {
            Self::Rgbx
            | Self::Bgrx
            | Self::Xrgb
            | Self::Xbgr
            | Self::Rgba
            | Self::Bgra
            | Self::Argb
            | Self::Abgr => 4,
            Self::Rgb | Self::Bgr => 3,
            Self::Unknown(_) => return None,
        };
        width.checked_mul(per_pixel)
    }
}

/// How the producer's buffers hold their memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Memory {
    /// `SPA_DATA_MemFd`: the session maps it once and every frame reads that
    /// mapping.
    Mapped {
        fd: i32,
        offset: u64,
        maxsize: usize,
    },
    /// `SPA_DATA_DmaBuf`: not mapped at all. Each frame carries the descriptors.
    DmaBuf(Vec<i32>),
}

/// One buffer as it arrived: its chunks, the producer's clock, and the two marks a
/// video buffer carries in its `SPA_META_Header` metadata rather than in its bytes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Arrival<'a> {
    /// `spa_meta_header.pts`: nanoseconds in the stream's own clock.
    pub clock_ns: i64,
    /// The buffer's planes, one chunk each, as the producer filled them.
    pub chunks: &'a [Chunk],
    /// `SPA_META_HEADER_FLAG_GAP`: the buffer carries neutral content and no
    /// picture, so the previous frame stands.
    pub gap: bool,
    /// `SPA_META_HEADER_FLAG_CORRUPTED`: the producer says these bytes are not to
    /// be trusted.
    pub corrupted: bool,
}

impl<'a> Arrival<'a> {
    /// A buffer with no header metadata at all, which is what a producer that sends
    /// none has.
    pub fn at(chunks: &'a [Chunk], clock_ns: i64) -> Self {
        Self {
            clock_ns,
            chunks,
            gap: false,
            corrupted: false,
        }
    }
}

/// Why a stream could not go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamError {
    /// A buffer arrived before the stream reported its format.
    NoFormat,
    /// The stream settled on a format this crate cannot read, carrying the code
    /// the producer used.
    UnsupportedFormat(u32),
    /// The format reported no pixels: a width or height of zero or less.
    NoSize,
    /// A buffer id the session never created.
    UnknownBuffer(u32),
    /// The producer created the same buffer id twice.
    DuplicateBuffer(u32),
    /// More buffers than [`MAX_BUFFERS`]; a producer recycling ids would climb
    /// for ever otherwise.
    TooManyBuffers,
    /// The producer filled a buffer this crate could not read, and not in a way
    /// that can be skipped frame by frame.
    Import { buffer: u32, why: Import },
    /// The buffer's memory could not be mapped.
    Unmapped,
    /// The stream refused the parameters this crate needs to read it: the metadata a
    /// time stamp arrives in, or the buffer kinds it can map.
    Params,
}

impl StreamError {
    /// The one sentence a caller shows.
    pub fn sentence(self) -> String {
        match self {
            Self::NoFormat => {
                "Screen frames arrived before the stream reported its format.".to_owned()
            }
            Self::UnsupportedFormat(code) => {
                format!("The screen stream uses pixel format {code}, which this build cannot read.")
            }
            Self::NoSize => "The screen stream reported no picture size.".to_owned(),
            Self::UnknownBuffer(id) => {
                format!("Screen frame {id} arrived from a buffer nobody created.")
            }
            Self::DuplicateBuffer(id) => format!("The screen stream created buffer {id} twice."),
            Self::TooManyBuffers => {
                "The screen stream created more buffers than it can track.".to_owned()
            }
            Self::Import { why, .. } => why.to_string(),
            Self::Unmapped => "The screen frame's memory could not be mapped.".to_owned(),
            Self::Params => {
                "The screen stream refused the parameters a recording needs.".to_owned()
            }
        }
    }
}

impl std::fmt::Display for StreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.sentence())
    }
}

/// The most buffers one stream may hold open.
pub const MAX_BUFFERS: usize = 64;

/// What a stream has delivered, which is what a report reads back when a recording
/// looks wrong.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Frames handed to the sink.
    pub frames: u64,
    /// Frames the producer sent as neutral content: the previous picture, again.
    pub neutral: u64,
    /// Frames dropped because their chunk could not be read.
    pub skipped: u64,
    /// Frames dropped because their time stamp went backwards. A recorder that
    /// encoded these would write a video whose clock runs backwards.
    pub late: u64,
    /// Mappings taken, which is one per buffer and not one per frame.
    pub maps: u64,
}

impl Stats {
    /// One stream's counts added to another's, which is how a grant with several
    /// sources reports all of them rather than whichever ran last.
    pub fn merge(self, other: Self) -> Self {
        Self {
            frames: self.frames + other.frames,
            neutral: self.neutral + other.neutral,
            skipped: self.skipped + other.skipped,
            late: self.late + other.late,
            maps: self.maps + other.maps,
        }
    }
}

struct Slot {
    id: u32,
    memory: Memory,
}

/// One source's stream: its format, its buffers, and the frames read off them.
pub struct Session {
    node: u32,
    info: Option<VideoInfo>,
    slots: Vec<Slot>,
    mapping: Mapping,
    /// Descriptors of the last DMA-BUF frame, rebuilt per frame and shared by the
    /// [`Frame`] handed out.
    planes: Vec<DmaBufPlane>,
    last_ns: Option<i64>,
    stats: Stats,
}

impl Session {
    /// A session for the portal's node `node`, which is the id a frame's source
    /// carries so a caller with several sources can tell them apart.
    pub fn new(node: u32) -> Self {
        Self {
            node,
            info: None,
            slots: Vec::new(),
            mapping: Mapping::default(),
            planes: Vec::new(),
            last_ns: None,
            stats: Stats::default(),
        }
    }

    /// The portal's node id this session reads from.
    pub fn node(&self) -> u32 {
        self.node
    }

    /// The format the stream settled on, once it has.
    pub fn info(&self) -> Option<VideoInfo> {
        self.info
    }

    /// How many buffers are mapped right now, which is how a caller sees that a
    /// buffer the producer removed took its mapping with it.
    pub fn mappings(&self) -> usize {
        self.mapping.live()
    }

    /// What the stream has delivered so far.
    pub fn stats(&self) -> Stats {
        Stats {
            maps: self.mapping.maps(),
            ..self.stats
        }
    }

    /// Records the format the stream settled on. A format this crate cannot read is
    /// refused here, before a single frame is misread.
    pub fn format(&mut self, info: VideoInfo) -> Result<(), StreamError> {
        if !info.format.readable() {
            return Err(StreamError::UnsupportedFormat(info.format.code()));
        }
        if info.size.0 <= 0 || info.size.1 <= 0 {
            return Err(StreamError::NoSize);
        }
        self.info = Some(info);
        Ok(())
    }

    /// Registers a buffer the producer created, with the memory it holds.
    pub fn add_buffer(&mut self, id: u32, memory: Memory) -> Result<(), StreamError> {
        if self.slots.iter().any(|slot| slot.id == id) {
            return Err(StreamError::DuplicateBuffer(id));
        }
        if self.slots.len() >= MAX_BUFFERS {
            return Err(StreamError::TooManyBuffers);
        }
        self.slots.push(Slot { id, memory });
        Ok(())
    }

    /// Forgets a buffer the producer removed, and drops its mapping with it.
    pub fn remove_buffer(&mut self, id: u32) {
        self.slots.retain(|slot| slot.id != id);
        self.mapping.release(id);
    }

    /// Reads one frame out of buffer `id`.
    ///
    /// `chunks` are the buffer's planes as the producer filled them, and
    /// `clock_ns` is the producer's own time stamp. `Ok(None)` is not a failure: a
    /// neutral, unreadable or backwards-stamped frame is counted in
    /// [`stats`](Self::stats) and the stream goes on.
    pub fn take(
        &mut self,
        id: u32,
        arrival: Arrival<'_>,
    ) -> Result<Option<Frame<'_>>, StreamError> {
        let Arrival {
            clock_ns,
            chunks,
            gap,
            corrupted,
        } = arrival;
        let info = self.info.ok_or(StreamError::NoFormat)?;
        if corrupted {
            self.stats.skipped += 1;
            return Ok(None);
        }
        // Every frame that reaches a sink, neutral or not, has to move the clock
        // forwards: a recorder that encoded a gap with an earlier time stamp than the
        // frame before it would write a video whose clock runs backwards.
        if !self.advance(clock_ns) {
            return Ok(None);
        }
        let slot = self
            .slots
            .iter()
            .find(|slot| slot.id == id)
            .ok_or(StreamError::UnknownBuffer(id))?;
        if gap {
            self.stats.neutral += 1;
            self.stats.frames += 1;
            return Ok(Some(Frame::unchanged(clock_ns, info.size, info.colour)));
        }
        // One packed plane is what a video screencast produces; more would mean the
        // format is planar and this crate would be reading luma as if it were RGB.
        if chunks.len() != 1 {
            return Err(StreamError::Import {
                buffer: id,
                why: Import::NotPacked {
                    planes: chunks.len(),
                },
            });
        }
        let chunk = chunks[0];
        let memory = slot.memory.clone();

        let frame = match memory {
            Memory::Mapped {
                fd,
                offset,
                maxsize,
            } => {
                if self.mapping.map(id, fd, offset, maxsize).is_err() {
                    self.stats.skipped += 1;
                    return Ok(None);
                }
                let Some(region) = self.mapping.region(id) else {
                    self.stats.skipped += 1;
                    return Ok(None);
                };
                match Frame::import(region, clock_ns, chunk, info.size, info.colour) {
                    Ok(frame) => frame,
                    Err(why) => {
                        if why.fatal() {
                            return Err(StreamError::Import { buffer: id, why });
                        }
                        self.stats.skipped += 1;
                        return Ok(None);
                    }
                }
            }
            Memory::DmaBuf(fds) => {
                if check_chunk(chunk).is_err() {
                    self.stats.skipped += 1;
                    return Ok(None);
                }
                // A DMA-BUF chunk marked empty is neutral content in a buffer that
                // still has descriptors behind it: the same picture-unchanged answer
                // the mapped path gives.
                if chunk.flags & CHUNK_FLAG_EMPTY != 0 || chunk.size == 0 {
                    self.stats.neutral += 1;
                    self.stats.frames += 1;
                    return Ok(Some(Frame::unchanged(clock_ns, info.size, info.colour)));
                }
                // One plane per chunk: a buffer's data entries and its planes are the
                // same list, and a plane without a chunk has no valid region to name.
                self.planes.clear();
                self.planes
                    .extend(fds.iter().take(chunks.len()).map(|fd| DmaBufPlane {
                        fd: *fd,
                        offset: chunk.offset,
                        stride: chunk.stride,
                    }));
                Frame::dma(clock_ns, &self.planes, info.size, info.colour)
            }
        };

        if frame.neutral() {
            self.stats.neutral += 1;
        }
        self.stats.frames += 1;
        // The picture is exactly the rows the format has: a producer's final row may
        // be padded out to the stride, and those padding bytes are not pixels.
        let frame = shrink(frame, info);
        Ok(Some(Frame {
            modifier: info.modifier,
            ..frame
        }))
    }
}

/// `SPA_TIME_INVALID`, the only time stamp that is not a reading.
const SPA_TIME_INVALID: i64 = i64::MIN;

impl Session {
    /// Whether a frame with this time stamp may be delivered, and if so, moves the
    /// stream's clock to it. A reading that is not a reading leaves the clock alone;
    /// one that goes backwards is refused and counted.
    fn advance(&mut self, clock_ns: i64) -> bool {
        if clock_ns == SPA_TIME_INVALID {
            return true;
        }
        if self.last_ns.is_some_and(|last| clock_ns < last) {
            self.stats.late += 1;
            return false;
        }
        self.last_ns = Some(clock_ns);
        true
    }
}

/// The two refusals that can be applied to a DMA-BUF chunk without mapping it. A
/// neutral chunk is not one of them: it carries no rows, so it owes no stride.
fn check_chunk(chunk: Chunk) -> Result<(), Import> {
    if chunk.flags & CHUNK_FLAG_CORRUPTED != 0 {
        return Err(Import::Corrupted);
    }
    if chunk.flags & CHUNK_FLAG_EMPTY != 0 || chunk.size == 0 {
        return Ok(());
    }
    if chunk.stride <= 0 {
        return Err(Import::NoStride);
    }
    Ok(())
}

/// Trims a mapped frame to the rows its format describes: `rows * stride` minus
/// the padding after the last row.
fn shrink<'a>(frame: Frame<'a>, info: VideoInfo) -> Frame<'a> {
    let Frame {
        clock_ns,
        pixels,
        stride,
        size,
        colour,
        modifier,
    } = frame;
    let (Pixels::Bytes(bytes), Some(row)) = (pixels, info.format.row_bytes(size.0)) else {
        return frame;
    };
    let height = usize::try_from(size.1).unwrap_or(0);
    let Some(visible) = height
        .checked_sub(1)
        .and_then(|rows| rows.checked_mul(stride))
        .and_then(|start| start.checked_add(row))
    else {
        return frame;
    };
    let bytes = &bytes[..visible.min(bytes.len())];
    Frame {
        clock_ns,
        pixels: Pixels::Bytes(bytes),
        stride,
        size,
        colour,
        modifier,
    }
}
