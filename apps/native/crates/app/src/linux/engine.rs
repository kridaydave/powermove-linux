use anyhow::{Context, Result, bail};
use gpui_wgpu::{WgpuDeviceRequirements, wgpu};
pub use pm_engine_service::linux_viewer::{Media, Preview};
use pm_export::{
    Overwrite,
    render::{self, ExportJob, MediaPaths},
};
use pm_kernel::{
    Snapshot,
    text_host::{SharedTextHost, TextHost},
};
use pm_protocol::{
    color::{OutputColor, Precision, QuickTimeTag},
    common::{FrameRate, Size, TICKS_PER_SECOND, TickRange, Ticks},
    priority::{AlphaOutput, ExportFormat, ExportSettings, QualityTier},
};
use pm_render::{Renderer, text::host::RenderFonts};
use pm_text::host::{BrokerResolver, FontBroker, FontService};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool, mpsc},
};

struct RegistryText(RenderFonts);

impl TextHost for RegistryText {
    fn measure(&self) -> Box<dyn pm_eval::text_geom::TextMeasure> {
        Box::new(pm_eval::text_measure::CompatMeasure::new(
            BrokerResolver::new(self.0.broker.clone(), self.0.health.clone()),
        ))
    }

    fn take_failure(&self) -> Option<String> {
        self.0.health.take_failure()
    }
}

pub struct Fonts {
    render: RenderFonts,
    stop: mpsc::Sender<bool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Fonts {
    pub fn start() -> Result<Self> {
        let broker = FontBroker::new();
        let worker = broker.clone();
        let (stop, pending) = mpsc::channel();
        let wake = stop.clone();
        let (ready, startup) = mpsc::sync_channel(1);
        broker.set_wake(Arc::new(move || {
            let _ = wake.send(false);
        }));
        let thread = std::thread::Builder::new()
            .name("powermove-fonts".into())
            .spawn(move || match FontService::new() {
                Ok(mut service) => {
                    worker.set_generation(service.generation());
                    let _ = ready.send(Ok(()));
                    while let Ok(false) = pending.recv() {
                        pm_text::host::serve(&mut service, worker.take_asks());
                    }
                }
                Err(error) => {
                    let _ = ready.send(Err(error));
                }
            })?;
        startup.recv()?.map_err(anyhow::Error::msg)?;
        Ok(Self {
            render: RenderFonts::new(broker),
            stop,
            thread: Some(thread),
        })
    }

    pub fn render(&self) -> RenderFonts {
        self.render.sibling()
    }

    pub fn kernel(&self) -> SharedTextHost {
        SharedTextHost(Arc::new(RegistryText(self.render())))
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        self.render.broker.close();
        let _ = self.stop.send(true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn ticks(seconds: f64) -> Ticks {
    Ticks::saturating_from_i128((seconds * TICKS_PER_SECOND as f64).round() as i128)
}

pub fn preview_device_requirements() -> WgpuDeviceRequirements {
    WgpuDeviceRequirements {
        features: pm_gpu::device::required_features(),
        optional_features: pm_gpu::device::optional_features(),
        limits: Some(wgpu::Limits {
            // Studio's compute tracer uses ten storage buffers per stage.
            max_storage_buffers_per_shader_stage: 10,
            ..Default::default()
        }),
    }
}

pub fn export(
    snapshot: Snapshot,
    media: &MediaPaths,
    path: PathBuf,
    time: f64,
    fonts: RenderFonts,
) -> Result<PathBuf> {
    let composition = snapshot.render_comp();
    let comp = pm_eval::Comp::resolve(&snapshot.document, &composition)?;
    let rate = comp.rate().context("Invalid composition frame rate")?.rate;
    let (width, height) = render::composition_size(&snapshot.document, &composition)?;
    let image = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"));
    let (format, size, range, color) = if image {
        (
            ExportFormat::PngStill { sixteen_bit: false },
            Size::new(width, height),
            TickRange {
                start: ticks(time),
                end: ticks(time + 1. / rate.to_f64()),
            },
            OutputColor::SrgbImage,
        )
    } else if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
    {
        (
            ExportFormat::H264,
            Size::new(width.next_multiple_of(2), height.next_multiple_of(2)),
            TickRange {
                start: Ticks::ZERO,
                end: ticks(comp.duration()),
            },
            OutputColor::Rec709QuickTime {
                candidate: QuickTimeTag::Cicp1_13_1,
            },
        )
    } else {
        bail!("Choose a .mp4 video or .png still destination");
    };
    render_delivery(
        snapshot,
        media,
        path,
        ExportSettings {
            format,
            alpha: AlphaOutput::None,
            quality: QualityTier::High,
            size,
            frame_rate: FrameRate::new(rate.num().try_into()?, rate.den().try_into()?),
            range,
            audio: !image,
            audio_index_playhead: None,
            motion_blur: true,
            color,
            precision: Precision::Float32,
            dither: image,
            draft_from_proxies: false,
            delivery: Default::default(),
        },
        fonts,
        &AtomicBool::new(false),
        &mut |_| {},
    )
}

pub(super) fn render_delivery(
    snapshot: Snapshot,
    media: &MediaPaths,
    destination: PathBuf,
    settings: ExportSettings,
    fonts: RenderFonts,
    cancel: &AtomicBool,
    progress: &mut (dyn FnMut(render::Progress) + Send),
) -> Result<PathBuf> {
    let gpu =
        pm_gpu::Gpu::new("Powermove Linux export").context("Initialize the Vulkan renderer")?;
    let mut renderer = Renderer::new(gpu.device, gpu.queue);
    renderer
        .set_main_effects_for_document(&snapshot.document)
        .map_err(anyhow::Error::msg)
        .context("Load the composition's effects")?;
    fonts.sync(&mut renderer, &mut None);
    let job = ExportJob {
        composition: snapshot.render_comp(),
        document: snapshot.document,
        settings,
        media: Arc::new(media.clone()),
        destination,
        overwrite: Overwrite::Fail,
        mode: None,
        seed: 1,
    };
    let result = render::with_encoder_retry(cancel, |pacing| {
        let plan = render::plan_export_for(&job, &renderer)?;
        let sink = render::sink_for_with_pacing(&plan, pacing)?;
        render::run_export_into(
            &mut renderer,
            &job,
            plan,
            sink,
            &render::Unrestricted,
            cancel,
            progress,
        )
    });
    Ok(result?.path)
}

pub fn export_file(input: &Path, output: PathBuf) -> Result<PathBuf> {
    let fonts = Fonts::start()?;
    let opened = pm_kernel::open_project(input, Default::default())?;
    let store = pm_kernel::DocumentStore::open(opened);
    let snapshot = store.snapshot();
    let media = Media::resolve(&snapshot, store.media().clone())?;
    export(snapshot, &media.paths, output, 0., fonts.render())
}
