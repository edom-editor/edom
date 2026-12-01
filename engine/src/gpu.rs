//! The GPU side: a wgpu device, the vello renderer, an offscreen target with readback, and
//! window surfaces.

use std::fmt;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use vello::kurbo::Affine;
use vello::peniko::Color;
use vello::util::{RenderContext, RenderSurface};
use vello::wgpu;
use vello::{AaConfig, AaSupport, RenderParams, RendererOptions, Scene};

use crate::damage::{Damage, Drawn, PaintRegion};
use crate::glyphs::TextPass;
use crate::termgrid::Grids;

/// Why rendering could not happen.
#[derive(Debug)]
pub enum RenderError {
    /// No GPU adapter that can run vello (it needs compute shaders) was found.
    NoAdapter,
    /// The frame is larger than the device's maximum texture size.
    TooLarge { width: u32, height: u32, max: u32 },
    /// The window surface could not be created or configured.
    Surface(String),
    /// vello or wgpu reported an error.
    Gpu(String),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::NoAdapter => f.write_str("no usable GPU adapter"),
            RenderError::TooLarge { width, height, max } => write!(
                f,
                "a {width}x{height} frame exceeds the GPU's maximum texture size of {max}"
            ),
            RenderError::Surface(why) => write!(f, "window surface: {why}"),
            RenderError::Gpu(why) => write!(f, "GPU error: {why}"),
        }
    }
}

impl std::error::Error for RenderError {}

fn gpu_error(error: impl fmt::Display) -> RenderError {
    RenderError::Gpu(error.to_string())
}

/// How frames are handed to the display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PresentMode {
    /// Present as soon as the frame is rendered, without waiting for the display's refresh.
    /// Lowest latency. On macOS the window server still composites without tearing.
    #[default]
    Immediate,
    /// Wait for the display's refresh (FIFO). Adds up to one refresh interval of latency.
    Vsync,
}

impl PresentMode {
    fn to_wgpu(self) -> wgpu::PresentMode {
        match self {
            PresentMode::Immediate => wgpu::PresentMode::AutoNoVsync,
            PresentMode::Vsync => wgpu::PresentMode::AutoVsync,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            PresentMode::Immediate => "immediate",
            PresentMode::Vsync => "vsync",
        }
    }
}

/// A window's swapchain plus the intermediate texture a frame is drawn into.
pub struct WindowSurface {
    inner: RenderSurface<'static>,
    mode: PresentMode,
    /// Whether the intermediate texture is ours: one the terminal and text passes can draw
    /// to and the layer can be copied into. vello's own lacks those usages; it is replaced
    /// before the first frame, and again after each resize.
    renderable: bool,
    /// What vello drew for the window's last frame (EN-0022).
    layer: Option<Layer>,
    /// The [`Gpu::generation`] the surface's objects were made for: an older one's are
    /// made again on the current device before the next frame (R70, R71).
    generation: u64,
    /// The size the window last asked for, when it was over the device's limit and the
    /// surface kept its old size (R68).
    refused: Option<(u32, u32)>,
}

/// The frame vello draws, kept between frames: each frame copies it into the target and
/// the terminal and text passes draw over that, so that vello draws again only what
/// changed (EN-0022).
struct Layer {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    drawn: Drawn,
}

/// What the frame's scene is made of, for what vello must draw again of the layer.
pub(crate) struct FrameParts<'a> {
    /// The editor's frame, the size, the scale's bits and the background.
    pub key: (u64, u32, u32, u32, u32),
    pub regions: &'a [PaintRegion],
}

impl WindowSurface {
    /// Size in physical pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.inner.config.width, self.inner.config.height)
    }

    pub fn present_mode(&self) -> PresentMode {
        self.mode
    }
}

/// Offscreen render target and the buffer its pixels are read back through.
struct Offscreen {
    width: u32,
    height: u32,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    buffer: wgpu::Buffer,
    /// Bytes per row in `buffer`, padded to wgpu's row alignment.
    row_bytes: u32,
    /// What vello drew for the last frame (EN-0022).
    layer: Option<Layer>,
}

/// GPU-side timings of one offscreen frame.
pub(crate) struct OffscreenTimings {
    pub submit: Duration,
    pub gpu: Duration,
    pub readback: Duration,
}

/// GPU-side timings of one window frame.
pub(crate) struct SurfaceTimings {
    pub submit: Duration,
    pub acquire: Duration,
    pub present: Duration,
}

pub(crate) struct Gpu {
    context: RenderContext,
    device: usize,
    vello: vello::Renderer,
    offscreen: Option<Offscreen>,
    /// What vello draws a damaged rectangle into before it is copied into the layer.
    scratch: Option<wgpu::Texture>,
    /// The scene moved to a damaged rectangle's corner.
    moved: Scene,
    /// Draw every frame whole (`EDOM_DAMAGE=0`), to compare.
    whole: bool,
    /// What the last frame drew of the layer, for the tests and the bench.
    last_damage: Damage,
    /// What is drawn in place of a scene too large for the GPU.
    empty: Scene,
    /// Why the device in use was lost, once wgpu says it was (R71).
    lost: Arc<Mutex<Option<String>>>,
    /// The lost device was let go and no other was found yet: every frame is
    /// `RenderError::NoAdapter` until one is.
    no_device: bool,
    /// One more at each move to another device and each recovery from a lost one: what
    /// was made on an older device is not used again (R70).
    generation: u64,
    /// The last frame failed: the device may have been lost without wgpu having said so
    /// yet, which it does when it is polled.
    suspect: std::cell::Cell<bool>,
}

/// Have `device` say in `lost` when it is lost (R71).
fn watch_loss(device: &wgpu::Device) -> Arc<Mutex<Option<String>>> {
    let lost = Arc::new(Mutex::new(None));
    let said = lost.clone();
    device.set_device_lost_callback(move |reason, message| {
        if let Ok(mut lost) = said.lock() {
            lost.get_or_insert(format!("{reason:?}: {message}"));
        }
    });
    lost
}

impl Gpu {
    pub fn new() -> Result<Gpu, RenderError> {
        let mut context = RenderContext::new();
        let device = pollster::block_on(context.device(None)).ok_or(RenderError::NoAdapter)?;
        let vello = new_vello(&context.devices[device].device)?;
        let lost = watch_loss(&context.devices[device].device);
        Ok(Gpu {
            context,
            device,
            vello,
            offscreen: None,
            scratch: None,
            moved: Scene::new(),
            whole: std::env::var_os("EDOM_DAMAGE").is_some_and(|v| v == "0"),
            last_damage: Damage::Full,
            empty: Scene::new(),
            lost,
            no_device: false,
            generation: 0,
            suspect: std::cell::Cell::new(false),
        })
    }

    fn device(&self) -> &wgpu::Device {
        &self.context.devices[self.device].device
    }

    /// Counts the renderer's moves to another device ([`Gpu::recover`], R70).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Drop every object made on the device in use, before another is used (R70).
    fn forget_device_objects(&mut self) {
        self.offscreen = None;
        self.scratch = None;
        self.generation += 1;
    }

    // See spec/engine/rendering#R71.
    /// Before a frame: if the device was lost, fail this frame saying so and let it go;
    /// at the next, ask for a device again and make what the renderer needs on it. Until
    /// one is found every frame is `RenderError::NoAdapter`. The editor is not touched.
    pub fn recover(&mut self) -> Result<(), RenderError> {
        if self.suspect.replace(false) && !self.no_device {
            // wgpu says a device is lost when it is polled.
            let _ = self.device().poll(wgpu::PollType::Poll);
        }
        let lost = self.lost.lock().ok().and_then(|mut lost| lost.take());
        if let Some(why) = lost {
            // The lost device's handle goes, so that asking for a device makes a new one.
            if self.device < self.context.devices.len() {
                self.context.devices.remove(self.device);
            }
            self.device = 0;
            self.no_device = true;
            self.forget_device_objects();
            return Err(RenderError::Gpu(format!("device lost: {why}")));
        }
        if !self.no_device {
            return Ok(());
        }
        let device = pollster::block_on(self.context.device(None)).ok_or(RenderError::NoAdapter)?;
        self.vello = new_vello(&self.context.devices[device].device)?;
        self.lost = watch_loss(&self.context.devices[device].device);
        self.device = device;
        self.no_device = false;
        self.forget_device_objects();
        Ok(())
    }

    /// A frame failed: the next [`Gpu::recover`] asks the device whether it was lost.
    pub fn note_failure(&self) {
        self.suspect.set(true);
    }

    /// For tests: lose the device as a driver reset would.
    #[cfg(test)]
    pub fn lose_device(&self) {
        self.device().destroy();
    }

    /// The most bytes a buffer bound as storage may have (R66, R69).
    fn max_storage_bytes(&self) -> u64 {
        let limits = self.device().limits();
        limits
            .max_buffer_size
            .min(limits.max_storage_buffer_binding_size)
    }

    /// Name of the adapter in use, for reports.
    pub fn adapter_name(&self) -> String {
        let info = self.context.devices[self.device].adapter().get_info();
        format!("{} ({:?})", info.name, info.backend)
    }

    fn check_size(&self, width: u32, height: u32) -> Result<(), RenderError> {
        let max = self.device().limits().max_texture_dimension_2d;
        if width > max || height > max {
            return Err(RenderError::TooLarge { width, height, max });
        }
        Ok(())
    }

    /// Block until the GPU has finished everything submitted so far.
    pub fn wait(&self) -> Result<(), RenderError> {
        if self.no_device {
            return Err(RenderError::NoAdapter);
        }
        self.device()
            .poll(wgpu::PollType::wait_indefinitely())
            .map(|_| ())
            .map_err(gpu_error)
    }

    fn params(background: Color, width: u32, height: u32) -> RenderParams {
        RenderParams {
            base_color: background,
            width,
            height,
            antialiasing_method: AaConfig::Area,
        }
    }

    /// Render `scene` to an offscreen texture, wait for the GPU and read the texture back into
    /// `out` as `0x00RRGGBB`. `out` must hold `width * height` pixels, both non-zero.
    #[allow(clippy::too_many_arguments)]
    pub fn render_offscreen(
        &mut self,
        scene: &Scene,
        background: Color,
        width: u32,
        height: u32,
        out: &mut [u32],
        grids: &mut Grids,
        text: &mut TextPass,
        parts: &FrameParts<'_>,
    ) -> Result<OffscreenTimings, RenderError> {
        let submit = self.submit_offscreen(scene, background, width, height, grids, text, parts)?;

        let start = Instant::now();
        self.wait()?;
        let gpu = start.elapsed();

        let readback = self.read_offscreen(out)?;
        Ok(OffscreenTimings {
            submit,
            gpu,
            readback,
        })
    }

    /// Have vello resolve `scene` and submit its GPU work, targeting the offscreen texture,
    /// then the terminal grids' pass if the frame shows any and the text's. Returns the CPU
    /// time that took, without waiting for the GPU. `width` and `height` must be non-zero.
    #[allow(clippy::too_many_arguments)]
    pub fn submit_offscreen(
        &mut self,
        scene: &Scene,
        background: Color,
        width: u32,
        height: u32,
        grids: &mut Grids,
        text: &mut TextPass,
        parts: &FrameParts<'_>,
    ) -> Result<Duration, RenderError> {
        self.recover()?;
        self.check_size(width, height)?;
        if !self
            .offscreen
            .as_ref()
            .is_some_and(|o| (o.width, o.height) == (width, height))
        {
            // See spec/engine/rendering#R65.
            // See spec/engine/rendering#R66.
            self.offscreen = None;
            let readback = u64::from(row_bytes(width)) * u64::from(height);
            let max = self.device().limits().max_buffer_size;
            if readback > max {
                return Err(RenderError::Gpu(format!(
                    "a readback buffer of {readback} bytes exceeds the GPU's limit of {max}"
                )));
            }
            let device = self.device();
            let offscreen = guarded(device, || Ok(new_offscreen(device, width, height)))?;
            self.offscreen = Some(offscreen);
        }
        let start = Instant::now();
        let mut offscreen = self.offscreen.take().expect("created above");
        let drawn = self.draw_layer(
            &mut offscreen.layer,
            &offscreen.texture,
            scene,
            background,
            (width, height),
            parts,
        );
        self.offscreen = Some(offscreen);
        drawn?;
        let handle = &self.context.devices[self.device];
        let (device, queue) = (&handle.device, &handle.queue);
        let target = self.offscreen.as_ref().expect("put back above");
        let vello = &mut self.vello;
        let panes = guarded(device, || {
            grids.encode(device, queue, vello, &target.view, (width, height))
        });
        if let Err(error) = panes {
            // Out of memory or over a limit: the panes' GPU objects are made again.
            grids.drop_gpu();
            return Err(error);
        }
        let encoded = guarded(device, || {
            text.encode(device, queue, vello, &target.view, (width, height))
        });
        if let Err(error) = encoded {
            // Out of memory or over a limit: the next frames' text is vello's.
            text.fail();
            return Err(error);
        }
        Ok(start.elapsed())
    }

    /// What the last frame drew of its layer.
    pub fn last_damage(&self) -> Damage {
        self.last_damage
    }

    /// Draw only what changed of each frame (the default), or every frame whole.
    pub fn set_damage(&mut self, on: bool) {
        self.whole = !on;
    }

    /// Bring `layer` up to date with `scene`, drawing with vello only what changed since the
    /// layer was last drawn (all of it for a new layer), then copy it into `target`.
    fn draw_layer(
        &mut self,
        layer: &mut Option<Layer>,
        target: &wgpu::Texture,
        scene: &Scene,
        background: Color,
        (width, height): (u32, u32),
        parts: &FrameParts<'_>,
    ) -> Result<(), RenderError> {
        let max_texture = self.device().limits().max_texture_dimension_2d;
        let max_storage = self.max_storage_bytes();
        let Gpu {
            context,
            device: index,
            vello,
            scratch,
            moved,
            whole,
            last_damage,
            empty,
            ..
        } = self;
        let handle = &context.devices[*index];
        let (device, queue) = (&handle.device, &handle.queue);
        if layer
            .as_ref()
            .is_none_or(|l| (l.texture.width(), l.texture.height()) != (width, height))
        {
            // See spec/engine/rendering#R65.
            *layer = None;
            let texture = guarded(device, || {
                Ok(layer_texture(device, width, height, "edom layer"))
            })?;
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            *layer = Some(Layer {
                texture,
                view,
                drawn: Drawn::default(),
            });
        }
        let layer = layer.as_mut().expect("made above");
        // See spec/engine/rendering#R64.
        // The regions are the layer's only once the draw they describe is submitted:
        // until then, and after an error or a panic, the layer is drawn whole next time.
        let mut drawn = std::mem::take(&mut layer.drawn);
        if *whole {
            drawn.forget();
        }
        let damage = drawn.damage(parts.key, parts.regions);
        // A scene too large for the GPU's largest buffer: a frame of its background only
        // (EN-0020), drawn whole and forgotten, so the next frame is drawn whole again.
        let (scene, damage) = if fits(scene, max_storage) {
            (scene, damage)
        } else {
            drawn.forget();
            (&*empty, Damage::Full)
        };
        *last_damage = damage;
        // See spec/engine/rendering#R65.
        // Every call that can raise a validation or memory error is in the scopes: the
        // textures, vello's draws, the copies and the submission.
        let submitted = guarded(device, || {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("edom layer"),
            });
            match damage {
                Damage::None => {}
                Damage::Full => vello
                    .render_to_texture(
                        device,
                        queue,
                        scene,
                        &layer.view,
                        &Gpu::params(background, width, height),
                    )
                    .map_err(gpu_error)?,
                Damage::Rect(x, y, w, h) => {
                    if scratch
                        .as_ref()
                        .is_none_or(|s| s.width() < w || s.height() < h)
                    {
                        // See spec/engine/rendering#R67.
                        let (sw, sh) = scratch_size(
                            (w, h),
                            scratch.as_ref().map(|s| (s.width(), s.height())),
                            max_texture,
                        );
                        // The old one goes before the new one is made.
                        drop(scratch.take());
                        *scratch = Some(layer_texture(device, sw, sh, "edom damage"));
                    }
                    let scratch = scratch.as_ref().expect("made above");
                    moved.reset();
                    moved.append(
                        scene,
                        Some(Affine::translate((-f64::from(x), -f64::from(y)))),
                    );
                    let view = scratch.create_view(&wgpu::TextureViewDescriptor::default());
                    vello
                        .render_to_texture(
                            device,
                            queue,
                            moved,
                            &view,
                            &Gpu::params(background, w, h),
                        )
                        .map_err(gpu_error)?;
                    encoder.copy_texture_to_texture(
                        scratch.as_image_copy(),
                        wgpu::TexelCopyTextureInfo {
                            texture: &layer.texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d { x, y, z: 0 },
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::Extent3d {
                            width: w,
                            height: h,
                            depth_or_array_layers: 1,
                        },
                    );
                }
            }
            encoder.copy_texture_to_texture(
                layer.texture.as_image_copy(),
                target.as_image_copy(),
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit([encoder.finish()]);
            Ok(())
        });
        // What is in the layer is known only if all of it was submitted.
        if submitted.is_ok() {
            layer.drawn = drawn;
        }
        submitted
    }

    /// Size of the offscreen texture, if one exists.
    pub fn offscreen_size(&self) -> Option<(u32, u32)> {
        self.offscreen.as_ref().map(|o| (o.width, o.height))
    }

    /// Copy the offscreen texture into `out` as `0x00RRGGBB` and return the time that took.
    /// Blocks until the GPU has finished the work submitted before it. `out` must hold as many
    /// pixels as the texture.
    pub fn read_offscreen(&self, out: &mut [u32]) -> Result<Duration, RenderError> {
        let handle = &self.context.devices[self.device];
        let (device, queue) = (&handle.device, &handle.queue);
        let Some(target) = self.offscreen.as_ref() else {
            return Err(RenderError::Gpu(
                "no offscreen frame has been rendered".to_owned(),
            ));
        };
        let (width, height) = (target.width, target.height);

        let start = Instant::now();
        // See spec/engine/rendering#R65.
        let slice = guarded(device, || {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("edom readback"),
            });
            encoder.copy_texture_to_buffer(
                target.texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &target.buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(target.row_bytes),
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
            let slice = target.buffer.slice(..);
            let (sender, receiver) = mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .map_err(gpu_error)?;
            receiver.recv().map_err(gpu_error)?.map_err(gpu_error)?;
            Ok(slice)
        })?;
        {
            let data = slice.get_mapped_range().map_err(gpu_error)?;
            let rows = data.chunks(target.row_bytes as usize);
            for (row, pixels) in rows.zip(out.chunks_mut(width as usize)) {
                for (rgba, pixel) in row.as_chunks::<4>().0.iter().zip(pixels) {
                    *pixel =
                        u32::from(rgba[0]) << 16 | u32::from(rgba[1]) << 8 | u32::from(rgba[2]);
                }
            }
        }
        target.buffer.unmap();
        Ok(start.elapsed())
    }

    /// Create a surface for a window. `width` and `height` are physical pixels.
    pub fn create_surface(
        &mut self,
        window: impl Into<wgpu::SurfaceTarget<'static>>,
        width: u32,
        height: u32,
        mode: PresentMode,
    ) -> Result<WindowSurface, RenderError> {
        self.recover()?;
        // See spec/engine/rendering#R68.
        self.check_size(width, height)?;
        let created =
            self.context
                .create_surface(window, width.max(1), height.max(1), mode.to_wgpu());
        let mut inner =
            pollster::block_on(created).map_err(|e| RenderError::Surface(e.to_string()))?;
        if inner.dev_id != self.device {
            // See spec/engine/rendering#R70.
            // The surface needs a different adapter: move everything to its device, and
            // let go of what was made on the old one.
            self.vello = new_vello(&self.context.devices[inner.dev_id].device)?;
            self.lost = watch_loss(&self.context.devices[inner.dev_id].device);
            self.device = inner.dev_id;
            self.forget_device_objects();
        }
        // One frame in flight: a new frame never queues behind an older one.
        inner.config.desired_maximum_frame_latency = 1;
        let device = self.device();
        guarded(device, || {
            self.context.configure_surface(&inner);
            Ok(())
        })
        .map_err(surface_error)?;
        Ok(WindowSurface {
            inner,
            mode,
            renderable: false,
            layer: None,
            generation: self.generation,
            refused: None,
        })
    }

    // See spec/engine/rendering#R70.
    // See spec/engine/rendering#R71.
    /// Make `surface`'s objects again on the device in use if they were made on another:
    /// its layer and intermediate texture are dropped and its swapchain configured for the
    /// current device, with a new blitter.
    fn follow_device(&self, surface: &mut WindowSurface) -> Result<(), RenderError> {
        if surface.generation == self.generation {
            return Ok(());
        }
        surface.layer = None;
        surface.renderable = false;
        surface.inner.dev_id = self.device;
        let device = self.device();
        guarded(device, || {
            surface.inner.blitter = wgpu::util::TextureBlitter::new(device, surface.inner.format);
            let (texture, view) = intermediate(
                device,
                surface.inner.config.width,
                surface.inner.config.height,
                true,
            );
            surface.inner.target_texture = texture;
            surface.inner.target_view = view;
            self.context.configure_surface(&surface.inner);
            Ok(())
        })
        .map_err(surface_error)?;
        surface.renderable = true;
        surface.generation = self.generation;
        Ok(())
    }

    /// Present the surface's frames with `mode` from the next frame on. Reconfigures the
    /// swapchain only when the mode changes; the textures vello draws into are kept.
    pub fn set_present_mode(&self, surface: &mut WindowSurface, mode: PresentMode) {
        if surface.mode != mode {
            surface.mode = mode;
            if self.no_device || surface.generation != self.generation {
                // Configured with the mode when it is made again on the device.
                surface.inner.config.present_mode = mode.to_wgpu();
                return;
            }
            let _ = guarded(self.device(), || {
                self.context
                    .set_present_mode(&mut surface.inner, mode.to_wgpu());
                Ok(())
            });
        }
    }

    pub fn resize_surface(&self, surface: &mut WindowSurface, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if surface.size() == (width, height) {
            surface.refused = None;
            return;
        }
        // See spec/engine/rendering#R68.
        // A size over the limit is refused, and the frames fail until the window is
        // given one that fits; they are not drawn at the old size.
        if self.check_size(width, height).is_err() {
            surface.refused = Some((width, height));
            return;
        }
        surface.refused = None;
        if self.no_device || surface.generation != self.generation {
            // Made at this size on the device when it is made again.
            surface.inner.config.width = width;
            surface.inner.config.height = height;
            return;
        }
        let resized = guarded(self.device(), || {
            self.context
                .resize_surface(&mut surface.inner, width, height);
            Ok(())
        });
        if resized.is_err() {
            // Made again before the next frame.
            surface.generation = surface.generation.wrapping_sub(1);
        }
        // vello made new intermediate textures, without the render-pass usage.
        surface.renderable = false;
    }

    /// Render `scene` to the window and present it. `Ok(None)` means the frame was skipped
    /// because the window cannot be drawn to right now (occluded or minimised).
    pub fn render_to_surface(
        &mut self,
        scene: &Scene,
        background: Color,
        surface: &mut WindowSurface,
        grids: &mut Grids,
        text: &mut TextPass,
        parts: &FrameParts<'_>,
    ) -> Result<Option<SurfaceTimings>, RenderError> {
        self.recover()?;
        if let Some((width, height)) = surface.refused {
            let max = self.device().limits().max_texture_dimension_2d;
            return Err(RenderError::TooLarge { width, height, max });
        }
        self.follow_device(surface)?;
        let (width, height) = surface.size();
        if !surface.renderable {
            // See spec/engine/rendering#R65.
            let device = self.device();
            let (texture, view) =
                guarded(device, || Ok(intermediate(device, width, height, true)))?;
            surface.inner.target_texture = texture;
            surface.inner.target_view = view;
            surface.renderable = true;
        }

        // vello renders with compute shaders and cannot target the swapchain texture, so it
        // draws into its layer, which is copied into an intermediate texture that the
        // terminal and text passes draw over and that is then blitted to the drawable.
        let start = Instant::now();
        let target_texture = surface.inner.target_texture.clone();
        self.draw_layer(
            &mut surface.layer,
            &target_texture,
            scene,
            background,
            (width, height),
            parts,
        )?;
        let handle = &self.context.devices[self.device];
        let (device, queue) = (&handle.device, &handle.queue);
        let vello = &mut self.vello;
        let target_view = &surface.inner.target_view;
        let panes = guarded(device, || {
            grids.encode(device, queue, vello, target_view, (width, height))
        });
        if let Err(error) = panes {
            // Out of memory or over a limit: the panes' GPU objects are made again.
            grids.drop_gpu();
            return Err(error);
        }
        let encoded = guarded(device, || {
            text.encode(device, queue, vello, target_view, (width, height))
        });
        if let Err(error) = encoded {
            text.fail();
            return Err(error);
        }
        let submit = start.elapsed();

        // Take the drawable as late as possible.
        let start = Instant::now();
        let mut reconfigured = false;
        let drawable = loop {
            use wgpu::CurrentSurfaceTexture as Current;
            match surface.inner.surface.get_current_texture() {
                Current::Success(texture) | Current::Suboptimal(texture) => break texture,
                Current::Timeout | Current::Occluded => return Ok(None),
                Current::Outdated | Current::Lost if !reconfigured => {
                    guarded(device, || {
                        self.context.configure_surface(&surface.inner);
                        Ok(())
                    })
                    .map_err(surface_error)?;
                    reconfigured = true;
                }
                other => {
                    return Err(RenderError::Surface(format!(
                        "cannot acquire a frame: {other:?}"
                    )))
                }
            }
        };
        let acquire = start.elapsed();

        let start = Instant::now();
        // See spec/engine/rendering#R65.
        guarded(device, || {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("edom blit"),
            });
            surface.inner.blitter.copy(
                device,
                &mut encoder,
                &surface.inner.target_view,
                &drawable
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default()),
            );
            queue.submit([encoder.finish()]);
            queue.present(drawable);
            Ok(())
        })?;
        let present = start.elapsed();

        Ok(Some(SurfaceTimings {
            submit,
            acquire,
            present,
        }))
    }
}

/// About how many bytes vello's scene buffer takes for `scene` once its glyphs are resolved
/// to outlines: the encoding's streams, and a generous outline for each glyph.
pub(crate) fn scene_bytes(scene: &Scene) -> u64 {
    let e = scene.encoding();
    let words = e.path_tags.len() / 4
        + e.path_data.len()
        + e.draw_tags.len()
        + e.draw_data.len()
        + e.transforms.len() * 6
        + e.styles.len() * 2;
    // An outline of a text glyph is some tens of segments of 8 to 16 bytes; 1 KiB each
    // over-counts, which is the side to err on.
    (words as u64) * 4 + e.resources.glyphs.len() as u64 * 1024
}

/// Whether `scene` fits in the device's largest buffer. One that does not is drawn as an
/// empty scene, a frame of only its background, rather than as a GPU error at every frame
/// (SHELL-0001 keeps edom up through those, but nothing is drawn). The leaves bound what
/// they draw of a line ([`crate::leaf::LONG_LINE`]), so this is the last guard, not the
/// way scenes are kept small.
fn fits(scene: &Scene, max: u64) -> bool {
    static SAID: std::sync::Once = std::sync::Once::new();
    // See spec/engine/rendering#R69.
    // `max` is the smaller of the largest buffer and the largest bound as storage.
    let bytes = scene_bytes(scene);
    if bytes <= max / 2 {
        return true;
    }
    SAID.call_once(|| {
        edom_protocol::say!(
            "petra: a frame of about {bytes} bytes of scene exceeds the GPU's largest buffer \
             ({max}); drawing its background only"
        );
    });
    false
}

/// Run `render` (vello's, a pass's) with wgpu's validation and memory errors caught and
/// returned, instead of reaching the device's handler for errors no one caught, which
/// panics.
pub(crate) fn guarded<T>(
    device: &wgpu::Device,
    render: impl FnOnce() -> Result<T, RenderError>,
) -> Result<T, RenderError> {
    let out_of_memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let rendered = render();
    let invalid = pollster::block_on(validation.pop());
    let exhausted = pollster::block_on(out_of_memory.pop());
    let rendered = rendered?;
    match invalid.or(exhausted) {
        Some(error) => Err(gpu_error(error)),
        None => Ok(rendered),
    }
}

/// A surface call's error as one ([`RenderError::Surface`]).
fn surface_error(error: RenderError) -> RenderError {
    match error {
        RenderError::Gpu(why) => RenderError::Surface(why),
        other => other,
    }
}

/// Bytes per row of a readback of a frame `width` pixels wide, padded to wgpu's row
/// alignment.
fn row_bytes(width: u32) -> u32 {
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    (width * 4).div_ceil(align) * align
}

// See spec/engine/rendering#R67.
/// The damage scratch's size for damage `w` x `h`, given the one there (`old`): each side
/// rounded up to 256, never smaller than the old one, and at most `max`.
fn scratch_size((w, h): (u32, u32), old: Option<(u32, u32)>, max: u32) -> (u32, u32) {
    let round = |n: u32| n.div_ceil(256).max(1).saturating_mul(256);
    let (old_w, old_h) = old.unwrap_or((0, 0));
    (
        round(w).max(old_w).min(max).max(w.min(max)),
        round(h).max(old_h).min(max).max(h.min(max)),
    )
}

fn new_vello(device: &wgpu::Device) -> Result<vello::Renderer, RenderError> {
    vello::Renderer::new(
        device,
        RendererOptions {
            // Area antialiasing is the fastest mode and the right one for text.
            antialiasing_support: AaSupport::area_only(),
            ..RendererOptions::default()
        },
    )
    .map_err(gpu_error)
}

/// vello's intermediate texture for a window, as `vello::util` makes it, with the
/// render-pass usage the terminal grid's pass draws with when `renderable`.
fn intermediate(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    renderable: bool,
) -> (wgpu::Texture, wgpu::TextureView) {
    let mut usage = wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING;
    if renderable {
        usage |= wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST;
    }
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("edom intermediate"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

fn new_offscreen(device: &wgpu::Device, width: u32, height: u32) -> Offscreen {
    let usage = wgpu::TextureUsages::STORAGE_BINDING
        | wgpu::TextureUsages::COPY_SRC
        | wgpu::TextureUsages::COPY_DST
        | wgpu::TextureUsages::RENDER_ATTACHMENT;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("edom offscreen"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let row_bytes = row_bytes(width);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("edom readback"),
        size: u64::from(row_bytes) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    Offscreen {
        width,
        height,
        texture,
        view,
        buffer,
        row_bytes,
        layer: None,
    }
}

/// A texture for a layer, or for vello to draw a damaged rectangle into: one vello can draw
/// to and that can be copied from and into.
fn layer_texture(device: &wgpu::Device, width: u32, height: u32, label: &str) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vello::kurbo::{Affine, Rect};
    use vello::peniko::Fill;

    // spec: engine/rendering#R67
    #[test]
    fn the_damage_scratch_is_rounded_to_256_kept_and_clamped_to_the_device() {
        assert_eq!(scratch_size((10, 300), None, 8192), (256, 512));
        assert_eq!(scratch_size((10, 10), Some((512, 768)), 8192), (512, 768));
        assert_eq!(scratch_size((8000, 8100), None, 8100), (8100, 8100));
        assert_eq!(scratch_size((0, 0), None, 8192), (256, 256));
    }

    // spec: engine/rendering#R30
    #[test]
    fn a_scene_is_counted_by_its_streams_and_glyphs() {
        let mut scene = Scene::new();
        assert_eq!(scene_bytes(&scene), 0);
        scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            Color::WHITE,
            None,
            &Rect::new(0.0, 0.0, 10.0, 10.0),
        );
        let one = scene_bytes(&scene);
        assert!(one > 0);
    }
}
