//! One ScreenCast session: from an empty bus to a stream to pull from.
//!
//! The portal asks the person which source to record, and every call here is one
//! step of that conversation. Version 3 is what the crate negotiates: multiple
//! streams and the persist mode are what a restore token rides on, so the version
//! is checked before a session opens rather than discovered half way through it.
//!
//! The restore token is a handle to a permission the person already gave. It is
//! carried in and out of here and kept out of every log: [`Negotiated`]'s `Debug`
//! prints `[redacted]` where it would otherwise be.

use std::os::fd::OwnedFd;

use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, ResponseError};
use ashpd::enumflags2::BitFlags;

use crate::{NEEDED_VERSION, SourceKinds, Unsupported};

/// What to ask the portal's dialog for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub sources: SourceKinds,
    /// Whether the person may pick more than one source.
    pub multiple: bool,
    pub cursor: Cursor,
    /// Ask the portal to remember this choice, so a later run can reuse it through
    /// a restore token instead of showing the dialog again.
    pub persist: bool,
}

impl Request {
    /// The whole screen, one stream, the pointer drawn into it, remembered.
    pub const MONITORS: Self = Self {
        sources: SourceKinds::MONITOR,
        multiple: false,
        cursor: Cursor::Embedded,
        persist: true,
    };
}

/// How the portal draws the pointer in what it hands over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cursor {
    /// Not in the stream at all.
    Hidden,
    /// Drawn into the frames.
    Embedded,
    /// Sent as stream metadata instead.
    Metadata,
}

/// One source the portal selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stream {
    /// The PipeWire node to pull frames from.
    pub node_id: u32,
    /// The size the portal reported, in pixels.
    pub size: Option<(i32, i32)>,
    /// Which of [`SourceKinds`] this came from.
    pub source: Option<SourceKinds>,
}

/// What a negotiation hands back.
pub struct Negotiated {
    pub streams: Vec<Stream>,
    /// The token that lets the next run skip the dialog, when the portal offered
    /// one. Never logged.
    pub restore_token: Option<String>,
    /// The PipeWire remote to open, for the node ids above.
    pub remote: OwnedFd,
}

impl std::fmt::Debug for Negotiated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Negotiated")
            .field("streams", &self.streams)
            .field(
                "restore_token",
                &self.restore_token.as_ref().map(|_| "[redacted]"),
            )
            .field("remote", &self.remote)
            .finish()
    }
}

/// Why a session did not open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The desktop cannot negotiate a recording at all.
    Unsupported(Unsupported),
    /// The person dismissed the portal's dialog.
    Refused,
    /// The portal, or the back end behind it, failed after negotiation started.
    Failed,
}

impl Error {
    /// The one sentence a caller shows.
    pub fn sentence(self) -> String {
        match self {
            Self::Unsupported(reason) => reason.sentence(),
            Self::Refused => "Screen recording was cancelled.".to_owned(),
            Self::Failed => "The screen recording session could not be started.".to_owned(),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.sentence())
    }
}

/// Opens a session and negotiates one stream. Blocking: the app runs this on a
/// worker, because the portal's dialog waits on the person.
pub fn negotiate(request: Request, restore_token: Option<&str>) -> Result<Negotiated, Error> {
    futures_executor::block_on(run(request, restore_token))
}

async fn run(request: Request, restore_token: Option<&str>) -> Result<Negotiated, Error> {
    let screencast = Screencast::new().await.map_err(opening)?;
    let version = screencast.version();
    if version < NEEDED_VERSION {
        return Err(Error::Unsupported(Unsupported::TooOld { version }));
    }
    let session = screencast
        .create_session(Default::default())
        .await
        .map_err(failed)?;
    let options = SelectSourcesOptions::default()
        .set_sources(sources(request.sources))
        .set_multiple(request.multiple)
        .set_cursor_mode(cursor(request.cursor))
        .set_persist_mode(request.persist.then_some(PersistMode::Application))
        .set_restore_token(restore_token);
    screencast
        .select_sources(&session, options)
        .await
        .map_err(failed)?;
    let streams = screencast
        .start(&session, None, Default::default())
        .await
        .map_err(failed)?
        .response()
        .map_err(failed)?;
    if streams.streams().is_empty() {
        return Err(Error::Unsupported(Unsupported::NoSources));
    }
    let selected = streams.streams().iter().map(stream).collect();
    let remote = screencast
        .open_pipe_wire_remote(&session, Default::default())
        .await
        .map_err(failed)?;
    Ok(Negotiated {
        streams: selected,
        restore_token: streams.restore_token().map(ToOwned::to_owned),
        remote,
    })
}

fn stream(source: &ashpd::desktop::screencast::Stream) -> Stream {
    Stream {
        node_id: source.pipe_wire_node_id(),
        size: source.size(),
        source: source
            .source_type()
            .map(|kind| kinds(BitFlags::from_flag(kind))),
    }
}

fn sources(kinds: SourceKinds) -> BitFlags<SourceType> {
    let mut flags = BitFlags::<SourceType>::empty();
    for (offered, ours) in [
        (SourceType::Monitor, SourceKinds::MONITOR),
        (SourceType::Window, SourceKinds::WINDOW),
        (SourceType::Virtual, SourceKinds::VIRTUAL),
    ] {
        if kinds.contains(ours) {
            flags |= offered;
        }
    }
    flags
}

/// Reads the portal's source kinds into the crate's own set, so a caller never
/// has to hold an `ashpd` type.
pub(crate) fn kinds(flags: BitFlags<SourceType>) -> SourceKinds {
    let mut kinds = SourceKinds::empty();
    for (offered, ours) in [
        (SourceType::Monitor, SourceKinds::MONITOR),
        (SourceType::Window, SourceKinds::WINDOW),
        (SourceType::Virtual, SourceKinds::VIRTUAL),
    ] {
        if flags.contains(offered) {
            kinds = kinds.union(ours);
        }
    }
    kinds
}

fn cursor(mode: Cursor) -> CursorMode {
    match mode {
        Cursor::Hidden => CursorMode::Hidden,
        Cursor::Embedded => CursorMode::Embedded,
        Cursor::Metadata => CursorMode::Metadata,
    }
}

/// A failure before any session exists: no portal, or no bus to reach it on.
fn opening(err: ashpd::Error) -> Error {
    match err {
        ashpd::Error::PortalNotFound(_) => Error::Unsupported(Unsupported::NoPortal),
        _ => Error::Unsupported(Unsupported::NoSessionBus),
    }
}

fn failed(err: ashpd::Error) -> Error {
    match err {
        ashpd::Error::Response(ResponseError::Cancelled) => Error::Refused,
        ashpd::Error::PortalNotFound(_) => Error::Unsupported(Unsupported::NoPortal),
        _ => Error::Failed,
    }
}
