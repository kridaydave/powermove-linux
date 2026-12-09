//! The C shapes this crate reads, transcribed from the headers.
//!
//! libpipewire is `dlopen`ed rather than linked, so there is no bindgen and no
//! `build.rs` between these definitions and the library: each one below is copied
//! from the header named beside it, and the size assertions underneath are the
//! guard — a struct that drifts from the ABI fails to compile rather than reading
//! garbage at run time.
//!
//! Every value checked no display and no session.

use std::ffi::{c_char, c_int, c_void};

/// `pipewire/main-loop.h`, opaque.
pub(crate) type MainLoop = c_void;
/// `pipewire/context.h`, opaque.
pub(crate) type Context = c_void;
/// `pipewire/core.h`, opaque.
pub(crate) type Core = c_void;
/// `pipewire/stream.h`, opaque.
pub(crate) type Stream = c_void;
/// `pipewire/properties.h`, opaque.
pub(crate) type Properties = c_void;

/// `spa/buffer/buffer.h`.
#[repr(C)]
pub(crate) struct SpaBuffer {
    pub n_metas: u32,
    pub n_datas: u32,
    pub metas: *mut SpaMeta,
    pub datas: *mut SpaData,
}

/// `spa/buffer/buffer.h`.
#[repr(C)]
pub(crate) struct SpaData {
    pub kind: u32,
    pub flags: u32,
    pub fd: i64,
    pub mapoffset: u32,
    pub maxsize: u32,
    pub data: *mut c_void,
    pub chunk: *mut SpaChunk,
}

/// `spa/buffer/buffer.h`.
#[repr(C)]
pub(crate) struct SpaChunk {
    pub offset: u32,
    pub size: u32,
    pub stride: i32,
    pub flags: i32,
}

/// `spa/buffer/buffer.h`.
#[repr(C)]
pub(crate) struct SpaMeta {
    pub kind: u32,
    pub size: u32,
    pub data: *mut c_void,
}

/// `spa/buffer/meta.h`.
#[repr(C)]
pub(crate) struct SpaMetaHeader {
    pub flags: u32,
    pub offset: u32,
    pub pts: i64,
    pub dts_offset: i64,
    pub seq: u64,
}

/// `pipewire/stream.h`: the handle `pw_stream_dequeue_buffer` lends out. `time` is
/// the cycle time for a capture stream, and the fields before it are stable since
/// 0.3.
#[repr(C)]
pub(crate) struct PwBuffer {
    pub buffer: *mut SpaBuffer,
    pub user_data: *mut c_void,
    pub size: u64,
    pub requested: u64,
    pub time: u64,
}

/// `pipewire/stream.h`: appended to over time, so only the fields up to
/// [`PW_VERSION_STREAM_EVENTS`] are read by a library that understands them.
#[repr(C)]
pub(crate) struct StreamEvents {
    pub version: u32,
    pub destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    pub state_changed: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
    pub control_info: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    pub io_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *mut c_void, u32)>,
    pub param_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    pub add_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    pub remove_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    pub process: Option<unsafe extern "C" fn(*mut c_void)>,
    pub drained: Option<unsafe extern "C" fn(*mut c_void)>,
    pub command: Option<unsafe extern "C" fn(*mut c_void, *const c_void)>,
    pub trigger_done: Option<unsafe extern "C" fn(*mut c_void)>,
}

/// `PW_VERSION_STREAM_EVENTS`, from `pipewire/stream.h`. Version 2 is the layout
/// through `trigger_done`, which is the whole of [`StreamEvents`].
pub(crate) const PW_VERSION_STREAM_EVENTS: u32 = 2;

/// `PW_DIRECTION_INPUT`: a stream that consumes what the node produces.
pub(crate) const PW_DIRECTION_INPUT: c_int = 0;
/// `PW_STREAM_FLAG_AUTOCONNECT`: connect to the target node without a manual link.
pub(crate) const PW_STREAM_FLAG_AUTOCONNECT: u32 = 1 << 0;

/// `PW_STREAM_STATE_ERROR`.
pub(crate) const PW_STREAM_STATE_ERROR: c_int = -1;
/// `PW_STREAM_STATE_UNCONNECTED`.
pub(crate) const PW_STREAM_STATE_UNCONNECTED: c_int = 0;
/// `PW_STREAM_STATE_PAUSED`.
pub(crate) const PW_STREAM_STATE_PAUSED: c_int = 2;
/// `PW_STREAM_STATE_STREAMING`.
pub(crate) const PW_STREAM_STATE_STREAMING: c_int = 3;

/// `SPA_DATA_MemPtr`: the producer's pointer, already in this process.
pub(crate) const SPA_DATA_MEMPTR: u32 = 1;
/// `SPA_DATA_MemFd`: memory behind a descriptor, mapped by the reader.
pub(crate) const SPA_DATA_MEMFD: u32 = 2;
/// `SPA_DATA_DmaBuf`: memory behind a descriptor that is not to be mapped.
pub(crate) const SPA_DATA_DMABUF: u32 = 3;

/// `SPA_META_HEADER_FLAG_GAP`: the buffer is neutral content, the picture stands.
pub(crate) const SPA_META_HEADER_FLAG_GAP: u32 = 1 << 4;
/// `SPA_META_HEADER_FLAG_CORRUPTED`: the producer says these bytes are not to be
/// trusted.
pub(crate) const SPA_META_HEADER_FLAG_CORRUPTED: u32 = 1 << 1;
/// `SPA_META_Header`, where a video buffer's presentation time and marks live.
pub(crate) const SPA_META_HEADER: u32 = 1;
/// `SPA_TIME_INVALID`.
pub(crate) const SPA_TIME_INVALID: i64 = i64::MIN;

/// `SPA_PARAM_Format`, from `spa/param/param.h`.
pub(crate) const SPA_PARAM_FORMAT: u32 = 4;
/// `SPA_PARAM_EnumFormat`: what a stream offers as its candidate formats.
pub(crate) const SPA_PARAM_ENUM_FORMAT: u32 = 3;
/// `SPA_TYPE_OBJECT_Format`: the object a `SPA_PARAM_*Format` pod is.
pub(crate) const SPA_TYPE_OBJECT_FORMAT: u32 = 262_147;
/// `SPA_TYPE_Long`: the type `SPA_FORMAT_VIDEO_modifier` is carried as.
pub(crate) const SPA_TYPE_LONG: u32 = 5;

/// `SPA_FORMAT_VIDEO_format`, a `SPA_TYPE_Id` carrying a `spa_video_format`.
pub(crate) const SPA_FORMAT_VIDEO_FORMAT: u32 = 0x2_0001;
/// `SPA_FORMAT_VIDEO_modifier`, a `SPA_TYPE_Long` that only DMA-BUF formats have.
pub(crate) const SPA_FORMAT_VIDEO_MODIFIER: u32 = 0x2_0002;
/// `SPA_FORMAT_VIDEO_size`, a `SPA_TYPE_Rectangle`.
pub(crate) const SPA_FORMAT_VIDEO_SIZE: u32 = 0x2_0003;
/// `SPA_FORMAT_VIDEO_colorRange`.
pub(crate) const SPA_FORMAT_VIDEO_COLOR_RANGE: u32 = 0x2_000c;
/// `SPA_FORMAT_VIDEO_colorMatrix`.
pub(crate) const SPA_FORMAT_VIDEO_COLOR_MATRIX: u32 = 0x2_000d;
/// `SPA_FORMAT_VIDEO_transferFunction`.
pub(crate) const SPA_FORMAT_VIDEO_TRANSFER: u32 = 0x2_000e;
/// `SPA_FORMAT_VIDEO_colorPrimaries`.
pub(crate) const SPA_FORMAT_VIDEO_PRIMARIES: u32 = 0x2_000f;

/// `SPA_TYPE_Id`.
pub(crate) const SPA_TYPE_ID: u32 = 3;
/// `SPA_TYPE_Rectangle`.
pub(crate) const SPA_TYPE_RECTANGLE: u32 = 10;
/// `SPA_TYPE_Object`.
pub(crate) const SPA_TYPE_OBJECT: u32 = 15;

/// A `spa_hook` whose layout this crate never reads, only lends to the library.
///
/// `spa_hook` is a `spa_list` link plus two pointers and a `spa_callbacks`, which
/// is 48 bytes on every 64-bit target, but its definition has changed across spa
/// releases. Rather than pin one layout, an over-sized, zeroed box is passed where
/// the library writes a hook: zeroing is what the library expects of a fresh hook,
/// and the storage outlives the stream that registered it.
#[repr(C, align(8))]
pub(crate) struct Hook {
    bytes: [u8; 128],
}

impl Hook {
    pub(crate) fn new() -> Self {
        Self { bytes: [0; 128] }
    }

    pub(crate) fn as_mut(&mut self) -> *mut c_void {
        self.bytes.as_mut_ptr().cast()
    }
}

const _: () = {
    assert!(std::mem::size_of::<SpaBuffer>() == 24);
    assert!(std::mem::size_of::<SpaData>() == 40);
    assert!(std::mem::size_of::<SpaChunk>() == 16);
    assert!(std::mem::size_of::<SpaMeta>() == 16);
    assert!(std::mem::size_of::<SpaMetaHeader>() == 32);
    assert!(std::mem::size_of::<PwBuffer>() == 40);
    assert!(std::mem::size_of::<StreamEvents>() == 96);
    assert!(std::mem::size_of::<Hook>() >= 48);
};
