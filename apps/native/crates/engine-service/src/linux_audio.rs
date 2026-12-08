//! Linux playback on CPAL's default output device.
use crate::Snapshot;
use pm_audio::{
    MixFormat, SourceCache,
    clock::host_now_us,
    playback::{ClockHandle, Playback, PlaybackConfig},
};
use pm_protocol::{
    clock::{SeekMode, TransportCommand, TransportState},
    common::{HostMicros, PlaybackRate, TICKS_PER_SECOND, Ticks},
};
use std::any::Any;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Audio {
    commands: mpsc::Sender<Control>,
    clock: Arc<Mutex<OutputClock>>,
    owner: Arc<AtomicU64>,
}

static NEXT_RUN: AtomicU64 = AtomicU64::new(1);
/// Media and the owner keeping its decoded files alive. Linux viewer media
/// can be extracted into a temporary directory, so audio must retain the
/// owner even after a later publication replaces the viewer's media table.
#[derive(Clone)]
pub struct AudioMedia {
    pub paths: Arc<pm_export::render::MediaPaths>,
    _owner: Arc<dyn Any + Send + Sync>,
}

impl AudioMedia {
    pub fn owned<T: Any + Send + Sync>(
        owner: Arc<T>,
        paths: Arc<pm_export::render::MediaPaths>,
    ) -> Self {
        Self {
            paths,
            _owner: owner,
        }
    }

    pub fn paths(paths: Arc<pm_export::render::MediaPaths>) -> Self {
        Self {
            _owner: paths.clone(),
            paths,
        }
    }
}

enum OutputClock {
    Unavailable,
    Starting(u64),
    Active {
        run: u64,
        clock: ClockHandle,
        failed: Box<dyn Fn() -> bool + Send + Sync>,
        deadline: Instant,
    },
}

pub enum AudioTime {
    Unavailable,
    Starting,
    Playing(f64),
}

enum Control {
    Play {
        run: u64,
        snapshot: Snapshot,
        media: AudioMedia,
        time: Ticks,
        rate: PlaybackRate,
        loop_range: Option<(Ticks, Ticks)>,
    },
    Pause {
        run: u64,
    },
    SetLoop {
        run: u64,
        range: Option<(Ticks, Ticks)>,
    },
    Scrub {
        snapshot: Snapshot,
        media: AudioMedia,
        time: Ticks,
    },
    AudioScrub(bool),
}

impl Audio {
    pub fn new() -> std::io::Result<Self> {
        let (commands, pending) = mpsc::channel();
        let clock = Arc::new(Mutex::new(OutputClock::Unavailable));
        let owner = Arc::new(AtomicU64::new(0));
        let published = clock.clone();
        std::thread::Builder::new()
            .name("powermove-audio".into())
            .spawn(move || {
                let mut output = None;
                let mut playing_media = None;
                let mut transport_run = None;
                let mut scrub_enabled = false;
                let mut scrub_bound: Option<(u64, u64)> = None;
                while let Ok(control) = pending.recv() {
                    match control {
                        Control::Play {
                            run,
                            snapshot,
                            media,
                            time,
                            rate,
                            loop_range,
                        } => {
                            transport_run = Some(run);
                            scrub_bound = None;
                            let result =
                                start(&mut output, &snapshot, &media, time, rate, loop_range);
                            let mut published = published.lock().unwrap();
                            if let Ok(device) = result.as_ref() {
                                playing_media = Some(media);
                                if matches!(*published, OutputClock::Starting(id) if id == run) {
                                    *published = device.stream().map_or(
                                        OutputClock::Unavailable,
                                        |stream| OutputClock::Active {
                                            run,
                                            clock: device.clock_handle(),
                                            failed: Box::new(stream.failure_probe()),
                                            deadline: Instant::now() + Duration::from_secs(2),
                                        },
                                    );
                                }
                            } else if let Err(error) = result {
                                eprintln!("Audio output unavailable: {error}");
                                if matches!(*published, OutputClock::Starting(id) if id == run) {
                                    *published = OutputClock::Unavailable;
                                }
                            }
                        }
                        Control::Pause { run } => {
                            if transport_run == Some(run) {
                                transport_run = None;
                                if let Some(output) = &output {
                                    let _ = output.command(TransportCommand::Pause);
                                }
                            }
                        }
                        Control::SetLoop { run, range } => {
                            if transport_run == Some(run)
                                && let Some(output) = &output
                            {
                                let range = range
                                    .map(|(start, end)| pm_protocol::common::TickRange {
                                        start,
                                        end,
                                    })
                                    .filter(|range| range.is_valid());
                                let _ = output.command(TransportCommand::SetLoop { range });
                            }
                        }
                        Control::Scrub {
                            snapshot,
                            media,
                            time,
                        } => {
                            // A grain never moves a run: while the transport
                            // plays, hovers are the picture's alone.
                            if transport_run.is_none() && scrub_enabled {
                                // Binding builds the mix graph: once per
                                // publication, not once per hover frame.
                                let stamp = (snapshot.doc_id, snapshot.revision);
                                let bound = scrub_bound == Some(stamp);
                                if !bound {
                                    scrub_bound =
                                        bind(&mut output, &snapshot, &media).ok().map(|_| stamp);
                                }
                                let playback = if bound || scrub_bound == Some(stamp) {
                                    output.as_ref()
                                } else {
                                    None
                                };
                                if let Some(playback) = playback {
                                    let _ = playback.command(TransportCommand::Seek {
                                        time,
                                        mode: SeekMode::Scrub,
                                    });
                                }
                            }
                        }
                        Control::AudioScrub(enabled) => {
                            scrub_enabled = enabled;
                            if let Some(output) = &output {
                                let _ = output.command(TransportCommand::AudioScrub { enabled });
                            }
                        }
                    }
                }
                drop(output);
                drop(playing_media);
            })?;
        Ok(Self {
            commands,
            clock,
            owner,
        })
    }

    pub fn play(
        &self,
        snapshot: Snapshot,
        media: AudioMedia,
        time: Ticks,
        rate: PlaybackRate,
        loop_range: Option<(Ticks, Ticks)>,
    ) -> u64 {
        let run = NEXT_RUN.fetch_add(1, Ordering::Relaxed);
        let previous = self.owner.swap(run, Ordering::AcqRel);
        if previous != 0 {
            let _ = self.commands.send(Control::Pause { run: previous });
        }
        if !media.paths.paths.is_empty() {
            let mut clock = self.clock.lock().unwrap();
            *clock = OutputClock::Starting(run);
            if self
                .commands
                .send(Control::Play {
                    run,
                    snapshot,
                    media,
                    time,
                    rate,
                    loop_range,
                })
                .is_err()
            {
                *clock = OutputClock::Unavailable;
            }
        } else {
            *self.clock.lock().unwrap() = OutputClock::Unavailable;
        }
        run
    }

    pub fn set_loop(&self, run: u64, range: Option<(Ticks, Ticks)>) {
        if self.owner() == Some(run) {
            let _ = self.commands.send(Control::SetLoop { run, range });
        }
    }

    pub fn pause(&self, run: u64) {
        if run != 0
            && self
                .owner
                .compare_exchange(run, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            *self.clock.lock().unwrap() = OutputClock::Unavailable;
            let _ = self.commands.send(Control::Pause { run });
        }
    }

    /// A skim grain of the hovered composition at `time`. The output binds
    /// it on first use; while a run plays the grain is the run's, so this
    /// is the hover's alone.
    pub fn scrub(&self, snapshot: Snapshot, media: AudioMedia, time: Ticks) {
        let _ = self.commands.send(Control::Scrub {
            snapshot,
            media,
            time,
        });
    }

    pub fn audio_scrub(&self, enabled: bool) {
        let _ = self.commands.send(Control::AudioScrub(enabled));
    }

    pub fn owner(&self) -> Option<u64> {
        match self.owner.load(Ordering::Acquire) {
            0 => None,
            run => Some(run),
        }
    }

    pub fn time(&self, run: u64) -> AudioTime {
        let clock = self.clock.lock().unwrap();
        match &*clock {
            OutputClock::Starting(id) if *id == run => AudioTime::Starting,
            OutputClock::Active {
                run: id,
                clock,
                failed,
                deadline,
            } if *id == run && !failed() => {
                let Some(sample) = clock
                    .latest()
                    .filter(|s| s.state == TransportState::Playing)
                else {
                    return if Instant::now() < *deadline {
                        AudioTime::Starting
                    } else {
                        AudioTime::Unavailable
                    };
                };
                let now = HostMicros::new(host_now_us()).unwrap_or(HostMicros::MAX);
                AudioTime::Playing(sample.media_time_at(now).get() as f64 / TICKS_PER_SECOND as f64)
            }
            _ => AudioTime::Unavailable,
        }
    }
}

/// The output device bound to a composition: created on first use (a skim
/// before the first Play counts), rebound whenever the project changes.
fn bind<'a>(
    output: &'a mut Option<Playback>,
    snapshot: &Snapshot,
    media: &AudioMedia,
) -> pm_audio::Result<&'a Playback> {
    let sample_rate = pm_audio::mixer::project_sample_rate(&snapshot.document);
    if output.as_ref().is_some_and(|playback| {
        playback.format().sample_rate != sample_rate
            || playback.stream().is_some_and(|stream| stream.failed())
    }) {
        *output = None;
    }
    if output.is_none() {
        *output = Some(Playback::start(
            MixFormat::stereo(sample_rate),
            SourceCache::new(64 << 20, 2),
            PlaybackConfig::default(),
        )?);
    }
    let playback = output.as_ref().unwrap();
    let problems = playback.set_project(
        snapshot.document.clone(),
        &snapshot.render_comp(),
        &*media.paths,
    )?;
    for (layer, asset, problem) in problems {
        eprintln!("Audio source {asset:?} on layer {layer:?}: {problem}");
    }
    Ok(playback)
}

fn start<'a>(
    output: &'a mut Option<Playback>,
    snapshot: &Snapshot,
    media: &AudioMedia,
    time: Ticks,
    rate: PlaybackRate,
    loop_range: Option<(Ticks, Ticks)>,
) -> pm_audio::Result<&'a Playback> {
    let playback = bind(output, snapshot, media)?;
    let loop_range = loop_range
        .map(|(start, end)| pm_protocol::common::TickRange { start, end })
        .filter(|range| range.is_valid());
    playback.commands([
        TransportCommand::SetLoop { range: loop_range },
        TransportCommand::Seek {
            time,
            mode: SeekMode::Exact,
        },
        TransportCommand::Play { rate },
    ])?;
    Ok(playback)
}
