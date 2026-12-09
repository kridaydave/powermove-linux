//! One PipeWire connection, one stream per portal source, frames into a sink.
//!
//! This is the only part of the crate that needs a compositor, and it is kept as
//! thin as it can be: every decision — what a format means, when a frame is late,
//! which buffer is mapped — is
//! [`Session`](crate::session::Session)'s. Here there is only the loop, the four
//! callbacks that feed it, and the C contracts behind them.
//!
//! Three shapes the API forces:
//!
//! - `pw_context_connect_fd` takes ownership of the socket it is handed and closes
//!   it on disconnect, so the grant's descriptor is duplicated before it is passed.
//! - A buffer is identified by `pw_buffer::user_data`, which the library writes
//!   through and hands back untouched — the one place an id survives from
//!   `add_buffer` to `process`.
//! - A video buffer's presentation time is not in `spa_buffer`: it is in the
//!   `SPA_META_Header` metadata of the buffer, and a stream that sends none has no
//!   time stamp at all.

use std::ffi::c_void;
use std::os::fd::{IntoRawFd, OwnedFd};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::PipeWire;
use super::abi::{self, Hook, MainLoop, PwBuffer, SpaBuffer, SpaMetaHeader, Stream, StreamEvents};
use super::{Api, pod};
use crate::Unsupported;
use crate::frame::Chunk;
use crate::portal::{Error, Negotiated};
use crate::seam::{End, Frames, Sink};
use crate::session::{Arrival, Memory, Session, Stats, StreamError, VideoFormat};

/// What the stream announces itself as. `media.type` is mandatory here: a stream
/// without it is not a video stream, and a capture node has no default to fall back
/// on.
const PROPERTIES: &std::ffi::CStr = c"media.type = Video\nmedia.category = Capture";

/// The most planes one buffer may offer. A packed video frame has one; the spare
/// room keeps a surprising producer from being truncated silently.
const MAX_PLANES: usize = 4;

/// The streams a grant asked for, ready to run.
pub struct Driver {
    layer: &'static PipeWire,
    remote: OwnedFd,
    sources: Vec<u32>,
    /// What the last run delivered. The sessions live inside `run`, so their counts
    /// are published here as they change and read back afterwards.
    counters: Arc<Counters>,
}

/// A session's counts, in a shape a running loop can write and a caller can read.
#[derive(Default)]
struct Counters {
    frames: AtomicU64,
    neutral: AtomicU64,
    skipped: AtomicU64,
    late: AtomicU64,
    maps: AtomicU64,
}

impl Counters {
    /// Copies a session's counts in. Called once per frame, so every store is
    /// relaxed: these are counters, not a happens-before edge.
    fn publish(&self, stats: Stats) {
        self.frames.store(stats.frames, Ordering::Relaxed);
        self.neutral.store(stats.neutral, Ordering::Relaxed);
        self.skipped.store(stats.skipped, Ordering::Relaxed);
        self.late.store(stats.late, Ordering::Relaxed);
        self.maps.store(stats.maps, Ordering::Relaxed);
    }

    fn read(&self) -> Stats {
        Stats {
            frames: self.frames.load(Ordering::Relaxed),
            neutral: self.neutral.load(Ordering::Relaxed),
            skipped: self.skipped.load(Ordering::Relaxed),
            late: self.late.load(Ordering::Relaxed),
            maps: self.maps.load(Ordering::Relaxed),
        }
    }
}

impl Driver {
    /// Opens the grant's streams. A grant with no source, or a system with no
    /// libpipewire, is an answer here rather than a stream that never produces a
    /// frame.
    pub(crate) fn open(granted: &Negotiated) -> Result<Self, Error> {
        let layer = super::load().map_err(Error::Unsupported)?;
        if granted.streams().is_empty() {
            return Err(Error::Unsupported(Unsupported::NoSources));
        }
        let remote = granted.try_clone_remote().map_err(|_| Error::Failed)?;
        let sources = granted
            .streams()
            .iter()
            .map(|stream| stream.node_id)
            .collect();
        Ok(Self {
            layer,
            remote,
            sources,
            counters: Arc::new(Counters::default()),
        })
    }
}

// Safety: the value owns every pointer it holds — the socket, and (once running)
// the streams and their listener hooks — and hands them out only to the loop it
// runs on its own thread.
unsafe impl Send for Driver {}

impl Frames for Driver {
    fn run(&mut self, sink: &mut dyn Sink) -> End {
        // Safety: `pump` builds and tears down its own loop, and everything it
        // passes to the library is owned by this value or by the hub it creates.
        unsafe { self.pump(sink) }
    }

    fn stats(&self) -> Stats {
        self.counters.read()
    }
}

/// One stream, and the hub it reports to.
struct Link {
    hub: *mut Hub,
    index: usize,
    stream: *mut Stream,
    /// Opaque `spa_hook` storage: the library writes into it and this crate never
    /// reads it, which is also why its layout is not pinned.
    hook: Hook,
    /// Whether the stream has been connected, so a later `UNCONNECTED` is the
    /// compositor going away rather than the state before `connect`.
    connected: bool,
}

/// The state the callbacks share.
struct Hub {
    api: &'static Api,
    loop_: *mut MainLoop,
    /// Where the sessions' counts are published; owned by the driver that is running
    /// this loop, so it outlives every callback.
    counters: *const Counters,
    /// The sink `run` was handed, with its borrow erased for the length of the call.
    ///
    /// A C callback cannot carry a lifetime, so the reference is stored as a raw
    /// pointer whose trait object says `'static`. Nothing dereferences it after
    /// `drive` returns, which is what makes the erasure sound: the borrow that
    /// outlives it is `run`'s own.
    sink: *mut (dyn Sink + 'static),
    /// Boxed because every link's address is handed to the library as a callback
    /// data pointer, and a `Vec` that reallocates would move it.
    #[allow(clippy::vec_box)]
    links: Vec<Box<Link>>,
    sessions: Vec<Session>,
    /// Buffer ids handed to the library through `pw_buffer::user_data`. Starts at
    /// one because zero is NULL.
    next_id: u32,
    end: Option<End>,
}

impl Hub {
    /// Records why the loop is stopping, first answer wins, and stops it.
    fn halt(&mut self, why: End) {
        halt(self.api, self.loop_, &mut self.end, why);
    }
}

/// The same, over fields borrowed separately so a frame can be read out of one
/// session while the loop's own stop flag is written.
fn halt(api: &'static Api, loop_: *mut MainLoop, end: &mut Option<End>, why: End) {
    if end.is_none() {
        *end = Some(why);
        // Safety: `loop_` is the loop this hub runs, which is alive until `run`
        // returns; quitting it from inside a callback is what the API is for.
        unsafe {
            (api.main_loop_quit)(loop_);
        }
    }
}

/// The callbacks a stream reports through. Only the ones this crate acts on are
/// filled; the rest are the library's to leave alone.
static EVENTS: StreamEvents = StreamEvents {
    version: abi::PW_VERSION_STREAM_EVENTS,
    destroy: None,
    state_changed: Some(on_state_changed),
    control_info: None,
    io_changed: None,
    param_changed: Some(on_param_changed),
    add_buffer: Some(on_add_buffer),
    remove_buffer: Some(on_remove_buffer),
    process: Some(on_process),
    drained: None,
    command: None,
    trigger_done: None,
};

impl Driver {
    /// Runs one loop over every source until the streams end, the sink stops them,
    /// or one of them sends something unreadable.
    ///
    /// # Safety
    /// Called once per value, on the thread that is to run the loop.
    unsafe fn pump(&mut self, sink: &mut dyn Sink) -> End {
        let api = &self.layer.api;
        // Safety: `pw_main_loop_new` takes optional properties, and NULL is none.
        let loop_ = unsafe { (api.main_loop_new)(ptr::null()) };
        if loop_.is_null() {
            return End::Lost;
        }
        // Safety: the loop is live until it is destroyed below, and a context keeps
        // only a reference to it.
        let context =
            unsafe { (api.context_new)((api.main_loop_get_loop)(loop_), ptr::null_mut(), 0) };
        if context.is_null() {
            // Safety: nothing was created from this loop.
            unsafe { (api.main_loop_destroy)(loop_) };
            return End::Lost;
        }
        // Safety: both are the objects created just above and destroyed just below.
        let end = unsafe { self.drive(api, loop_, context, sink) };
        // Safety: the context and loop were created in this call and nothing else
        // holds them once the loop has returned.
        unsafe {
            (api.context_destroy)(context);
            (api.main_loop_destroy)(loop_);
        }
        end
    }

    /// # Safety
    /// `loop_` and `context` must be live for the whole call.
    unsafe fn drive(
        &self,
        api: &'static Api,
        loop_: *mut MainLoop,
        context: *mut abi::Context,
        sink: &mut dyn Sink,
    ) -> End {
        let Ok(remote) = self.remote.try_clone() else {
            return End::Lost;
        };
        // Safety: `context` is live, and the socket is the grant's own — handed over
        // so the connection closes it, which is why it is a duplicate.
        let core =
            unsafe { (api.context_connect_fd)(context, remote.into_raw_fd(), ptr::null_mut(), 0) };
        if core.is_null() {
            return End::Lost;
        }
        // Safety: erased only for the length of this call; the hub is dropped before
        // `drive` returns, so the pointer is never used after `sink` stops being
        // borrowed.
        let sink: *mut (dyn Sink + 'static) =
            unsafe { std::mem::transmute::<*mut dyn Sink, *mut (dyn Sink + 'static)>(sink) };
        // Owned through a raw pointer from here: every callback reaches the hub
        // through one, so nothing in this function holds a reference to it at the
        // same time as the library does.
        // Safety: `counters` is the driver's own, and the driver outlives this call.
        let counters = Arc::as_ptr(&self.counters);
        let hub = Box::into_raw(Box::new(Hub {
            api,
            loop_,
            counters,
            sink,
            links: Vec::new(),
            sessions: self
                .sources
                .iter()
                .map(|node| Session::new(*node))
                .collect(),
            next_id: 0,
            end: None,
        }));
        // The formats this crate can read, as the stream's own candidates. A capture
        // node has no default format, so asking for nothing asks for nothing.
        let formats = [VideoFormat::Bgra, VideoFormat::Bgrx];
        let params: Vec<Vec<u8>> = formats
            .iter()
            .map(|format| pod::enum_format(*format))
            .collect();
        let candidates: Vec<*const c_void> = params
            .iter()
            .map(|param| param.as_ptr() as *const c_void)
            .collect();
        for (index, node) in self.sources.iter().enumerate() {
            // Safety: `hub` is the hub created just above.
            if unsafe { (*hub).end.is_some() } {
                break;
            }
            // Safety: `core` is live, and the properties are a string the library
            // parses and takes ownership of. `media.type` is not a default: without
            // it the stream is not a video stream and nothing negotiates a format.
            let stream = unsafe {
                (api.stream_new)(
                    core,
                    c"pm-capture".as_ptr(),
                    (api.properties_new_string)(PROPERTIES.as_ptr()),
                )
            };
            if stream.is_null() {
                // Safety: as above.
                unsafe { (*hub).halt(End::Lost) };
                break;
            }
            let mut link = Box::new(Link {
                hub,
                index,
                stream,
                hook: Hook::new(),
                connected: false,
            });
            // Safety: the hook storage lives in `link`, which outlives the stream it
            // is registered on, and the link is its own callback data.
            unsafe {
                (api.stream_add_listener)(
                    stream,
                    link.hook.as_mut(),
                    &EVENTS,
                    &mut *link as *mut Link as *mut c_void,
                );
            }
            // Safety: `hub` is live, and `link` is in it before the stream can call
            // back into the loop.
            unsafe { (*hub).links.push(link) };
            // Safety: the stream is live, the target is the portal's node, and every
            // candidate pod in `candidates` is a live `param` that outlives this call.
            let connected = unsafe {
                (api.stream_connect)(
                    stream,
                    abi::PW_DIRECTION_INPUT,
                    *node,
                    abi::PW_STREAM_FLAG_AUTOCONNECT,
                    candidates.as_ptr(),
                    candidates.len() as u32,
                )
            };
            if connected < 0 {
                // Safety: as above.
                unsafe { (*hub).halt(End::Lost) };
                break;
            }
        }
        // Safety: `hub` is live and its loop is the one the callbacks quit.
        if unsafe { (*hub).end.is_none() } {
            unsafe { (api.main_loop_run)(loop_) };
        }
        // Safety: every stream in the hub was created above and is destroyed once.
        // The borrow of the link list ends before the library is called, so a
        // callback that fires during teardown writes its own fields of the hub and
        // never aliases this iteration.
        let streams: Vec<*mut Stream> =
            unsafe { (*hub).links.iter().map(|link| link.stream).collect() };
        for stream in streams {
            unsafe { (api.stream_destroy)(stream) };
        }
        // Safety: the core is the connection opened above, disconnected once.
        unsafe {
            (api.core_disconnect)(core);
        }
        // Safety: `hub` is live until it is dropped here.
        let end = unsafe { (*hub).end.unwrap_or(End::Lost) };
        // Safety: the hub was created with `Box::into_raw` above, holds its links
        // until now, and no pointer to it is used past this point.
        unsafe { drop(Box::from_raw(hub)) };
        end
    }
}

/// # Safety
/// `data` is the `Link` this crate registered as the stream's callback data, and is
/// live until the stream is destroyed.
unsafe extern "C" fn on_state_changed(
    data: *mut c_void,
    _old: std::ffi::c_int,
    state: std::ffi::c_int,
    _error: *const std::ffi::c_char,
) {
    // Safety: the pointer was registered above and outlives the stream.
    let link = unsafe { &mut *(data as *mut Link) };
    match state {
        abi::PW_STREAM_STATE_ERROR => {
            // Safety: `link.hub` is the hub that created this link.
            unsafe { (*link.hub).halt(End::Lost) };
        }
        abi::PW_STREAM_STATE_PAUSED | abi::PW_STREAM_STATE_STREAMING => link.connected = true,
        abi::PW_STREAM_STATE_UNCONNECTED if link.connected => {
            // Safety: as above.
            unsafe { (*link.hub).halt(End::Lost) };
        }
        _ => {}
    }
}

/// # Safety
/// As [`on_state_changed`]; `param` is the library's own pod, valid for this call.
unsafe extern "C" fn on_param_changed(data: *mut c_void, id: u32, param: *const c_void) {
    if id != abi::SPA_PARAM_FORMAT || param.is_null() {
        return;
    }
    // Safety: `spa_pod` is a size followed by fields, and the library keeps it alive
    // for the call. The size is the body's, so the pod is eight bytes longer.
    let body = unsafe { *(param as *const u32) };
    // A pod claiming more than a pod may is not a pod: the slice below is built from
    // the library's own word, so it is checked before it is believed.
    if body >= abi::SPA_POD_MAX_SIZE {
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts(param as *const u8, 8 + body as usize) };
    let Some(info) = pod::video_info(bytes) else {
        return;
    };
    // Safety: the pointer was registered above and outlives the stream.
    let link = unsafe { &mut *(data as *mut Link) };
    // Safety: `link.hub` is the hub that created this link.
    let hub = unsafe { &mut *link.hub };
    let index = link.index;
    if let Err(why) = hub.sessions[index].format(info) {
        hub.halt(End::Failed(why));
        return;
    }
    let api = hub.api;
    let stream = link.stream;
    // The format is only half of what a stream has to ask for. Metadata is a request
    // — a consumer that never asks gets `n_metas == 0`, and a video buffer's time
    // stamp, gap mark and corrupt mark all live in `SPA_META_Header` — and the buffer
    // kinds are too, so the producer offers the descriptors this crate can read.
    let meta = pod::meta_header();
    let buffers = pod::buffers();
    let params: [*const c_void; 2] = [meta.as_ptr().cast(), buffers.as_ptr().cast()];
    // Safety: the stream is live for this call and both pods outlive it.
    let updated = unsafe { (api.stream_update_params)(stream, params.as_ptr(), 2) };
    if updated < 0 {
        hub.halt(End::Failed(StreamError::Params));
    }
}

/// # Safety
/// As [`on_state_changed`]; `buffer` is the library's own, valid for this call.
unsafe extern "C" fn on_add_buffer(data: *mut c_void, buffer: *mut PwBuffer) {
    if buffer.is_null() {
        return;
    }
    // Safety: the pointer was registered above and outlives the stream.
    let link = unsafe { &mut *(data as *mut Link) };
    // Safety: `link.hub` is the hub that created this link.
    let hub = unsafe { &mut *link.hub };
    hub.next_id += 1;
    // Ids start at one: the library hands `user_data` back verbatim, and NULL is a
    // buffer that was never labelled.
    let id = hub.next_id;
    // Safety: `buffer` is the library's own buffer for this call.
    unsafe { (*buffer).user_data = id as usize as *mut c_void };
    // Safety: `buffer` is the library's own buffer for this call.
    let memory = unsafe { (*buffer).buffer.as_ref().and_then(|spa| memory_of(spa)) };
    let index = link.index;
    let session = &mut hub.sessions[index];
    match memory {
        Some(memory) => {
            if let Err(why) = session.add_buffer(id, memory) {
                hub.halt(End::Failed(why));
            }
        }
        // A buffer whose memory this crate cannot reach is a stream it cannot read;
        // carrying on would record the wrong picture.
        None => hub.halt(End::Failed(StreamError::Unmapped)),
    }
}

/// # Safety
/// As [`on_state_changed`].
unsafe extern "C" fn on_remove_buffer(data: *mut c_void, buffer: *mut PwBuffer) {
    if buffer.is_null() {
        return;
    }
    // Safety: the pointer was registered above and outlives the stream.
    let link = unsafe { &mut *(data as *mut Link) };
    // Safety: `link.hub` is the hub that created this link.
    let hub = unsafe { &mut *link.hub };
    // Safety: `buffer` is the library's own buffer for this call.
    let id = unsafe { (*buffer).user_data as usize as u32 };
    let index = link.index;
    hub.sessions[index].remove_buffer(id);
}

/// # Safety
/// As [`on_state_changed`].
unsafe extern "C" fn on_process(data: *mut c_void) {
    // Safety: the pointer was registered above and outlives the stream.
    let link = unsafe { &mut *(data as *mut Link) };
    // Safety: `link.hub` is the hub that created this link.
    let hub = unsafe { &mut *link.hub };
    if hub.end.is_some() {
        return;
    }
    let api = hub.api;
    // Safety: the stream is live and its buffers are dequeued one at a time.
    let buffer = unsafe { (api.stream_dequeue)(link.stream) };
    // NULL is "no buffer this cycle", which happens before the first `add_buffer` and
    // after a renegotiation; the stream is not over, so the loop simply comes back.
    let Some(buffer) = std::ptr::NonNull::new(buffer) else {
        return;
    };
    let buffer = buffer.as_ptr();
    // Safety: a dequeued buffer's `spa_buffer` is live until it is queued again.
    let spa = unsafe { (*buffer).buffer.as_ref() };
    let Some(spa) = spa else {
        hub.halt(End::Lost);
        return;
    };
    // Safety: as above; `user_data` is the id written in `on_add_buffer`.
    let id = unsafe { (*buffer).user_data as usize as u32 };
    // Safety: `spa` is live for this call and its metadata is the library's.
    let header = unsafe { header_of(spa) };
    if spa.n_datas == 0 || spa.datas.is_null() {
        // A buffer with no planes is not a frame; the next process callback gets the
        // next one.
        unsafe { (api.stream_queue)(link.stream, buffer) };
        return;
    }
    let mut chunks = [Chunk {
        offset: 0,
        size: 0,
        stride: 0,
        flags: 0,
    }; MAX_PLANES];
    let count = (spa.n_datas as usize).min(MAX_PLANES);
    for (index, slot) in chunks.iter_mut().enumerate().take(count) {
        // Safety: `datas` holds `n_datas` entries, and `count` does not exceed it.
        let data = unsafe { &*spa.datas.add(index) };
        if data.chunk.is_null() {
            continue;
        }
        // Safety: the producer's chunk is live for this call.
        let chunk = unsafe { &*data.chunk };
        *slot = Chunk {
            offset: chunk.offset,
            size: chunk.size,
            stride: chunk.stride,
            flags: chunk.flags,
        };
    }

    let arrival = Arrival {
        clock_ns: header.pts,
        chunks: &chunks[..count],
        gap: header.flags & abi::SPA_META_HEADER_FLAG_GAP != 0,
        corrupted: header.flags & abi::SPA_META_HEADER_FLAG_CORRUPTED != 0,
    };
    // Borrowed separately so a frame can be read out of the session while the hub's
    // own stop flag is written: the two are different fields of one value.
    let Hub {
        sink,
        sessions,
        end,
        api,
        loop_,
        counters,
        ..
    } = hub;
    let index = link.index;
    match sessions[index].take(id, arrival) {
        Ok(Some(frame)) => {
            // Safety: the sink is the one `run` was given, and `frame` borrows the
            // session only for the length of this call.
            if !unsafe { (**sink).frame(frame) } {
                halt(api, *loop_, end, End::Stopped);
            }
        }
        Ok(None) => {}
        Err(why) => halt(api, *loop_, end, End::Failed(why)),
    }
    let total = sessions.iter().fold(Stats::default(), |total, session| {
        total.merge(session.stats())
    });
    // Safety: `counters` is the running driver's own allocation.
    unsafe { (**counters).publish(total) };
    // Safety: the buffer was dequeued above and is queued back exactly once.
    unsafe { (api.stream_queue)(link.stream, buffer) };
}

/// The memory a buffer's first plane describes, or `None` when this crate cannot
/// reach it.
///
/// # Safety
/// `spa` must be the library's live buffer description.
unsafe fn memory_of(spa: &SpaBuffer) -> Option<Memory> {
    if spa.n_datas == 0 || spa.datas.is_null() {
        return None;
    }
    // Safety: `datas` holds `n_datas` entries for the life of the buffer.
    let datas = unsafe { std::slice::from_raw_parts(spa.datas, spa.n_datas as usize) };
    let first = datas.first()?;
    match first.kind {
        abi::SPA_DATA_MEMFD => Some(Memory::Mapped {
            fd: i32::try_from(first.fd).ok()?,
            offset: u64::from(first.mapoffset),
            maxsize: first.maxsize as usize,
        }),
        abi::SPA_DATA_DMABUF => Some(Memory::DmaBuf(
            datas
                .iter()
                .filter_map(|data| i32::try_from(data.fd).ok())
                .collect(),
        )),
        // `SPA_DATA_MemPtr` is memory the producer allocated in this process, which
        // a screencast does not do; without a mapping of its own this crate would
        // have to copy it, so it is reported as unreadable rather than copied.
        abi::SPA_DATA_MEMPTR => None,
        _ => None,
    }
}

/// The buffer's `SPA_META_Header` metadata, which is where a video buffer's
/// presentation time, gap and corruption marks live — none of them is a field on
/// `spa_buffer`. A buffer with no such metadata is a buffer with no time stamp.
///
/// # Safety
/// `spa` must be the library's live buffer description.
unsafe fn header_of(spa: &SpaBuffer) -> Header {
    if spa.n_metas == 0 || spa.metas.is_null() {
        return Header::ABSENT;
    }
    // Safety: `metas` holds `n_metas` entries for the life of the buffer.
    let metas = unsafe { std::slice::from_raw_parts(spa.metas, spa.n_metas as usize) };
    for meta in metas {
        // The size is checked the way spa's own accessor checks it: a header that is
        // smaller than the struct it claims to be is not one.
        if meta.kind == abi::SPA_META_HEADER
            && meta.size as usize >= std::mem::size_of::<SpaMetaHeader>()
            && !meta.data.is_null()
        {
            // Safety: the header metadata is a `spa_meta_header` and this is its
            // type; the library keeps it alive for the buffer's lifetime.
            let header = unsafe { &*(meta.data as *const SpaMetaHeader) };
            return Header {
                pts: header.pts,
                flags: header.flags,
            };
        }
    }
    Header::ABSENT
}

/// The two fields of `spa_meta_header` this crate acts on.
struct Header {
    pts: i64,
    flags: u32,
}

impl Header {
    /// No header metadata at all: no time stamp, no mark.
    const ABSENT: Self = Self {
        pts: abi::SPA_TIME_INVALID,
        flags: 0,
    };
}

#[cfg(test)]
mod tests {
    use super::Counters;
    use crate::session::Stats;

    #[test]
    fn the_counters_a_caller_reads_are_the_ones_a_session_published() {
        let counters = Counters::default();
        let published = Stats {
            frames: 7,
            neutral: 1,
            skipped: 2,
            late: 3,
            maps: 4,
        };
        counters.publish(published);
        assert_eq!(
            counters.read(),
            published,
            "every field lands where it belongs"
        );
    }
}
