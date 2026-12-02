#![cfg_attr(test, recursion_limit = "256")]

mod v4_compile;
mod vector_thumbnail;

#[cfg(target_os = "macos")]
include!("desktop_modules.rs");

#[cfg(target_os = "macos")]
include!("main_macos.rs");

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    linux::run()
}
