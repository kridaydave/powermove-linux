//! libpipewire, loaded when it is asked for rather than linked.
//!
//! The portal hands back a node id and a file descriptor, and pulling frames off
//! that without a further copy into userspace needs the C library's own buffers.
//! Linking it would mean an app that cannot start on a box without PipeWire, which
//! is the wrong trade for a feature that must answer "not here" and keep going:
//! the library is `dlopen`ed on first ask, kept for the life of the process, and
//! its absence is one variant of [`Unsupported`] rather than a boot failure.
//!
//! Only the three calls this crate needs are resolved: `pw_init` and `pw_deinit`
//! bracket the library's own start-up, and `pw_get_library_version` is what a
//! report reads back. A soname that is present but missing one of them is treated
//! the same as one that is absent, because neither can be used.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::{self, NonNull};
use std::sync::OnceLock;

use crate::Unsupported;

/// The runtime library: the development headers are not needed to load this.
const SONAME: &str = "libpipewire-0.3.so.0";

type Init = unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char);
type Deinit = unsafe extern "C" fn();
type LibraryVersion = unsafe extern "C" fn() -> *const c_char;

/// The loaded library, kept open for the life of the process.
pub struct PipeWire {
    handle: NonNull<c_void>,
    deinit: Deinit,
    library: String,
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
        let (init, deinit, library_version) = match resolved {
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
        })
    }
}

/// # Safety
/// `handle` must be an open `dlopen` handle.
unsafe fn resolve(handle: NonNull<c_void>) -> Result<(Init, Deinit, LibraryVersion), Unsupported> {
    // Safety: `handle` is open for the whole of this call.
    unsafe {
        Ok((
            symbol(handle, c"pw_init")?,
            symbol(handle, c"pw_deinit")?,
            symbol(handle, c"pw_get_library_version")?,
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
