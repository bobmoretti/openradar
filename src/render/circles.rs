//! Draws anti-aliased SDF world-space rings (bullseye range rings and threat circles).

use bytemuck::{Pod, Zeroable};
use glam::DVec2;
use orng_gpu::ash::vk;
use orng_gpu::{Blend, GpuSlice, Pass, PipelineDesc, PipelineHandle, VulkanCore, shader};

use crate::view::Camera;

/// `CircleInstance` in `shaders/circles.slang`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct CircleInstance {
    pub color: [f32; 4],
    pub center: [f32; 2],
    pub radius_m: f32,
    pub width_px: f32,
    pub halo_alpha: f32,
    pub fill_alpha: f32,
    pub stroke_px: f32,
    pub padding: u32,
}

/// `Circles` in `shaders/circles.slang`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PushConstants {
    instances: GpuSlice<CircleInstance>,
    origin: [f32; 2],
    world_to_px: [f32; 2],
    px_to_ndc: [f32; 2],
    viewport_px: [f32; 2],
    scale_px_per_m: f32,
    padding: f32,
}

pub(super) struct Circles {
    pipeline: PipelineHandle<PushConstants>,
}

impl Circles {
    pub fn new(core: &mut VulkanCore) -> Self {
        let pipeline = core.create_pipeline(&PipelineDesc {
            name: "circles",
            spirv: shader!("circles"),
            topology: vk::PrimitiveTopology::TRIANGLE_STRIP,
            blend: Blend::Premultiplied,
        });
        Self { pipeline }
    }

    /// Draws `rings` projected through `camera`.
    pub fn draw(&self, pass: &mut Pass, rings: &[CircleInstance], camera: &Camera) {
        if rings.is_empty() {
            return;
        }
        let Some(instances) = pass.write_transient(rings) else {
            return;
        };
        let origin = camera.screen_to_world(DVec2::ZERO);
        let scale = camera.scale();
        let viewport = camera.viewport();
        let world_to_px = DVec2::new(scale, -scale);
        let px_to_ndc = DVec2::new(2.0, 2.0) / viewport;
        let constants = PushConstants {
            instances,
            origin: origin.as_vec2().to_array(),
            world_to_px: world_to_px.as_vec2().to_array(),
            px_to_ndc: px_to_ndc.as_vec2().to_array(),
            viewport_px: viewport.as_vec2().to_array(),
            scale_px_per_m: scale as f32,
            padding: 0.0,
        };
        pass.bind(self.pipeline, &constants);
        pass.draw(4, rings.len() as u32);
    }
}
