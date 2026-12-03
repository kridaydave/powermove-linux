//! Private corpus worker. Only the Python driver's allowlisted results are public.

#[cfg(target_os = "macos")]
include!("main_macos.rs");

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("pm-corpus requires the macOS engine-service harness");
}
