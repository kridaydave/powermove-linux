//! Linux playback on CPAL's default output device.
use crate::{Snapshot, linux_viewer::Media};
use pm_audio::{
    MixFormat, SourceCache,
    clock::host_now_us,
    playback::{ClockHandle, Playback, PlaybackConfig},
};
use pm_protocol::{
    clock::{SeekMode, TransportCommand, TransportState},
    common::{HostMicros, PlaybackRate, TICKS_PER_SECOND, Ticks},
};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Audio {
    commands: mpsc::Sender<Control>,
    clock: Arc<Mutex<OutputClock>>,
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
        media: Arc<Media>,
        time: Ticks,
    },
    Pause,
}

impl Audio {
    pub fn new() -> std::io::Result<Self> {
        let (commands, pending) = mpsc::channel();
        let clock = Arc::new(Mutex::new(OutputClock::Unavailable));
        let published = clock.clone();
        std::thread::Builder::new()
            .name("powermove-audio".into())
            .spawn(move || {
                let mut output = None;
                let mut playing_media = None;
                while let Ok(control) = pending.recv() {
                    match control {
                        Control::Play {
                            run,
                            snapshot,
                            media,
                            time,
                        } => {
                            let result = start(&mut output, &snapshot, &media, time);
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
                        Control::Pause => {
                            if let Some(output) = &output {
                                let _ = output.command(TransportCommand::Pause);
                            }
                        }
                    }
                }
                drop(output);
                drop(playing_media);
            })?;
        Ok(Self { commands, clock })
    }

    pub fn play(&self, run: u64, snapshot: Snapshot, media: Arc<Media>, time: Ticks) {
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
                })
                .is_err()
            {
                *clock = OutputClock::Unavailable;
            }
        }
    }

    pub fn pause(&self) {
        *self.clock.lock().unwrap() = OutputClock::Unavailable;
        let _ = self.commands.send(Control::Pause);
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

fn start<'a>(
    output: &'a mut Option<Playback>,
    snapshot: &Snapshot,
    media: &Media,
    time: Ticks,
) -> pm_audio::Result<&'a Playback> {
    let rate = pm_audio::mixer::project_sample_rate(&snapshot.document);
    if output.as_ref().is_some_and(|playback| {
        playback.format().sample_rate != rate
            || playback.stream().is_some_and(|stream| stream.failed())
    }) {
        *output = None;
    }
    if output.is_none() {
        *output = Some(Playback::start(
            MixFormat::stereo(rate),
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
    playback.commands([
        TransportCommand::Seek {
            time,
            mode: SeekMode::Exact,
        },
        TransportCommand::Play {
            rate: PlaybackRate::NORMAL,
        },
    ])?;
    Ok(playback)
}
