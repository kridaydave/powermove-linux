#![cfg_attr(test, recursion_limit = "256")]

#[cfg(target_os = "linux")]
mod colour_model;
#[cfg(target_os = "linux")]
mod colour_picker;
#[cfg(target_os = "linux")]
mod gizmo;
#[cfg(target_os = "linux")]
mod gizmo_layer;
#[cfg(target_os = "linux")]
#[allow(dead_code, unused_imports)]
mod layer_commands;
mod layer_placement;
mod seams;
#[cfg(target_os = "linux")]
mod shape_tool;
#[cfg(target_os = "linux")]
mod svg_drop;
mod v4_compile;
mod v4_control;
mod v4_menu;

#[cfg(target_os = "linux")]
fn node_number(node: &pm_model::Node) -> Option<f64> {
    node.to_value().as_f64()
}

#[cfg(target_os = "linux")]
fn node_string(node: &pm_model::Node) -> Option<&str> {
    match node.kind() {
        pm_model::NodeKind::String(value) => value.as_str(),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
mod diag;
#[cfg(target_os = "linux")]
mod infinite_drag;
#[cfg(target_os = "linux")]
mod interaction_work;
#[cfg(target_os = "linux")]
mod media_thumbs;
#[cfg(target_os = "linux")]
mod play_range;
#[cfg(target_os = "linux")]
mod shuttle;
#[cfg(target_os = "linux")]
mod skimming;
#[cfg(target_os = "linux")]
mod text_host;
mod timecode;
#[cfg(target_os = "linux")]
mod timeline_surface;
#[cfg(target_os = "linux")]
mod transitions;
mod vector_thumbnail;
mod platform;
#[cfg(target_os = "linux")]
mod waveforms;

#[cfg(target_os = "macos")]
include!("desktop_modules.rs");

#[cfg(target_os = "macos")]
include!("main_macos.rs");

#[cfg(target_os = "linux")]
#[path = "surfaces/dialogs.rs"]
mod dialogs;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod mcp;
#[cfg(target_os = "linux")]
mod render_queue;
#[cfg(target_os = "linux")]
mod surfaces;

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    linux::entry::run()
}
