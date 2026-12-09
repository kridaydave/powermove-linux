//! What this desktop can hand over for a screen recording, and the frames it
//! hands back once it can.
//!
//! The crate is the whole of B4 below the app: nothing above it calls it yet, and
//! the window, menu and recorder wiring waits. What it owes a caller is three
//! things and no UI copy:
//!
//! - [`support`], a state readable at any time: unknown until the probe lands,
//!   then supported with the portal's version, its source kinds and its cursor
//!   modes, or unsupported with the reason. [`Unsupported::sentence`] is the
//!   wording, kept here so a caller never invents its own.
//! - [`portal::negotiate`], the ScreenCast session that turns that answer into a
//!   stream: the compositor's question to the person, a restore token that can
//!   outlive the process, the node ids it selected, and the PipeWire remote to
//!   open — and a session handle to close when the recording stops.
//! - [`Frame`], what a stream hands over: when it was taken, where its pixels are
//!   and what colour they are in, with the codes it reported preserved rather than
//!   rounded away.
//!
//! Under those three sits the seam that makes the crate checkable on a machine
//! with no compositor: [`Backend`] answers support, negotiates and opens, and
//! [`Frames`] delivers into a [`Sink`]. [`system()`] is the backend that talks to
//! D-Bus and PipeWire; a test's is a value that answers from memory. Between them
//! sits [`Session`], which is everything the driver decides about a buffer —
//! formats, mappings, time stamps and colour — as a state machine that needs
//! neither.
//!
//! Two absences shape all three. A desktop may have no session bus, no ScreenCast
//! portal, or one below version 3, where multiple streams arrive; persistence —
//! `restore_token` and `persist_mode` — is a version 4 option, so
//! [`Caps::persists`] answers that separately rather than pretending v3 can
//! remember a choice. And a system may have no libpipewire at all, which is why
//! PipeWire is `dlopen`ed rather than linked: an app that links it cannot start on
//! a box that lacks it, and the honest answer there is a sentence, not a failure
//! to launch. The probe answers on a worker of its own and is cached, so the first
//! caller reads `Unknown` and never blocks a frame; a bus that could not answer is
//! asked again later rather than recorded as an answer.

#![deny(unsafe_op_in_unsafe_fn)]

mod frame;
mod mapped;
#[cfg(target_os = "linux")]
pub mod pipewire;
pub mod portal;
mod seam;
pub mod session;
#[cfg(target_os = "linux")]
mod system;

pub use frame::{
    Chunk, ColorMetadata, DmaBufPlane, Frame, Import, Matrix, Pixels, Primaries, Range, Transfer,
    pts,
};
pub use portal::RestoreToken;
pub use seam::{Backend, End, Frames, Sink};
pub use session::{Arrival, Memory, Session, Stats, StreamError, VideoFormat, VideoInfo};

mod support;

pub use support::{caps, support, supported};
#[cfg(target_os = "linux")]
pub use system::system;

/// Multiple streams arrived in the ScreenCast portal's version 3. Below it a
/// recording cannot be negotiated with more than one source.
pub const NEEDED_VERSION: u32 = 3;

/// `restore_token` and `persist_mode` arrived in version 4, so a choice that
/// survives the process needs this version or better. See [`Caps::persists`].
pub const PERSISTS_VERSION: u32 = 4;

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

impl std::ops::BitOr for SourceKinds {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        self.union(other)
    }
}

/// The cursor modes a portal offers, as a set. A backend can offer monitor
/// capture and only some of these, and asking for a mode it did not advertise
/// closes the session — so this is read before a mode is chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CursorKinds(u32);

impl CursorKinds {
    pub const HIDDEN: Self = Self(1 << 0);
    pub const EMBEDDED: Self = Self(1 << 1);
    pub const METADATA: Self = Self(1 << 2);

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
}

impl std::ops::BitOr for CursorKinds {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        self.union(other)
    }
}

/// What the portal answered, once it answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    /// The ScreenCast interface version.
    pub version: u32,
    /// The source kinds it offers.
    pub sources: SourceKinds,
    /// The cursor modes it offers.
    pub cursors: CursorKinds,
}

impl Caps {
    /// Whether a selection can be remembered past this process. `restore_token`
    /// and `persist_mode` arrived in version 4, so below it every run asks again —
    /// which [`portal::negotiate`] reports rather than promising otherwise.
    pub const fn persists(self) -> bool {
        self.version >= PERSISTS_VERSION
    }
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

impl Support {
    /// Why a recording cannot be negotiated here, or `None` when it can or when
    /// that is not known yet. A caller that only needs the sentence reads this
    /// rather than matching the enum.
    pub fn unavailable(self) -> Option<Unsupported> {
        match self {
            Self::Unsupported(reason) => Some(reason),
            Self::Unknown | Self::Supported(_) => None,
        }
    }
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
    /// The portal predates multiple streams.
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
