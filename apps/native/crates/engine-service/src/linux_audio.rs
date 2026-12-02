//! Linux playback on CPAL's default output device.
use crate::{Snapshot, linux_viewer::Media};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use pm_audio::{
    AudioError, MixFormat, SourceCache,
    clock::host_now_us,
    playback::{ClockHandle, Playback},
};
use pm_protocol::{
    clock::{SeekMode, TransportCommand, TransportState},
    common::{HostMicros, PlaybackRate, TICKS_PER_SECOND, Ticks},
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicI64, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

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
        failed: Arc<AtomicBool>,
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
                                    *published = OutputClock::Active {
                                        run,
                                        clock: device.playback.clock_handle(),
                                        failed: device.failed.clone(),
                                        deadline: Instant::now() + Duration::from_secs(2),
                                    };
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
                                let _ = output.playback.command(TransportCommand::Pause);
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
            } if *id == run && !failed.load(Ordering::Relaxed) => {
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

struct Output {
    _stream: cpal::Stream,
    playback: Playback,
    failed: Arc<AtomicBool>,
}

impl Output {
    fn open(rate: u32) -> pm_audio::Result<Self> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or_else(|| AudioError::Device("no default output device".into()))?;
        let supported = device.default_output_config().map_err(device_error)?;
        let config = supported.config();
        let channels = usize::from(config.channels);
        let (playback, mut side) = Playback::start_headless(
            MixFormat::stereo(rate),
            SourceCache::new(64 << 20, 2),
            Default::default(),
            config.sample_rate,
            channels,
            0,
        )?;

        let failed = Arc::new(AtomicBool::new(false));
        let stream_failed = failed.clone();
        let epoch = Arc::new(AtomicI64::new(0));
        let callback_epoch = epoch.clone();
        let stream = device
            .build_output_stream(
                config,
                move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                    let stream_time = (info.timestamp().playback.as_nanos() / 1_000) as u64;
                    let presented =
                        stream_time.saturating_add_signed(callback_epoch.load(Ordering::Relaxed));
                    side.callback(data, channels, presented);
                },
                move |error| {
                    if error.kind() != cpal::ErrorKind::Xrun {
                        stream_failed.store(true, Ordering::Relaxed);
                    }
                },
                None,
            )
            .map_err(device_error)?;
        // ALSA's CPAL timestamps are relative to stream creation. Translate
        // from that clock to the system monotonic epoch used by the mixer.
        let before = host_now_us();
        let stream_now = stream.now().as_nanos() / 1_000;
        let after = host_now_us();
        epoch.store(
            (before.midpoint(after) as i64) - stream_now as i64,
            Ordering::Relaxed,
        );
        stream.play().map_err(device_error)?;
        Ok(Self {
            _stream: stream,
            playback,
            failed,
        })
    }
}

fn device_error(error: cpal::Error) -> AudioError {
    AudioError::Device(error.to_string())
}

fn start<'a>(
    output: &'a mut Option<Output>,
    snapshot: &Snapshot,
    media: &Media,
    time: Ticks,
) -> pm_audio::Result<&'a Output> {
    let rate = pm_audio::mixer::project_sample_rate(&snapshot.document);
    if output.as_ref().is_some_and(|o| {
        o.playback.format().sample_rate != rate || o.failed.load(Ordering::Relaxed)
    }) {
        *output = None;
    }
    if output.is_none() {
        *output = Some(Output::open(rate)?);
    }
    let output = output.as_ref().unwrap();
    let playback = &output.playback;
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
    Ok(output)
}
