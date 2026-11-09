use std::mem::ManuallyDrop;
use std::path::Path;
use std::time::Instant;

use ash::{khr, vk};
use gpu_allocator::vulkan::{Allocator, AllocatorCreateDesc};
use winit::dpi::PhysicalSize;
use winit::raw_window_handle::{DisplayHandle, WindowHandle};

mod bindless;
mod device;
mod frame;
mod image;
mod instance;
mod map_pipeline;
mod swapchain;
mod texture;
mod timing;

use bindless::Bindless;
use device::Device;
use image::ImageState;
use instance::Instance;
use map_pipeline::MapPipeline;
pub use map_pipeline::Quad;
use swapchain::{Swapchain, SwapchainImage};
use texture::Textures;
pub use texture::{Texture, TextureHandle};
use timing::FrameTimings;

use crate::graphics::frame::Frame;

const NUM_FRAMES_IN_FLIGHT: usize = 2;

const CLEAR_COLOR: [f32; 4] = [0.05, 0.05, 0.08, 1.0];

/// What to draw in a frame.
#[derive(Default)]
pub struct FrameView {
    /// The theater map texture and where it goes on screen.
    pub map: Option<(TextureHandle, Quad)>,
}

/// A frame slot whose previous submission has finished, with a swapchain image already
/// acquired for it. Recording into it doesn't block.
struct Prepared {
    slot: usize,
    image: SwapchainImage,
}

pub(super) struct VulkanCore {
    instance: Instance,
    surface_loader: khr::surface::Instance,
    surface: vk::SurfaceKHR,
    device: Device,
    // ManuallyDrop so it can be dropped before the device is destroyed.
    allocator: ManuallyDrop<Allocator>,
    swapchain: Swapchain,
    /// Replaced swapchains with the number of the first frame submitted after their last
    /// present; destroyed once that frame has finished.
    retired_swapchains: Vec<(Swapchain, u32)>,
    frames: [frame::Frame; NUM_FRAMES_IN_FLIGHT],
    frame_count: u32,
    /// The next frame, waited for and acquired at the end of the previous one so input
    /// that arrives during the wait still makes it into the frame.
    next: Option<Prepared>,
    textures: Textures,
    bindless: Bindless,
    map_pipeline: MapPipeline,
    /// Latest window size from winit; the swapchain is rebuilt to match it lazily.
    window_extent: vk::Extent2D,
    /// Set by resize / SUBOPTIMAL / OUT_OF_DATE; cleared when the swapchain is rebuilt.
    swapchain_dirty: bool,
    /// A resize arrived since the last frame started.
    resized: bool,
    timings: FrameTimings,
}

impl VulkanCore {
    pub fn new(window: WindowHandle, display: DisplayHandle, size: PhysicalSize<u32>) -> Self {
        let instance = Instance::new(display);

        let surface_loader = khr::surface::Instance::new(&instance.entry, &instance.raw);
        let surface = unsafe {
            ash_window::create_surface(
                &instance.entry,
                &instance.raw,
                display.as_raw(),
                window.as_raw(),
                None,
            )
        }
        .expect("Failed to create window surface.");

        let device = Device::new(&instance, &surface_loader, surface);
        device.set_name(instance.raw.handle(), "instance");
        device.set_name(surface, "window surface");

        let allocator = Allocator::new(&AllocatorCreateDesc {
            instance: instance.raw.clone(),
            device: device.raw.clone(),
            physical_device: device.gpu,
            debug_settings: Default::default(),
            buffer_device_address: true,
            allocation_sizes: Default::default(),
        })
        .expect("Failed to create GPU allocator.");

        let window_extent = vk::Extent2D {
            width: size.width,
            height: size.height,
        };
        let swapchain = Swapchain::new(
            &instance,
            &device,
            &surface_loader,
            surface,
            window_extent,
        );

        let frames: [frame::Frame; NUM_FRAMES_IN_FLIGHT] =
            std::array::from_fn(|idx| Frame::new(idx as u32, &device));
        let textures = Textures::new(&device);
        let bindless = Bindless::new(&device);
        let map_pipeline = MapPipeline::new(&device, bindless.layout, swapchain.format.format);

        VulkanCore {
            instance,
            surface_loader,
            surface,
            device,
            allocator: ManuallyDrop::new(allocator),
            swapchain,
            retired_swapchains: Vec::new(),
            frames,
            frame_count: 0,
            next: None,
            textures,
            bindless,
            map_pipeline,
            window_extent,
            swapchain_dirty: false,
            resized: false,
            timings: FrameTimings::new(),
        }
    }

    /// Records the new window size; the swapchain is rebuilt lazily by `render_frame`, at most
    /// once per frame.
    pub fn resize(&mut self, size: PhysicalSize<u32>) {
        self.window_extent = vk::Extent2D {
            width: size.width,
            height: size.height,
        };
        self.swapchain_dirty = true;
        self.resized = true;
    }

    /// Whether frames can be drawn during an interactive resize without presenting a stale
    /// image first. Without this the caller should skip rendering until the resize ends.
    pub fn draws_while_resizing(&self) -> bool {
        self.device.swapchain_maintenance1.is_some()
    }

    fn is_minimized(&self) -> bool {
        self.window_extent.width == 0 || self.window_extent.height == 0
    }

    /// Rebuilds the swapchain at the current window size without waiting for the GPU; the
    /// old one is destroyed later by `retire_swapchains`. Must not be called while an image
    /// is held in `next`.
    fn recreate_swapchain(&mut self) -> Result<(), vk::Result> {
        debug_assert!(self.next.is_none());
        self.swapchain_dirty = false;
        let old = self.swapchain.recreate(
            &self.device,
            &self.surface_loader,
            self.surface,
            self.window_extent,
        );
        self.retired_swapchains.push((old, self.frame_count));
        log::debug!(
            "Recreated swapchain at {}x{}",
            self.swapchain.extent.width,
            self.swapchain.extent.height
        );
        let format = self.swapchain.format.format;
        if format != self.map_pipeline.format {
            for frame in &self.frames {
                frame.wait(&self.device)?;
            }
            unsafe { self.map_pipeline.destroy(&self.device) };
            self.map_pipeline = MapPipeline::new(&self.device, self.bindless.layout, format);
        }
        Ok(())
    }

    /// Destroys replaced swapchains whose presents are done. Their last present was queued
    /// before frame `retired_at` was submitted, so it's finished once that frame's fence has
    /// been waited on. `completed_frame` is a frame number whose fence has been waited on,
    /// which means every frame up to `NUM_FRAMES_IN_FLIGHT` before it has finished.
    fn retire_swapchains(&mut self, completed_frame: u32) {
        self.retired_swapchains.retain_mut(|(swapchain, retired_at)| {
            let done = completed_frame.wrapping_sub(*retired_at) >= NUM_FRAMES_IN_FLIGHT as u32;
            if done {
                unsafe { swapchain.destroy(&self.device) };
            }
            !done
        });
    }

    /// Starts loading a KTX2 texture in the background; see [`VulkanCore::texture`].
    pub fn load_texture(&mut self, path: &Path, name: &str) -> TextureHandle {
        self.textures
            .load(&self.device, &mut self.allocator, path, name)
    }

    /// The texture, once it has finished loading.
    pub fn texture(&self, handle: TextureHandle) -> Option<&Texture> {
        self.textures.get(handle)
    }

    pub fn unload_texture(&mut self, handle: TextureHandle) {
        self.textures.unload(handle, self.frame_count);
    }

    /// Records, submits and presents `view`, then waits for the next frame slot and acquires
    /// its image before returning. Doing the blocking after present means the event loop
    /// handles any input that arrived meanwhile before the next frame is built.
    ///
    /// `resizing` is true while the user is dragging a window edge (where the platform tells).
    pub fn render_frame(&mut self, view: &FrameView, resizing: bool) -> Result<(), vk::Result> {
        let resized = std::mem::take(&mut self.resized);
        // A scaled swapchain stays presentable at the old size, so while a drag keeps
        // resizing, frames go into it and the rebuild waits for the size to settle.
        let defer = self.swapchain.scaled && resized && resizing;
        if self.swapchain_dirty
            && !defer
            && self.device.swapchain_maintenance1.is_some()
            && let Some(Prepared { slot, image }) = self.next.take()
        {
            self.swapchain.release(&self.device, image)?;
            self.frames[slot].consume_acquire(&self.device)?;
        }
        if self.next.is_none() {
            self.prepare_next(true)?;
        }
        // Nothing prepared means the window is minimized or the swapchain is out of date.
        let Some(Prepared { slot, image: mut img }) = self.next.take() else {
            return Ok(());
        };

        let t0 = Instant::now();
        let frame = &self.frames[slot];
        let cmd = frame.begin(&self.device);

        img.transition(&self.device, cmd, ImageState::COLOR_ATTACHMENT);
        let attachments = [vk::RenderingAttachmentInfo::default()
            .image_view(img.view)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue {
                color: vk::ClearColorValue {
                    float32: CLEAR_COLOR,
                },
            })];
        let area = vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent: img.extent,
        };
        let rendering = vk::RenderingInfo::default()
            .render_area(area)
            .layer_count(1)
            .color_attachments(&attachments);
        let viewport = vk::Viewport {
            x: 0.0,
            y: 0.0,
            width: img.extent.width as f32,
            height: img.extent.height as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        unsafe {
            self.device.raw.cmd_begin_rendering(cmd, &rendering);
            self.device.raw.cmd_set_viewport(cmd, 0, &[viewport]);
            self.device.raw.cmd_set_scissor(cmd, 0, &[area]);
        }
        if let Some((handle, quad)) = view.map
            && let Some(texture) = self.textures.get(handle)
        {
            let quad = if self.swapchain.scaled {
                fit_to_image(quad, self.window_extent, img.extent)
            } else {
                quad
            };
            self.map_pipeline
                .draw(&self.device, cmd, self.bindless.set, quad, texture.slot);
        }
        unsafe { self.device.raw.cmd_end_rendering(cmd) };
        img.transition(&self.device, cmd, ImageState::PRESENT);

        frame.submit(&self.device, img.render_done);
        let t_sub = Instant::now();
        if self.swapchain.present(self.device.queue, img)? {
            self.swapchain_dirty = true;
        }
        self.frame_count = self.frame_count.wrapping_add(1);
        let t_pres = Instant::now();
        // A scaled swapchain is rebuilt at the start of the next frame instead, once it's
        // known whether the drag that dirtied it is still going.
        let [t_wait, t_acq] = self.prepare_next(!self.swapchain.scaled)?;
        self.timings.record(
            t0,
            [t_sub - t0, t_pres - t_sub, t_wait - t_pres, t_acq - t_wait],
        );
        Ok(())
    }

    /// Streams textures, then (unless minimized) rebuilds a dirty swapchain if `rebuild`, waits
    /// for the next frame slot and acquires an image into `next`. An out-of-date swapchain is
    /// always rebuilt. Returns when the wait and the acquire finished.
    fn prepare_next(&mut self, rebuild: bool) -> Result<[Instant; 2], vk::Result> {
        self.textures.update(&self.device, &mut self.allocator);
        for (slot, image_view) in self.textures.take_ready() {
            self.bindless.write_texture(&self.device, slot, image_view);
        }

        // A zero-sized swapchain is invalid; hold nothing until the window is restored.
        if self.is_minimized() {
            let now = Instant::now();
            return Ok([now, now]);
        }
        if self.swapchain_dirty && rebuild {
            self.recreate_swapchain()?;
        }

        let slot = self.frame_count as usize % NUM_FRAMES_IN_FLIGHT;
        self.frames[slot].wait(&self.device)?;
        self.textures
            .retire(&self.device, &mut self.allocator, self.frame_count);
        self.retire_swapchains(self.frame_count);
        let t_wait = Instant::now();
        let mut acquired = self.swapchain.acquire(self.frames[slot].image_acq_sem)?;
        if acquired.is_none() {
            // The fence stays signaled (wait doesn't reset it), so the slot is still usable.
            self.recreate_swapchain()?;
            acquired = self.swapchain.acquire(self.frames[slot].image_acq_sem)?;
        }
        self.next = acquired.map(|image| Prepared { slot, image });
        Ok([t_wait, Instant::now()])
    }
}

impl Drop for VulkanCore {
    fn drop(&mut self) {
        // Reverse creation order: textures -> pipelines -> descriptors -> frames -> swapchain -> allocator -> device ->
        // surface -> instance.
        unsafe {
            // A held image's acquire semaphore still has a pending signal; consume it so
            // the semaphore is idle before it's destroyed.
            if let Some(prepared) = self.next.take() {
                let _ = self.frames[prepared.slot].consume_acquire(&self.device);
            }
            let _ = self.device.raw.device_wait_idle();
            self.textures.destroy(&self.device, &mut self.allocator);
            self.map_pipeline.destroy(&self.device);
            self.bindless.destroy(&self.device);
            for frame in &mut self.frames {
                frame.destroy(&self.device);
            }
            for (swapchain, _) in &mut self.retired_swapchains {
                swapchain.destroy(&self.device);
            }
            self.swapchain.destroy(&self.device);
            ManuallyDrop::drop(&mut self.allocator);
            self.device.destroy();
            self.surface_loader.destroy_surface(self.surface, None);
            self.instance.destroy();
        }
    }
}

/// Maps a quad laid out for a `window`-sized target onto a smaller or larger `image` that is
/// presented one-to-one at the window's top-left, so it stays where it is on screen.
fn fit_to_image(quad: Quad, window: vk::Extent2D, image: vk::Extent2D) -> Quad {
    let sx = window.width as f32 / image.width as f32;
    let sy = window.height as f32 / image.height as f32;
    let [x0, y0, x1, y1] = quad.ndc;
    Quad {
        ndc: [
            (x0 + 1.0) * sx - 1.0,
            (y0 + 1.0) * sy - 1.0,
            (x1 + 1.0) * sx - 1.0,
            (y1 + 1.0) * sy - 1.0,
        ],
        uv: quad.uv,
    }
}
