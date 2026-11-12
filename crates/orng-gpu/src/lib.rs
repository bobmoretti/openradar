//! Vulkan device and swapchain management, frame pacing, texture streaming and buffers.
//! The caller records scene draw calls through each frame's [`Pass`].
//!
//! Shaders use Slang and are compiled by `orng-gpu-build`. Every
//! pipeline shares one bindless descriptor set and takes its per-draw parameters as push
//! constants. Geometry is read in the shader from buffers passed by address, never bound as
//! vertex input.

use std::mem::ManuallyDrop;
use std::path::Path;
use std::time::Instant;

pub use ash;
use ash::{khr, vk};
use bytemuck::Pod;
use gpu_allocator::vulkan::{Allocator, AllocatorCreateDesc};
use raw_window_handle::{DisplayHandle, WindowHandle};

mod bindless;
mod buffer;
mod device;
mod frame;
mod image;
mod instance;
mod pass;
mod pipeline;
mod pipelines;
mod swapchain;
mod texture;
mod timing;

use bindless::Bindless;
use buffer::{Buffers, MappedArena};
pub use buffer::{BufferHandle, GpuSlice, Index};
pub use device::Device;
use frame::Frame;
use image::ImageState;
use instance::Instance;
pub use pass::Pass;
pub use pipeline::{Blend, PipelineDesc, PipelineHandle};
use pipelines::Pipelines;
pub use swapchain::PresentMode;
use swapchain::{Swapchain, SwapchainImage};
use texture::Textures;
pub use texture::{PixelFormat, Texture, TextureDesc, TextureHandle};
use timing::FrameTimings;

/// Maximum number of frames in flight.
pub const FRAMES_IN_FLIGHT: usize = 2;

/// A frame slot whose previous submission has finished, with a swapchain image already
/// acquired for it. Recording into it doesn't block.
struct Prepared {
    slot: usize,
    image: SwapchainImage,
}

pub struct VulkanCore {
    instance: Instance,
    surface_loader: khr::surface::Instance,
    surface: vk::SurfaceKHR,
    device: Device,
    // ManuallyDrop so it can be dropped before the device is destroyed.
    allocator: ManuallyDrop<Allocator>,
    swapchain: Swapchain,
    frames: [Frame; FRAMES_IN_FLIGHT],
    frame_count: u32,
    /// The next frame, waited for and acquired at the end of the previous one so input
    /// that arrives during the wait still makes it into the frame.
    next: Option<Prepared>,
    textures: Textures,
    buffers: Buffers,
    /// Mapped arena for each frame slot.
    mapped_arenas: [Option<MappedArena>; FRAMES_IN_FLIGHT],
    /// Target arena capacity applied when each frame slot is reused.
    mapped_arena_capacity: u64,
    bindless: Bindless,
    pipelines: Pipelines,
    /// Latest window size from winit; the swapchain is rebuilt to match it lazily.
    window_extent: vk::Extent2D,
    /// Set by resize / SUBOPTIMAL / OUT_OF_DATE; cleared when the swapchain is rebuilt.
    swapchain_dirty: bool,
    timings: FrameTimings,
}

impl VulkanCore {
    /// Sets up Vulkan to draw to a window that is `width` by `height` pixels.
    pub fn new(
        window: WindowHandle,
        display: DisplayHandle,
        width: u32,
        height: u32,
        present_mode: PresentMode,
    ) -> Self {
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

        let mut allocator = Allocator::new(&AllocatorCreateDesc {
            instance: instance.raw.clone(),
            device: device.raw.clone(),
            physical_device: device.gpu,
            debug_settings: Default::default(),
            buffer_device_address: true,
            allocation_sizes: Default::default(),
        })
        .expect("Failed to create GPU allocator.");

        let window_extent = vk::Extent2D { width, height };
        let swapchain = Swapchain::new(
            &instance.raw,
            &device,
            &surface_loader,
            surface,
            window_extent,
            present_mode,
        );
        log::info!("Present mode: {:?}", swapchain.present_mode);

        let frames: [Frame; FRAMES_IN_FLIGHT] =
            std::array::from_fn(|idx| Frame::new(idx as u32, &device));
        let textures = Textures::new(&device);
        let mapped_arena_capacity = MappedArena::INITIAL_CAPACITY;
        let mapped_arenas = std::array::from_fn(|slot| {
            Some(MappedArena::new(
                &device,
                &mut allocator,
                slot,
                mapped_arena_capacity,
            ))
        });
        let bindless = Bindless::new(&device);
        let pipelines = Pipelines::new(swapchain.format.format);

        VulkanCore {
            instance,
            surface_loader,
            surface,
            device,
            allocator: ManuallyDrop::new(allocator),
            swapchain,
            frames,
            frame_count: 0,
            next: None,
            textures,
            buffers: Buffers::new(),
            mapped_arenas,
            mapped_arena_capacity,
            bindless,
            pipelines,
            window_extent,
            swapchain_dirty: false,
            timings: FrameTimings::new(),
        }
    }

    /// Records the new window size; the swapchain is rebuilt lazily by `render_frame`, at most
    /// once per frame.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.window_extent = vk::Extent2D { width, height };
        self.swapchain_dirty = true;
    }

    /// Changes frame pacing; like a resize, the swapchain is rebuilt on the next frame.
    pub fn set_present_mode(&mut self, mode: PresentMode) {
        self.swapchain.wanted_mode = mode;
        self.swapchain_dirty = true;
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    pub fn instance(&self) -> &ash::Instance {
        &self.instance.raw
    }

    /// Format of the images frames are drawn to. It can change when the swapchain is rebuilt.
    pub fn format(&self) -> vk::Format {
        self.swapchain.format.format
    }

    /// Blocks until the GPU has finished everything submitted so far.
    pub fn wait_idle(&self) {
        unsafe { self.device.raw.device_wait_idle() }.expect("Failed to wait for device idle.");
    }

    /// Builds a pipeline whose shader takes a `P` as its push constants. `P` must be laid out
    /// exactly like the shader's block; use `()` for a shader without one. The pipeline lasts
    /// as long as the renderer and follows the swapchain's format by itself.
    pub fn create_pipeline<P: Pod>(&mut self, desc: &PipelineDesc) -> PipelineHandle<P> {
        self.pipelines.create(&self.device, &self.bindless, desc)
    }

    fn is_minimized(&self) -> bool {
        self.window_extent.width == 0 || self.window_extent.height == 0
    }

    /// Rebuilds the swapchain at the current window size, giving up any image held in `next`.
    /// Waits for the device to go idle, so nothing in flight still references the old images.
    fn recreate_swapchain(&mut self) -> Result<(), vk::Result> {
        // The held image is never presented; it goes away with its swapchain.
        if let Some(Prepared { slot, .. }) = self.next.take() {
            self.frames[slot].consume_acquire(&self.device)?;
        }
        self.swapchain_dirty = false;
        self.swapchain.recreate(
            &self.device,
            &self.surface_loader,
            self.surface,
            self.window_extent,
        );
        log::debug!(
            "Recreated swapchain at {}x{}, {:?}",
            self.swapchain.extent.width,
            self.swapchain.extent.height,
            self.swapchain.present_mode
        );
        let format = self.swapchain.format.format;
        // Recreating the swapchain waited for the device to go idle.
        unsafe {
            self.pipelines
                .set_format(&self.device, &self.bindless, format)
        };
        Ok(())
    }

    /// Starts loading a KTX2 texture in the background; see [`VulkanCore::texture`].
    pub fn load_texture(&mut self, path: &Path, name: &str) -> TextureHandle {
        self.textures
            .load(&self.device, &mut self.allocator, path, name)
    }

    /// Starts creating a texture whose pixels `fill` writes; see [`VulkanCore::texture`].
    ///
    /// `fill` receives the zeroed pixels as tightly packed rows, top row first. It runs on a
    /// worker thread dedicated to these closures, one at a time in the order submitted, so it
    /// can take as long as it needs without delaying a frame.
    pub fn create_texture(
        &mut self,
        desc: &TextureDesc,
        fill: impl FnOnce(&mut [u8]) + Send + 'static,
    ) -> TextureHandle {
        self.textures
            .create(&self.device, &mut self.allocator, desc, Box::new(fill))
    }

    /// Returns the texture if loading has completed.
    pub fn texture(&self, handle: TextureHandle) -> Option<&Texture> {
        self.textures.get(handle)
    }

    pub fn unload_texture(&mut self, handle: TextureHandle) {
        self.textures.unload(handle, self.frame_count);
    }

    /// Puts `data` in a buffer shaders can read by address, or draw with as indices. It is
    /// ready at once and never changes: to replace it, make another and unload this one.
    pub fn create_buffer<T: Pod>(&mut self, data: &[T], name: &str) -> BufferHandle<T> {
        self.buffers
            .create(&self.device, &mut self.allocator, data, name)
    }

    /// Returns the buffer's GPU address and length for use in push constants.
    pub fn buffer<T>(&self, handle: BufferHandle<T>) -> Option<GpuSlice<T>> {
        self.buffers.get(handle)
    }

    pub fn unload_buffer<T>(&mut self, handle: BufferHandle<T>) {
        self.buffers.unload(handle, self.frame_count);
    }

    /// Records a frame cleared to `clear_color` (linear RGBA) with whatever `draw` adds,
    /// submits and presents it, then waits for the next frame slot and acquires its image
    /// before returning. Doing the blocking after present means the event loop handles any
    /// input that arrived meanwhile before the next frame is built.
    ///
    /// `draw` isn't called when there is nothing to draw to, such as a minimized window.
    pub fn render_frame(
        &mut self,
        clear_color: [f32; 4],
        draw: impl FnOnce(&mut Pass),
    ) -> Result<(), vk::Result> {
        // A zero-sized swapchain is invalid; the rebuild waits until the window is restored.
        if self.swapchain_dirty && !self.is_minimized() {
            self.recreate_swapchain()?;
        }
        if self.next.is_none() {
            self.prepare_next()?;
        }
        // Nothing prepared means the window is minimized or the swapchain is out of date.
        let Some(Prepared {
            slot,
            image: mut img,
        }) = self.next.take()
        else {
            return Ok(());
        };

        let t0 = Instant::now();
        // The GPU has finished reading this slot's temporary data.
        if let Some(mapped_arena) =
            self.mapped_arenas[slot].take_if(|a| a.capacity() < self.mapped_arena_capacity)
        {
            unsafe { mapped_arena.destroy(&self.device, &mut self.allocator) };
        }
        let mapped_arena = self.mapped_arenas[slot].get_or_insert_with(|| {
            MappedArena::new(
                &self.device,
                &mut self.allocator,
                slot,
                self.mapped_arena_capacity,
            )
        });
        mapped_arena.reset();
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
                    float32: clear_color,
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
        draw(&mut Pass {
            device: &self.device,
            cmd,
            extent: img.extent,
            format: self.swapchain.format.format,
            bindless: &self.bindless,
            pipelines: &self.pipelines,
            textures: &self.textures,
            buffers: &self.buffers,
            mapped_arena,
        });
        if mapped_arena.used() > self.mapped_arena_capacity {
            self.mapped_arena_capacity = mapped_arena.used().next_power_of_two();
            log::debug!(
                "Growing mapped arena capacity to {} KiB",
                self.mapped_arena_capacity / 1024
            );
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
        let [t_wait, t_acq] = self.prepare_next()?;
        self.timings.record(
            t0,
            [t_sub - t0, t_pres - t_sub, t_wait - t_pres, t_acq - t_wait],
        );
        Ok(())
    }

    /// Streams textures, then (unless minimized) waits for the next frame slot
    /// and acquires an image into `self.next`. Holds nothing if the swapchain
    /// turns out to be out of date. Returns when the wait and the acquire
    /// finished.
    fn prepare_next(&mut self) -> Result<[Instant; 2], vk::Result> {
        self.textures.update(&self.device, &mut self.allocator);
        for (slot, image_view) in self.textures.take_ready() {
            self.bindless.write_texture(&self.device, slot, image_view);
        }

        // A zero-sized swapchain is invalid; hold nothing until the window is restored.
        if self.is_minimized() {
            let now = Instant::now();
            return Ok([now, now]);
        }

        let slot = self.frame_count as usize % FRAMES_IN_FLIGHT;
        self.frames[slot].wait(&self.device)?;
        self.textures
            .retire(&self.device, &mut self.allocator, self.frame_count);
        self.buffers
            .retire(&self.device, &mut self.allocator, self.frame_count);
        let t_wait = Instant::now();
        let acquired = self.swapchain.acquire(self.frames[slot].image_acq_sem)?;
        // The fence stays signaled (wait doesn't reset it), so the slot is still usable after
        // the rebuild.
        self.swapchain_dirty |= acquired.is_none();
        self.next = acquired.map(|image| Prepared { slot, image });
        Ok([t_wait, Instant::now()])
    }
}

impl Drop for VulkanCore {
    fn drop(&mut self) {
        // Reverse creation order: textures and buffers -> pipelines -> descriptors -> frames ->
        // swapchain -> allocator -> device -> surface -> instance.
        unsafe {
            // A held image's acquire semaphore still has a pending signal; consume it so
            // the semaphore is idle before it's destroyed.
            if let Some(prepared) = self.next.take() {
                let _ = self.frames[prepared.slot].consume_acquire(&self.device);
            }
            let _ = self.device.raw.device_wait_idle();
            self.textures.destroy(&self.device, &mut self.allocator);
            self.buffers.destroy(&self.device, &mut self.allocator);
            for mapped_arena in self.mapped_arenas.iter_mut().filter_map(Option::take) {
                mapped_arena.destroy(&self.device, &mut self.allocator);
            }
            self.pipelines.destroy(&self.device);
            self.bindless.destroy(&self.device);
            for frame in &mut self.frames {
                frame.destroy(&self.device);
            }
            self.swapchain.destroy(&self.device);
            ManuallyDrop::drop(&mut self.allocator);
            self.device.destroy();
            self.surface_loader.destroy_surface(self.surface, None);
            self.instance.destroy();
        }
    }
}
