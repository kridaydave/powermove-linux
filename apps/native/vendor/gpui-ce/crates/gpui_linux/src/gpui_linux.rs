#![cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;

pub use linux::current_platform;

/// Creates a surface-free wgpu renderer for GPUI's headless app context.
#[cfg(feature = "frame-capture")]
pub fn current_headless_renderer() -> anyhow::Result<Box<dyn gpui::PlatformHeadlessRenderer>> {
    Ok(Box::new(gpui_wgpu::WgpuHeadlessRenderer::new()?))
}
