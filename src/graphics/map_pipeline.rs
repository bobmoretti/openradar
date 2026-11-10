//! Draws a textured rectangle in screen space; used for the theater map.

use ash::vk;
use bytemuck::{Pod, Zeroable};

use super::bindless::Bindless;
use super::device::Device;
use super::pipeline::{Blend, Pipeline, PipelineDesc, shader};

/// A texture drawn over a rectangle of the screen: `ndc` is the top-left and bottom-right
/// corners in normalized device coordinates, `uv` the texture coordinates at those corners.
#[derive(Clone, Copy, Debug)]
pub struct Quad {
    pub ndc: [f32; 4],
    pub uv: [f32; 4],
}

/// `Quad` in `shaders/map.slang`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PushConstants {
    ndc: [f32; 4],
    uv: [f32; 4],
    texture: u32,
}

pub(super) struct MapPipeline(Pipeline<PushConstants>);

impl MapPipeline {
    pub fn new(device: &Device, bindless: &Bindless, format: vk::Format) -> Self {
        Self(Pipeline::new(
            device,
            bindless,
            format,
            &PipelineDesc {
                name: "map",
                spirv: shader!("map"),
                topology: vk::PrimitiveTopology::TRIANGLE_STRIP,
                blend: Blend::Opaque,
            },
        ))
    }

    /// Records the necessary draw commands. Expects to be inside a rendering
    /// pass with viewport and scissor set.
    pub fn draw(
        &self,
        device: &Device,
        cmd: vk::CommandBuffer,
        bindless: &Bindless,
        quad: Quad,
        texture: u32,
    ) {
        let constants = PushConstants {
            ndc: quad.ndc,
            uv: quad.uv,
            texture,
        };
        self.0.bind(device, cmd, bindless, &constants);
        unsafe { device.raw.cmd_draw(cmd, 4, 1, 0, 0) };
    }

    /// # Safety
    /// The GPU must no longer be using the pipeline.
    pub unsafe fn destroy(&mut self, device: &Device) {
        unsafe { self.0.destroy(device) };
    }
}
