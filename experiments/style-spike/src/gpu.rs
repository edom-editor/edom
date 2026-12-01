//! Offscreen rendering of a `vello::Scene` to RGBA pixels and a PNG file.
//!
//! The approach is the one in `shell/src/gpu.rs` (render to an `Rgba8Unorm` storage texture,
//! copy it to a mappable buffer, read it back), cut down to what the spike needs and written
//! against vello 0.11, the version the released Blitz crates use.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use vello::peniko::Color;
use vello::util::RenderContext;
use vello::wgpu;
use vello::{AaConfig, AaSupport, RenderParams, RendererOptions, Scene};

pub struct Gpu {
    context: RenderContext,
    device: usize,
    vello: vello::Renderer,
}

pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// RGBA, 8 bits per channel, row-major.
    pub rgba: Vec<u8>,
    /// CPU time vello spent resolving the scene and submitting GPU work.
    pub submit: Duration,
    /// Time waiting for the GPU and reading the pixels back.
    pub gpu_and_readback: Duration,
}

impl Gpu {
    /// `None` when the machine has no adapter vello can use.
    pub fn new() -> Option<Gpu> {
        let mut context = RenderContext::new();
        let device = pollster::block_on(context.device(None))?;
        let vello = vello::Renderer::new(
            &context.devices[device].device,
            RendererOptions {
                antialiasing_support: AaSupport::area_only(),
                ..RendererOptions::default()
            },
        )
        .ok()?;
        Some(Gpu {
            context,
            device,
            vello,
        })
    }

    pub fn adapter_name(&self) -> String {
        let info = self.context.devices[self.device].adapter().get_info();
        format!("{} ({:?})", info.name, info.backend)
    }

    pub fn render(&mut self, scene: &Scene, background: Color, width: u32, height: u32) -> Frame {
        let handle = &self.context.devices[self.device];
        let (device, queue) = (&handle.device, &handle.queue);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("spike offscreen"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let row_bytes = (width * 4).div_ceil(align) * align;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spike readback"),
            size: u64::from(row_bytes) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let start = Instant::now();
        self.vello
            .render_to_texture(
                device,
                queue,
                scene,
                &view,
                &RenderParams {
                    base_color: background,
                    width,
                    height,
                    antialiasing_method: AaConfig::Area,
                },
            )
            .expect("vello render");
        let submit = start.elapsed();

        let start = Instant::now();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("spike readback"),
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        let (sender, receiver) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        receiver.recv().expect("map reply").expect("map");
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        {
            let data = slice.get_mapped_range().expect("mapped range");
            for row in data.chunks(row_bytes as usize) {
                rgba.extend_from_slice(&row[..(width * 4) as usize]);
            }
        }
        buffer.unmap();
        Frame {
            width,
            height,
            rgba,
            submit,
            gpu_and_readback: start.elapsed(),
        }
    }
}

impl Frame {
    pub fn write_png(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).expect("create output directory");
        }
        let file = BufWriter::new(File::create(path).expect("create png"));
        let mut encoder = png::Encoder::new(file, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(&self.rgba).expect("png data");
    }

    /// Number of pixels that differ from the top-left pixel: a cheap "something was drawn" check.
    pub fn non_background_pixels(&self) -> usize {
        let first = &self.rgba[..4];
        self.rgba.chunks_exact(4).filter(|p| *p != first).count()
    }
}
