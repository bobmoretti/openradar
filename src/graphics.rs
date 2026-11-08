use std::mem::ManuallyDrop;
use std::path::Path;
use std::time::Instant;

use ash::{khr, vk};
use gpu_allocator::vulkan::{Allocator, AllocatorCreateDesc};
use winit::dpi::PhysicalSize;
use winit::raw_window_handle::{DisplayHandle, WindowHandle};

mod device;
mod frame;
mod image;
mod instance;
mod swapchain;
mod texture;
mod timing;

use device::Device;
use instance::Instance;
use image::ImageState;
use swapchain::Swapchain;
use texture::Textures;
pub use texture::{Texture, TextureHandle};
use timing::FrameTimings;

use crate::graphics::frame::Frame;

const NUM_FRAMES_IN_FLIGHT: usize = 2;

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
    textures: Textures,
    /// Latest window size from winit; the swapchain is rebuilt to match it lazily.
    window_extent: vk::Extent2D,
    /// Set by resize / SUBOPTIMAL / OUT_OF_DATE; consumed at the start of the next frame.
    swapchain_dirty: bool,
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
            &instance.raw,
            &device,
            &surface_loader,
            surface,
            window_extent,
        );

        let frames: [frame::Frame; NUM_FRAMES_IN_FLIGHT] =
            std::array::from_fn(|idx| Frame::new(idx as u32, &device));
        let textures = Textures::new(&device);

        VulkanCore {
            instance,
            surface_loader,
            surface,
            device,
            allocator: ManuallyDrop::new(allocator),
            swapchain,
            frames,
            frame_count: 0,
            textures,
            window_extent,
            swapchain_dirty: false,
            timings: FrameTimings::new(),
        }
    }

    /// Records the new window size; the swapchain is rebuilt at the start of the next
    /// frame, so a drag-resize that fires many events only recreates once per frame.
    pub fn resize(&mut self, size: PhysicalSize<u32>) {
        self.window_extent = vk::Extent2D {
            width: size.width,
            height: size.height,
        };
        self.swapchain_dirty = true;
    }

    fn is_minimized(&self) -> bool {
        self.window_extent.width == 0 || self.window_extent.height == 0
    }

    /// Rebuilds the swapchain at the current window size. Waits for the device to go
    /// idle, so nothing in flight still references the old images or semaphores.
    fn recreate_swapchain(&mut self) {
        self.swapchain_dirty = false;
        self.swapchain.recreate(
            &self.device,
            &self.surface_loader,
            self.surface,
            self.window_extent,
        );
        log::debug!(
            "Recreated swapchain at {}x{}",
            self.swapchain.extent.width,
            self.swapchain.extent.height
        );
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

    pub fn render_frame(&mut self) -> Result<(), vk::Result> {
        self.textures.update(&self.device, &mut self.allocator);

        // A zero-sized swapchain is invalid; skip rendering until the window is restored.
        if self.is_minimized() {
            return Ok(());
        }
        if self.swapchain_dirty {
            self.recreate_swapchain();
        }

        let t0 = Instant::now();
        let frame = &self.frames[self.frame_count as usize % NUM_FRAMES_IN_FLIGHT];
        frame.wait(&self.device)?;
        self.textures
            .retire(&self.device, &mut self.allocator, self.frame_count);
        let t_wait = Instant::now();
        let acquired = self.swapchain.acquire(frame.image_acq_sem)?;
        let t_acq = Instant::now();
        let Some(mut img) = acquired else {
            // Fence is still signaled (wait doesn't reset it), so this frame slot can
            // be retried next time.
            self.recreate_swapchain();
            return Ok(());
        };

        let cmd = frame.begin(&self.device);

        img.transition(&self.device, cmd, ImageState::TRANSFER_DST);
        let clear = vk::ClearColorValue {
            float32: [0.05, 0.05, 0.08, 1.0],
        };
        unsafe {
            self.device.raw.cmd_clear_color_image(
                cmd,
                img.image,
                img.state().layout,
                &clear,
                &[image::COLOR_RANGE],
            )
        };
        img.transition(&self.device, cmd, ImageState::PRESENT);

        frame.submit(&self.device, img.render_done);
        let t_sub = Instant::now();
        if self.swapchain.present(self.device.queue, img)? {
            self.swapchain_dirty = true;
        }
        let t_pres = Instant::now();
        self.timings.record(t0, [t_wait - t0, t_acq - t_wait, t_sub - t_acq, t_pres - t_sub]);
        self.frame_count = self.frame_count.wrapping_add(1);
        Ok(())
    }
}

impl Drop for VulkanCore {
    fn drop(&mut self) {
        // Reverse creation order: textures -> frames -> swapchain -> allocator -> device ->
        // surface -> instance.
        unsafe {
            let _ = self.device.raw.device_wait_idle();
            self.textures.destroy(&self.device, &mut self.allocator);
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
