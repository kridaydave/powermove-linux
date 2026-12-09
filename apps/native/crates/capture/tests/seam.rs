//! The whole portal conversation, checked against fakes.
//!
//! A runner has no session bus, no portal and no PipeWire session, so the portal
//! and the stream live behind [`Backend`] and its two halves are replaced here by
//! values that answer from memory. What is left to check is what the crate itself
//! decides: which requests are refused before a dialog is shown, which cursor mode
//! a desktop really gets asked for, whether a restore token is carried in and out,
//! what a caller sees when the person dismisses the dialog, and how a frame's time
//! and colour reach a sink.

use std::os::fd::OwnedFd;
use std::sync::Mutex;

use pm_capture::portal::{
    self, Cursor, Error, Invalid, Negotiated, Persist, Plan, Request, Stream,
};
use pm_capture::{
    Arrival, Backend, Caps, Chunk, ColorMetadata, CursorKinds, End, Frame, Frames, Memory, Pixels,
    RestoreToken, Session, Sink, SourceKinds, StreamError, Support, Unsupported, VideoFormat,
    VideoInfo,
};

/// A desktop that answers what it is told to.
struct Fake {
    support: Support,
    /// What `negotiate` answers, or `None` to record the call and grant one stream.
    answer: Mutex<Option<Result<Negotiated, Error>>>,
    /// What the last `negotiate` was asked, so a test can read the token back.
    asked: Mutex<Option<(Request, Option<String>)>>,
    /// Whether opening the grant works.
    opens: bool,
}

impl Fake {
    fn new(support: Support) -> Self {
        Self {
            support,
            answer: Mutex::new(None),
            asked: Mutex::new(None),
            opens: true,
        }
    }

    fn refusing(error: Error) -> Self {
        let fake = Self::new(Support::Supported(caps(4)));
        *fake.answer.lock().unwrap() = Some(Err(error));
        fake
    }

    fn asked(&self) -> Option<(Request, Option<String>)> {
        self.asked.lock().unwrap().clone()
    }
}

impl Backend for Fake {
    fn support(&self) -> Support {
        self.support
    }

    fn negotiate(
        &self,
        request: &Request,
        token: Option<&RestoreToken>,
    ) -> Result<Negotiated, Error> {
        *self.asked.lock().unwrap() =
            Some((*request, token.map(|token| token.expose().to_owned())));
        if let Some(answer) = self.answer.lock().unwrap().take() {
            return answer;
        }
        Ok(grant())
    }

    fn open(&self, _granted: &Negotiated) -> Result<Box<dyn Frames>, Error> {
        if !self.opens {
            return Err(Error::Failed);
        }
        Ok(Box::new(Recording {
            frames: vec![(0, 1), (16_666_667, 2)],
            end: None,
            delivered: pm_capture::Stats::default(),
        }))
    }
}

fn caps(version: u32) -> Caps {
    Caps {
        version,
        sources: SourceKinds::MONITOR | SourceKinds::WINDOW,
        cursors: CursorKinds::EMBEDDED | CursorKinds::HIDDEN,
    }
}

/// A grant naming one monitor on node 7, with a real descriptor behind it.
fn grant() -> Negotiated {
    grant_with(Cursor::Embedded)
}

/// The same grant, carrying the cursor mode a plan settled on.
fn grant_with(cursor: Cursor) -> Negotiated {
    Negotiated::new(
        vec![Stream {
            node_id: 7,
            id: Some("1".to_owned()),
            position: Some((0, 0)),
            size: Some((1920, 1080)),
            source: Some(SourceKinds::MONITOR),
        }],
        None,
        nothing(),
        cursor,
    )
}

/// An open descriptor with nothing behind it: a grant only has to hand one on.
fn nothing() -> OwnedFd {
    std::fs::File::open("/dev/null")
        .expect("/dev/null opens")
        .into()
}

/// A stream that plays a fixed set of frames and then ends.
#[derive(Default)]
struct Recording {
    frames: Vec<(i64, u8)>,
    end: Option<End>,
    delivered: pm_capture::Stats,
}

impl Frames for Recording {
    fn stats(&self) -> pm_capture::Stats {
        self.delivered
    }

    fn run(&mut self, sink: &mut dyn Sink) -> End {
        for (clock_ns, level) in self.frames.clone() {
            let bytes = vec![level; 16];
            let frame = Frame::import(
                &bytes,
                clock_ns,
                Chunk {
                    offset: 0,
                    size: 16,
                    stride: 8,
                    flags: 0,
                },
                (2, 2),
                ColorMetadata::BT709,
            )
            .expect("a frame the importer accepts");
            self.delivered.frames += 1;
            if !sink.frame(frame) {
                return End::Stopped;
            }
        }
        self.end.unwrap_or(End::Lost)
    }
}

/// A sink that keeps what it was handed and stops after `stops_after`.
struct Collector {
    seen: Vec<(i64, ColorMetadata, Vec<u8>)>,
    stops_after: usize,
}

impl Sink for Collector {
    fn frame(&mut self, frame: Frame<'_>) -> bool {
        self.seen.push((
            frame.clock_ns,
            frame.colour,
            frame.bytes().unwrap_or_default().to_vec(),
        ));
        self.seen.len() < self.stops_after
    }
}

fn collector(stops_after: usize) -> Collector {
    Collector {
        seen: Vec::new(),
        stops_after,
    }
}

#[test]
fn a_desktop_with_no_portal_says_so() {
    let fake = Fake::new(Support::Unsupported(Unsupported::NoPortal));
    assert_eq!(fake.support(), Support::Unsupported(Unsupported::NoPortal));
    assert_eq!(
        fake.support().unavailable(),
        Some(Unsupported::NoPortal),
        "a caller can name the reason without matching the enum"
    );
}

#[test]
fn a_desktop_that_is_still_being_asked_is_unknown_not_unsupported() {
    let fake = Fake::new(Support::Unknown);
    assert_eq!(fake.support(), Support::Unknown);
    assert_eq!(
        fake.support().unavailable(),
        None,
        "a probe that has not landed is not a verdict"
    );
}

#[test]
fn capabilities_carry_what_the_desktop_offers() {
    let fake = Fake::new(Support::Supported(caps(5)));
    let Support::Supported(caps) = fake.support() else {
        panic!("the fake answers supported");
    };
    assert_eq!(caps.version, 5);
    assert!(caps.sources.monitors());
    assert!(caps.sources.contains(SourceKinds::WINDOW));
    assert!(caps.persists());
}

#[test]
fn a_request_for_a_kind_of_source_the_desktop_does_not_offer_is_refused() {
    let monitors_only = Caps {
        version: 4,
        sources: SourceKinds::MONITOR,
        cursors: CursorKinds::HIDDEN,
    };
    let request = Request {
        sources: SourceKinds::MONITOR | SourceKinds::VIRTUAL,
        multiple: false,
        cursor: Cursor::Hidden,
        persist: Persist::None,
    };
    let refusal = portal::plan(&request, &monitors_only, None).expect_err("virtual is not offered");
    assert_eq!(refusal, Invalid::NotOffered(SourceKinds::VIRTUAL));
    assert!(
        refusal.sentence().contains("does not offer"),
        "the sentence names the refusal: {}",
        refusal.sentence()
    );
}

#[test]
fn a_request_with_no_source_is_refused() {
    let request = Request {
        sources: SourceKinds::empty(),
        multiple: false,
        cursor: Cursor::Hidden,
        persist: Persist::None,
    };
    assert_eq!(
        portal::plan(&request, &caps(4), None),
        Err(Invalid::NoSources)
    );
}

#[test]
fn a_token_is_carried_in_and_the_persist_mode_travels_with_it() {
    let token = RestoreToken::new("keep-me");
    let request = Request {
        sources: SourceKinds::MONITOR,
        multiple: false,
        cursor: Cursor::Embedded,
        persist: Persist::AcrossLaunches,
    };
    let plan = portal::plan(&request, &caps(4), Some(&token)).expect("a v4 desktop takes a token");
    assert_eq!(plan.token.map(RestoreToken::expose), Some("keep-me"));
    assert_eq!(plan.persist, Persist::AcrossLaunches);
}

#[test]
fn a_desktop_below_version_four_is_not_handed_a_token_it_cannot_read() {
    let token = RestoreToken::new("keep-me");
    let request = Request {
        sources: SourceKinds::MONITOR,
        multiple: false,
        cursor: Cursor::Embedded,
        persist: Persist::AcrossLaunches,
    };
    let plan = portal::plan(&request, &caps(3), Some(&token)).expect("v3 still records");
    assert_eq!(plan.token, None, "nothing is sent that v3 cannot read");
    assert_eq!(plan.persist, Persist::None, "and nothing is remembered");
}

#[test]
fn a_token_for_a_request_that_keeps_nothing_is_a_caller_mistake() {
    let token = RestoreToken::new("keep-me");
    let request = Request {
        sources: SourceKinds::MONITOR,
        multiple: false,
        cursor: Cursor::Embedded,
        persist: Persist::None,
    };
    assert_eq!(
        portal::plan(&request, &caps(4), Some(&token)),
        Err(Invalid::TokenWithoutPersist)
    );
}

#[test]
fn a_cursor_mode_the_desktop_did_not_offer_falls_back_to_hidden() {
    let request = Request {
        sources: SourceKinds::MONITOR,
        multiple: false,
        cursor: Cursor::Metadata,
        persist: Persist::None,
    };
    let plan = portal::plan(&request, &caps(4), None).expect("a plan");
    assert_eq!(plan.cursor, Cursor::Hidden);
    assert_eq!(
        grant_with(plan.cursor).cursor(),
        Cursor::Hidden,
        "the mode the plan settled on is the one a grant reports"
    );
}

#[test]
fn a_restore_token_never_prints_itself() {
    let token = RestoreToken::new("s3cret-token");
    assert_eq!(token.expose(), "s3cret-token");
    assert_eq!(format!("{token:?}"), "[redacted]");
    let granted = Negotiated::new(
        vec![Stream {
            node_id: 7,
            id: None,
            position: None,
            size: None,
            source: Some(SourceKinds::MONITOR),
        }],
        Some(token),
        nothing(),
        Cursor::Hidden,
    );
    let printed = format!("{granted:?}");
    assert!(
        !printed.contains("s3cret-token"),
        "a grant's Debug must not carry the token: {printed}"
    );
    assert!(printed.contains("redacted"), "and says so: {printed}");
}

#[test]
fn a_dismissed_dialog_is_the_callers_word_for_it() {
    let fake = Fake::refusing(Error::Refused);
    let error = fake
        .negotiate(&Request::MONITORS, None)
        .expect_err("the fake refuses");
    assert_eq!(error, Error::Refused);
    assert_eq!(error.sentence(), "Screen recording was cancelled.");
}

#[test]
fn a_desktop_with_no_pipewire_refuses_before_anything_else() {
    let fake = Fake::refusing(Error::Unsupported(Unsupported::NoPipeWire));
    let error = fake
        .negotiate(&Request::MONITORS, None)
        .expect_err("the fake refuses");
    assert_eq!(
        error.sentence(),
        "Screen recording needs PipeWire, and this system has none that can be loaded."
    );
}

#[test]
fn the_grant_a_backend_hands_back_keeps_its_sources() {
    let fake = Fake::new(Support::Supported(caps(4)));
    let granted = fake.negotiate(&Request::MONITORS, None).expect("a grant");
    assert_eq!(granted.streams().len(), 1);
    assert_eq!(granted.streams()[0].node_id, 7);
    assert_eq!(granted.cursor(), Cursor::Embedded);
    assert_eq!(granted.restore_token(), None);
    granted.close().expect("a grant with no session closes");
}

#[test]
fn frames_reach_a_sink_with_their_time_and_colour() {
    let fake = Fake::new(Support::Supported(caps(4)));
    let granted = fake.negotiate(&Request::MONITORS, None).expect("a grant");
    let mut frames = fake.open(&granted).expect("a stream");
    let mut sink = collector(10);
    // The stream plays its two frames and runs out.
    assert_eq!(frames.run(&mut sink), End::Lost);
    assert_eq!(sink.seen.len(), 2);
    assert_eq!(sink.seen[1].0, 16_666_667, "the producer's own clock");
    assert_eq!(sink.seen[1].1, ColorMetadata::BT709);
    assert_eq!(sink.seen[1].2, vec![2u8; 16]);
}

#[test]
fn a_stream_reports_what_it_delivered_and_a_caller_can_read_it() {
    let mut recording = Recording {
        frames: vec![(0, 1), (1, 2)],
        end: None,
        delivered: pm_capture::Stats::default(),
    };
    let mut sink = collector(10);
    recording.run(&mut sink);
    assert_eq!(recording.stats().frames, 2);
}

#[test]
fn a_sink_that_has_had_enough_stops_the_stream() {
    let mut recording = Recording {
        frames: vec![(0, 1), (1, 2), (2, 3)],
        end: None,
        delivered: pm_capture::Stats::default(),
    };
    let mut sink = collector(2);
    assert_eq!(recording.run(&mut sink), End::Stopped);
    assert_eq!(sink.seen.len(), 2, "the third frame was never delivered");
}

#[test]
fn a_stream_that_cannot_be_read_says_why_it_ended() {
    let mut recording = Recording {
        frames: vec![],
        end: Some(End::Failed(StreamError::NoFormat)),
        delivered: pm_capture::Stats::default(),
    };
    assert_eq!(
        recording.run(&mut collector(1)),
        End::Failed(StreamError::NoFormat)
    );
    assert_eq!(
        End::Failed(StreamError::NoFormat).sentence(),
        Some("Screen frames arrived before the stream reported its format.".to_owned())
    );
    assert_eq!(End::Stopped.sentence(), None);
}

#[test]
fn a_backend_that_cannot_open_a_stream_reports_it() {
    let fake = Fake {
        opens: false,
        ..Fake::new(Support::Supported(caps(4)))
    };
    let granted = fake.negotiate(&Request::MONITORS, None).expect("a grant");
    assert_eq!(fake.open(&granted).err(), Some(Error::Failed));
}

#[test]
fn the_token_a_plan_keeps_is_the_one_the_backend_is_asked_with() {
    let token = RestoreToken::new("keep-me");
    let fake = Fake::new(Support::Supported(caps(4)));
    let request = Request::MONITORS;
    let plan = portal::plan(&request, &caps(4), Some(&token)).expect("a plan");
    fake.negotiate(&request, plan.token).expect("a grant");
    assert_eq!(
        fake.asked().map(|(_, token)| token),
        Some(Some("keep-me".to_owned())),
        "the backend is handed the token the plan kept"
    );
}

#[test]
fn a_plan_is_what_a_caller_can_check_before_a_dialog_appears() {
    // The same request against two desktops: one remembers, one does not.
    let request = Request::MONITORS;
    let v4: Plan<'_> = portal::plan(&request, &caps(4), None).expect("a plan");
    let v3: Plan<'_> = portal::plan(&request, &caps(3), None).expect("a plan");
    assert_eq!(v4.persist, Persist::AcrossLaunches);
    assert_eq!(v3.persist, Persist::None);
    assert_eq!(v4.cursor, Cursor::Embedded);
}

#[test]
fn a_session_reads_frames_from_a_buffer_it_was_given() {
    // The seam's own bookkeeping, through the public surface rather than through
    // the driver: a session is what a fake stream drives, and what a real one does.
    let mut session = Session::new(7);
    session
        .format(VideoInfo::new(
            VideoFormat::Bgrx,
            (2, 2),
            ColorMetadata::BT709,
        ))
        .expect("a readable format");
    session
        .add_buffer(1, Memory::DmaBuf(vec![3]))
        .expect("a buffer");
    let frame = session
        .take(
            1,
            Arrival::at(
                &[Chunk {
                    offset: 0,
                    size: 16,
                    stride: 8,
                    flags: 0,
                }],
                1_000,
            ),
        )
        .expect("a frame")
        .expect("a picture");
    match frame.pixels {
        Pixels::DmaBuf(planes) => {
            assert_eq!(planes.len(), 1);
            assert_eq!(planes[0].fd, 3, "the producer's descriptor, not a copy");
        }
        other => panic!("a DMA-BUF frame stays a descriptor, got {other:?}"),
    }
}
