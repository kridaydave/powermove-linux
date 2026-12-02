#[cfg(target_os = "macos")]
include!("main_macos.rs");

#[cfg(not(target_os = "macos"))]
fn main() -> anyhow::Result<()> {
    anyhow::bail!(
        "The engine service's export worker and benchmarks are unavailable on this platform"
    )
}
