use ash::vk;
use gpu_allocator::vulkan::{Allocation, Allocator};

use super::device::Device;

mod ktx;
mod manager;

pub(super) use manager::Textures;

/// A sampled image resident on the GPU, in `READ_ONLY_OPTIMAL` layout.
pub struct Texture {
    /// Index into the bindless texture array.
    pub slot: u32,
    pub image: vk::Image,
    pub view: vk::ImageView,
    #[allow(dead_code)]
    pub extent: vk::Extent2D,
    #[allow(dead_code)]
    pub mip_levels: u32,
    allocation: Allocation,
}

impl Texture {
    /// # Safety
    /// The GPU must no longer be using the texture.
    unsafe fn destroy(self, device: &Device, allocator: &mut Allocator) {
        unsafe {
            device.raw.destroy_image_view(self.view, None);
            device.raw.destroy_image(self.image, None);
        }
        allocator
            .free(self.allocation)
            .expect("Failed to free texture memory.");
    }
}

/// Refers to a texture in [`Textures`]. Stale handles (after unload) resolve to nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextureHandle {
    index: u32,
    generation: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum TextureError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("not a KTX2 file ({0:?})")]
    Parse(::ktx2::ParseError),
    #[error("unsupported texture: {0}")]
    Unsupported(String),
    #[error("corrupt texture: {0}")]
    Corrupt(String),
}
