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
mod gui;
mod image;
mod instance;
mod map_pipeline;
mod pipeline;
mod pipelines;
mod swapchain;
mod texture;
mod timing;

use bindless::Bindless;
use device::Device;
pub use gui::GuiFrame;
use gui::GuiRenderer;
use image::ImageState;
use instance::Instance;
pub use map_pipeline::Quad;
use pipelines::Pipelines;
use swapchain::{Swapchain, SwapchainImage};
use texture::Textures;
pub use texture::{Texture, TextureHandle};
use timing::FrameTimings;

use crate::config::Vsync;
use crate::graphics::frame::Frame;

const NUM_FRAMES_IN_FLIGHT: usize = 2;

/// What to draw in a frame.
#[derive(Default)]
pub struct FrameView {
    /// The theater map texture and where it goes on screen.
    pub map: Option<(TextureHandle, Quad)>,
    /// The interface drawn over it.
    pub gui: Option<GuiFrame>,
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
    frames: [frame::Frame; NUM_FRAMES_IN_FLIGHT],
    frame_count: u32,
    /// The next frame, waited for and acquired at the end of the previous one so input
    /// that arrives during the wait still makes it into the frame.
    next: Option<Prepared>,
    textures: Textures,
    bindless: Bindless,
    pipelines: Pipelines,
    gui: GuiRenderer,
    /// Latest window size from winit; the swapchain is rebuilt to match it lazily.
    window_extent: vk::Extent2D,
    /// Set by resize / SUBOPTIMAL / OUT_OF_DATE; cleared when the swapchain is rebuilt.
    swapchain_dirty: bool,
    /// Linear RGBA the frame is cleared to before the map is drawn.
    clear_color: [f32; 4],
    timings: FrameTimings,
}

impl VulkanCore {
    pub fn new(
        window: WindowHandle,
        display: DisplayHandle,
        size: PhysicalSize<u32>,
        clear_color: [f32; 4],
        vsync: Vsync,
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
            &instance.raw,
            &device,
            &surface_loader,
            surface,
            window_extent,
            vsync,
        );
        log::info!("Present mode: {:?}", swapchain.present_mode);

        let frames: [frame::Frame; NUM_FRAMES_IN_FLIGHT] =
            std::array::from_fn(|idx| Frame::new(idx as u32, &device));
        let textures = Textures::new(&device);
        let bindless = Bindless::new(&device);
        let pipelines = Pipelines::new(&device, &bindless, swapchain.format.format);
        let gui = GuiRenderer::new(&instance.raw, &device, swapchain.format.format);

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
            bindless,
            pipelines,
            gui,
            window_extent,
            swapchain_dirty: false,
            clear_color,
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
    }

    pub fn set_clear_color(&mut self, linear_rgba: [f32; 4]) {
        self.clear_color = linear_rgba;
    }

    /// Changes frame pacing; like a resize, the swapchain is rebuilt on the next frame.
    pub fn set_vsync(&mut self, vsync: Vsync) {
        self.swapchain.vsync = vsync;
        self.swapchain_dirty = true;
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
        let rebuilt = unsafe {
            self.pipelines
                .set_format(&self.device, &self.bindless, format)
        };
        if rebuilt {
            self.gui.set_format(format);
        }
        Ok(())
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
    pub fn render_frame(&mut self, view: &mut FrameView) -> Result<(), vk::Result> {
        // Even a frame that ends up not drawn has to keep the GUI's textures in step.
        if let Some(gui) = &mut view.gui {
            self.gui.update_textures(&self.device, &mut gui.textures);
        }
        // A zero-sized swapchain is invalid; the rebuild waits until the window is restored.
        if self.swapchain_dirty && !self.is_minimized() {
            self.recreate_swapchain()?;
        }
        if self.next.is_none() {
            self.prepare_next()?;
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
                    float32: self.clear_color,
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
            self.pipelines
                .map
                .draw(&self.device, cmd, &self.bindless, quad, texture.slot);
        }
        if let Some(gui) = &view.gui {
            self.gui.draw(cmd, img.extent, gui);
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

    /// Streams textures, then (unless minimized) waits for the next frame slot and acquires an
    /// image into `next`. Holds nothing if the swapchain turns out to be out of date. Returns
    /// when the wait and the acquire finished.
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

        let slot = self.frame_count as usize % NUM_FRAMES_IN_FLIGHT;
        self.frames[slot].wait(&self.device)?;
        self.textures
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
            self.gui.destroy(&self.device);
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
