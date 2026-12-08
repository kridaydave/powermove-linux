//! The v4 UI-kit control contract: the portable vocabulary everywhere
//! (`pm_shell::control`), plus the AppKit control host on macOS
//! (`pm_shell::native_control`, which re-exports the same vocabulary).
// The portable contract surface, re-exported on Linux ahead of its callers.
#[allow(unused_imports)]
pub use pm_shell::control::*;
#[cfg(target_os = "macos")]
pub use pm_shell::native_control::*;
