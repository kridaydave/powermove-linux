//! Platform Settings host seam.
//!
//! The shared settings model owns keymap data, conflict detection and row
//! facts. A platform host owns only the two pieces of keyboard machinery the
//! model cannot know about: replacing the live key table and putting the next
//! physical key press into recording mode.

pub(crate) trait SettingsHost {
    fn set_keymap(&mut self, table: Vec<pm_shell::keyboard::Binding>);
    fn record_next_key(&mut self, on: bool);
}

#[cfg(target_os = "macos")]
impl SettingsHost for pm_shell::native::Host {
    fn set_keymap(&mut self, table: Vec<pm_shell::keyboard::Binding>) {
        pm_shell::native::Host::set_keymap(self, table);
    }

    fn record_next_key(&mut self, on: bool) {
        pm_shell::native::Host::record_next_key(self, on);
    }
}

/// Linux's host adapter. Key capture itself is routed by the shell editor
/// before menu and command resolution; this object owns the recording mode
/// and applies keymap data to the shared thread-local table every live
/// resolver rebuilds from.
#[cfg(target_os = "linux")]
#[derive(Default)]
pub(crate) struct LinuxSettingsHost {
    recording: bool,
}

#[cfg(target_os = "linux")]
impl LinuxSettingsHost {
    pub(crate) fn recording(&self) -> bool {
        self.recording
    }
}

#[cfg(target_os = "linux")]
impl SettingsHost for LinuxSettingsHost {
    fn set_keymap(&mut self, table: Vec<pm_shell::keyboard::Binding>) {
        pm_shell::keymap::set_current(table);
    }

    fn record_next_key(&mut self, on: bool) {
        self.recording = on;
    }
}
