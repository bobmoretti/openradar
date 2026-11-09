use std::ffi::CString;

use ash::{
    ext::{debug_utils, swapchain_maintenance1},
    khr, vk,
};

use super::instance::Instance;

pub(super) struct Device {
    pub gpu: vk::PhysicalDevice,
    pub raw: ash::Device,
    pub queue_family: u32,
    pub queue: vk::Queue,
    pub properties: vk::PhysicalDeviceProperties,
    /// VK_EXT_swapchain_maintenance1, when the driver has it: lets an acquired image be
    /// released without presenting it, and swapchains be created with present scaling.
    pub swapchain_maintenance1: Option<swapchain_maintenance1::Device>,
    debug_utils: Option<debug_utils::Device>,
}

impl Device {
    pub fn new(
        instance: &Instance,
        surface_loader: &khr::surface::Instance,
        surface: vk::SurfaceKHR,
    ) -> Self {
        let gpu = select_gpu(&instance.raw);

        let queue_family = get_graphics_queue_idx(&instance.raw, gpu);
        let can_present = unsafe {
            surface_loader.get_physical_device_surface_support(gpu, queue_family, surface)
        }
        .expect("Failed to query surface present support.");
        assert!(
            can_present,
            "Graphics queue family cannot present to the window surface."
        );

        let queue_priorities = [1.0 as f32];
        let qcis = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family)
            .queue_priorities(&queue_priorities)];

        let maintenance1 =
            instance.surface_caps2.is_some() && swapchain_maintenance1_supported(&instance.raw, gpu);
        let mut device_extensions = vec![khr::swapchain::NAME.as_ptr()];
        if maintenance1 {
            device_extensions.push(swapchain_maintenance1::NAME.as_ptr());
        }

        let bc7 = unsafe {
            instance
                .raw
                .get_physical_device_format_properties(gpu, vk::Format::BC7_SRGB_BLOCK)
        };
        assert!(
            bc7.optimal_tiling_features.contains(
                vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::TRANSFER_DST
            ),
            "GPU does not support BC7 textures."
        );

        let vk10 = vk::PhysicalDeviceFeatures::default()
            .sampler_anisotropy(true)
            .texture_compression_bc(true);
        let mut vk12 = vk::PhysicalDeviceVulkan12Features::default()
            .timeline_semaphore(true)
            .descriptor_indexing(true)
            .shader_sampled_image_array_non_uniform_indexing(true)
            .descriptor_binding_variable_descriptor_count(true)
            .descriptor_binding_partially_bound(true)
            .descriptor_binding_sampled_image_update_after_bind(true)
            .descriptor_binding_update_unused_while_pending(true)
            .runtime_descriptor_array(true)
            .buffer_device_address(true);
        let mut vk13 = vk::PhysicalDeviceVulkan13Features::default()
            .synchronization2(true)
            .dynamic_rendering(true);

        let mut maintenance1_features =
            vk::PhysicalDeviceSwapchainMaintenance1FeaturesEXT::default()
                .swapchain_maintenance1(true);

        let mut dci = vk::DeviceCreateInfo::default()
            .enabled_extension_names(&device_extensions)
            .queue_create_infos(&qcis)
            .enabled_features(&vk10)
            .push_next(&mut vk12)
            .push_next(&mut vk13);
        if maintenance1 {
            dci = dci.push_next(&mut maintenance1_features);
        }

        let raw = unsafe { instance.raw.create_device(gpu, &dci, None) }
            .expect("Failed to create vulkan device instance.");

        let queue = unsafe { raw.get_device_queue(queue_family, 0) };

        let properties = unsafe { instance.raw.get_physical_device_properties(gpu) };
        let debug_utils = instance
            .debug_utils_enabled
            .then(|| debug_utils::Device::new(&instance.raw, &raw));
        let swapchain_maintenance1 =
            maintenance1.then(|| swapchain_maintenance1::Device::new(&instance.raw, &raw));
        log::info!("VK_EXT_swapchain_maintenance1: {maintenance1}");

        let device = Device {
            gpu,
            raw,
            queue_family,
            queue,
            properties,
            swapchain_maintenance1,
            debug_utils,
        };
        device.set_name(gpu, &get_name(&instance.raw, gpu));
        device.set_name(device.raw.handle(), "device");
        device.set_name(queue, "graphics queue");
        device
    }

    /// Attaches a debug name to any Vulkan handle (shown in validation messages, RenderDoc,
    /// Nsight, ...). No-op when VK_EXT_debug_utils isn't enabled.
    pub fn set_name<H: vk::Handle>(&self, handle: H, name: &str) {
        let Some(debug_utils) = &self.debug_utils else {
            return;
        };
        let name = CString::new(name).expect("Debug name contains a NUL byte.");
        let info = vk::DebugUtilsObjectNameInfoEXT::default()
            .object_handle(handle)
            .object_name(&name);
        if let Err(err) = unsafe { debug_utils.set_debug_utils_object_name(&info) } {
            log::warn!("Failed to set debug name {name:?}: {err}");
        }
    }

    /// Destroys the logical device.
    ///
    /// # Safety
    /// Every object created from this device (allocator, swapchain, buffers, ...) must
    /// already be destroyed, and the GPU must be idle.
    pub unsafe fn destroy(&mut self) {
        unsafe { self.raw.destroy_device(None) };
    }
}

fn select_gpu(instance: &ash::Instance) -> vk::PhysicalDevice {
    let gpus = unsafe { instance.enumerate_physical_devices() }.expect("Failed to enumerate GPUs");

    if gpus.is_empty() {
        panic!("Failed to find any GPU.");
    }

    for gpu in gpus.iter() {
        log::debug!("Found GPU: {}", get_name(instance, *gpu));
    }
    let gpu = gpus[0];
    log::info!("Selected GPU: {}", get_name(instance, gpu));
    gpu
}

fn swapchain_maintenance1_supported(instance: &ash::Instance, gpu: vk::PhysicalDevice) -> bool {
    let extensions =
        unsafe { instance.enumerate_device_extension_properties(gpu) }.unwrap_or_default();
    let listed = extensions.iter().any(|ext| {
        ext.extension_name_as_c_str()
            .is_ok_and(|name| name == swapchain_maintenance1::NAME)
    });
    if !listed {
        return false;
    }
    let mut maintenance1 = vk::PhysicalDeviceSwapchainMaintenance1FeaturesEXT::default();
    let mut features = vk::PhysicalDeviceFeatures2::default().push_next(&mut maintenance1);
    unsafe { instance.get_physical_device_features2(gpu, &mut features) };
    maintenance1.swapchain_maintenance1 == vk::TRUE
}

fn get_name(instance: &ash::Instance, gpu: vk::PhysicalDevice) -> String {
    let props = unsafe { instance.get_physical_device_properties(gpu) };
    props
        .device_name_as_c_str()
        .unwrap()
        .to_owned()
        .into_string()
        .unwrap()
}

fn get_graphics_queue_idx(instance: &ash::Instance, gpu: vk::PhysicalDevice) -> u32 {
    let queue_families = unsafe { instance.get_physical_device_queue_family_properties(gpu) };

    for (idx, queue_family) in queue_families.iter().enumerate() {
        if queue_family.queue_flags.contains(vk::QueueFlags::GRAPHICS) {
            return idx as u32;
        }
    }
    panic!("Could not find a graphics queue for selected GPU.");
}
