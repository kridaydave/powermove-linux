//! The desktop this build is running on, behind the seam.
//!
//! Nothing above this file knows a portal exists: it asks a [`Backend`] whether a
//! recording is possible, negotiates one, and runs the frames it is given. This is
//! the backend that answers with D-Bus and PipeWire, and the only one that cannot
//! be checked without them.

use crate::portal::{self, Error, Negotiated, Request, RestoreToken};
use crate::seam::{Backend, Frames};
use crate::{Support, support};

/// The Linux backend: the ScreenCast portal over the session bus, and PipeWire for
/// the frames.
#[derive(Clone, Copy, Debug, Default)]
pub struct System;

/// The desktop this build runs on.
pub fn system() -> System {
    System
}

impl Backend for System {
    fn support(&self) -> Support {
        // The probe is the module-level one the app already reads: it is cached, it
        // runs on a worker of its own, and a bus that could not answer is asked again
        // rather than recorded as a verdict.
        support()
    }

    fn negotiate(
        &self,
        request: &Request,
        token: Option<&RestoreToken>,
    ) -> Result<Negotiated, Error> {
        portal::negotiate(*request, token)
    }

    fn open(&self, granted: &Negotiated) -> Result<Box<dyn Frames>, Error> {
        Ok(Box::new(crate::pipewire::Driver::open(granted)?))
    }
}
