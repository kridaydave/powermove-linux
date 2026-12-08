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

/// The Linux control: the GPUI control core (`pm_shell::control_gpui`),
/// the same state machine the rendered entity dispatches through. The
/// interaction methods (`press`, `toggle`, `choose`, …) mirror what the
/// entity's pointer and keyboard wiring calls.
#[cfg(target_os = "linux")]
pub struct LinuxControl {
    core: pm_shell::control_gpui::ControlCore,
    tokens: pm_design::Tokens,
    sender: async_channel::Sender<Value>,
    receiver: async_channel::Receiver<Value>,
}

#[cfg(target_os = "linux")]
impl LinuxControl {
    pub fn new(spec: pm_shell::control::ControlSpec<'_>, tokens: &pm_design::Tokens) -> Self {
        let (sender, receiver) = async_channel::bounded(32);
        Self {
            core: pm_shell::control_gpui::ControlCore::new(spec),
            tokens: tokens.clone(),
            sender,
            receiver,
        }
    }

    pub fn press(&mut self) {
        let events = self.core.press();
        self.send(events);
    }
    pub fn toggle(&mut self) {
        let events = self.core.toggle();
        self.send(events);
    }
    pub fn choose(&mut self, index: usize) {
        let events = self.core.choose(index);
        self.send(events);
    }
    pub fn choose_segment(&mut self, index: usize) {
        let events = self.core.choose_segment(index);
        self.send(events);
    }
    pub fn end_slide(&mut self) {
        let events = self.core.end_slide();
        self.send(events);
    }
    pub fn slide_to(&mut self, position: f64) {
        self.core.slide_to(position);
    }
    pub fn nudge(&mut self, up: bool) {
        let events = self.core.nudge(up);
        self.send(events);
    }
    pub fn insert_text(&mut self, text: &str) {
        let events = self.core.insert_text(text);
        self.send(events);
    }
    pub fn key_down(&mut self, key: &str, typed: Option<&str>) {
        let events = self.core.key_down(key, typed);
        self.send(events);
    }

    fn send(&mut self, events: Vec<Value>) {
        for event in events {
            let _ = self.sender.try_send(event);
        }
    }
}

#[cfg(target_os = "linux")]
impl PlatformControl for LinuxControl {
    fn spec(&self) -> &ControlSpecData {
        self.core.spec()
    }

    fn set_value(&mut self, value: Value, options: Vec<Value>) {
        self.core.set_value(value, options);
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.core.set_enabled(enabled);
    }

    fn measure(&self) -> (f32, f32) {
        self.core.measure(&self.tokens)
    }

    fn events(&self) -> async_channel::Receiver<Value> {
        self.receiver.clone()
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
