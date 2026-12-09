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
use std::collections::{HashMap, HashSet};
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
    meters: Arc<Mutex<Option<pm_audio::meter::Meters>>>,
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

/// The project composition a mixer control belongs to. The Linux audio
/// worker is shared by every window, so monitor state must never migrate
/// from one composition's playback into another's.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AudioScope {
    pub document: u64,
    pub composition: String,
}

impl AudioScope {
    pub fn new(snapshot: &Snapshot) -> Self {
        Self {
            document: snapshot.doc_id,
            composition: snapshot.render_comp(),
        }
    }
}

fn scoped_monitor_solo(
    monitor: &HashMap<AudioScope, HashSet<String>>,
    playing: &AudioScope,
) -> Option<HashSet<String>> {
    monitor.get(playing).cloned()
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
    Project {
        snapshot: Snapshot,
        media: AudioMedia,
    },
    PreviewLevels {
        scope: AudioScope,
        document: Arc<pm_model::Document>,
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
    Solo {
        scope: AudioScope,
        strips: Vec<String>,
    },
    PollMeters,
}

impl Audio {
    pub fn new() -> std::io::Result<Self> {
        let (commands, pending) = mpsc::channel();
        let clock = Arc::new(Mutex::new(OutputClock::Unavailable));
        let owner = Arc::new(AtomicU64::new(0));
        let published = clock.clone();
        let published_meters = Arc::new(Mutex::new(None));
        let thread_meters = published_meters.clone();
        std::thread::Builder::new()
            .name("powermove-audio".into())
            .spawn(move || {
                let mut output = None;
                let mut playing_media = None;
                let mut transport_run = None;
                let mut scrub_enabled = false;
                let mut monitor_solo: HashMap<AudioScope, HashSet<String>> = HashMap::new();
                let mut playing_scope: Option<AudioScope> = None;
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
                                playing_scope = Some(AudioScope::new(&snapshot));
                                device.set_monitor_solo(
                                    playing_scope.as_ref().and_then(|scope| {
                                        scoped_monitor_solo(&monitor_solo, scope)
                                    }),
                                );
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
                        Control::Project { snapshot, media } => {
                            if output.is_some() {
                                if bind(&mut output, &snapshot, &media).is_ok() {
                                    playing_scope = Some(AudioScope::new(&snapshot));
                                    playing_media = Some(media);
                                    if let (Some(output), Some(scope)) =
                                        (output.as_ref(), playing_scope.as_ref())
                                    {
                                        output.set_monitor_solo(scoped_monitor_solo(
                                            &monitor_solo,
                                            scope,
                                        ));
                                    }
                                }
                            }
                        }
                        Control::PreviewLevels { scope, document } => {
                            if let (Some(output), Some(media), Some(playing)) = (
                                output.as_ref(),
                                playing_media.as_ref(),
                                playing_scope.as_ref(),
                            ) {
                                if *playing == scope {
                                    let _ = output.preview_levels(
                                        document,
                                        &playing.composition,
                                        &*media.paths,
                                    );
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
                        Control::Solo { scope, strips } => {
                            if strips.is_empty() {
                                monitor_solo.remove(&scope);
                            } else {
                                monitor_solo.insert(
                                    scope.clone(),
                                    strips.into_iter().collect::<HashSet<_>>(),
                                );
                            }
                            if playing_scope.as_ref() == Some(&scope)
                                && let Some(output) = &output
                            {
                                output.set_monitor_solo(scoped_monitor_solo(&monitor_solo, &scope));
                            }
                        }
                        Control::PollMeters => {
                            if let Some(output) = &output {
                                *thread_meters.lock().unwrap() = output.meters();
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
            meters: published_meters,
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

    /// Replace the playing project in place when a kernel edit publishes.
    /// The playback clock and media cursor are the mix graph's own and stay
    /// running across the replacement.
    pub fn set_project(&self, snapshot: Snapshot, media: AudioMedia) {
        let _ = self.commands.send(Control::Project { snapshot, media });
    }

    /// Apply a temporary gain-only mix preview. The audio worker uses the
    /// media and composition of its current run; without one this is a no-op.
    pub fn preview_levels(&self, document: Arc<pm_model::Document>, scope: AudioScope) {
        let _ = self
            .commands
            .send(Control::PreviewLevels { scope, document });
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

    /// The mixer's monitor solo: only these top-level layers are heard
    /// (empty: every strip). Meters still read every strip.
    pub fn set_monitor_solo(&self, strips: Vec<String>, scope: AudioScope) {
        let _ = self.commands.send(Control::Solo { scope, strips });
    }

    /// The latest meters the audio worker published. Asking polls the worker;
    /// the answer is used by the next sample, so the caller never blocks the
    /// window thread on the device thread.
    pub fn meters(&self) -> Option<pm_audio::meter::Meters> {
        let _ = self.commands.send(Control::PollMeters);
        self.meters.lock().unwrap().clone()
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

#[cfg(test)]
mod tests {
    use super::{AudioScope, scoped_monitor_solo};
    use std::collections::{HashMap, HashSet};

    #[test]
    fn monitor_solo_stays_with_its_owning_composition() {
        let a = AudioScope {
            document: 1,
            composition: "comp-a".into(),
        };
        let b = AudioScope {
            document: 2,
            composition: "comp-b".into(),
        };
        let mut monitor = HashMap::new();
        monitor.insert(a.clone(), HashSet::from(["layer-a".to_string()]));
        assert_eq!(
            scoped_monitor_solo(&monitor, &a),
            Some(HashSet::from(["layer-a".to_string()]))
        );
        assert_eq!(scoped_monitor_solo(&monitor, &b), None);
    }
}
