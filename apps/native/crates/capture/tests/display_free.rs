//! What the capture crate answers with no display and no session: a frame's own
//! numbers, the cursor choice, and the desktop probe's settled reading.

use std::time::{Duration, Instant};

use pm_capture::{
    Chunk, ColorMetadata, CursorKinds, Frame, Import, Matrix, NEEDED_VERSION, Pixels, Primaries,
    Range, Support, Transfer, caps, pts, support, supported,
};

/// The four codes a BT.709 limited-range frame reports.
const BT709_LIMITED: (u32, u32, u32, u32) = (1, 5, 3, 2);

fn bt709() -> ColorMetadata {
    let (primaries, transfer, matrix, range) = BT709_LIMITED;
    ColorMetadata::from_spa(primaries, transfer, matrix, range)
}

#[test]
fn a_frame_keeps_its_time_stamp_and_colour() {
    let buffer: Vec<u8> = (0..16).collect();
    let chunk = Chunk {
        offset: 4,
        size: 8,
        stride: 4,
        flags: 0,
    };
    let colour = bt709();
    assert_eq!(colour, ColorMetadata::BT709);

    let frame = Frame::import(&buffer, 16_666_667, chunk, (2, 2), colour)
        .expect("a chunk inside the buffer");

    assert_eq!(frame.clock_ns, 16_666_667);
    assert_eq!(frame.pts(), Some(Duration::from_nanos(16_666_667)));
    assert_eq!(frame.bytes(), Some(&buffer[4..12]));
    assert_eq!(frame.stride, 4);
    assert_eq!(frame.size, (2, 2));
    assert!(!frame.neutral());
    assert_eq!(frame.colour.range, Range::Limited);
    assert_eq!(frame.colour.matrix, Matrix::Bt709);
    assert_eq!(frame.colour.transfer, Transfer::Bt709);
    assert_eq!(frame.colour.primaries, Primaries::Bt709);
}

#[test]
fn a_chunk_offset_wraps_modulo_the_mapping() {
    // `spa_chunk.offset` is defined modulo the data's `maxsize`, so offset 8 in an
    // 8-byte mapping is byte 0, not an out-of-range chunk.
    let buffer = [7u8; 8];
    let chunk = Chunk {
        offset: 8,
        size: 4,
        stride: 4,
        flags: 0,
    };
    let frame =
        Frame::import(&buffer, 0, chunk, (2, 2), ColorMetadata::BT709).expect("a wrapped chunk");

    assert_eq!(frame.bytes(), Some(&buffer[0..4]));
    assert!(!frame.neutral());
}

#[test]
fn a_chunk_size_is_clamped_to_what_the_mapping_holds() {
    let buffer = [3u8; 8];
    let chunk = Chunk {
        offset: 6,
        size: 8,
        stride: 4,
        flags: 0,
    };
    let frame =
        Frame::import(&buffer, 0, chunk, (2, 2), ColorMetadata::BT709).expect("a clamped chunk");

    assert_eq!(frame.bytes(), Some(&buffer[6..8]));
}

#[test]
fn an_empty_chunk_is_a_neutral_frame() {
    let buffer = [0xAAu8; 8];
    let chunk = Chunk {
        offset: 0,
        size: 0,
        stride: 4,
        flags: 1 << 1,
    };
    let frame =
        Frame::import(&buffer, 0, chunk, (2, 2), ColorMetadata::BT709).expect("a neutral chunk");

    assert!(frame.neutral(), "a neutral chunk has no pixels to draw");
    assert_eq!(
        frame.pixels,
        Pixels::Neutral,
        "stale bytes are not the new picture"
    );
}

#[test]
fn a_chunk_that_clamps_to_no_bytes_is_no_picture() {
    let buffer = [0x5Au8; 8];
    let chunk = Chunk {
        offset: 8,
        size: 0,
        stride: 4,
        flags: 0,
    };
    let frame =
        Frame::import(&buffer, 0, chunk, (2, 2), ColorMetadata::BT709).expect("an empty chunk");

    assert_eq!(
        frame.pixels,
        Pixels::Neutral,
        "an empty payload is not a frame of zero bytes"
    );
    assert!(frame.neutral());
}

#[test]
fn a_corrupted_chunk_is_refused() {
    let buffer = [0u8; 8];
    let chunk = Chunk {
        offset: 0,
        size: 8,
        stride: 4,
        flags: 1,
    };
    assert_eq!(
        Frame::import(&buffer, 0, chunk, (2, 2), ColorMetadata::BT709),
        Err(Import::Corrupted)
    );
}

#[test]
fn a_chunk_with_no_stride_is_refused() {
    let buffer = [0u8; 8];
    let chunk = Chunk {
        offset: 0,
        size: 8,
        stride: 0,
        flags: 0,
    };
    assert_eq!(
        Frame::import(&buffer, 0, chunk, (2, 2), ColorMetadata::BT709),
        Err(Import::NoStride)
    );
}

#[test]
fn an_empty_mapping_is_refused() {
    let chunk = Chunk {
        offset: 0,
        size: 8,
        stride: 4,
        flags: 0,
    };
    assert_eq!(
        Frame::import(&[], 0, chunk, (2, 2), ColorMetadata::BT709),
        Err(Import::NoMapping)
    );
}

#[test]
fn an_invalid_or_negative_time_stamp_is_no_time_stamp() {
    assert_eq!(pts(i64::MIN), None, "SPA_TIME_INVALID is i64::MIN");
    assert_eq!(pts(-1), None);
    assert_eq!(pts(0), Some(Duration::ZERO));
    assert_eq!(pts(1_000_000_000), Some(Duration::from_secs(1)));
}

#[test]
fn colour_codes_this_crate_does_not_know_survive() {
    let colour = ColorMetadata::from_spa(77, 78, 79, 80);
    assert_eq!(colour.primaries, Primaries::Unrecognized(77));
    assert_eq!(colour.transfer, Transfer::Unrecognized(78));
    assert_eq!(colour.matrix, Matrix::Unrecognized(79));
    assert_eq!(colour.range, Range::Unrecognized(80));
}

#[cfg(target_os = "linux")]
#[test]
fn the_cursor_falls_back_to_hidden_when_it_is_not_offered() {
    use pm_capture::portal::{Cursor, Request};

    let embedded_only = CursorKinds::EMBEDDED;
    assert_eq!(
        Request::MONITORS.cursor.pick(embedded_only),
        Cursor::Embedded
    );
    assert_eq!(Cursor::Metadata.pick(embedded_only), Cursor::Hidden);
    assert_eq!(
        Cursor::Embedded.pick(CursorKinds::empty()),
        Cursor::Hidden,
        "a portal that advertises nothing has only its default"
    );
}

#[test]
fn persistence_needs_version_four() {
    let caps = |version| pm_capture::Caps {
        version,
        sources: pm_capture::SourceKinds::MONITOR,
        cursors: CursorKinds::EMBEDDED,
    };

    assert!(
        !caps(3).persists(),
        "v3 has no restore_token or persist_mode"
    );
    assert!(caps(4).persists());
    assert!(caps(6).persists());
    assert_eq!(pm_capture::PERSISTS_VERSION, 4);
}

#[cfg(target_os = "linux")]
#[test]
fn the_support_answer_agrees_with_itself() {
    let answer = settled();
    let snapshot = caps();

    assert_eq!(supported(), matches!(answer, Support::Supported(_)));
    assert_eq!(snapshot.is_some(), matches!(answer, Support::Supported(_)));
    if let Some(caps) = snapshot {
        assert!(caps.version >= NEEDED_VERSION);
        assert!(!caps.sources.is_empty());
    }
}

/// The probe publishes from a worker, so an answer read while it runs is
/// `Unknown`. Wait for a terminal one rather than comparing two reads of a value
/// that can change between them.
#[cfg(target_os = "linux")]
fn settled() -> Support {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let answer = support();
        if !matches!(answer, Support::Unknown) {
            return answer;
        }
        assert!(Instant::now() < deadline, "the probe never settled");
        std::thread::sleep(Duration::from_millis(20));
    }
}
