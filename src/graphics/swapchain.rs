use ash::{khr, vk};

use super::device::Device;

pub(super) struct Swapchain {
    loader: khr::swapchain::Device,
    pub handle: vk::SwapchainKHR,
    pub images: Vec<vk::Image>,
    pub image_views: Vec<vk::ImageView>,
    pub format: vk::SurfaceFormatKHR,
    pub extent: vk::Extent2D,
    pub present_mode: vk::PresentModeKHR,
}

impl Swapchain {
    pub fn new(
        instance: &ash::Instance,
        device: &Device,
        surface_loader: &khr::surface::Instance,
        surface: vk::SurfaceKHR,
        desired_extent: vk::Extent2D,
    ) -> Self {
        let loader = khr::swapchain::Device::new(instance, &device.raw);
        Self::create(
            loader,
            device,
            surface_loader,
            surface,
            desired_extent,
            vk::SwapchainKHR::null(),
        )
    }

    /// Rebuilds the swapchain (e.g. after a resize or OUT_OF_DATE), handing the old one
    /// to the driver via `old_swapchain` and then destroying it.
    pub fn recreate(
        &mut self,
        device: &Device,
        surface_loader: &khr::surface::Instance,
        surface: vk::SurfaceKHR,
        desired_extent: vk::Extent2D,
    ) {
        unsafe { device.raw.device_wait_idle() }.expect("Failed to wait for device idle.");
        let new = Self::create(
            self.loader.clone(),
            device,
            surface_loader,
            surface,
            desired_extent,
            self.handle,
        );
        let mut old = std::mem::replace(self, new);
        unsafe { old.destroy(device) };
    }

    /// Destroys the image views and the swapchain.
    ///
    /// # Safety
    /// The GPU must no longer be using any of the swapchain images.
    pub unsafe fn destroy(&mut self, device: &Device) {
        for &view in &self.image_views {
            unsafe { device.raw.destroy_image_view(view, None) };
        }
        unsafe { self.loader.destroy_swapchain(self.handle, None) };
        self.image_views.clear();
        self.images.clear();
        self.handle = vk::SwapchainKHR::null();
    }

    fn create(
        loader: khr::swapchain::Device,
        device: &Device,
        surface_loader: &khr::surface::Instance,
        surface: vk::SurfaceKHR,
        desired_extent: vk::Extent2D,
        old_swapchain: vk::SwapchainKHR,
    ) -> Self {
        let gpu = device.gpu;
        let caps = unsafe { surface_loader.get_physical_device_surface_capabilities(gpu, surface) }
            .expect("Failed to query surface capabilities.");
        let formats = unsafe { surface_loader.get_physical_device_surface_formats(gpu, surface) }
            .expect("Failed to query surface formats.");
        let modes =
            unsafe { surface_loader.get_physical_device_surface_present_modes(gpu, surface) }
                .expect("Failed to query surface present modes.");

        // Prefer BGRA8 sRGB; otherwise take the first format listed by the surface
        let format = formats
            .iter()
            .copied()
            .find(|f| {
                f.format == vk::Format::B8G8R8A8_SRGB
                    && f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
            })
            .unwrap_or(formats[0]);

        // Use FIFO relaxed and min_image_count to minimize latency
        let present_mode = modes
            .iter()
            .copied()
            .find(|&m| m == vk::PresentModeKHR::FIFO_RELAXED)
            .unwrap_or(vk::PresentModeKHR::FIFO);

        // u32::MAX means the surface size is determined by the swapchain extent.
        let extent = if caps.current_extent.width != u32::MAX {
            caps.current_extent
        } else {
            vk::Extent2D {
                width: desired_extent
                    .width
                    .clamp(caps.min_image_extent.width, caps.max_image_extent.width),
                height: desired_extent
                    .height
                    .clamp(caps.min_image_extent.height, caps.max_image_extent.height),
            }
        };

        // Only use the minimum to minimize input latency
        let mut image_count = caps.min_image_count;
        if caps.max_image_count > 0 {
            image_count = image_count.min(caps.max_image_count);
        }

        let sci = vk::SwapchainCreateInfoKHR::default()
            .surface(surface)
            .min_image_count(image_count)
            .image_format(format.format)
            .image_color_space(format.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_DST)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(caps.current_transform)
            .composite_alpha(vk::CompositeAlphaFlagsKHR::OPAQUE)
            .present_mode(present_mode)
            .clipped(true)
            .old_swapchain(old_swapchain);

        let handle =
            unsafe { loader.create_swapchain(&sci, None) }.expect("Failed to create swapchain.");
        device.set_name(handle, "swapchain");

        let images = unsafe { loader.get_swapchain_images(handle) }
            .expect("Failed to get swapchain images.");

        let image_views = images
            .iter()
            .enumerate()
            .map(|(i, &image)| {
                device.set_name(image, &format!("swapchain image {i}"));
                let ivci = vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(format.format)
                    .subresource_range(vk::ImageSubresourceRange {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        base_mip_level: 0,
                        level_count: 1,
                        base_array_layer: 0,
                        layer_count: 1,
                    });
                let view = unsafe { device.raw.create_image_view(&ivci, None) }
                    .expect("Failed to create swapchain image view.");
                device.set_name(view, &format!("swapchain image view {i}"));
                view
            })
            .collect();

        Swapchain {
            loader,
            handle,
            images,
            image_views,
            format,
            extent,
            present_mode,
        }
    }
}
