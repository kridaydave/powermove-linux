//! What this desktop can hand over for a screen recording, and the frame shape
//! it hands back once it can.
//!
//! The crate is the whole of B4's first half: nothing above it calls it yet, and
//! the app's window and menu wiring waits. What it owes a caller is three things
//! and no UI copy:
//!
//! - [`support`], a state readable at any time: unknown until the probe lands,
//!   then supported with the portal's version and source kinds, or unsupported
//!   with the reason. [`Unsupported::sentence`] is the wording, kept here so a
//!   caller never invents its own.
//! - [`portal::negotiate`], the ScreenCast session that turns that answer into a
//!   stream: one pipe to the compositor's dialog, a restore token that survives
//!   the next run, the node ids it selected, and the PipeWire remote to open.
//! - [`Frame`], what a stream hands over: when it was taken and what colour it
//!   is in, with the codes it reported preserved rather than rounded away.
//!
//! Two absences shape all three. A desktop may have no session bus, no ScreenCast
//! portal, or one below version 3, where multiple streams and the persist mode a
//! restore token rides on arrive; and a system may have no libpipewire at all.
//! The second is why PipeWire is `dlopen`ed rather than linked: an app that links
//! it cannot start on a box that lacks it, and the honest answer there is a
//! sentence, not a failure to launch. The probe answers on a worker of its own
//! and is cached, so the first caller reads `Unknown` and never blocks a frame.

#![deny(unsafe_op_in_unsafe_fn)]

mod frame;
#[cfg(target_os = "linux")]
pub mod pipewire;
#[cfg(target_os = "linux")]
pub mod portal;

pub use frame::{Chunk, ColorMetadata, Frame, Import, Matrix, Primaries, Range, Transfer, pts};

mod support;

pub use support::{caps, support, supported};

/// Multiple streams and the persist mode arrived together in the ScreenCast
/// portal's version 3. Below it a recording cannot be negotiated as asked.
pub const NEEDED_VERSION: u32 = 3;

/// The kinds of source a portal can offer, as a set: the portal reports them as
/// a bit flag, and the recorder's source list reads them the same way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SourceKinds(u32);

impl SourceKinds {
    pub const MONITOR: Self = Self(1 << 0);
    pub const WINDOW: Self = Self(1 << 1);
    pub const VIRTUAL: Self = Self(1 << 2);

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether `Monitor` is among the kinds offered, which is what a whole-screen
    /// recording needs.
    pub const fn monitors(self) -> bool {
        self.contains(Self::MONITOR)
    }
}

/// What the portal answered, once it answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    /// The ScreenCast interface version.
    pub version: u32,
    /// The source kinds it offers.
    pub sources: SourceKinds,
}

/// The answer, in the three states a caller can be in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    /// The probe has not landed yet. The first caller sees this; a caller after
    /// the probe reads the answer.
    Unknown,
    /// A recording can be negotiated here.
    Supported(Caps),
    /// It cannot, and this is why.
    Unsupported(Unsupported),
}

/// Why a recording cannot be negotiated here. Each of these is a clean answer to
/// the caller rather than an error to explain: the desktop either offers the
/// route or it does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsupported {
    /// This build targets a platform with no ScreenCast route.
    Platform,
    /// The probe could not be started, so nothing is known.
    NoWorker,
    /// libpipewire cannot be loaded, so even a negotiated stream cannot be read.
    NoPipeWire,
    /// There is no session bus to ask for a screen cast.
    NoSessionBus,
    /// The session bus has no `org.freedesktop.portal.ScreenCast`.
    NoPortal,
    /// The portal predates multiple streams and the persist mode.
    TooOld { version: u32 },
    /// The portal offers no source kinds at all.
    NoSources,
}

impl Unsupported {
    /// The one sentence a caller shows. Kept beside the state so the wording and
    /// the reading cannot drift apart.
    pub fn sentence(self) -> String {
        match self {
            Self::Platform => "Screen recording is not available on this system.".to_owned(),
            Self::NoWorker => {
                "Screen recording could not be checked here: no worker to ask on.".to_owned()
            }
            Self::NoPipeWire => {
                "Screen recording needs PipeWire, and this system has none that can be loaded."
                    .to_owned()
            }
            Self::NoSessionBus => {
                "Screen recording needs a session bus, and there is none to ask.".to_owned()
            }
            Self::NoPortal => {
                "This desktop has no ScreenCast portal, so there is nothing to record through."
                    .to_owned()
            }
            Self::TooOld { version } => format!(
                "This desktop's ScreenCast portal is version {version}, and recording needs {NEEDED_VERSION}."
            ),
            Self::NoSources => {
                "This desktop's ScreenCast portal offers no sources to record.".to_owned()
            }
        }
    }
}

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.sentence())
    }
}
