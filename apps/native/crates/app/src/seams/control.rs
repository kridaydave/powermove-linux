//! Portable control contract: one object per hosted control, built from a
//! [`ControlSpecData`]. Values stay `serde_json::Value` — the v4 surface
//! contract carries strings, numbers, booleans, indices and key events
//! through that one model-driven shape.
//!
//! macOS implements this vocabulary with the AppKit control host
//! (`pm_shell::native_control::NativeControl`), whose events reach surfaces
//! as GPUI entity events; moving it behind an object-safe trait is not a
//! move-only change because its event channel is entity-internal, so the
//! trait object is introduced with the Linux implementation and macOS
//! callers keep the entity API until their migration chunk.
// Seam contracts compile on both platforms ahead of their callers;
// surface migrations consume them in later chunks.
#![allow(dead_code)]

use pm_shell::control::ControlSpecData;
use serde_json::Value;

/// One hosted control of the v4 vocabulary.
pub trait PlatformControl {
    fn spec(&self) -> &ControlSpecData;
    fn set_value(&mut self, value: Value, options: Vec<Value>);
    fn set_enabled(&mut self, enabled: bool);
    fn measure(&self) -> (f32, f32);
    /// The control's events: a pop-up's row value, a switch's state, a
    /// segment's index, a field's text and its `{"key": …}` navigation.
    fn events(&self) -> async_channel::Receiver<Value>;
}

/// The Linux control: the GPUI control handle (`pm_shell::control_gpui`),
/// the one ownership chain of the control's state machine and event
/// channel. The handle is driven headless until the surface draws it;
/// `into_handle` then moves the same core and channel into the
/// `GpuiControl` entity, so the events this object's receiver reports keep
/// flowing when the pointer and keyboard drive the rendered control.
#[cfg(target_os = "linux")]
pub struct LinuxControl {
    handle: pm_shell::control_gpui::ControlHandle,
}

#[cfg(target_os = "linux")]
impl LinuxControl {
    pub fn new(spec: pm_shell::control::ControlSpec<'_>, tokens: &pm_design::Tokens) -> Self {
        Self {
            handle: pm_shell::control_gpui::ControlHandle::new(spec, tokens),
        }
    }

    /// The control's ownership chain, moved into `GpuiControl::new` when
    /// the surface draws it. The entity is the control from then on; the
    /// events channel and the state machine carry over unchanged.
    pub fn into_handle(self) -> pm_shell::control_gpui::ControlHandle {
        self.handle
    }

    pub fn press(&mut self) {
        self.handle.press();
    }
    pub fn toggle(&mut self) {
        self.handle.toggle();
    }
    pub fn choose(&mut self, index: usize) {
        self.handle.choose(index);
    }
    pub fn choose_segment(&mut self, index: usize) {
        self.handle.choose_segment(index);
    }
    pub fn end_slide(&mut self) {
        self.handle.end_slide();
    }
    pub fn slide_to(&mut self, position: f64) {
        self.handle.slide_to(position);
    }
    pub fn nudge(&mut self, up: bool) {
        self.handle.nudge(up);
    }
    pub fn insert_text(&mut self, text: &str) {
        self.handle.insert_text(text);
    }
    pub fn key_down(&mut self, key: &str, typed: Option<&str>) {
        self.handle.key_down(key, typed);
    }
}

#[cfg(target_os = "linux")]
impl PlatformControl for LinuxControl {
    fn spec(&self) -> &ControlSpecData {
        self.handle.core.spec()
    }

    fn set_value(&mut self, value: Value, options: Vec<Value>) {
        self.handle.core.set_value(value, options);
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.handle.core.set_enabled(enabled);
    }

    fn measure(&self) -> (f32, f32) {
        self.handle.core.measure(&self.handle.tokens)
    }

    fn events(&self) -> async_channel::Receiver<Value> {
        self.handle.receiver.clone()
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use pm_shell::control::Kind;
    use serde_json::json;

    fn tokens() -> pm_design::Tokens {
        pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default())
    }

    #[test]
    fn the_linux_control_reports_the_contract_events() {
        let mut data = ControlSpecData::new(Kind::Popup, "Format", "f", json!("a"));
        data.options = vec![
            json!({"label":"Alpha","v":"a"}),
            json!({"label":"Beta","v":"b"}),
        ];
        let mut control = LinuxControl::new(data.as_spec(), &tokens());
        let events = control.events();
        control.press();
        control.choose(1);
        assert_eq!(events.try_recv(), Ok(json!("b")));
        control.set_value(json!("a"), vec![json!({"label":"Alpha","v":"a"})]);
        assert_eq!(control.spec().value, json!("a"));
        control.set_enabled(false);
        control.choose(0);
        assert!(
            events.try_recv().is_err(),
            "a disabled control sends nothing"
        );
        let (width, height) = control.measure();
        assert!(width > 0. && height > 0.);
    }
}
