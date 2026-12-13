//! Draws a textured rectangle in screen space; used for the theater map.

use bytemuck::{Pod, Zeroable};
use orng_gpu::ash::vk;
use orng_gpu::{Blend, Pass, PipelineDesc, PipelineHandle, TextureHandle, VulkanCore, shader};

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
    opacity: f32,
}

pub(super) struct MapPipeline(PipelineHandle<PushConstants>);

impl MapPipeline {
    pub fn new(core: &mut VulkanCore) -> Self {
        Self(core.create_pipeline(&PipelineDesc {
            name: "map",
            spirv: shader!("map"),
            topology: vk::PrimitiveTopology::TRIANGLE_STRIP,
            blend: Blend::Alpha,
        }))
    }

    /// Draws `texture` over `quad` at `opacity`, or nothing while the texture is still loading.
    pub fn draw(&self, pass: &mut Pass, quad: Quad, texture: TextureHandle, opacity: f32) {
        if opacity <= 0.0 {
            return;
        }
        let Some(texture) = pass.texture(texture) else {
            return;
        };
        let constants = PushConstants {
            ndc: quad.ndc,
            uv: quad.uv,
            texture: texture.slot,
            opacity: opacity.clamp(0.0, 1.0),
        };
        pass.bind(self.0, &constants);
        pass.draw(4, 1);
    }
}
