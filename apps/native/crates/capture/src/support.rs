//! Whether a recording can be negotiated here, asked once on a worker.
//!
//! The answer needs a `dlopen` and a trip over the session bus, so it never runs
//! on the frame: the first caller starts the probe and reads [`Support::Unknown`],
//! and every caller after it reads what the probe found. A bus that could not
//! answer leaves the reading `Unknown` and is asked again later — one probe in
//! flight at a time, twice the wait after each failure, up to a minute — because a
//! session bus that is restarting is a moment rather than a verdict. A probe that
//! cannot be started at all answers `NoWorker`.
//!
//! Two doors, in this order: libpipewire has to be loadable, because a negotiated
//! stream that cannot be read is not a recording; and the ScreenCast portal has to
//! be there at version 3 or better, because that is where multiple streams arrive.
//! Persistence is a version 4 option and is answered separately by
//! [`Caps::persists`], not by calling a version 3 desktop unsupported.

use crate::{Caps, Support, Unsupported};

#[cfg(target_os = "linux")]
use std::sync::{
    OnceLock,
    atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering},
};
use std::time::Instant;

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
#[cfg(target_os = "linux")]
static EPOCH: OnceLock<Instant> = OnceLock::new();
/// When the next probe may start, in milliseconds since [`EPOCH`]. A probe that
/// could not read the bus re-arms, and this is what keeps a failing bus from being
/// asked once per caller.
#[cfg(target_os = "linux")]
static RETRY_AT_MS: AtomicU64 = AtomicU64::new(0);
#[cfg(target_os = "linux")]
static ATTEMPTS: AtomicU32 = AtomicU32::new(0);
#[cfg(target_os = "linux")]
const RETRY_START_MS: u64 = 2_000;
#[cfg(target_os = "linux")]
const RETRY_MAX_MS: u64 = 60_000;

#[cfg(target_os = "linux")]
fn now_ms() -> u64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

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
    // One probe at a time: this gate is checked before the CAS, so a caller polling
    // `support()` cannot start a second probe while one is in flight, and a bus
    // that keeps failing is asked at most once a minute rather than once a call.
    if now_ms() < RETRY_AT_MS.load(Ordering::Acquire) {
        return;
    }
    if STATE
        .compare_exchange(UNPROBED, PROBING, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("pm-capture-probe".into())
        .spawn(|| {
            // ashpd panics on this path — `create_session` asserts on the session
            // path it is handed — and an unwind would leave the state at `PROBING`,
            // which pins every later caller to `Unknown`, the one reading the
            // module promises cannot happen.
            let answer = std::panic::catch_unwind(probe)
                .unwrap_or(Support::Unsupported(Unsupported::NoWorker));
            match answer {
                // A reading the bus could not give is not a verdict about this
                // desktop, so nothing is cached and the next call asks again
                // instead of pinning a sentence for the rest of the run.
                Support::Unknown => {
                    let attempts = ATTEMPTS.fetch_add(1, Ordering::AcqRel).saturating_add(1);
                    let wait = RETRY_START_MS
                        .saturating_mul(1u64 << attempts.min(5))
                        .min(RETRY_MAX_MS);
                    RETRY_AT_MS.store(now_ms().saturating_add(wait), Ordering::Release);
                    STATE.store(UNPROBED, Ordering::Release);
                }
                settled => {
                    ATTEMPTS.store(0, Ordering::Release);
                    ANSWER.set(settled).ok();
                    STATE.store(KNOWN, Ordering::Release);
                }
            }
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

    // A portal that is not there reads as version 1 from ashpd, so the version is
    // only worth reading once the bus says the name has an owner.
    let reach = crate::portal::reachable().await;
    match reach {
        crate::portal::Reachable::Missing => {
            return Support::Unsupported(Unsupported::NoPortal);
        }
        crate::portal::Reachable::BusAbsent => {
            return Support::Unsupported(Unsupported::NoSessionBus);
        }
        // The bus exists but did not answer: not a statement about the desktop, so
        // the probe reports that it does not know and will be asked again.
        crate::portal::Reachable::CouldNotAsk => return Support::Unknown,
        crate::portal::Reachable::Activatable | crate::portal::Reachable::Owned => {}
    }
    let screencast = match Screencast::new().await {
        Ok(screencast) => screencast,
        // The bus has answered and the name had an owner, so a proxy that cannot
        // be built is the portal's failure rather than the bus's: the same answer
        // `portal::negotiate` gives, from the same reading.
        Err(_) => return Support::Unsupported(Unsupported::NoPortal),
    };
    // Asking for the proxy is what activates a portal that was only activatable;
    // if the name is still unowned afterwards, it did not come up.
    if reach == crate::portal::Reachable::Activatable {
        match crate::portal::reachable().await {
            crate::portal::Reachable::Owned => {}
            crate::portal::Reachable::CouldNotAsk => return Support::Unknown,
            crate::portal::Reachable::BusAbsent => {
                return Support::Unsupported(Unsupported::NoSessionBus);
            }
            // The portal was asked to start and did not: that is a reading, not a
            // failed read.
            crate::portal::Reachable::Missing | crate::portal::Reachable::Activatable => {
                return Support::Unsupported(Unsupported::NoPortal);
            }
        }
    }
    let version = screencast.version();
    if version < crate::NEEDED_VERSION {
        return Support::Unsupported(Unsupported::TooOld { version });
    }
    let sources = match screencast.available_source_types().await {
        Ok(flags) => crate::portal::kinds(flags),
        // A failed property read says nothing about what the desktop offers, so it
        // is reported as "not known yet" rather than as "offers no sources".
        Err(_) => return Support::Unknown,
    };
    if sources.is_empty() {
        return Support::Unsupported(Unsupported::NoSources);
    }
    // A backend can offer monitor capture and only some cursor modes, so the set
    // is read here and a request picks from it rather than assuming `Embedded`.
    let cursors = match screencast.available_cursor_modes().await {
        Ok(flags) => crate::portal::cursor_kinds(flags),
        // The same rule as the sources: a failed read is not an offer of nothing.
        // An empty set would quietly mean "no pointer mode is available" and drop
        // the cursor from the recording.
        Err(_) => return Support::Unknown,
    };
    Support::Supported(Caps {
        version,
        sources,
        cursors,
    })
}
