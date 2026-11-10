//! What a frame's draw calls are recorded through.

use ash::vk;
use bytemuck::Pod;

use super::bindless::Bindless;
use super::buffer::{Arena, BufferHandle, Buffers, GpuSlice, Index};
use super::device::Device;
use super::pipeline::PipelineHandle;
use super::pipelines::Pipelines;
use super::texture::{Texture, TextureHandle, Textures};

/// The color pass of the frame being recorded: the swapchain image, already cleared, with
/// viewport and scissor covering all of it.
pub struct Pass<'a> {
    pub(super) device: &'a Device,
    pub(super) cmd: vk::CommandBuffer,
    pub(super) extent: vk::Extent2D,
    pub(super) format: vk::Format,
    pub(super) bindless: &'a Bindless,
    pub(super) pipelines: &'a Pipelines,
    pub(super) textures: &'a Textures,
    pub(super) buffers: &'a Buffers,
    pub(super) arena: &'a mut Arena,
}

impl Pass<'_> {
    /// Makes `pipeline` the one the following draw calls use, with `constants` as their
    /// parameters.
    pub fn bind<P: Pod>(&mut self, pipeline: PipelineHandle<P>, constants: &P) {
        self.pipelines.get(pipeline).bind(
            self.device,
            self.cmd,
            self.bindless,
            bytemuck::bytes_of(constants),
        );
    }

    /// Changes the parameters for the draw calls that follow. `pipeline` must be the one bound.
    pub fn push<P: Pod>(&mut self, pipeline: PipelineHandle<P>, constants: &P) {
        self.pipelines
            .get(pipeline)
            .push(self.device, self.cmd, bytemuck::bytes_of(constants));
    }

    /// Draws with the bound pipeline. The vertex shader makes its geometry from the vertex
    /// and instance indices.
    pub fn draw(&mut self, vertices: u32, instances: u32) {
        unsafe {
            self.device
                .raw
                .cmd_draw(self.cmd, vertices, instances, 0, 0)
        };
    }

    /// Draws with the bound pipeline, once for each of `indices` per instance; the vertex
    /// shader gets them as its vertex index. Draws nothing if the buffer has been unloaded.
    pub fn draw_indexed<I: Index>(&mut self, indices: BufferHandle<I>, instances: u32) {
        let Some((buffer, count)) = self.buffers.raw(indices) else {
            return;
        };
        let dev = &self.device.raw;
        unsafe {
            dev.cmd_bind_index_buffer(self.cmd, buffer, 0, I::TYPE);
            dev.cmd_draw_indexed(self.cmd, count, instances, 0, 0, 0);
        }
    }

    /// Copies `data` to where this frame's shaders can read it, for a pipeline's push
    /// constants. It lasts for this frame only.
    ///
    /// Returns `None` when the frame's upload space is full; skip whatever needed it. The
    /// space is then grown, so that only happens for a frame or two.
    pub fn upload<T: Pod>(&mut self, data: &[T]) -> Option<GpuSlice<T>> {
        self.arena.upload(data)
    }

    /// Where the buffer is, for a pipeline's push constants.
    pub fn buffer<T>(&self, handle: BufferHandle<T>) -> Option<GpuSlice<T>> {
        self.buffers.get(handle)
    }

    /// The texture, once it has finished loading.
    pub fn texture(&self, handle: TextureHandle) -> Option<&Texture> {
        self.textures.get(handle)
    }

    /// Size of the image being drawn to, in pixels.
    pub fn extent(&self) -> vk::Extent2D {
        self.extent
    }

    /// Format of the image being drawn to. It can change when the swapchain is rebuilt.
    pub fn format(&self) -> vk::Format {
        self.format
    }

    pub fn device(&self) -> &Device {
        self.device
    }

    /// The command buffer, for recording what the pass has no call for. Whatever is recorded
    /// may leave another pipeline, viewport or scissor bound.
    pub fn cmd(&self) -> vk::CommandBuffer {
        self.cmd
    }
}
