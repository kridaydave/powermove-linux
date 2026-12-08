//! Viewer-only presentation pass for Linux's wgpu presenter. This is the
//! equivalent of the channel branch in `viewer.metal`; it never changes the
//! rendered frame, only the texture handed to the window.
use crate::Channels;
use pm_render::CommandBracket;
use std::sync::Arc;
use wgpu::util::DeviceExt;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    channels: u32,
    target_width: u32,
    target_height: u32,
    pad0: u32,
}

pub struct Renderer {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    targets: Vec<Arc<wgpu::Texture>>,
}

impl Renderer {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Viewer channel display WGSL"),
            source: wgpu::ShaderSource::Wgsl(
                format!(
                    "{}\n{}",
                    pm_color::wgsl::CSS_GAMUT,
                    include_str!("display.wgsl")
                )
                .into(),
            ),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Viewer channel display bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<Params>() as u64),
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Viewer channel display layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Viewer channel display"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: pm_gpu::pipeline_cache::for_device(device).as_ref(),
        });
        Self {
            pipeline,
            layout,
            targets: Vec::new(),
        }
    }

    /// Scale `source` to presentation pixels and convert it for `channels`.
    /// The source is the renderer's pre-SDR-clip floating-point, display-encoded
    /// premultiplied frame. `span`, when timestamp queries are enabled, measures
    /// this pass as part of the preview's GPU cost.
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: &wgpu::Texture,
        channels: Channels,
        target_width: u32,
        target_height: u32,
        span: Option<&pm_export::gpu_time::GpuSpan>,
    ) -> Arc<wgpu::Texture> {
        let (width, height) = (target_width.max(1), target_height.max(1));
        self.targets
            .retain(|t| t.width() == width && t.height() == height);
        let texture = if let Some(texture) = self.targets.iter().find(|t| Arc::strong_count(t) == 1)
        {
            texture.clone()
        } else {
            let texture = Arc::new(device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Viewer channel display target"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            }));
            self.targets.push(texture.clone());
            texture
        };
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Viewer channel display params"),
            contents: bytemuck::bytes_of(&Params {
                channels: channels as u32,
                target_width: width,
                target_height: height,
                pad0: 0,
            }),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let source_view = source.create_view(&Default::default());
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Viewer channel display bind group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&source_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        let target_view = texture.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        if let Some(span) = span {
            span.begin(&mut encoder);
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Viewer channel display pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
        }
        if let Some(span) = span {
            span.end(&mut encoder, &target_view);
        }
        queue.submit([encoder.finish()]);
        texture
    }
}

/// CPU reference of the display-only channel algebra for deterministic tests.
/// Input and output are display-encoded premultiplied values after the SDR
/// delivery clip; range classification itself is tested on the GPU because it
/// reads the unclipped floating-point source.
pub(crate) fn channel_pixel(input: [f32; 4], channels: Channels) -> [f32; 4] {
    let [r, g, b, a] = input;
    let source = if a > 0. {
        [r / a, g / a, b / a]
    } else {
        [0.; 3]
    };
    let (v, alpha) = match channels {
        Channels::Rgb => (source, a),
        Channels::Red | Channels::Green | Channels::Blue => {
            let x = source[channels as usize - 1];
            ([x, x, x], 1.)
        }
        Channels::Alpha => ([a, a, a], 1.),
        Channels::AlphaOverlay => {
            let m = 0.5 * (1. - a);
            (
                [
                    source[0] * a * (1. - m) + m,
                    source[1] * a * (1. - m),
                    source[2] * a * (1. - m),
                ],
                1.,
            )
        }
        Channels::RangeOverlay => (source, a),
    };
    [v[0] * alpha, v[1] * alpha, v[2] * alpha, alpha]
}

#[cfg(test)]
mod tests {
    use super::{Channels, FORMAT, Renderer, channel_pixel};

    #[test]
    fn channel_modes_match_the_presenter_algebra() {
        let p = [0.4, 0.2, 0.1, 0.5];
        assert_eq!(channel_pixel(p, Channels::Rgb), p);
        assert_eq!(channel_pixel(p, Channels::Red), [0.8, 0.8, 0.8, 1.]);
        assert_eq!(channel_pixel(p, Channels::Green), [0.4, 0.4, 0.4, 1.]);
        assert_eq!(channel_pixel(p, Channels::Blue), [0.2, 0.2, 0.2, 1.]);
        assert_eq!(channel_pixel(p, Channels::Alpha), [0.5, 0.5, 0.5, 1.]);
        let overlay = channel_pixel(p, Channels::AlphaOverlay);
        assert_eq!(overlay[3], 1.);
        assert!(overlay[0] > overlay[1] && overlay[1] > overlay[2]);
    }

    fn gpu(what: &str) -> Option<pm_gpu::Gpu> {
        match pm_gpu::Gpu::new(what) {
            Ok(gpu) => Some(gpu),
            Err(error) => {
                eprintln!("NOT RUN: no usable headless GPU adapter for {what}: {error}");
                None
            }
        }
    }

    fn read_rgba(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Vec<u8> {
        let stride = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let size = u64::from(stride) * u64::from(height);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("display test readback"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let submission = queue.submit([encoder.finish()]);
        let slice = buffer.slice(..size);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: None,
            })
            .unwrap();
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range().unwrap();
        let mut out = vec![0; (width * height * 4) as usize];
        for row in 0..height as usize {
            let from = row * stride as usize;
            let to = row * width as usize * 4;
            out[to..to + width as usize * 4]
                .copy_from_slice(&data[from..from + width as usize * 4]);
        }
        drop(data);
        buffer.unmap();
        out
    }

    #[test]
    fn gpu_pass_runs_every_mode_and_reads_back_pixels() {
        let Some(gpu) = gpu("viewer channel display test") else {
            return;
        };
        eprintln!(
            "viewer channel display adapter: {} ({:?})",
            gpu.info.name, gpu.info.backend
        );
        let (width, height) = (2u32, 1u32);
        let source = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("display test source"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        // Premultiplied display-encoded input: opaque (0.8, 0.4, 0.2), then
        // half-alpha straight (0.2, 0.4, 1.2). The last channel is over SDR
        // white before presentation's delivery clip.
        let texels = [
            half::f16::from_f32(0.8),
            half::f16::from_f32(0.4),
            half::f16::from_f32(0.2),
            half::f16::from_f32(1.0),
            half::f16::from_f32(0.1),
            half::f16::from_f32(0.2),
            half::f16::from_f32(0.6),
            half::f16::from_f32(0.5),
        ];
        let bytes = unsafe {
            std::slice::from_raw_parts(texels.as_ptr().cast::<u8>(), size_of_val(&texels))
        };
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &source,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 8),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let mut renderer = Renderer::new(&gpu.device);
        for mode in [
            Channels::Rgb,
            Channels::Red,
            Channels::Green,
            Channels::Blue,
            Channels::Alpha,
            Channels::AlphaOverlay,
            Channels::RangeOverlay,
        ] {
            let out = renderer.render(&gpu.device, &gpu.queue, &source, mode, width, height, None);
            let px = read_rgba(&gpu.device, &gpu.queue, &out, width, height);
            assert_eq!(out.format(), FORMAT);
            match mode {
                Channels::Rgb => {
                    assert!((px[0] as i32 - 204).abs() <= 1, "rgb red: {px:?}");
                    assert!((px[7] as i32 - 128).abs() <= 1, "rgb alpha: {px:?}");
                    assert!(
                        px[6] <= 128,
                        "SDR delivery clips the over-range blue channel: {px:?}"
                    );
                }
                Channels::Red => {
                    assert_eq!(px[3], 255);
                    assert_eq!(px[7], 255);
                    assert!(
                        (px[4] as i32 - 68).abs() <= 2,
                        "red follows the gamut-mapped delivered colour: {px:?}"
                    );
                }
                Channels::Green | Channels::Blue | Channels::Alpha | Channels::AlphaOverlay => {
                    assert_eq!(px[3], 255);
                    assert_eq!(px[7], 255);
                }
                Channels::RangeOverlay => {
                    assert!(
                        px[4] > px[5] * 2 && px[6] > px[5] * 2,
                        "over-range tint: {px:?}"
                    );
                }
            }
        }
    }
}
