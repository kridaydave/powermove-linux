//! The two doors a desktop hides behind, as traits.
//!
//! A recording needs a portal over D-Bus and a PipeWire session, and a CI runner
//! has neither. Everything above these traits is therefore a function of them: a
//! fake backend answers capability questions, hands out a grant and delivers
//! frames from a buffer it made up, so the crate's own rules — what a request may
//! ask for, what the session does with a buffer, how a frame's time and colour
//! reach the caller — are checked without a compositor. The real backend is
//! [`system()`](crate::system), and the only thing that needs a live Wayland session
//! is proving it against a compositor.
//!
//! [`Frames::run`] blocks until the stream ends because it owns PipeWire's main
//! loop; an app runs it on a worker. Frames reach the caller through [`Sink`], and
//! a sink that has had enough answers `false`, which is how a recording stops
//! without a second handle into a thread that is inside a C loop.

use crate::Support;
use crate::frame::Frame;
use crate::portal::{Error, Negotiated, Request, RestoreToken};
use crate::session::{Stats, StreamError};

/// Everything this crate needs from the desktop: whether a recording can be
/// negotiated, the negotiation itself, and the stream it opens.
pub trait Backend: Send + Sync {
    /// What the desktop can give a recording, as it stands now.
    fn support(&self) -> Support;

    /// Asks the person which source to record, and returns the grant.
    ///
    /// `token` is a permission the person gave before, when there is one. A
    /// backend that cannot use it — a portal below the version that has restore
    /// tokens — negotiates without it rather than refusing, and the grant's own
    /// token is absent, which is how a caller learns nothing was remembered.
    fn negotiate(
        &self,
        request: &Request,
        token: Option<&RestoreToken>,
    ) -> Result<Negotiated, Error>;

    /// Opens the streams the grant names. Frames are not delivered until
    /// [`Frames::run`] is called.
    fn open(&self, granted: &Negotiated) -> Result<Box<dyn Frames>, Error>;
}

/// A live capture stream, ready to run.
pub trait Frames: Send {
    /// Pulls frames into `sink` until the stream ends. Blocking: it runs
    /// PipeWire's own loop, so callers run it off the frame that draws.
    fn run(&mut self, sink: &mut dyn Sink) -> End;

    /// What the stream has delivered: how many frames reached the sink, how many the
    /// producer marked neutral, and how many were dropped and why.
    ///
    /// A run holds the stream for its whole length, so this is read after it returns
    /// — including after a stop or a failure, which is exactly when a caller wants to
    /// know what it lost. A stream that has not run reports zeros.
    fn stats(&self) -> Stats;
}

/// Where a stream's frames go.
pub trait Sink {
    /// One frame, borrowed for the length of this call only. Answering `false`
    /// stops the stream, which then returns [`End::Stopped`].
    fn frame(&mut self, frame: Frame<'_>) -> bool;
}

/// Why a stream stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// The sink asked it to, by answering `false`.
    Stopped,
    /// Every source went away: the compositor closed the session, the monitor was
    /// unplugged, or the portal revoked the recording.
    Lost,
    /// The stream sent something this crate could not read, so reading on would
    /// record the wrong picture.
    Failed(StreamError),
}

impl End {
    /// The one sentence a caller shows, or `None` when nothing went wrong.
    pub fn sentence(self) -> Option<String> {
        match self {
            Self::Stopped => None,
            Self::Lost => Some("Screen recording stopped: the shared screen went away.".to_owned()),
            Self::Failed(why) => Some(why.sentence()),
        }
    }
}
