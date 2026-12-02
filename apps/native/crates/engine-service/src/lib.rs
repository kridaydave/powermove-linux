//! In-process native rendering and playback. Callers own window presentation.
pub mod audio;
pub mod clock;
pub mod color;
#[cfg(target_os = "macos")]
pub mod compat;
#[cfg(target_os = "macos")]
pub mod export_estimate;
#[cfg(target_os = "macos")]
pub use export_estimate::{ExportEstimate, ExportEstimateState, PresetEstimate};
#[cfg(target_os = "macos")]
mod font_warm;
#[cfg(target_os = "macos")]
pub mod frame_codec;
mod frame_inputs;
pub use frame_inputs::draws_studio;
#[cfg(target_os = "macos")]
pub mod jobs;
#[cfg(target_os = "macos")]
pub mod layers;
pub mod media;
pub mod memory;
pub mod policy;
#[cfg(target_os = "macos")]
mod present;
pub mod qos;
#[cfg(target_os = "macos")]
mod render;
#[cfg(target_os = "macos")]
pub mod render_cache;
#[cfg(target_os = "macos")]
pub mod resources;
#[cfg(target_os = "macos")]
mod scopes;
#[cfg(target_os = "macos")]
pub mod sequence_watch;
#[cfg(target_os = "macos")]
mod settle;
#[cfg(target_os = "macos")]
pub use scopes::ScopeResult;
#[cfg(target_os = "macos")]
mod picker_sample;
pub mod studio;
#[cfg(target_os = "macos")]
pub mod surface;
#[cfg(target_os = "macos")]
pub use surface::{SurfaceQueryKind, SurfaceReply};
#[cfg(target_os = "macos")]
pub mod trace;
pub mod transport;

thread_local! {
    // Studio captures use a separate renderer, reached through the compositor
    // on this same worker. Exact reads and offscreen jobs keep their own policy.
    static MATERIAL_PLAYBACK: std::cell::RefCell<Option<pm_render::media::Interrupt>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(feature = "kernel")]
pub use pm_kernel::document::Snapshot;
/// Standalone CLI snapshot when the optional kernel adapter is disabled.
#[cfg(not(feature = "kernel"))]
#[derive(Clone)]
pub struct Snapshot {
    pub doc_id: u64,
    pub revision: u64,
    pub document: std::sync::Arc<pm_model::Document>,
}
#[cfg(not(feature = "kernel"))]
impl Snapshot {
    pub fn open_comp(&self) -> Option<String> {
        self.document
            .to_value()?
            .as_object()?
            .get("compId")?
            .as_str()
            .map(str::to_owned)
    }
}

#[cfg(all(target_os = "linux", feature = "kernel"))]
pub mod linux_audio;
#[cfg(all(target_os = "linux", feature = "kernel"))]
pub mod linux_viewer;

/// Geometry is normalized to the content viewport. Colours are linear P3 RGBA.
#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OverlayLine {
    pub ends: [f32; 4],
    pub color: [f32; 4],
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug)]
pub struct SurfaceReply {
    pub stamp: crate::policy::Stamp,
    pub time: pm_protocol::common::Ticks,
    pub hit: Option<pm_render::scene3d::provider::SurfaceHit>,
}

#[cfg(target_os = "macos")]
include!("macos.rs");
