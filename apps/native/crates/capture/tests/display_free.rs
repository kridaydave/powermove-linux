//! What the capture crate answers with no display and no session: a frame's own
//! numbers, and whether libpipewire is there to load.

use std::time::Duration;

use pm_capture::{
    Chunk, ColorMetadata, Frame, Import, Matrix, NEEDED_VERSION, Primaries, Range, Support,
    Transfer, caps, pts, support, supported,
};

/// The four codes a BT.709 limited-range frame reports.
const BT709_LIMITED: (u32, u32, u32, u32) = (1, 5, 3, 2);

#[test]
fn a_frame_keeps_its_time_stamp_and_colour() {
    let buffer: Vec<u8> = (0..16).collect();
    let chunk = Chunk {
        offset: 4,
        size: 8,
        stride: 4,
        flags: 0,
    };
    let (primaries, transfer, matrix, range) = BT709_LIMITED;
    let colour = ColorMetadata::from_spa(primaries, transfer, matrix, range);
    assert_eq!(colour, ColorMetadata::BT709);

    let frame = Frame::import(&buffer, 16_666_667, chunk, (2, 2), colour)
        .expect("a chunk inside the buffer imports");

    assert_eq!(frame.pts, Some(Duration::from_nanos(16_666_667)));
    assert_eq!(frame.pixels, &buffer[4..12]);
    assert_eq!(frame.stride, 4);
    assert_eq!(frame.size, (2, 2));
    assert_eq!(frame.colour.range, Range::Limited);
    assert_eq!(frame.colour.matrix, Matrix::Bt709);
    assert_eq!(frame.colour.transfer, Transfer::Bt709);
    assert_eq!(frame.colour.primaries, Primaries::Bt709);
}

#[test]
fn a_chunk_outside_the_buffer_is_refused() {
    let buffer = [0u8; 8];
    let chunk = Chunk {
        offset: 6,
        size: 4,
        stride: 4,
        flags: 0,
    };
    assert_eq!(
        Frame::import(&buffer, 0, chunk, (1, 1), ColorMetadata::BT709),
        Err(Import::OutOfRange)
    );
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
fn a_negative_time_stamp_is_no_time_stamp() {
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
fn pipewire_answers_loaded_or_absent() {
    use pm_capture::Unsupported;
    use pm_capture::pipewire;

    let absent = pipewire::open("libpipewire-0.3.so.0.pm-capture-no-such-library");
    assert_eq!(absent.err(), Some(Unsupported::NoPipeWire));

    match pipewire::load() {
        Ok(library) => {
            let version = library.library();
            assert!(
                !version.is_empty(),
                "a loaded PipeWire reports the version it is"
            );
            assert!(
                version.starts_with(|c: char| c.is_ascii_digit()),
                "the version reads {version}"
            );
        }
        Err(reason) => assert_eq!(reason, Unsupported::NoPipeWire),
    }
}

#[test]
fn the_support_answer_agrees_with_itself() {
    let _started = support();
    let answer = support();

    assert_eq!(supported(), matches!(answer, Support::Supported(_)));
    if let Some(caps) = caps() {
        assert!(caps.version >= NEEDED_VERSION);
        assert!(!caps.sources.is_empty());
    }
}
