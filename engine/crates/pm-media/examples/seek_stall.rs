//! Repeated random seeks through the decode service, bounded per seek, with
//! the frame checked against a software decode of the same sample (C9).
//!
//! The harness is the same in every arm; only `PM_HWACCEL` differs:
//!
//! ```sh
//! cargo run --release -p pm-media --example seek_stall -- FILE
//! PM_HWACCEL=off   cargo run --release -p pm-media --example seek_stall -- FILE
//! PM_HWACCEL=vaapi cargo run --release -p pm-media --example seek_stall -- FILE
//! PM_HWACCEL=nvdec cargo run --release -p pm-media --example seek_stall -- FILE
//! ```
//!
//! Each seek runs under a watchdog: a request that does not return within
//! `--timeout-ms` is reported as a stall with the decoder's live hardware
//! counters, so a hang names the call it is stuck in instead of just hanging.
//! Frame targets use the same generator as
//! `examples/seek_bench.rs` (the LCG at `seek_bench.rs:64-67`, seed 7), so the
//! latencies compare with that harness and with the app's tracer measurement.
//!
//! Exit codes: 0 pass, 1 stall — including one that hangs before the first
//! seek returns — 2 wrong frame, 3 the requested arm did not run here (no
//! device, or a session fell back to software; the printed reason says which),
//! 4 bad arguments and 5 a seek returned an error. A run with no completed seek
//! is never a pass.

#[cfg(target_os = "linux")]
fn main() {
    std::process::exit(run());
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("seek_stall: measures PM_HWACCEL, which is a Linux decode path only");
    std::process::exit(3);
}

#[cfg(target_os = "linux")]
fn run() -> i32 {
    use pm_media::decode::Backend;
    use pm_media::decode::service::{DecodeService, MediaSource, ServiceConfig};
    use pm_media::vt::DecodePurpose;
    use std::sync::Arc;
    use std::sync::mpsc;
    use std::time::Duration;

    let args = match Args::parse() {
        Ok(args) => args,
        Err(e) => {
            eprintln!("seek_stall: {e}");
            return 4;
        }
    };

    let src = match MediaSource::open(&args.path) {
        Ok(src) => src,
        Err(e) => {
            eprintln!("seek_stall: {}: {e}", args.path.display());
            return 4;
        }
    };
    let frames = src.index.frames.len();
    if frames < 2 {
        eprintln!("seek_stall: {} has {frames} frames", args.path.display());
        return 4;
    }
    println!(
        "source: {} frames, {} sync samples, PM_HWACCEL={}",
        frames,
        src.index.samples.iter().filter(|s| s.key).count(),
        std::env::var("PM_HWACCEL").unwrap_or_else(|_| "auto".into()),
    );

    // The reference is always software, whatever the arm: the same harness
    // checks every arm against the same frames.
    let reference_service = Arc::new(DecodeService::new(ServiceConfig {
        cache_bytes: 0,
        ..Default::default()
    }));
    let reference = {
        let mut session =
            match reference_service.session_with(&src, 9, DecodePurpose::Display, Some(Backend::Ffmpeg))
            {
                Ok(session) => session,
                Err(e) => {
                    eprintln!("seek_stall: software reference: {e}");
                    return 4;
                }
            };
        let info = session.info();
        if info.hardware || info.backend != Backend::Ffmpeg {
            eprintln!(
                "seek_stall: the reference decode opened {:?} ({}), not the software decoder; \
                 nothing here would be a software baseline",
                info.backend, info.name
            );
            return 3;
        }
        session.set_skip_disposable(false);
        let mut hashes = Vec::with_capacity(frames);
        for n in 0..frames {
            match session.frame(n) {
                Ok(frame) => hashes.push(hash_frame(&frame)),
                Err(e) => {
                    eprintln!("seek_stall: software reference frame {n}: {e}");
                    return 4;
                }
            }
        }
        hashes
    };
    println!("reference: {frames} frames hashed in software");
    // The reference ran on the same counters: start the arm's numbers from
    // zero so its summary is the arm's calls and not the baseline's too.
    pm_media::ff::decoder::reset_hardware_stats();
    let mut last = pm_media::ff::decoder::hardware_stats();

    let service = Arc::new(DecodeService::new(ServiceConfig {
        cache_bytes: 0,
        ..Default::default()
    }));
    let (tx, rx) = mpsc::channel();
    let worker = {
        let service = service.clone();
        let src = src.clone();
        let args = args.clone();
        let reference = std::sync::Arc::new(reference);
        std::thread::Builder::new()
            .name("seek_stall".into())
            .spawn(move || seek_loop(service, src, reference, args, tx))
            .expect("spawn the seek loop")
    };

    let mut latencies = vec![];
    let mut stalls = 0;
    let mut wrong = 0;
    // Setup (session open, reopen) and the measured seek have their own
    // deadlines: `recv_timeout` would otherwise time the hash and the reopen
    // as part of the decode.
    let setup = Duration::from_millis(args.timeout_ms.max(30_000));
    let mut deadline = std::time::Instant::now() + setup;
    let mut pending: Option<(usize, usize)> = None;
    let mut backend = None;
    let mut verdict = 0;
    loop {
        let wait = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(wait) {
            Ok(Event::Begin { at, frame }) => {
                pending = Some((at, frame));
                deadline = std::time::Instant::now() + Duration::from_millis(args.timeout_ms);
            }
            Ok(Event::Arm(arm)) => {
                println!("arm: backend {:?} ({}, hardware {}, zero copy {})", arm.backend, arm.name, arm.hardware, arm.zero_copy);
                backend = Some(arm);
            }
            Ok(Event::Seek(done)) => {
                if !done.exact {
                    wrong += 1;
                }
                latencies.push(done.ms);
                let flush = (done.stats.flush_us - last.flush_us) as f64 / 1e3;
                let send = (done.stats.send_us - last.send_us) as f64 / 1e3;
                let recv = (done.stats.receive_us - last.receive_us) as f64 / 1e3;
                let transfer = (done.stats.transfer_us - last.transfer_us) as f64 / 1e3;
                last = done.stats;
                pending = None;
                deadline = std::time::Instant::now() + setup;
                println!(
                    "seek {:2} frame {:4}: {:7.1} ms  flush {:6.1} send {:6.1} recv {:6.1} transfer {:6.1} ms  fed {:3} skipped {:3} out {:3}{}",
                    done.at,
                    done.frame,
                    done.ms,
                    flush,
                    send,
                    recv,
                    transfer,
                    done.samples_fed,
                    done.disposable_skipped,
                    done.frames_out,
                    if done.exact { "" } else { "  WRONG FRAME" },
                );
            }
            Ok(Event::Unavailable(reason)) => {
                eprintln!("seek_stall: the requested arm did not run: {reason}");
                return 3;
            }
            Ok(Event::Failed(reason)) => {
                eprintln!("seek_stall: {reason}");
                verdict = 5;
                break;
            }
            Ok(Event::Done) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // The worker is inside a phase we watch: name the call it is
                // in from the live counters, and keep the historical maxima
                // separate so a finished call is never blamed for this one.
                let stats = pm_media::ff::decoder::hardware_stats();
                match pending {
                    Some((at, frame)) => eprintln!(
                        "STALL: seek {at} to frame {frame} did not return within {} ms; {}; slowest \
                         seen so far: {}",
                        args.timeout_ms,
                        live_calls(&stats),
                        maxima(&stats),
                    ),
                    None => eprintln!(
                        "STALL: no seek began within {} ms of the previous step (session open, reopen \
                         or teardown); {}; slowest seen so far: {}",
                        setup.as_millis(),
                        live_calls(&stats),
                        maxima(&stats),
                    ),
                }
                stalls += 1;
                verdict = 1;
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                eprintln!("seek_stall: the seek loop exited without a result");
                return 4;
            }
        }
    }
    if verdict == 0 {
        worker.join().ok();
    }

    let _ = backend.map(|b| b.hardware);
    if verdict == 5 {
        println!("VERDICT: fail (a seek returned an error)");
        return 5;
    }
    // A stall is a result about the decoder, even when it stopped the run
    // before a single seek completed; only a run that never stalled and never
    // measured anything is an unavailable arm.
    if stalls > 0 {
        println!("VERDICT: fail ({stalls} stalls)");
        return 1;
    }
    if latencies.is_empty() {
        eprintln!("seek_stall: no seek completed and no stall was seen, so nothing was measured");
        return 3;
    }
    if wrong > 0 {
        println!("VERDICT: fail ({wrong} wrong frames)");
        return 2;
    }
    let stats = pm_media::ff::decoder::hardware_stats();
    println!(
        "hardware: devices {} opened / {} closed, device open max {:.1} ms, decoder open max {:.1} ms, \
         flushes {} max {:.1} ms, sends {} max {:.1} ms, receives {} max {:.1} ms, transfers {} max {:.1} ms",
        stats.devices_opened,
        stats.devices_closed,
        stats.device_open_max_us as f64 / 1e3,
        stats.decoder_open_max_us as f64 / 1e3,
        stats.flushes,
        stats.flush_max_us as f64 / 1e3,
        stats.sends,
        stats.send_max_us as f64 / 1e3,
        stats.receives,
        stats.receive_max_us as f64 / 1e3,
        stats.transfers,
        stats.transfer_max_us as f64 / 1e3,
    );
    println!("random seek: {}", dist(&mut latencies));
    println!(
        "VERDICT: pass ({} seeks, 0 stalls, 0 wrong frames)",
        latencies.len()
    );
    0
}

/// Why this decoder is not the arm `PM_HWACCEL` asked for, if it is not.
/// Checked on every open, initial and reopened: a fallback can happen later
/// than the first session.
#[cfg(target_os = "linux")]
fn arm_mismatch(info: &pm_media::decode::DecoderInfo) -> Option<String> {
    let want = requested_hardware_arm()?;
    if info.hardware {
        return None;
    }
    Some(format!(
        "PM_HWACCEL={want} opened the {:?} backend ({}), not a hardware decoder; \
         this run would measure software and is not a {want} arm",
        info.backend, info.name
    ))
}

/// The hardware arm `PM_HWACCEL` names, if it names one: `vaapi` or `nvdec`.
/// `auto` and unset may legitimately decode in software.
#[cfg(target_os = "linux")]
fn requested_hardware_arm() -> Option<&'static str> {
    match std::env::var("PM_HWACCEL").ok()?.trim().to_ascii_lowercase().as_str() {
        "vaapi" => Some("vaapi"),
        "nvdec" => Some("nvdec"),
        _ => None,
    }
}

/// What the decoders are inside right now, from the live per-call counts. With
/// more than one call running the answer is ambiguous and says so; with none,
/// the watch expired somewhere the counters do not cover.
#[cfg(target_os = "linux")]
fn live_calls(stats: &pm_media::ff::decoder::HardwareStats) -> String {
    use pm_media::ff::decoder::{
        CALL_DECODER_OPEN, CALL_DEVICE_OPEN, CALL_FLUSH, CALL_RECEIVE, CALL_SEND, CALL_TRANSFER,
    };
    let calls = [
        (CALL_DEVICE_OPEN, "av_hwdevice_ctx_create"),
        (CALL_DECODER_OPEN, "avcodec_open2"),
        (CALL_FLUSH, "avcodec_flush_buffers"),
        (CALL_SEND, "avcodec_send_packet"),
        (CALL_RECEIVE, "avcodec_receive_frame"),
        (CALL_TRANSFER, "av_hwframe_transfer_data"),
    ];
    let running: Vec<&str> = calls
        .iter()
        .filter(|(id, _)| stats.active[*id] > 0)
        .map(|(_, name)| *name)
        .collect();
    match running.as_slice() {
        [] => "no instrumented call is in flight (the watch expired outside the decoder: \
               frame hashing, session teardown, or I/O)"
            .to_string(),
        [one] => format!("the decoder is inside {one}"),
        many => format!("ambiguous: {} instrumented calls are in flight ({})", many.len(), many.join(", ")),
    }
}

/// The slowest completed call of each kind. Kept apart from [`live_calls`]:
/// these are calls that finished, and none of them is the one a stall is in.
#[cfg(target_os = "linux")]
fn maxima(stats: &pm_media::ff::decoder::HardwareStats) -> String {
    format!(
        "flush {:.1} ms of {}, send {:.1} ms of {}, receive {:.1} ms of {}, transfer {:.1} ms of {}, \
         device open {:.1} ms of {} opened, decoder open {:.1} ms",
        stats.flush_max_us as f64 / 1e3,
        stats.flushes,
        stats.send_max_us as f64 / 1e3,
        stats.sends,
        stats.receive_max_us as f64 / 1e3,
        stats.receives,
        stats.transfer_max_us as f64 / 1e3,
        stats.transfers,
        stats.device_open_max_us as f64 / 1e3,
        stats.devices_opened,
        stats.decoder_open_max_us as f64 / 1e3,
    )
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug)]
struct Args {
    path: std::path::PathBuf,
    seeks: usize,
    seed: f64,
    timeout_ms: u64,
    fresh: bool,
    skip: bool,
}

#[cfg(target_os = "linux")]
impl Args {
    fn parse() -> Result<Args, String> {
        let mut args = std::env::args().skip(1);
        let path = std::path::PathBuf::from(
            args.next()
                .ok_or("usage: seek_stall FILE [--seeks N] [--seed S] [--timeout-ms T] [--fresh] [--no-skip]")?,
        );
        let mut parsed = Args {
            path,
            seeks: 60,
            seed: 7.0,
            timeout_ms: 10_000,
            fresh: true,
            skip: true,
        };
        while let Some(flag) = args.next() {
            let mut value = || args.next().ok_or(format!("{flag} needs a value"));
            match flag.as_str() {
                "--seeks" => parsed.seeks = value()?.parse().map_err(|e| format!("--seeks: {e}"))?,
                "--seed" => parsed.seed = value()?.parse().map_err(|e| format!("--seed: {e}"))?,
                "--timeout-ms" => {
                    parsed.timeout_ms = value()?.parse().map_err(|e| format!("--timeout-ms: {e}"))?
                }
                "--fresh" => parsed.fresh = true,
                "--keep-session" => parsed.fresh = false,
                "--no-skip" => parsed.skip = false,
                other => return Err(format!("unknown argument {other}")),
            }
        }
        Ok(parsed)
    }

    /// The frame the seek sequence asks for at `at`: the tracer spec's
    /// generator (seed 7, a 30 s composition), inside the clip.
    fn target_at(&self, frames: usize, seed: &mut f64) -> usize {
        let span = ((frames as f64).min(30.0 * 30000.0 / 1001.0)).floor() as usize;
        let span = span.saturating_sub(2).max(1);
        *seed = (*seed * 1103515245.0 + 12345.0) % 2147483648.0;
        1 + (*seed / 2147483648.0 * span as f64).floor() as usize
    }

}

#[cfg(target_os = "linux")]
enum Event {
    Arm(pm_media::decode::DecoderInfo),
    /// The measured call is starting: the seek deadline runs from here, not
    /// from the moment the previous result was read.
    Begin { at: usize, frame: usize },
    Seek(SeekDone),
    /// The requested arm could not be opened on this host.
    Unavailable(String),
    /// A seek failed: an error, not an unavailable arm.
    Failed(String),
    Done,
}

#[cfg(target_os = "linux")]
struct SeekDone {
    at: usize,
    frame: usize,
    ms: f64,
    exact: bool,
    stats: pm_media::ff::decoder::HardwareStats,
    samples_fed: usize,
    disposable_skipped: usize,
    frames_out: usize,
}

#[cfg(target_os = "linux")]
fn seek_loop(
    service: std::sync::Arc<pm_media::decode::service::DecodeService>,
    src: std::sync::Arc<pm_media::decode::service::MediaSource>,
    reference: std::sync::Arc<Vec<u64>>,
    args: Args,
    tx: std::sync::mpsc::Sender<Event>,
) {
    use pm_media::vt::DecodePurpose;
    use std::sync::mpsc::SendError;
    use std::time::Instant;

    let frames = src.index.frames.len();
    let mut session = match service.session(&src, 1, DecodePurpose::Display) {
        Ok(session) => session,
        Err(e) => {
            let _ = tx.send(Event::Unavailable(e.to_string()));
            return;
        }
    };
    if let Some(reason) = arm_mismatch(&session.info()) {
        let _ = tx.send(Event::Unavailable(reason));
        return;
    }
    if tx.send(Event::Arm(session.info())).is_err() {
        return;
    }
    let mut seed = args.seed;
    for at in 0..args.seeks {
        let frame = args.target_at(frames, &mut seed);
        if args.fresh {
            drop(session);
            service.release(Some(1), None);
            session = match service.session(&src, 1, DecodePurpose::Display) {
                Ok(session) => session,
                Err(e) => {
                    let _ = tx.send(Event::Unavailable(format!(
                        "reopening the session at seek {at} failed: {e}"
                    )));
                    return;
                }
            };
            // A reopened session can fall back to software where the first
            // one did not; the arm verdict has to hold for every seek.
            if let Some(reason) = arm_mismatch(&session.info()) {
                let _ = tx.send(Event::Unavailable(format!(
                    "reopened at seek {at}: {reason}"
                )));
                return;
            }
        }
        session.set_skip_disposable(args.skip);
        let before = session.stats();
        if tx
            .send(Event::Begin { at, frame })
            .is_err()
        {
            return;
        }
        let t = Instant::now();
        let decoded = match session.frame(frame) {
            Ok(decoded) => decoded,
            Err(e) => {
                let _ = tx.send(Event::Failed(format!("seek {at} to frame {frame}: {e}")));
                return;
            }
        };
        let ms = t.elapsed().as_secs_f64() * 1e3;
        let after = session.stats();
        let exact = reference.get(frame) == Some(&hash_frame(&decoded));
        drop(decoded);
        let done = SeekDone {
            at,
            frame,
            ms,
            exact,
            stats: pm_media::ff::decoder::hardware_stats(),
            samples_fed: after.samples_fed - before.samples_fed,
            disposable_skipped: after.disposable_skipped - before.disposable_skipped,
            frames_out: after.frames_out - before.frames_out,
        };
        if let Err(SendError(_)) = tx.send(Event::Seek(done)) {
            return;
        }
    }
    let _ = tx.send(Event::Done);
}

/// Hashes the visible samples of every plane (the same FNV the hardware
/// conformance test uses).
#[cfg(target_os = "linux")]
fn hash_frame(f: &pm_media::frame::DecodedFrame) -> u64 {
    use pm_media::frame::Pixels;
    let Pixels::Pool(p) = &f.pixels;
    let mut h = 0xcbf29ce484222325u64;
    for (plane, desc) in p.planes.iter().zip(&f.format.planes) {
        for y in 0..desc.height {
            let bytes = desc.width * usize::from(f.format.bits.div_ceil(8));
            let row = unsafe {
                std::slice::from_raw_parts(
                    plane.slot.ptr().add(plane.offset + y * plane.stride),
                    bytes,
                )
            };
            for b in row {
                h ^= u64::from(*b);
                h = h.wrapping_mul(0x100000001b3);
            }
        }
    }
    h
}

#[cfg(target_os = "linux")]
fn dist(xs: &mut [f64]) -> String {
    if xs.is_empty() {
        return "n 0".into();
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let at = |p: f64| xs[((xs.len() - 1) as f64 * p + 1e-9).floor() as usize];
    format!(
        "n {} p50 {:.1} p95 {:.1} max {:.1} ms",
        xs.len(),
        at(0.5),
        at(0.95),
        at(1.0)
    )
}
