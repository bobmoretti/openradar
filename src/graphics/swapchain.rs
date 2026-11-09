use ash::{khr, vk};

use super::device::Device;
use super::image::{self, ImageState};
use super::instance::Instance;

/// Stage at which the frame's submit waits on the image-acquired semaphore. The first
/// barrier on a freshly acquired image must use this as its source stage so it chains
/// onto the semaphore wait; otherwise the layout transition can run before the
/// presentation engine has released the image.
pub(super) const ACQUIRE_WAIT_STAGE: vk::PipelineStageFlags2 =
    vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT;

/// State of an image straight out of `acquire`. Old contents are discarded (the
/// previous frame's PRESENT layout is treated as UNDEFINED), which is what you want
/// when the frame overwrites the whole image.
pub(super) const ACQUIRED: ImageState = ImageState {
    layout: vk::ImageLayout::UNDEFINED,
    stage: ACQUIRE_WAIT_STAGE,
    access: vk::AccessFlags2::NONE,
};

pub(super) struct Swapchain {
    loader: khr::swapchain::Device,
    surface_caps2: Option<khr::get_surface_capabilities2::Instance>,
    /// Created with one-to-one present scaling anchored top-left, so it can keep being
    /// presented after the window is resized; the uncovered part of the window is blank.
    pub scaled: bool,
    pub handle: vk::SwapchainKHR,
    pub images: Vec<vk::Image>,
    pub image_views: Vec<vk::ImageView>,
    pub format: vk::SurfaceFormatKHR,
    pub extent: vk::Extent2D,
    pub present_mode: vk::PresentModeKHR,
    render_done: Vec<vk::Semaphore>,
}

/// An acquired swapchain image, valid for one frame. Tracks its own layout so callers
/// only say where they want it to go next.
pub(super) struct SwapchainImage {
    pub index: u32,
    pub image: vk::Image,
    pub view: vk::ImageView,
    pub extent: vk::Extent2D,
    pub render_done: vk::Semaphore,
    state: ImageState,
}

impl SwapchainImage {
    /// Records a barrier moving the image from its current state to `to`.
    pub fn transition(&mut self, device: &Device, cmd: vk::CommandBuffer, to: ImageState) {
        image::transition(
            device,
            cmd,
            self.image,
            vk::ImageAspectFlags::COLOR,
            self.state,
            to,
        );
        self.state = to;
    }
}

impl Swapchain {
    pub fn new(
        instance: &Instance,
        device: &Device,
        surface_loader: &khr::surface::Instance,
        surface: vk::SurfaceKHR,
        desired_extent: vk::Extent2D,
    ) -> Self {
        let loader = khr::swapchain::Device::new(&instance.raw, &device.raw);
        Self::create(
            loader,
            instance.surface_caps2.clone(),
            device,
            surface_loader,
            surface,
            desired_extent,
            vk::SwapchainKHR::null(),
        )
    }

    /// Rebuilds the swapchain (e.g. after a resize or OUT_OF_DATE), handing the old one
    /// to the driver via `old_swapchain`. Returns the old one, which the caller destroys once
    /// its presents are done.
    pub fn recreate(
        &mut self,
        device: &Device,
        surface_loader: &khr::surface::Instance,
        surface: vk::SurfaceKHR,
        desired_extent: vk::Extent2D,
    ) -> Swapchain {
        let new = Self::create(
            self.loader.clone(),
            self.surface_caps2.clone(),
            device,
            surface_loader,
            surface,
            desired_extent,
            self.handle,
        );
        std::mem::replace(self, new)
    }

    /// Destroys the image views and the swapchain.
    ///
    /// # Safety
    /// The GPU must no longer be using any of the swapchain images.
    pub unsafe fn destroy(&mut self, device: &Device) {
        for &view in &self.image_views {
            unsafe { device.raw.destroy_image_view(view, None) };
        }
        for &sem in &self.render_done {
            unsafe { device.raw.destroy_semaphore(sem, None) };
        }
        unsafe { self.loader.destroy_swapchain(self.handle, None) };
        self.render_done.clear();
        self.image_views.clear();
        self.images.clear();
        self.handle = vk::SwapchainKHR::null();
    }

    fn create(
        loader: khr::swapchain::Device,
        surface_caps2: Option<khr::get_surface_capabilities2::Instance>,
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

        let scaled = device.swapchain_maintenance1.is_some()
            && surface_caps2.as_ref().is_some_and(|caps2| {
                one_to_one_top_left_supported(caps2, gpu, surface, present_mode)
            });
        let mut scaling = vk::SwapchainPresentScalingCreateInfoEXT::default()
            .scaling_behavior(vk::PresentScalingFlagsEXT::ONE_TO_ONE)
            .present_gravity_x(vk::PresentGravityFlagsEXT::MIN)
            .present_gravity_y(vk::PresentGravityFlagsEXT::MIN);

        let mut sci = vk::SwapchainCreateInfoKHR::default()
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
        if scaled {
            sci = sci.push_next(&mut scaling);
        }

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
                    .subresource_range(image::COLOR_RANGE);
                let view = unsafe { device.raw.create_image_view(&ivci, None) }
                    .expect("Failed to create swapchain image view.");
                device.set_name(view, &format!("swapchain image view {i}"));
                view
            })
            .collect();

        let render_done = (0..images.len())
            .map(|ii| {
                let sem = unsafe {
                    device
                        .raw
                        .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
                }
                .expect("Failed to create swapchain semaphore");
                device.set_name(sem, &format!("Swapchain semaphore {ii}"));
                sem
            })
            .collect();

        Swapchain {
            loader,
            surface_caps2,
            scaled,
            handle,
            images,
            image_views,
            format,
            extent,
            present_mode,
            render_done,
        }
    }

    pub fn acquire(&self, signal: vk::Semaphore) -> Result<Option<SwapchainImage>, vk::Result> {
        let result = unsafe {
            self.loader
                .acquire_next_image(self.handle, u64::MAX, signal, vk::Fence::null())
        };
        match result {
            Ok((index, _suboptimal)) => Ok(Some(SwapchainImage {
                index,
                image: self.images[index as usize],
                view: self.image_views[index as usize],
                extent: self.extent,
                render_done: self.render_done[index as usize],
                state: ACQUIRED,
            })),
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Gives an acquired image back without presenting it. The semaphore passed to `acquire`
    /// still gets signaled; the caller has to consume that signal before reusing it.
    /// Requires VK_EXT_swapchain_maintenance1.
    pub fn release(&self, device: &Device, img: SwapchainImage) -> Result<(), vk::Result> {
        let maintenance1 = device
            .swapchain_maintenance1
            .as_ref()
            .expect("Releasing a swapchain image needs VK_EXT_swapchain_maintenance1.");
        let indices = [img.index];
        let info = vk::ReleaseSwapchainImagesInfoEXT::default()
            .swapchain(self.handle)
            .image_indices(&indices);
        unsafe { maintenance1.release_swapchain_images(&info) }
    }

    /// Returns `Ok(true)` when the swapchain should be recreated before the next frame.
    pub fn present(&self, queue: vk::Queue, img: SwapchainImage) -> Result<bool, vk::Result> {
        debug_assert_eq!(
            img.state.layout,
            vk::ImageLayout::PRESENT_SRC_KHR,
            "swapchain image presented without transitioning to ImageState::PRESENT"
        );
        let swapchains = [self.handle];
        let indices = [img.index];
        let waits = [img.render_done];
        let present_info = vk::PresentInfoKHR::default()
            .wait_semaphores(&waits)
            .swapchains(&swapchains)
            .image_indices(&indices);
        match unsafe { self.loader.queue_present(queue, &present_info) } {
            Ok(suboptimal) => Ok(suboptimal),
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => Ok(true),
            Err(e) => Err(e),
        }
    }
}

/// Whether presenting with `present_mode` can scale one-to-one with top-left gravity, so a
/// swapchain stays presentable while the window is resized.
fn one_to_one_top_left_supported(
    caps2: &khr::get_surface_capabilities2::Instance,
    gpu: vk::PhysicalDevice,
    surface: vk::SurfaceKHR,
    present_mode: vk::PresentModeKHR,
) -> bool {
    let mut mode = vk::SurfacePresentModeEXT::default().present_mode(present_mode);
    let info = vk::PhysicalDeviceSurfaceInfo2KHR::default()
        .surface(surface)
        .push_next(&mut mode);
    let mut scaling = vk::SurfacePresentScalingCapabilitiesEXT::default();
    let mut caps = vk::SurfaceCapabilities2KHR::default().push_next(&mut scaling);
    if unsafe { caps2.get_physical_device_surface_capabilities2(gpu, &info, &mut caps) }.is_err() {
        return false;
    }
    scaling
        .supported_present_scaling
        .contains(vk::PresentScalingFlagsEXT::ONE_TO_ONE)
        && scaling
            .supported_present_gravity_x
            .contains(vk::PresentGravityFlagsEXT::MIN)
        && scaling
            .supported_present_gravity_y
            .contains(vk::PresentGravityFlagsEXT::MIN)
}
