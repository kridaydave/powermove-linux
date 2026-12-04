//! Whether a recording can be negotiated here, asked once on a worker.
//!
//! The answer needs a `dlopen` and a trip over the session bus, so it never runs
//! on the frame: the first caller starts the probe and reads [`Support::Unknown`],
//! and every caller after it reads what the probe found. A probe that cannot be
//! started at all answers `NoWorker` rather than leaving the state unknown forever.
//!
//! Two doors, in this order: libpipewire has to be loadable, because a negotiated
//! stream that cannot be read is not a recording; and the ScreenCast portal has to
//! be there at version 3 or better, because that is where multiple streams and the
//! persist mode arrive.

use crate::{Caps, Support, Unsupported};

#[cfg(target_os = "linux")]
use std::sync::{
    OnceLock,
    atomic::{AtomicU8, Ordering},
};

#[cfg(target_os = "linux")]
use crate::SourceKinds;

#[cfg(target_os = "linux")]
const UNPROBED: u8 = 0;
#[cfg(target_os = "linux")]
const PROBING: u8 = 1;
#[cfg(target_os = "linux")]
const KNOWN: u8 = 2;

#[cfg(target_os = "linux")]
static STATE: AtomicU8 = AtomicU8::new(UNPROBED);
#[cfg(target_os = "linux")]
static ANSWER: OnceLock<Support> = OnceLock::new();

/// The answer as it stands now. Starts the probe if nobody has, and answers
/// [`Support::Unknown`] until it lands.
#[cfg(target_os = "linux")]
pub fn support() -> Support {
    warm();
    ANSWER.get().copied().unwrap_or(Support::Unknown)
}

/// Whether a recording can be negotiated here. `false` while the probe runs,
/// which is the honest reading when nobody knows yet.
#[cfg(target_os = "linux")]
pub fn supported() -> bool {
    matches!(support(), Support::Supported(_))
}

/// The portal's version and source kinds, once the probe has landed and found a
/// usable desktop.
#[cfg(target_os = "linux")]
pub fn caps() -> Option<Caps> {
    match support() {
        Support::Supported(caps) => Some(caps),
        Support::Unknown | Support::Unsupported(_) => None,
    }
}

#[cfg(not(target_os = "linux"))]
pub fn support() -> Support {
    Support::Unsupported(Unsupported::Platform)
}

#[cfg(not(target_os = "linux"))]
pub fn supported() -> bool {
    false
}

#[cfg(not(target_os = "linux"))]
pub fn caps() -> Option<Caps> {
    None
}

/// Starts the probe, and does nothing after the first call or while one is in
/// flight.
#[cfg(target_os = "linux")]
fn warm() {
    if STATE
        .compare_exchange(UNPROBED, PROBING, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("pm-capture-probe".into())
        .spawn(|| {
            ANSWER.set(probe()).ok();
            STATE.store(KNOWN, Ordering::Release);
        })
        .is_ok();
    if !spawned {
        ANSWER.set(Support::Unsupported(Unsupported::NoWorker)).ok();
        STATE.store(KNOWN, Ordering::Release);
    }
}

#[cfg(target_os = "linux")]
fn probe() -> Support {
    if let Err(reason) = crate::pipewire::load() {
        return Support::Unsupported(reason);
    }
    futures_executor::block_on(ask())
}

#[cfg(target_os = "linux")]
async fn ask() -> Support {
    use ashpd::desktop::screencast::Screencast;

    let screencast = match Screencast::new().await {
        Ok(screencast) => screencast,
        Err(ashpd::Error::PortalNotFound(_)) => {
            return Support::Unsupported(Unsupported::NoPortal);
        }
        Err(_) => return Support::Unsupported(Unsupported::NoSessionBus),
    };
    let version = screencast.version();
    if version < crate::NEEDED_VERSION {
        return Support::Unsupported(Unsupported::TooOld { version });
    }
    let sources = match screencast.available_source_types().await {
        Ok(flags) => crate::portal::kinds(flags),
        Err(_) => SourceKinds::empty(),
    };
    if sources.is_empty() {
        return Support::Unsupported(Unsupported::NoSources);
    }
    Support::Supported(Caps { version, sources })
}
