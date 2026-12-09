//! What a stream's buffers do, with no PipeWire anywhere.
//!
//! A session is the state machine the driver feeds: a format, a pool of buffers,
//! and one chunk per frame. Everything B4 asks of the buffer path is checked here
//! against memory this test owns — a file mapped through a real descriptor for the
//! host-memory path, and plain descriptors for the DMA-BUF path, which must never
//! be mapped at all.

use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::PathBuf;

use pm_capture::{
    Arrival, Chunk, ColorMetadata, DmaBufPlane, Frame, Import, Memory, Pixels, Session,
    StreamError, VideoFormat, VideoInfo,
};

/// A file with `bytes` in it, on a descriptor the session can map. Stands in for
/// the `memfd` a screencast producer hands over.
struct Scratch {
    file: std::fs::File,
    path: PathBuf,
}

impl Scratch {
    fn new(name: &str, bytes: usize) -> Self {
        let path = std::env::temp_dir().join(format!(
            "pm-capture-{name}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|since| since.as_nanos())
                .unwrap_or_default()
        ));
        // Readable as well as writable: a mapping of a write-only descriptor is
        // refused, and a producer's memfd is readable by the reader.
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .expect("a scratch file");
        file.write_all(&vec![0u8; bytes])
            .expect("the scratch bytes");
        Self { file, path }
    }

    /// Writes `bytes` at `offset`, so a mapped region can be recognised by content.
    fn mark(&mut self, offset: u64, bytes: &[u8]) {
        use std::io::{Seek, SeekFrom};
        self.file.seek(SeekFrom::Start(offset)).expect("a seek");
        self.file.write_all(bytes).expect("the mark bytes");
        self.file.flush().expect("the mark flushed");
    }

    fn memory(&self, size: usize) -> Memory {
        Memory::Mapped {
            fd: self.file.as_raw_fd(),
            offset: 0,
            maxsize: size,
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn info(format: VideoFormat, size: (i32, i32)) -> VideoInfo {
    VideoInfo::new(format, size, ColorMetadata::BT709)
}

fn chunk(offset: u32, size: u32, stride: i32) -> Chunk {
    Chunk {
        offset,
        size,
        stride,
        flags: 0,
    }
}

#[test]
fn one_mapping_serves_every_frame_of_its_buffer() {
    let scratch = Scratch::new("one-map", 64);
    let mut session = Session::new(7);
    session
        .format(info(VideoFormat::Bgra, (2, 2)))
        .expect("a readable format");
    session.add_buffer(1, scratch.memory(64)).expect("a buffer");

    for frame in 0..4 {
        let clock = i64::from(frame) * 16_666_667;
        let taken = session
            .take(1, Arrival::at(&[chunk(0, 32, 8)], clock))
            .expect("a readable buffer")
            .expect("a picture");
        assert_eq!(taken.clock_ns, clock);
        assert_eq!(taken.size, (2, 2));
        assert_eq!(taken.colour, ColorMetadata::BT709);
    }
    assert_eq!(session.stats().frames, 4);
    assert_eq!(
        session.stats().maps,
        1,
        "four frames from one buffer take one mapping, not four"
    );
    assert_eq!(session.mappings(), 1);
    session.remove_buffer(1);
    assert_eq!(
        session.mappings(),
        0,
        "a removed buffer's mapping is released, not left for the process"
    );
}

#[test]
fn a_frame_is_the_rows_the_format_has_and_not_its_padding() {
    // Three rows of 4 bytes at a stride of 8: the last row is padded, and the
    // padding is not pixels.
    let scratch = Scratch::new("padding", 64);
    let mut session = Session::new(7);
    session
        .format(info(VideoFormat::Bgra, (1, 3)))
        .expect("a readable format");
    session.add_buffer(1, scratch.memory(64)).expect("a buffer");
    let frame = session
        .take(1, Arrival::at(&[chunk(0, 24, 8)], 0))
        .expect("a readable buffer")
        .expect("a picture");
    assert_eq!(
        frame.bytes().map(<[u8]>::len),
        Some(2 * 8 + 4),
        "two full rows and the last row's pixels"
    );
}

#[test]
fn a_region_that_starts_inside_a_page_is_read_from_where_it_starts() {
    // `spa_data.mapoffset` must be page-aligned, but a producer that hands a
    // non-aligned one must still read the right bytes — and the mapping is released
    // by its own start, which `munmap` refuses to take any other way.
    let mut scratch = Scratch::new("offset", 8192);
    scratch.mark(24, b"PIXELS");
    let mut session = Session::new(7);
    session
        .format(info(VideoFormat::Bgra, (2, 2)))
        .expect("a readable format");
    session
        .add_buffer(
            1,
            Memory::Mapped {
                fd: scratch.file.as_raw_fd(),
                offset: 24,
                maxsize: 16,
            },
        )
        .expect("a buffer");
    let frame = session
        .take(
            1,
            Arrival::at(
                &[Chunk {
                    offset: 0,
                    size: 6,
                    stride: 6,
                    flags: 0,
                }],
                0,
            ),
        )
        .expect("a readable buffer")
        .expect("a picture");
    assert_eq!(
        frame.bytes().map(|bytes| &bytes[..6]),
        Some(b"PIXELS".as_slice())
    );
    session.remove_buffer(1);
}

#[test]
fn a_dma_buf_frame_is_never_mapped() {
    let mut session = Session::new(7);
    session
        .format(info(VideoFormat::Bgrx, (4, 4)))
        .expect("a readable format");
    session
        .add_buffer(9, Memory::DmaBuf(vec![11, 12]))
        .expect("a buffer");
    let frame = session
        .take(9, Arrival::at(&[chunk(0, 64, 16)], 5))
        .expect("a readable buffer")
        .expect("a picture");
    match frame.pixels {
        Pixels::DmaBuf(planes) => {
            assert_eq!(
                planes,
                [DmaBufPlane {
                    fd: 11,
                    offset: 0,
                    stride: 16
                }]
                .as_slice(),
                "one plane per chunk, so no plane is described without a region"
            );
        }
        other => panic!("a DMA-BUF frame is descriptors, got {other:?}"),
    }
    assert_eq!(
        session.stats().maps,
        0,
        "nothing is mapped for a buffer the consumer will read on its GPU"
    );
}

#[test]
fn a_gap_is_a_neutral_frame_and_a_corrupt_buffer_is_skipped() {
    let scratch = Scratch::new("marks", 64);
    let mut session = Session::new(7);
    session
        .format(info(VideoFormat::Bgra, (2, 2)))
        .expect("a readable format");
    session.add_buffer(1, scratch.memory(64)).expect("a buffer");

    let chunks = [chunk(0, 32, 8)];
    let mut gap = Arrival::at(&chunks, 10);
    gap.gap = true;
    let frame = session
        .take(1, gap)
        .expect("a gap is not a failure")
        .expect("a frame");
    assert_eq!(frame.pixels, Pixels::Neutral, "a gap carries no picture");
    assert_eq!(session.stats().neutral, 1);

    let mut corrupt = Arrival::at(&chunks, 20);
    corrupt.corrupted = true;
    assert!(
        session
            .take(1, corrupt)
            .expect("a marked buffer is not a broken stream")
            .is_none()
    );
    assert_eq!(session.stats().skipped, 1);
}

#[test]
fn an_empty_dma_buf_chunk_is_neutral_rather_than_a_frame_of_nothing() {
    let mut session = Session::new(7);
    session
        .format(info(VideoFormat::Bgrx, (4, 4)))
        .expect("a readable format");
    session
        .add_buffer(1, Memory::DmaBuf(vec![7]))
        .expect("a buffer");
    // No stride, because a neutral chunk carries no rows.
    let empty = Chunk {
        offset: 0,
        size: 0,
        stride: 0,
        flags: 1 << 1,
    };
    let frame = session
        .take(1, Arrival::at(&[empty], 0))
        .expect("a readable buffer")
        .expect("a frame");
    assert_eq!(frame.pixels, Pixels::Neutral);
}

#[test]
fn a_tiled_formats_modifier_travels_with_the_frame() {
    let mut session = Session::new(7);
    session
        .format(VideoInfo {
            format: VideoFormat::Bgrx,
            size: (4, 4),
            colour: ColorMetadata::BT709,
            modifier: 0x0100_0000_0000_0001,
        })
        .expect("a readable format");
    session
        .add_buffer(1, Memory::DmaBuf(vec![7]))
        .expect("a buffer");
    let frame = session
        .take(1, Arrival::at(&[chunk(0, 64, 16)], 0))
        .expect("a readable buffer")
        .expect("a picture");
    assert_eq!(
        frame.modifier, 0x0100_0000_0000_0001,
        "a consumer must not read a tiled plane as linear"
    );
}

#[test]
fn a_time_stamp_that_goes_backwards_is_dropped_rather_than_delivered() {
    let scratch = Scratch::new("late", 64);
    let mut session = Session::new(7);
    session
        .format(info(VideoFormat::Bgra, (2, 2)))
        .expect("a readable format");
    session.add_buffer(1, scratch.memory(64)).expect("a buffer");

    assert!(
        session
            .take(1, Arrival::at(&[chunk(0, 32, 8)], 1_000_000))
            .expect("readable")
            .is_some()
    );
    assert!(
        session
            .take(1, Arrival::at(&[chunk(0, 32, 8)], 900_000))
            .expect("readable")
            .is_none(),
        "an earlier time stamp is not the next frame"
    );
    assert!(
        session
            .take(1, Arrival::at(&[chunk(0, 32, 8)], 1_000_000))
            .expect("readable")
            .is_some(),
        "the same time stamp is a frame of its own"
    );
    assert_eq!(session.stats().late, 1);
    assert_eq!(session.stats().frames, 2);
}

#[test]
fn a_buffer_that_carries_no_time_stamp_still_produces_a_frame() {
    let scratch = Scratch::new("no-clock", 64);
    let mut session = Session::new(7);
    session
        .format(info(VideoFormat::Bgra, (2, 2)))
        .expect("a readable format");
    session.add_buffer(1, scratch.memory(64)).expect("a buffer");
    let frame = session
        .take(1, Arrival::at(&[chunk(0, 32, 8)], i64::MIN))
        .expect("readable")
        .expect("a picture");
    assert_eq!(frame.pts(), None);
    assert_eq!(
        frame.clock_ns,
        i64::MIN,
        "the reading is kept as it arrived"
    );
}

#[test]
fn a_neutral_frame_is_delivered_as_the_picture_it_is_not() {
    let scratch = Scratch::new("neutral", 64);
    let mut session = Session::new(7);
    session
        .format(info(VideoFormat::Bgra, (2, 2)))
        .expect("a readable format");
    session.add_buffer(1, scratch.memory(64)).expect("a buffer");
    let neutral = Chunk {
        offset: 0,
        size: 0,
        stride: 8,
        flags: 1 << 1,
    };
    let frame = session
        .take(1, Arrival::at(&[neutral], 0))
        .expect("readable")
        .expect("a frame");
    assert_eq!(frame.pixels, Pixels::Neutral);
    assert_eq!(session.stats().neutral, 1);
}

#[test]
fn a_corrupted_chunk_is_skipped_and_the_stream_goes_on() {
    let scratch = Scratch::new("corrupt", 64);
    let mut session = Session::new(7);
    session
        .format(info(VideoFormat::Bgra, (2, 2)))
        .expect("a readable format");
    session.add_buffer(1, scratch.memory(64)).expect("a buffer");
    let corrupt = Chunk {
        offset: 0,
        size: 32,
        stride: 8,
        flags: 1,
    };
    assert!(
        session
            .take(1, Arrival::at(&[corrupt], 0))
            .expect("one bad chunk is not a broken stream")
            .is_none()
    );
    assert_eq!(session.stats().skipped, 1);
    assert!(
        session
            .take(1, Arrival::at(&[chunk(0, 32, 8)], 1))
            .expect("readable")
            .is_some(),
        "the next frame still arrives"
    );
}

#[test]
fn a_plane_count_a_packed_format_cannot_have_ends_the_stream() {
    let scratch = Scratch::new("planes", 64);
    let mut session = Session::new(7);
    session
        .format(info(VideoFormat::Bgra, (2, 2)))
        .expect("a readable format");
    session.add_buffer(1, scratch.memory(64)).expect("a buffer");
    let refusal = session
        .take(1, Arrival::at(&[chunk(0, 16, 8), chunk(16, 16, 8)], 0))
        .expect_err("two planes under a packed format are not readable");
    assert_eq!(
        refusal,
        StreamError::Import {
            buffer: 1,
            why: Import::NotPacked { planes: 2 }
        }
    );
    assert!(Import::NotPacked { planes: 2 }.fatal());
    assert!(!Import::Corrupted.fatal(), "one bad chunk is not fatal");
}

#[test]
fn a_planar_format_is_refused_rather_than_read_as_packed() {
    let mut session = Session::new(7);
    assert_eq!(
        session.format(info(VideoFormat::Unknown(2), (1920, 1080))),
        Err(StreamError::UnsupportedFormat(2)),
        "I420 is a picture this crate cannot read"
    );
    assert_eq!(
        session.format(info(VideoFormat::Bgra, (0, 1080))),
        Err(StreamError::NoSize)
    );
    assert!(session.info().is_none(), "a refused format is not recorded");
}

#[test]
fn a_frame_before_a_format_is_a_stream_that_said_nothing() {
    let mut session = Session::new(7);
    session
        .add_buffer(1, Memory::DmaBuf(vec![4]))
        .expect("a buffer");
    assert_eq!(
        session.take(1, Arrival::at(&[chunk(0, 16, 8)], 0)),
        Err(StreamError::NoFormat)
    );
}

#[test]
fn a_buffer_the_stream_never_created_is_not_a_frame() {
    let mut session = Session::new(7);
    session
        .format(info(VideoFormat::Bgra, (2, 2)))
        .expect("a readable format");
    assert_eq!(
        session.take(4, Arrival::at(&[chunk(0, 16, 8)], 0)),
        Err(StreamError::UnknownBuffer(4))
    );
    session
        .add_buffer(4, Memory::DmaBuf(vec![4]))
        .expect("a first buffer");
    assert_eq!(
        session.add_buffer(4, Memory::DmaBuf(vec![4])),
        Err(StreamError::DuplicateBuffer(4))
    );
    session.remove_buffer(4);
    assert_eq!(
        session.take(4, Arrival::at(&[chunk(0, 16, 8)], 0)),
        Err(StreamError::UnknownBuffer(4)),
        "a removed buffer is gone"
    );
}

#[test]
fn a_buffer_whose_memory_cannot_be_mapped_is_skipped() {
    let mut session = Session::new(7);
    session
        .format(info(VideoFormat::Bgra, (2, 2)))
        .expect("a readable format");
    session
        .add_buffer(
            1,
            Memory::Mapped {
                fd: -1,
                offset: 0,
                maxsize: 32,
            },
        )
        .expect("a buffer the producer claims");
    assert!(
        session
            .take(1, Arrival::at(&[chunk(0, 16, 8)], 0))
            .expect("an unreadable buffer is not a broken stream")
            .is_none()
    );
    assert_eq!(session.stats().skipped, 1);
    assert_eq!(session.stats().maps, 0);
}

#[test]
fn the_format_survives_into_every_frame() {
    let mut session = Session::new(7);
    session
        .format(VideoInfo::new(
            VideoFormat::Rgb,
            (3, 1),
            ColorMetadata::BT709,
        ))
        .expect("a readable format");
    session
        .add_buffer(1, Memory::DmaBuf(vec![5]))
        .expect("a buffer");
    let frame: Frame<'_> = session
        .take(1, Arrival::at(&[chunk(0, 9, 9)], 42))
        .expect("readable")
        .expect("a picture");
    assert_eq!(frame.stride, 9);
    assert_eq!(frame.bytes(), None, "a DMA-BUF frame has no host bytes");
    assert_eq!(frame.pts().map(|pts| pts.as_nanos()), Some(42));
    assert_eq!(session.node(), 7);
}
