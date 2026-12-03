//! SDR preview on the window renderer's wgpu device and queue.
use crate::Snapshot;
use anyhow::{Context as _, Result, bail};
use pm_export::render::{self, MediaPaths};
use pm_gpu::target::Target;
use pm_kernel::project_io::{MediaSource, MediaTable};
use pm_protocol::{color::Precision, common::Ticks};
use pm_render::{RenderRequest, Renderer, text::host::RenderFonts};
use std::sync::Arc;

struct PreviewTarget {
    target: Target,
    texture: Arc<wgpu::Texture>,
}

pub struct Preview {
    renderer: Renderer,
    fonts: RenderFonts,
    installed_fonts: Option<u64>,
    prewarmed: Option<(u64, u64)>,
    targets: Vec<PreviewTarget>,
}

impl Preview {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, fonts: RenderFonts) -> Self {
        let mut renderer = Renderer::new(device, queue);
        renderer.set_program_cache_dir(pm_gpu::pipeline_cache::shader_cache_dir());
        renderer.prewarm_common();
        renderer.set_isolate_layers(true);
        renderer.set_draw_reuse(true);
        Self {
            renderer,
            fonts,
            installed_fonts: None,
            prewarmed: None,
            targets: Vec::new(),
        }
    }

    pub fn prewarm(&mut self, snapshot: &Snapshot) -> Result<()> {
        let stamp = (snapshot.doc_id, snapshot.revision);
        if self.prewarmed == Some(stamp) {
            return Ok(());
        }
        self.renderer
            .set_main_effects_for_document(&snapshot.document)
            .map_err(anyhow::Error::msg)
            .context("Load the composition's effects")?;
        self.renderer
            .prewarm_programs_for(&snapshot.document, &snapshot.render_comp());
        self.prewarmed = Some(stamp);
        Ok(())
    }

    pub fn frame(
        &mut self,
        snapshot: &Snapshot,
        media: &MediaPaths,
        time: Ticks,
        playing: bool,
    ) -> Result<(Arc<wgpu::Texture>, Option<String>)> {
        self.prewarm(snapshot)?;
        self.fonts
            .sync(&mut self.renderer, &mut self.installed_fonts);
        let composition = snapshot.render_comp();
        let (width, height) = render::composition_size(&snapshot.document, &composition)?;
        let size = render::still_size(width, height, 960);
        let mut request = RenderRequest::sized(size, Precision::Float16);
        request.read_ahead = playing;
        request.viewer = true;

        self.targets.retain(|slot| {
            (slot.target.width(), slot.target.height()) == (size.width, size.height)
        });
        // The editor and GPUI's scenes keep a texture alive until draws using it
        // have been submitted. Work already submitted uses the same ordered queue.
        let slot = match self
            .targets
            .iter()
            .find(|slot| Arc::strong_count(&slot.texture) == 1)
        {
            Some(slot) => slot,
            None => {
                let target = Target::new(
                    self.renderer.device(),
                    "Powermove SDR preview",
                    size.width,
                    size.height,
                    wgpu::TextureFormat::Rgba8Unorm,
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                );
                let texture = Arc::new(target.texture.clone());
                self.targets.push(PreviewTarget { target, texture });
                self.targets.last().unwrap()
            }
        };
        let result = self.renderer.render_into(
            &snapshot.document,
            &composition,
            time,
            &request,
            media,
            &slot.target,
            None,
        );
        // Bound the number of preview submissions in flight and let the engine
        // check the shader watchdog before handing the surface to GPUI.
        self.renderer.wait_idle();
        if let Some(error) = self.renderer.watchdog_stopped() {
            bail!("{error}");
        }
        if let Some(error) = self.fonts.after_render() {
            bail!("{error}");
        }
        let failure = result?
            .failures
            .first()
            .map(|failure| format!("{failure:?}"));
        Ok((slot.texture.clone(), failure))
    }
}

/// Keep the extracted ranges alive for every consumer of the scene's paths.
pub struct Media {
    table: MediaTable,
    pub paths: Arc<MediaPaths>,
    _extracted: tempfile::TempDir,
}

impl Media {
    pub fn resolve(snapshot: &Snapshot, table: MediaTable) -> Result<Self> {
        let extracted = tempfile::Builder::new()
            .prefix("powermove-media-")
            .tempdir()?;
        let mut paths = MediaPaths::default();
        let assets: std::collections::HashSet<_> =
            render::asset_ids(&snapshot.document).into_iter().collect();
        for (index, entry) in table.iter().enumerate() {
            let id = entry.id.to_string_lossy();
            if !assets.contains(&id) {
                continue;
            }
            let path = match &entry.source {
                MediaSource::File { path, .. } => path.clone(),
                _ => {
                    let path = extracted.path().join(index.to_string());
                    entry
                        .copy_to(&path)
                        .with_context(|| format!("Read media {}", entry.id))?;
                    path
                }
            };
            paths.insert(id, path);
        }
        Ok(Self {
            table,
            paths: Arc::new(paths),
            _extracted: extracted,
        })
    }

    pub fn matches(&self, table: &MediaTable) -> bool {
        self.table.shares_entries_with(table)
    }
}

#[path = "linux_viewer/overlay.rs"]
pub mod overlay;
