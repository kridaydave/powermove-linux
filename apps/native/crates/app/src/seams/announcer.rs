//! Accessibility announcements across platforms. The seam reports
//! capability truthfully: a host that cannot deliver announcements says so
//! rather than pretending, and callers must not treat delivery as
//! guaranteed.
// Seam contracts compile on both platforms ahead of their callers;
// surface migrations consume them in later chunks.
#![allow(dead_code)]

use crate::seams::window::WindowRef;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnnouncementPriority {
    Medium,
    High,
}

pub trait AccessibilityAnnouncer {
    fn announce(&mut self, owner: &WindowRef, text: &str, priority: AnnouncementPriority);
    fn supported(&self) -> bool;
}

/// The macOS announcer: AppKit accessibility announcements on the window,
/// the existing `v4_native` behavior.
#[cfg(target_os = "macos")]
pub struct AppKitAnnouncer;

#[cfg(target_os = "macos")]
impl AccessibilityAnnouncer for AppKitAnnouncer {
    fn announce(&mut self, owner: &WindowRef, text: &str, priority: AnnouncementPriority) {
        crate::v4_native::announce_priority(
            owner.ns_window(),
            text,
            priority == AnnouncementPriority::High,
        );
    }

    fn supported(&self) -> bool {
        true
    }
}

/// The Linux announcer. GPUI's AT-SPI support does not yet deliver live
/// announcements, so this reports no capability and drops nothing silently:
/// callers learn from `supported()` that feedback must reach the user
/// another way (a visible toast). A working AT-SPI announcement path is
/// upstream/platform work tracked in the convergence plan's M12.
#[cfg(target_os = "linux")]
pub struct LinuxAnnouncer;

#[cfg(target_os = "linux")]
impl AccessibilityAnnouncer for LinuxAnnouncer {
    fn announce(&mut self, _owner: &WindowRef, _text: &str, _priority: AnnouncementPriority) {}

    fn supported(&self) -> bool {
        false
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn the_linux_announcer_reports_its_capability_truthfully() {
        let mut announcer = LinuxAnnouncer;
        // No AT-SPI announcement path exists in this chunk; the seam must
        // say so rather than fake delivery.
        assert!(!announcer.supported());
        // Announcing anyway is safe and does not pretend otherwise.
        announcer.announce(&WindowRef::new(0), "done", AnnouncementPriority::High);
        assert!(!announcer.supported());
    }
}
