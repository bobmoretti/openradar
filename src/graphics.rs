use std::mem::ManuallyDrop;

use ash::{khr, vk};
use gpu_allocator::vulkan::{Allocator, AllocatorCreateDesc};
use winit::dpi::PhysicalSize;
use winit::raw_window_handle::{DisplayHandle, WindowHandle};

mod device;
mod instance;
mod swapchain;
use device::Device;
use instance::Instance;
use swapchain::Swapchain;

pub(super) struct VulkanCore {
    instance: Instance,
    surface_loader: khr::surface::Instance,
    surface: vk::SurfaceKHR,
    device: Device,
    // ManuallyDrop so it can be dropped before the device is destroyed.
    allocator: ManuallyDrop<Allocator>,
    swapchain: Swapchain,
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

        let swapchain = Swapchain::new(
            &instance.raw,
            &device,
            &surface_loader,
            surface,
            vk::Extent2D {
                width: size.width,
                height: size.height,
            },
        );

        VulkanCore {
            instance,
            surface_loader,
            surface,
            device,
            allocator: ManuallyDrop::new(allocator),
            swapchain,
        }
    }

    pub fn resize(&mut self, size: PhysicalSize<u32>) {
        // Avoid an invalid swapchain if the window is minimized
        if size.width == 0 || size.height == 0 {
            return;
        }
        self.swapchain.recreate(
            &self.device,
            &self.surface_loader,
            self.surface,
            vk::Extent2D {
                width: size.width,
                height: size.height,
            },
        );
    }
}

impl Drop for VulkanCore {
    fn drop(&mut self) {
        // Reverse creation order: swapchain -> allocator -> device -> surface -> instance.
        unsafe {
            let _ = self.device.raw.device_wait_idle();
            self.swapchain.destroy(&self.device);
            ManuallyDrop::drop(&mut self.allocator);
            self.device.destroy();
            self.surface_loader.destroy_surface(self.surface, None);
            self.instance.destroy();
        }
    }
}
