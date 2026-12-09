//! Reading the format pod a stream reports, from bytes rather than from a session.
//!
//! A capture stream reports the format it settled on through `param_changed` as a
//! `SPA_TYPE_Object` pod, and that pod is the only place the pixel size and the
//! colour codes come from — nothing in a buffer carries them. libpipewire's own
//! parser lives in `spa/pod/parser.h` as `static inline` functions, which are not
//! exported symbols a `dlopen`ed build can call, so the walk is here.
//!
//! It is a walk over bytes and nothing else, so it is tested against hand-built
//! pods with no library present: that is the one part of the PipeWire half that a
//! runner can check.

use super::abi;
use crate::frame::ColorMetadata;
use crate::session::{VideoFormat, VideoInfo};

/// `SPA_TYPE_Choice`: a value with several candidates. A configured format reports
/// plain values, and a choice read as if it were one would be its own type code
/// rather than a pixel format — so such a property is left as it defaults to.
const SPA_TYPE_CHOICE: u32 = 19;

/// One pixel format and size, read out of a `SPA_PARAM_Format` pod.
pub(crate) fn video_info(pod: &[u8]) -> Option<VideoInfo> {
    let kind = word(pod, 4)?;
    if kind != abi::SPA_TYPE_OBJECT {
        return None;
    }
    // The object names what it is: a `Format` object is the only one whose
    // properties mean pixel formats.
    if word(pod, 8)? != abi::SPA_TYPE_OBJECT_FORMAT {
        return None;
    }
    // `spa_pod::size` is the body's length, not the pod's: the header is not in it.
    let end = 8 + word(pod, 0)? as usize;
    if end > pod.len() {
        return None;
    }
    // `spa_pod_object_body` is the object's type and id, and the properties follow.
    let mut cursor = 16;
    let mut format = None;
    let mut size = None;
    let mut primaries = 0;
    let mut transfer = 0;
    let mut matrix = 0;
    let mut range = 0;
    let mut modifier = 0u64;
    while cursor + 16 <= end {
        let key = word(pod, cursor)?;
        let value = cursor + 8;
        let length = word(pod, value)? as usize;
        let kind = word(pod, value + 4)?;
        let body = value + 8;
        if body.checked_add(length)? > end {
            return None;
        }
        if kind != SPA_TYPE_CHOICE {
            match (key, kind) {
                (abi::SPA_FORMAT_VIDEO_FORMAT, abi::SPA_TYPE_ID) => {
                    format = word(pod, body);
                }
                (abi::SPA_FORMAT_VIDEO_SIZE, abi::SPA_TYPE_RECTANGLE) => {
                    let width = i32::try_from(word(pod, body)?).ok()?;
                    let height = i32::try_from(word(pod, body + 4)?).ok()?;
                    size = Some((width, height));
                }
                (abi::SPA_FORMAT_VIDEO_COLOR_RANGE, abi::SPA_TYPE_ID) => range = word(pod, body)?,
                (abi::SPA_FORMAT_VIDEO_COLOR_MATRIX, abi::SPA_TYPE_ID) => {
                    matrix = word(pod, body)?;
                }
                (abi::SPA_FORMAT_VIDEO_TRANSFER, abi::SPA_TYPE_ID) => transfer = word(pod, body)?,
                (abi::SPA_FORMAT_VIDEO_PRIMARIES, abi::SPA_TYPE_ID) => {
                    primaries = word(pod, body)?;
                }
                (abi::SPA_FORMAT_VIDEO_MODIFIER, abi::SPA_TYPE_LONG) => {
                    let low = word(pod, body)?;
                    let high = word(pod, body + 4)?;
                    modifier = u64::from(low) | (u64::from(high) << 32);
                }
                _ => {}
            }
        }
        cursor = body + align(length);
    }
    let colour = if primaries == 0 && transfer == 0 && matrix == 0 && range == 0 {
        // A stream that reports no colour at all is a screen, and a screen is
        // BT.709 limited range unless it says otherwise.
        ColorMetadata::BT709
    } else {
        ColorMetadata::from_spa(primaries, transfer, matrix, range)
    };
    Some(VideoInfo {
        format: VideoFormat::from_spa(format?),
        size: size?,
        colour,
        modifier,
    })
}

/// The `SPA_PARAM_EnumFormat` pod a stream is asked with: one candidate pixel
/// format, so the producer picks a layout this crate can read rather than one it
/// would have to be refused for.
///
/// A stream's format is negotiated from these pods, so asking for nothing means
/// accepting whatever the adapter arrives at — which on a capture node with no
/// default is nothing at all. One of these per readable format is passed to
/// `pw_stream_connect` as its alternatives.
pub(crate) fn enum_format(format: VideoFormat) -> Vec<u8> {
    object(
        abi::SPA_PARAM_ENUM_FORMAT,
        abi::SPA_TYPE_OBJECT_FORMAT,
        &[(
            abi::SPA_FORMAT_VIDEO_FORMAT,
            abi::SPA_TYPE_ID,
            format.code().to_ne_bytes().to_vec(),
        )],
    )
}

/// The `SPA_PARAM_Meta` pod that asks for a buffer's `SPA_META_Header`.
///
/// Metadata is a request, not a given: a consumer that never asks gets
/// `spa_buffer::n_metas == 0` and therefore no presentation time at all, because a
/// video buffer's time stamp lives in that header and nowhere else.
pub(crate) fn meta_header() -> Vec<u8> {
    object(
        abi::SPA_PARAM_META,
        abi::SPA_TYPE_OBJECT_PARAM_META,
        &[
            (
                abi::SPA_PARAM_META_TYPE_KEY,
                abi::SPA_TYPE_ID,
                abi::SPA_META_HEADER.to_ne_bytes().to_vec(),
            ),
            (
                abi::SPA_PARAM_META_SIZE_KEY,
                abi::SPA_TYPE_INT,
                abi::SPA_META_HEADER_SIZE.to_ne_bytes().to_vec(),
            ),
        ],
    )
}

/// The `SPA_PARAM_Buffers` pod that names the memory this stream can read: the
/// descriptor kinds `memory_of` knows, and no pointer memory it would have to copy.
pub(crate) fn buffers() -> Vec<u8> {
    let kinds: u32 = (1 << abi::SPA_DATA_MEMFD) | (1 << abi::SPA_DATA_DMABUF);
    object(
        abi::SPA_PARAM_BUFFERS,
        abi::SPA_TYPE_OBJECT_PARAM_BUFFERS,
        &[(
            abi::SPA_PARAM_BUFFERS_DATA_TYPE_KEY,
            abi::SPA_TYPE_INT,
            kinds.to_ne_bytes().to_vec(),
        )],
    )
}

/// A `SPA_TYPE_Object` pod: `spa_pod_object_body` (its object type and the param id
/// it is) followed by properties, each padded to eight bytes as
/// `spa_pod_builder` writes them.
fn object(id: u32, object_type: u32, props: &[(u32, u32, Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend(object_type.to_ne_bytes());
    body.extend(id.to_ne_bytes());
    for (key, kind, value) in props {
        let start = body.len();
        body.extend(key.to_ne_bytes());
        body.extend(0u32.to_ne_bytes());
        body.extend((value.len() as u32).to_ne_bytes());
        body.extend(kind.to_ne_bytes());
        body.extend(value);
        while (body.len() - start) % 8 != 0 {
            body.push(0);
        }
    }
    let mut pod = Vec::new();
    // `spa_pod::size` counts the body — the object header and the properties — and
    // not the eight bytes of `spa_pod` itself.
    pod.extend((body.len() as u32).to_ne_bytes());
    pod.extend(abi::SPA_TYPE_OBJECT.to_ne_bytes());
    pod.extend(body);
    pod
}

/// A little-endian `u32` at `offset`, or `None` when the pod ends first.
fn word(pod: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = pod.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_ne_bytes(bytes))
}

/// Pod bodies are padded to eight bytes.
fn align(length: usize) -> usize {
    length.div_ceil(8) * 8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `SPA_TYPE_OBJECT_FORMAT` pod holding the properties given, as
    /// `spa_pod_builder` would serialise them.
    fn pod(props: &[(u32, u32, Vec<u8>)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (key, kind, value) in props {
            body.extend(key.to_ne_bytes());
            body.extend(0u32.to_ne_bytes());
            body.extend((value.len() as u32).to_ne_bytes());
            body.extend(kind.to_ne_bytes());
            body.extend(value);
            while body.len() % 8 != 0 {
                body.push(0);
            }
        }
        let mut pod = Vec::new();
        // `spa_pod::size` counts the body — the object header written below plus the
        // properties — and not the eight bytes of `spa_pod` itself.
        pod.extend(((body.len() + 8) as u32).to_ne_bytes());
        pod.extend(abi::SPA_TYPE_OBJECT.to_ne_bytes());
        pod.extend(abi::SPA_TYPE_OBJECT_FORMAT.to_ne_bytes());
        pod.extend(abi::SPA_PARAM_FORMAT.to_ne_bytes());
        pod.extend(body);
        pod
    }

    fn id(value: u32) -> Vec<u8> {
        value.to_ne_bytes().to_vec()
    }

    fn long(value: u64) -> Vec<u8> {
        value.to_ne_bytes().to_vec()
    }

    fn size(width: i32, height: i32) -> Vec<u8> {
        let mut bytes = width.to_ne_bytes().to_vec();
        bytes.extend(height.to_ne_bytes());
        bytes
    }

    #[test]
    fn a_bgrx_bt709_pod_reads_back() {
        let bytes = pod(&[
            (abi::SPA_FORMAT_VIDEO_FORMAT, abi::SPA_TYPE_ID, id(12)),
            (
                abi::SPA_FORMAT_VIDEO_SIZE,
                abi::SPA_TYPE_RECTANGLE,
                size(1920, 1080),
            ),
            (abi::SPA_FORMAT_VIDEO_COLOR_RANGE, abi::SPA_TYPE_ID, id(2)),
            (abi::SPA_FORMAT_VIDEO_COLOR_MATRIX, abi::SPA_TYPE_ID, id(3)),
            (abi::SPA_FORMAT_VIDEO_TRANSFER, abi::SPA_TYPE_ID, id(5)),
            (abi::SPA_FORMAT_VIDEO_PRIMARIES, abi::SPA_TYPE_ID, id(1)),
        ]);
        let info = video_info(&bytes).expect("a complete format pod");
        assert_eq!(info.format, VideoFormat::Bgra);
        assert_eq!(info.size, (1920, 1080));
        assert_eq!(info.colour, ColorMetadata::BT709);
    }

    #[test]
    fn a_pod_with_no_colour_props_is_bt709() {
        let bytes = pod(&[
            (abi::SPA_FORMAT_VIDEO_FORMAT, abi::SPA_TYPE_ID, id(8)),
            (
                abi::SPA_FORMAT_VIDEO_SIZE,
                abi::SPA_TYPE_RECTANGLE,
                size(800, 600),
            ),
        ]);
        let info = video_info(&bytes).expect("format and size are all a frame needs");
        assert_eq!(info.format, VideoFormat::Bgrx);
        assert_eq!(info.colour, ColorMetadata::BT709);
    }

    #[test]
    fn a_format_this_crate_cannot_read_keeps_its_code() {
        let bytes = pod(&[
            (abi::SPA_FORMAT_VIDEO_FORMAT, abi::SPA_TYPE_ID, id(2)),
            (
                abi::SPA_FORMAT_VIDEO_SIZE,
                abi::SPA_TYPE_RECTANGLE,
                size(640, 480),
            ),
        ]);
        let info = video_info(&bytes).expect("a pod that parses");
        assert_eq!(info.format, VideoFormat::Unknown(2), "I420 keeps its code");
    }

    #[test]
    fn the_format_a_stream_asks_for_is_a_format_object_it_can_read() {
        let bytes = enum_format(VideoFormat::Bgra);
        let size = u32::from_ne_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!(size, bytes.len() - 8, "the size counts the body");
        assert_eq!(bytes.len(), 40, "a one-word value is padded to eight bytes");
        assert_eq!(
            u32::from_ne_bytes(bytes[4..8].try_into().unwrap()),
            abi::SPA_TYPE_OBJECT
        );
        assert_eq!(
            u32::from_ne_bytes(bytes[8..12].try_into().unwrap()),
            abi::SPA_TYPE_OBJECT_FORMAT
        );
        assert_eq!(
            u32::from_ne_bytes(bytes[12..16].try_into().unwrap()),
            abi::SPA_PARAM_ENUM_FORMAT,
            "an EnumFormat is what a stream is asked with"
        );
        assert_eq!(
            u32::from_ne_bytes(bytes[16..20].try_into().unwrap()),
            abi::SPA_FORMAT_VIDEO_FORMAT
        );
        // The property's value: a four-byte `SPA_TYPE_Id`, then the format code.
        assert_eq!(
            u32::from_ne_bytes(bytes[24..28].try_into().unwrap()),
            4,
            "the value is one word"
        );
        assert_eq!(
            u32::from_ne_bytes(bytes[28..32].try_into().unwrap()),
            abi::SPA_TYPE_ID
        );
        assert_eq!(
            u32::from_ne_bytes(bytes[32..36].try_into().unwrap()),
            12,
            "the BGRA code, as spa numbers it"
        );
    }

    #[test]
    fn the_header_metadata_a_stream_asks_for_is_a_meta_object() {
        let bytes = meta_header();
        assert_eq!(
            u32::from_ne_bytes(bytes[8..12].try_into().unwrap()),
            abi::SPA_TYPE_OBJECT_PARAM_META
        );
        assert_eq!(
            u32::from_ne_bytes(bytes[12..16].try_into().unwrap()),
            abi::SPA_PARAM_META,
            "a metadata request is what makes a time stamp exist"
        );
        // First property: the metadata type, `SPA_META_Header`.
        assert_eq!(
            u32::from_ne_bytes(bytes[16..20].try_into().unwrap()),
            abi::SPA_PARAM_META_TYPE_KEY
        );
        assert_eq!(
            u32::from_ne_bytes(bytes[32..36].try_into().unwrap()),
            abi::SPA_META_HEADER
        );
        // Two properties, each padded to eight bytes, under one object header.
        assert_eq!(bytes.len(), 64);
    }

    #[test]
    fn the_buffers_a_stream_asks_for_are_the_kinds_it_can_read() {
        let bytes = buffers();
        assert_eq!(
            u32::from_ne_bytes(bytes[8..12].try_into().unwrap()),
            abi::SPA_TYPE_OBJECT_PARAM_BUFFERS
        );
        assert_eq!(
            u32::from_ne_bytes(bytes[12..16].try_into().unwrap()),
            abi::SPA_PARAM_BUFFERS
        );
        let mask = u32::from_ne_bytes(bytes[32..36].try_into().unwrap());
        assert_eq!(
            mask,
            (1 << abi::SPA_DATA_MEMFD) | (1 << abi::SPA_DATA_DMABUF),
            "descriptor memory, not a pointer this crate would have to copy"
        );
        assert_eq!(bytes.len(), 40);
    }

    #[test]
    fn a_choice_is_not_read_as_its_type_code() {
        // A `Choice` value's first word is the choice's own type, so reading it as
        // a format would turn a format menu into a pixel format of nonsense.
        let bytes = pod(&[
            (abi::SPA_FORMAT_VIDEO_FORMAT, 19, {
                let mut value = 3u32.to_ne_bytes().to_vec();
                value.extend(0u32.to_ne_bytes());
                value
            }),
            (
                abi::SPA_FORMAT_VIDEO_SIZE,
                abi::SPA_TYPE_RECTANGLE,
                size(640, 480),
            ),
        ]);
        assert!(
            video_info(&bytes).is_none(),
            "a format that is only a menu is not a format"
        );
    }

    #[test]
    fn a_tiled_dma_buf_keeps_its_modifier() {
        const DRM_FORMAT_MOD_INTEL_TILED: u64 = 0x0100_0000_0000_0001;
        let bytes = pod(&[
            (abi::SPA_FORMAT_VIDEO_FORMAT, abi::SPA_TYPE_ID, id(8)),
            (
                abi::SPA_FORMAT_VIDEO_MODIFIER,
                5,
                long(DRM_FORMAT_MOD_INTEL_TILED),
            ),
            (
                abi::SPA_FORMAT_VIDEO_SIZE,
                abi::SPA_TYPE_RECTANGLE,
                size(800, 600),
            ),
        ]);
        let info = video_info(&bytes).expect("a format with a modifier");
        assert_eq!(
            info.modifier, DRM_FORMAT_MOD_INTEL_TILED,
            "a tiled buffer read as linear is a scrambled picture"
        );
    }

    #[test]
    fn a_pod_with_no_modifier_has_none() {
        let bytes = pod(&[
            (abi::SPA_FORMAT_VIDEO_FORMAT, abi::SPA_TYPE_ID, id(8)),
            (
                abi::SPA_FORMAT_VIDEO_SIZE,
                abi::SPA_TYPE_RECTANGLE,
                size(800, 600),
            ),
        ]);
        assert_eq!(video_info(&bytes).expect("a format").modifier, 0);
    }

    #[test]
    fn a_truncated_pod_is_not_a_format() {
        let bytes = pod(&[
            (abi::SPA_FORMAT_VIDEO_FORMAT, abi::SPA_TYPE_ID, id(8)),
            (
                abi::SPA_FORMAT_VIDEO_SIZE,
                abi::SPA_TYPE_RECTANGLE,
                size(800, 600),
            ),
        ]);
        for cut in 0..bytes.len() {
            assert!(
                video_info(&bytes[..cut]).is_none(),
                "the first {cut} bytes are not a complete format"
            );
        }
        assert!(video_info(&bytes).is_some());
    }

    #[test]
    fn a_pod_that_is_not_an_object_is_not_a_format() {
        let mut bytes = pod(&[
            (abi::SPA_FORMAT_VIDEO_FORMAT, abi::SPA_TYPE_ID, id(8)),
            (
                abi::SPA_FORMAT_VIDEO_SIZE,
                abi::SPA_TYPE_RECTANGLE,
                size(800, 600),
            ),
        ]);
        bytes[4..8].copy_from_slice(&4u32.to_ne_bytes());
        assert!(video_info(&bytes).is_none());
    }
}
