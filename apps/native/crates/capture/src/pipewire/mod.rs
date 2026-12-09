//! libpipewire, loaded when it is asked for rather than linked.
//!
//! The portal hands back a node id and a file descriptor, and pulling frames off
//! that without a further copy into userspace needs the C library's own buffers.
//! Linking it would mean an app that cannot start on a box without PipeWire, which
//! is the wrong trade for a feature that must answer "not here" and keep going:
//! the library is `dlopen`ed on first ask, kept for the life of the process, and
//! its absence is one variant of [`Unsupported`] rather than a boot failure.
//!
//! The calls this crate needs are resolved once, when the library is loaded:
//! `pw_init` and `pw_deinit` bracket its own start-up, `pw_get_library_version` is
//! what a report reads back, and the main-loop, context and stream calls are the
//! ones [`driver`] drives. A soname that is present but missing one of them is
//! treated the same as one that is absent, because neither can be used.

pub mod abi;
mod driver;
mod pod;

pub use driver::Driver;

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::{self, NonNull};
use std::sync::OnceLock;

use crate::Unsupported;
use abi::{Context, Core, MainLoop, Properties, PwBuffer, Stream, StreamEvents};

/// The runtime library: the development headers are not needed to load this.
const SONAME: &str = "libpipewire-0.3.so.0";

type Init = unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char);
type Deinit = unsafe extern "C" fn();
type LibraryVersion = unsafe extern "C" fn() -> *const c_char;
type MainLoopNew = unsafe extern "C" fn(*const c_void) -> *mut MainLoop;
type MainLoopGetLoop = unsafe extern "C" fn(*mut MainLoop) -> *mut c_void;
type MainLoopRun = unsafe extern "C" fn(*mut MainLoop) -> c_int;
type MainLoopQuit = unsafe extern "C" fn(*mut MainLoop) -> c_int;
type MainLoopDestroy = unsafe extern "C" fn(*mut MainLoop);
type ContextNew = unsafe extern "C" fn(*mut c_void, *mut Properties, usize) -> *mut Context;
type ContextConnectFd =
    unsafe extern "C" fn(*mut Context, c_int, *mut Properties, usize) -> *mut Core;
type ContextDestroy = unsafe extern "C" fn(*mut Context);
type CoreDisconnect = unsafe extern "C" fn(*mut Core) -> c_int;
type StreamNew = unsafe extern "C" fn(*mut Core, *const c_char, *mut Properties) -> *mut Stream;
type PropertiesNewString = unsafe extern "C" fn(*const c_char) -> *mut Properties;
type StreamConnect =
    unsafe extern "C" fn(*mut Stream, c_int, u32, u32, *const *const c_void, u32) -> c_int;
type StreamAddListener =
    unsafe extern "C" fn(*mut Stream, *mut c_void, *const StreamEvents, *mut c_void);
type StreamUpdateParams = unsafe extern "C" fn(*mut Stream, *const *const c_void, u32) -> c_int;
type StreamDestroy = unsafe extern "C" fn(*mut Stream);
type StreamDequeue = unsafe extern "C" fn(*mut Stream) -> *mut PwBuffer;
type StreamQueue = unsafe extern "C" fn(*mut Stream, *mut PwBuffer) -> c_int;

/// The calls a stream needs, resolved once with the library.
pub(crate) struct Api {
    pub(crate) main_loop_new: MainLoopNew,
    pub(crate) main_loop_get_loop: MainLoopGetLoop,
    pub(crate) main_loop_run: MainLoopRun,
    pub(crate) main_loop_quit: MainLoopQuit,
    pub(crate) main_loop_destroy: MainLoopDestroy,
    pub(crate) context_new: ContextNew,
    pub(crate) context_connect_fd: ContextConnectFd,
    pub(crate) context_destroy: ContextDestroy,
    pub(crate) core_disconnect: CoreDisconnect,
    pub(crate) properties_new_string: PropertiesNewString,
    pub(crate) stream_new: StreamNew,
    pub(crate) stream_connect: StreamConnect,
    pub(crate) stream_add_listener: StreamAddListener,
    pub(crate) stream_update_params: StreamUpdateParams,
    pub(crate) stream_destroy: StreamDestroy,
    pub(crate) stream_dequeue: StreamDequeue,
    pub(crate) stream_queue: StreamQueue,
}

/// The loaded library, kept open for the life of the process.
pub struct PipeWire {
    handle: NonNull<c_void>,
    deinit: Deinit,
    library: String,
    pub(crate) api: Api,
}

// Safety: the handle comes from `dlopen` and is never closed until the process
// ends, and the two functions behind it are PipeWire's own start-up and version
// calls, which the library documents as process-wide.
unsafe impl Send for PipeWire {}
unsafe impl Sync for PipeWire {}

static LOADED: OnceLock<Result<PipeWire, Unsupported>> = OnceLock::new();

/// The system's libpipewire, loaded once, or the reason it cannot be used.
pub fn load() -> Result<&'static PipeWire, Unsupported> {
    LOADED
        .get_or_init(|| open(SONAME))
        .as_ref()
        .map_err(|reason| *reason)
}

/// PipeWire's own version, e.g. `1.6.9`, when it loaded.
pub fn version() -> Option<&'static str> {
    load().ok().map(PipeWire::library)
}

impl PipeWire {
    pub fn library(&self) -> &str {
        &self.library
    }
}

impl Drop for PipeWire {
    fn drop(&mut self) {
        // Safety: `deinit` was resolved from this handle, and `init` ran once.
        unsafe {
            (self.deinit)();
            libc::dlclose(self.handle.as_ptr());
        }
    }
}

/// Loads a named soname. The crate loads [`SONAME`]; the name is a parameter so
/// the absent case can be proved without uninstalling PipeWire, and it stays
/// private to the crate so nothing outside can point `dlopen` at a path it chose.
fn open(soname: &str) -> Result<PipeWire, Unsupported> {
    let name = CString::new(soname).map_err(|_| Unsupported::NoPipeWire)?;
    // Safety: the handle is closed on every path that does not keep it.
    unsafe {
        let handle = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        let handle = NonNull::new(handle).ok_or(Unsupported::NoPipeWire)?;
        let resolved = resolve(handle);
        let (init, deinit, library_version, api) = match resolved {
            Ok(resolved) => resolved,
            Err(reason) => {
                libc::dlclose(handle.as_ptr());
                return Err(reason);
            }
        };
        init(ptr::null_mut(), ptr::null_mut());
        Ok(PipeWire {
            handle,
            deinit,
            library: read(library_version()),
            api,
        })
    }
}

/// # Safety
/// `handle` must be an open `dlopen` handle.
unsafe fn resolve(
    handle: NonNull<c_void>,
) -> Result<(Init, Deinit, LibraryVersion, Api), Unsupported> {
    // Safety: `handle` is open for the whole of this call.
    unsafe {
        let api = Api {
            main_loop_new: symbol(handle, c"pw_main_loop_new")?,
            main_loop_get_loop: symbol(handle, c"pw_main_loop_get_loop")?,
            main_loop_run: symbol(handle, c"pw_main_loop_run")?,
            main_loop_quit: symbol(handle, c"pw_main_loop_quit")?,
            main_loop_destroy: symbol(handle, c"pw_main_loop_destroy")?,
            context_new: symbol(handle, c"pw_context_new")?,
            context_connect_fd: symbol(handle, c"pw_context_connect_fd")?,
            context_destroy: symbol(handle, c"pw_context_destroy")?,
            core_disconnect: symbol(handle, c"pw_core_disconnect")?,
            properties_new_string: symbol(handle, c"pw_properties_new_string")?,
            stream_new: symbol(handle, c"pw_stream_new")?,
            stream_connect: symbol(handle, c"pw_stream_connect")?,
            stream_add_listener: symbol(handle, c"pw_stream_add_listener")?,
            stream_update_params: symbol(handle, c"pw_stream_update_params")?,
            stream_destroy: symbol(handle, c"pw_stream_destroy")?,
            stream_dequeue: symbol(handle, c"pw_stream_dequeue_buffer")?,
            stream_queue: symbol(handle, c"pw_stream_queue_buffer")?,
        };
        Ok((
            symbol(handle, c"pw_init")?,
            symbol(handle, c"pw_deinit")?,
            symbol(handle, c"pw_get_library_version")?,
            api,
        ))
    }
}

/// # Safety
/// `handle` must be an open `dlopen` handle, and `name` a NUL-terminated symbol
/// name that is one of the function types this module declares.
unsafe fn symbol<T: Copy>(handle: NonNull<c_void>, name: &CStr) -> Result<T, Unsupported> {
    let found = unsafe { libc::dlsym(handle.as_ptr(), name.as_ptr()) };
    if found.is_null() {
        return Err(Unsupported::NoPipeWire);
    }
    // Safety: every type this is called with is a function pointer, and a function
    // pointer and a `*mut c_void` are the same size on every target built here.
    debug_assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<*mut c_void>());
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&found) })
}

fn read(text: *const c_char) -> String {
    if text.is_null() {
        return String::new();
    }
    // Safety: `pw_get_library_version` answers with a static NUL-terminated string.
    unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Unsupported;

    #[test]
    fn a_soname_that_is_not_there_is_no_pipewire() {
        assert_eq!(
            open("libpipewire-0.3.so.0.pm-capture-no-such-library").err(),
            Some(Unsupported::NoPipeWire)
        );
    }

    #[test]
    fn pipewire_answers_loaded_or_absent() {
        match load() {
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
}
