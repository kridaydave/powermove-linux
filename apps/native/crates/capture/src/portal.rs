//! One ScreenCast session: from an empty bus to a stream to pull from.
//!
//! The portal asks the person which source to record, and every call here is one
//! step of that conversation. Before the first of them, the bus is asked whether
//! it has a portal at all: `ashpd` reports a missing one as a very old one, so
//! the version it answers is only worth reading once the name has an owner.
//!
//! Three things about the conversation are easy to get wrong and are handled here
//! rather than by a caller:
//!
//! - The session lives exactly as long as [`Negotiated`] and no longer.
//!   `ashpd`'s `Session` has no `Drop` of its own and its connection is cached,
//!   so a forgotten handle would keep the compositor sharing a screen with nobody
//!   reading it. [`Negotiated::close`] closes it and reports the result; dropping
//!   the value instead closes it best effort on a thread of its own, which never
//!   blocks the dropping thread and cannot nest inside another executor. A
//!   negotiation that fails after the session was created closes it before
//!   returning.
//! - The cursor mode must be one the portal advertised. Asking for one it did not
//!   closes the session, so the offered modes are read first and the choice falls
//!   back to `Hidden`, the portal's own default.
//! - Persistence is a version 4 option. Below it the request runs unremembered —
//!   neither the persist mode nor a token carried in is forwarded — and the
//!   absence of [`Negotiated::restore_token`] is the signal that nothing was
//!   remembered.
//!
//! The restore token is a handle to a permission the person already gave. It is
//! carried in and out of here and kept out of every log: [`Negotiated`]'s `Debug`
//! prints `[redacted]` where it would otherwise be.

use std::os::fd::OwnedFd;

#[cfg(target_os = "linux")]
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
#[cfg(target_os = "linux")]
use ashpd::desktop::{PersistMode, ResponseError, Session};
#[cfg(target_os = "linux")]
use ashpd::enumflags2::BitFlags;

use crate::{Caps, CursorKinds, NEEDED_VERSION, SourceKinds, Unsupported};

/// How long the portal should keep the permission a request grants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Persist {
    /// Ask every time, including the next launch.
    #[default]
    None,
    /// Keep the choice while this process runs: `PersistMode::Application`.
    WhileRunning,
    /// Keep the choice until it is explicitly revoked, which is the only mode that
    /// survives a restart: `PersistMode::ExplicitlyRevoked`, and a version 4
    /// option.
    AcrossLaunches,
}

/// What to ask the portal's dialog for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub sources: SourceKinds,
    /// Whether the person may pick more than one source.
    pub multiple: bool,
    pub cursor: Cursor,
    pub persist: Persist,
}

impl Request {
    /// The whole screen, one stream, the pointer drawn into it, remembered across
    /// launches.
    pub const MONITORS: Self = Self {
        sources: SourceKinds::MONITOR,
        multiple: false,
        cursor: Cursor::Embedded,
        persist: Persist::AcrossLaunches,
    };

    /// The same, asking the portal to remember nothing: the path for a desktop
    /// below version 4, where persistence does not exist.
    pub const MONITORS_ONCE: Self = Self {
        sources: SourceKinds::MONITOR,
        multiple: false,
        cursor: Cursor::Embedded,
        persist: Persist::None,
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

impl Cursor {
    const fn kind(self) -> CursorKinds {
        match self {
            Self::Hidden => CursorKinds::HIDDEN,
            Self::Embedded => CursorKinds::EMBEDDED,
            Self::Metadata => CursorKinds::METADATA,
        }
    }

    /// The mode to ask for, given what the portal advertised. A mode it did not
    /// advertise closes the session, so the choice falls back to `Hidden` — the
    /// portal's own default, and the only mode a version 1 portal has.
    pub const fn pick(self, offered: CursorKinds) -> Self {
        if offered.contains(self.kind()) {
            self
        } else {
            Self::Hidden
        }
    }
}

/// One source the portal selected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stream {
    /// The PipeWire node to pull frames from.
    ///
    /// This is the only handle the portal gives this crate. Since version 6 the
    /// property to target with `PW_KEY_TARGET_OBJECT` is `pipewire-serial`, which
    /// is never reused, and a node id can be after a monitor hotplug or a
    /// suspend — but `ashpd` 0.13.13 drops it: `StreamProperties` keeps only
    /// `id`, `position`, `size`, `source_type` and `mapping_id`
    /// (`ashpd-0.13.13/src/desktop/screencast.rs:354`). A serial can be carried
    /// here only once the dependency keeps it.
    pub node_id: u32,
    /// The portal's own identifier for this stream: unique within the session and,
    /// per the spec, persisting with future sessions restored from a token — which
    /// is what lets a caller tell which monitor this is after a restore. Added in
    /// portal version 4, so it is absent below it.
    pub id: Option<String>,
    /// Where the stream sits in compositor coordinates. Only monitors have one.
    pub position: Option<(i32, i32)>,
    /// The size the portal reported, **in compositor coordinates**: on a scaled
    /// monitor this is not the pixel size of a frame, and the two differ. Allocate
    /// a buffer from the stream's own video format, never from this.
    pub size: Option<(i32, i32)>,
    /// Which of [`SourceKinds`] this came from.
    pub source: Option<SourceKinds>,
}

/// A permission the person already gave, to be handed back to the portal so the
/// next run can skip the dialog.
///
/// It is a bearer token for a screen the person chose to share, so it is kept out
/// of every log: `Debug` prints `[redacted]`, there is no `Display`, and the one
/// way to read it is [`expose`](Self::expose), which is named so a call site that
/// reaches for it looks deliberate.
#[derive(Clone, PartialEq, Eq)]
pub struct RestoreToken(String);

impl RestoreToken {
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    /// The token itself, for the portal and nothing else.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for RestoreToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

/// Closes the portal session a negotiation opened, on the thread that drops it.
type Holder = Box<dyn FnOnce() -> Result<(), Error> + Send>;

/// What a negotiation hands back: the streams, the token, the fd — and the portal
/// session they belong to.
///
/// The session lives exactly as long as this value, and that is the one contract
/// everything here keeps:
///
/// - [`close`](Self::close) closes the session and reports the result, bounded so
///   a hung portal cannot hold the caller.
/// - Dropping the value without calling it closes the session best effort on a
///   thread of its own, so a forgotten session is closed rather than leaked, and
///   the dropping thread never blocks and never nests an executor.
///
/// Because the session has to outlive the frames a caller reads, the parts are
/// lent rather than moved out: take the remote with [`remote`](Self::remote) or
/// [`try_clone_remote`](Self::try_clone_remote), read [`streams`](Self::streams),
/// and keep this value alive until recording stops.
pub struct Negotiated {
    streams: Vec<Stream>,
    /// The token that lets the next run skip the dialog. Never logged.
    ///
    /// `Some` is the honest signal that the portal granted persistence: it is
    /// issued only when the permission was granted, and only for a request made at
    /// [`crate::PERSISTS_VERSION`] or better.
    restore_token: Option<RestoreToken>,
    remote: OwnedFd,
    /// The cursor mode actually asked for, after the portal's own list was read.
    ///
    /// When this differs from the `Request::cursor` that was passed in, the portal
    /// did not offer what was asked for and this fell back to `Cursor::Hidden` — a
    /// recording with no pointer in it. That is a fact the caller has to show: the
    /// crate has no UI to refuse in, so a caller that must not record silently
    /// without a pointer has to compare the two and say so.
    cursor: Cursor,
    holder: Option<Holder>,
}

impl Drop for Negotiated {
    fn drop(&mut self) {
        // Without blocking the caller: a `block_on` here would wait on a D-Bus
        // round trip with no method timeout (zbus leaves it `None`) and would panic
        // outright if the drop happened inside another executor — in a destructor
        // during unwind that aborts the process. A thread of its own has neither
        // problem.
        if let Some(close) = self.holder.take() {
            let _ = std::thread::Builder::new()
                .name("pm-capture-close".into())
                .spawn(move || {
                    let _ = close();
                });
        }
    }
}

impl std::fmt::Debug for Negotiated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Negotiated")
            .field("streams", &self.streams)
            .field("restore_token", &self.restore_token)
            .field("remote", &self.remote)
            .field("cursor", &self.cursor)
            .finish()
    }
}

impl Negotiated {
    /// A grant with nothing to close behind it: what a fake backend hands back, and
    /// what a backend whose session outlives the grant would return.
    pub fn new(
        streams: Vec<Stream>,
        restore_token: Option<RestoreToken>,
        remote: OwnedFd,
        cursor: Cursor,
    ) -> Self {
        Self {
            streams,
            restore_token,
            remote,
            cursor,
            holder: None,
        }
    }

    /// The same grant, with the portal session to close when it ends.
    fn holding(mut self, close: Holder) -> Self {
        self.holder = Some(close);
        self
    }

    /// The sources the portal selected.
    pub fn streams(&self) -> &[Stream] {
        &self.streams
    }

    /// The token for the next run, when the portal granted persistence.
    pub fn restore_token(&self) -> Option<&RestoreToken> {
        self.restore_token.as_ref()
    }

    /// The PipeWire remote to open, for the node ids in [`streams`](Self::streams).
    pub fn remote(&self) -> &OwnedFd {
        &self.remote
    }

    /// A second handle on the same remote, for a consumer that owns its fd.
    pub fn try_clone_remote(&self) -> std::io::Result<OwnedFd> {
        self.remote.try_clone()
    }

    /// The cursor mode actually asked for.
    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    /// Closes the portal session, bounded to five seconds so a portal that has
    /// stopped answering cannot hold the caller: the close runs on a thread of its
    /// own and a timeout is a failure like any other. Dropping the value instead
    /// closes it in the background without waiting.
    pub fn close(mut self) -> Result<(), Error> {
        let Some(close) = self.holder.take() else {
            return Ok(());
        };
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("pm-capture-close".into())
            .spawn(move || {
                let _ = done.send(close().is_ok());
            })
            .map_err(|_| Error::Failed)?;
        match finished.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(true) => Ok(()),
            Ok(false) | Err(_) => Err(Error::Failed),
        }
    }
}

/// The portal's own session handle, kept so the session can be closed rather than
/// left to the connection's lifetime.
#[cfg(target_os = "linux")]
struct Open {
    _screencast: Screencast,
    session: Option<Session<Screencast>>,
}

#[cfg(target_os = "linux")]
impl Open {
    /// The grant's own closer: this is what runs when the value is dropped or
    /// [`Negotiated::close`] is called.
    fn into_holder(mut self) -> Holder {
        Box::new(move || match self.session.take() {
            Some(session) => futures_executor::block_on(session.close()).map_err(|_| Error::Failed),
            None => Ok(()),
        })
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
    /// The request cannot be asked of this desktop as written, so nothing was sent.
    Invalid(Invalid),
}

impl Error {
    /// The one sentence a caller shows.
    pub fn sentence(self) -> String {
        match self {
            Self::Unsupported(reason) => reason.sentence(),
            Self::Refused => "Screen recording was cancelled.".to_owned(),
            Self::Failed => "The screen recording session could not be started.".to_owned(),
            Self::Invalid(why) => why.sentence(),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.sentence())
    }
}

/// A request that cannot be asked of this desktop as written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    /// The request asks for no source at all.
    NoSources,
    /// The request asks for kinds of source this portal does not offer. Nothing is
    /// sent: `SelectSources` closes the session over an unoffered kind.
    NotOffered(SourceKinds),
    /// A restore token was carried in for a request that asks the portal to
    /// remember nothing, which the portal would ignore — and the person would see
    /// the dialog they were told would not appear.
    TokenWithoutPersist,
}

impl Invalid {
    /// The one sentence a caller shows.
    pub fn sentence(self) -> String {
        match self {
            Self::NoSources => {
                "A screen recording was asked for with no source to record.".to_owned()
            }
            Self::NotOffered(kinds) => format!(
                "This desktop does not offer {} sources to record.",
                names(kinds)
            ),
            Self::TokenWithoutPersist => {
                "A saved screen recording choice cannot be reused by a request that keeps nothing."
                    .to_owned()
            }
        }
    }
}

/// A request after the desktop's own answers are applied: what would actually be
/// asked, cursor fallback and persistence gate included.
///
/// This is the whole of "negotiate a restore token and stream parameters" that
/// does not need a bus, kept apart from the portal's conversation so the rules can
/// be held to a test: a desktop below [`crate::PERSISTS_VERSION`] remembers nothing and
/// is not handed a token it could not read; a cursor mode the portal did not
/// advertise falls back to `Hidden`; and a kind of source the portal does not
/// offer is refused before a dialog is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan<'a> {
    pub sources: SourceKinds,
    pub multiple: bool,
    pub cursor: Cursor,
    pub persist: Persist,
    /// The token to send, or `None` when this desktop cannot use one.
    pub token: Option<&'a RestoreToken>,
}

/// The source kinds in `kinds`, as a caller would read them in a sentence.
fn names(kinds: SourceKinds) -> String {
    let mut names = Vec::new();
    for (kind, name) in [
        (SourceKinds::MONITOR, "monitor"),
        (SourceKinds::WINDOW, "window"),
        (SourceKinds::VIRTUAL, "virtual"),
    ] {
        if kinds.contains(kind) {
            names.push(name);
        }
    }
    if names.is_empty() {
        "no".to_owned()
    } else {
        names.join(" or ")
    }
}

/// Applies a desktop's answers to a request.
pub fn plan<'a>(
    request: &Request,
    caps: &Caps,
    token: Option<&'a RestoreToken>,
) -> Result<Plan<'a>, Invalid> {
    if request.sources.is_empty() {
        return Err(Invalid::NoSources);
    }
    let missing = SourceKinds::from_bits(request.sources.bits() & !caps.sources.bits());
    if !missing.is_empty() {
        return Err(Invalid::NotOffered(missing));
    }
    let cursor = request.cursor.pick(caps.cursors);
    if !caps.persists() {
        // Both halves of persistence need version 4. A token from a newer desktop
        // is dropped rather than forwarded to one that would close the session over
        // a key it does not know.
        return Ok(Plan {
            sources: request.sources,
            multiple: request.multiple,
            cursor,
            persist: Persist::None,
            token: None,
        });
    }
    if request.persist == Persist::None && token.is_some() {
        return Err(Invalid::TokenWithoutPersist);
    }
    Ok(Plan {
        sources: request.sources,
        multiple: request.multiple,
        cursor,
        persist: request.persist,
        token,
    })
}

/// Opens a session and negotiates one stream. Blocking: the app runs this on a
/// worker, because the portal's dialog waits on the person.
#[cfg(target_os = "linux")]
pub fn negotiate(
    request: Request,
    restore_token: Option<&RestoreToken>,
) -> Result<Negotiated, Error> {
    // An fd to a remote whose frames cannot be read is worse than a refusal, so
    // the library is asked for here too: a caller that skipped `support()` cannot
    // negotiate a stream it has no way to pull from.
    if let Err(reason) = crate::pipewire::load() {
        return Err(Error::Unsupported(reason));
    }
    futures_executor::block_on(run(request, restore_token))
}

/// The portal's well-known bus name.
#[cfg(target_os = "linux")]
const PORTAL: &str = "org.freedesktop.portal.Desktop";

/// What the bus says about the portal's name right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(target_os = "linux")]
pub(crate) enum Reachable {
    /// Nothing owns the name, and asking for it would not start anything.
    Missing,
    /// Nothing owns the name yet, but the bus would start a portal if asked.
    Activatable,
    /// The name has an owner.
    Owned,
    /// There is no session bus to ask.
    BusAbsent,
    /// The bus is there but could not answer. That is a moment's failure, not a
    /// verdict about the desktop, and the caller must not record it as one.
    CouldNotAsk,
}

/// Asks the bus about the portal's name; `None` when there is no session bus to
/// ask at all.
///
/// This has to be asked separately because `ashpd` cannot answer it:
/// `Proxy::with_connection` reads the interface's `version` property and turns a
/// failed read into `Ok(1)` (`ashpd-0.13.13/src/proxy.rs:104`), so a desktop with
/// no portal arrives looking like a very old one. Ask the bus before believing a
/// version it reports.
///
/// Ownership alone would be too strict — a portal that is installed but not
/// started owns no name and is listed as activatable — and activatable alone would
/// be too loose: it says a portal *could* start, not that one did. So the two are
/// told apart here, and a caller that found `Activatable` asks again once the proxy
/// has had its chance to start it.
#[cfg(target_os = "linux")]
pub(crate) async fn reachable() -> Reachable {
    use ashpd::zbus::{Connection, fdo::DBusProxy, names::BusName};

    let Ok(connection) = Connection::session().await else {
        return Reachable::BusAbsent;
    };
    let Ok(bus) = DBusProxy::new(&connection).await else {
        return Reachable::CouldNotAsk;
    };
    let Ok(name) = BusName::try_from(PORTAL) else {
        return Reachable::CouldNotAsk;
    };
    match bus.name_has_owner(name).await {
        Ok(true) => Reachable::Owned,
        Ok(false) => match bus.list_activatable_names().await {
            Ok(names) => {
                if names
                    .iter()
                    .any(|candidate| candidate.inner().as_str() == PORTAL)
                {
                    Reachable::Activatable
                } else {
                    Reachable::Missing
                }
            }
            Err(_) => Reachable::CouldNotAsk,
        },
        Err(_) => Reachable::CouldNotAsk,
    }
}

#[cfg(target_os = "linux")]
async fn run(request: Request, restore_token: Option<&RestoreToken>) -> Result<Negotiated, Error> {
    let reach = reachable().await;
    match reach {
        Reachable::Missing => return Err(Error::Unsupported(Unsupported::NoPortal)),
        Reachable::BusAbsent => return Err(Error::Unsupported(Unsupported::NoSessionBus)),
        Reachable::CouldNotAsk => return Err(Error::Failed),
        Reachable::Activatable | Reachable::Owned => {}
    }
    let screencast = Screencast::new().await.map_err(opening)?;
    // Asking for the proxy is what activates a portal that was only activatable;
    // if the name is still unowned afterwards, it did not come up.
    if reach == Reachable::Activatable {
        match reachable().await {
            Reachable::Owned => {}
            Reachable::BusAbsent => {
                return Err(Error::Unsupported(Unsupported::NoSessionBus));
            }
            // A second look that could not be taken leaves the question open. It is
            // not "no portal" for a portal that may be starting this moment.
            Reachable::CouldNotAsk => return Err(Error::Failed),
            Reachable::Missing | Reachable::Activatable => {
                return Err(Error::Unsupported(Unsupported::NoPortal));
            }
        }
    }
    let version = screencast.version();
    if version < NEEDED_VERSION {
        return Err(Error::Unsupported(Unsupported::TooOld { version }));
    }

    let cursors = screencast
        .available_cursor_modes()
        .await
        .map(cursor_kinds)
        .unwrap_or_default();
    // The kinds the portal offers are read for the request check, but a failed read
    // is not a refusal: the portal's own `SelectSources` is the authority on what it
    // will take, and the requested kinds are the best answer available here.
    let offered = screencast
        .available_source_types()
        .await
        .map(kinds)
        .unwrap_or(request.sources);
    let caps = Caps {
        version,
        sources: offered,
        cursors,
    };
    // Everything the desktop's own answers decide about the request: which cursor
    // mode is really asked for, whether persistence survives, and whether the token
    // is sent at all. The same function is what a caller can check before showing a
    // dialog.
    let planned = plan(&request, &caps, restore_token).map_err(Error::Invalid)?;

    let session = screencast
        .create_session(Default::default())
        .await
        .map_err(failed)?;
    match negotiate_in(&screencast, &session, &planned).await {
        Ok((streams, restore_token, remote)) => Ok(Negotiated {
            streams,
            restore_token,
            remote,
            cursor: planned.cursor,
            holder: None,
        }
        .holding(
            Open {
                _screencast: screencast,
                session: Some(session),
            }
            .into_holder(),
        )),
        Err(err) => {
            // A session left open after a failed negotiation stays on the portal's
            // books until the process ends, so it is closed here.
            let _ = session.close().await;
            Err(err)
        }
    }
}

#[cfg(target_os = "linux")]
async fn negotiate_in(
    screencast: &Screencast,
    session: &Session<Screencast>,
    planned: &Plan<'_>,
) -> Result<(Vec<Stream>, Option<RestoreToken>, OwnedFd), Error> {
    let options = SelectSourcesOptions::default()
        .set_sources(sources(planned.sources))
        .set_multiple(planned.multiple)
        .set_cursor_mode(cursor_mode(planned.cursor))
        .set_persist_mode(persist_mode(planned.persist))
        .set_restore_token(planned.token.map(RestoreToken::expose));
    // The selection's own outcome lives in the request it returns: a person who
    // dismisses the dialog leaves it `Cancelled`, and dropping the handle would
    // turn that into the generic failure `Start` reports next.
    screencast
        .select_sources(session, options)
        .await
        .map_err(failed)?
        .response()
        .map_err(failed)?;
    let streams = screencast
        .start(session, None, Default::default())
        .await
        .map_err(failed)?
        .response()
        .map_err(failed)?;
    if streams.streams().is_empty() {
        return Err(Error::Unsupported(Unsupported::NoSources));
    }
    let selected = streams.streams().iter().map(stream).collect();
    let restore_token = streams
        .restore_token()
        .map(|token| RestoreToken::new(token.to_owned()));
    let remote = screencast
        .open_pipe_wire_remote(session, Default::default())
        .await
        .map_err(failed)?;
    Ok((selected, restore_token, remote))
}

#[cfg(target_os = "linux")]
fn stream(source: &ashpd::desktop::screencast::Stream) -> Stream {
    Stream {
        node_id: source.pipe_wire_node_id(),
        id: source.id().map(ToOwned::to_owned),
        position: source.position(),
        size: source.size(),
        source: source
            .source_type()
            .map(|kind| kinds(BitFlags::from_flag(kind))),
    }
}

#[cfg(target_os = "linux")]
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
#[cfg(target_os = "linux")]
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

/// Reads the portal's cursor modes into the crate's own set.
#[cfg(target_os = "linux")]
pub(crate) fn cursor_kinds(flags: BitFlags<CursorMode>) -> CursorKinds {
    let mut kinds = CursorKinds::empty();
    for (offered, ours) in [
        (CursorMode::Hidden, CursorKinds::HIDDEN),
        (CursorMode::Embedded, CursorKinds::EMBEDDED),
        (CursorMode::Metadata, CursorKinds::METADATA),
    ] {
        if flags.contains(offered) {
            kinds = kinds.union(ours);
        }
    }
    kinds
}

#[cfg(target_os = "linux")]
fn cursor_mode(mode: Cursor) -> CursorMode {
    match mode {
        Cursor::Hidden => CursorMode::Hidden,
        Cursor::Embedded => CursorMode::Embedded,
        Cursor::Metadata => CursorMode::Metadata,
    }
}

#[cfg(target_os = "linux")]
fn persist_mode(persist: Persist) -> Option<PersistMode> {
    match persist {
        Persist::None => None,
        Persist::WhileRunning => Some(PersistMode::Application),
        Persist::AcrossLaunches => Some(PersistMode::ExplicitlyRevoked),
    }
}

/// A proxy that cannot be built once the bus has answered and the name has an
/// owner: the bus is there, so it is the portal that cannot be used. One answer,
/// matching what `support()` reads in the same place.
#[cfg(target_os = "linux")]
fn opening(_err: ashpd::Error) -> Error {
    Error::Unsupported(Unsupported::NoPortal)
}

#[cfg(target_os = "linux")]
fn failed(err: ashpd::Error) -> Error {
    match err {
        ashpd::Error::Response(ResponseError::Cancelled) => Error::Refused,
        ashpd::Error::PortalNotFound(_) => Error::Unsupported(Unsupported::NoPortal),
        _ => Error::Failed,
    }
}
