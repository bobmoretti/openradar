//! Every pipeline the renderer has, created, rebuilt and destroyed together.

use ash::vk;

use super::bindless::Bindless;
use super::device::Device;
use super::map_pipeline::MapPipeline;

pub(super) struct Pipelines {
    pub map: MapPipeline,
    /// The color attachment format the pipelines were built for.
    format: vk::Format,
}

impl Pipelines {
    pub fn new(device: &Device, bindless: &Bindless, format: vk::Format) -> Self {
        Self {
            map: MapPipeline::new(device, bindless, format),
            format,
        }
    }

    /// Rebuilds the pipelines if the swapchain now has a different format, and says whether
    /// it did.
    ///
    /// # Safety
    /// The GPU must no longer be using the pipelines.
    pub unsafe fn set_format(
        &mut self,
        device: &Device,
        bindless: &Bindless,
        format: vk::Format,
    ) -> bool {
        if format == self.format {
            return false;
        }
        unsafe { self.destroy(device) };
        *self = Self::new(device, bindless, format);
        true
    }

    /// # Safety
    /// The GPU must no longer be using the pipelines.
    pub unsafe fn destroy(&mut self, device: &Device) {
        unsafe { self.map.destroy(device) };
    }
}
