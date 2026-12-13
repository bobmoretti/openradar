//! Draws anti-aliased SDF line segments (bullseye crosshairs, lock lines, velocity vectors,
//! measurement lines, and mission annotations).

use bytemuck::{Pod, Zeroable};
use glam::DVec2;
use orng_gpu::ash::vk;
use orng_gpu::{Blend, GpuSlice, Pass, PipelineDesc, PipelineHandle, VulkanCore, shader};

use crate::view::Camera;

pub(crate) const FLAG_SCREEN_OFFSET: u32 = 1 << 0;
pub(crate) const FLAG_PULSE: u32 = 1 << 1;
pub(crate) const FLAG_HALO: u32 = 1 << 2;
pub(crate) const FLAG_SOFT_HALO: u32 = 1 << 3;

/// `LineInstance` in `shaders/lines.slang`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct LineInstance {
    pub color: [f32; 4],
    pub a: [f32; 2],
    pub b: [f32; 2],
    pub width_px: f32,
    pub flags: u32,
    pub padding: [u32; 2],
}

/// `Lines` in `shaders/lines.slang`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PushConstants {
    instances: GpuSlice<LineInstance>,
    origin: [f32; 2],
    world_to_px: [f32; 2],
    px_to_ndc: [f32; 2],
    time: f32,
    padding: f32,
}

pub(super) struct Lines {
    pipeline: PipelineHandle<PushConstants>,
}

impl Lines {
    pub fn new(core: &mut VulkanCore) -> Self {
        let pipeline = core.create_pipeline(&PipelineDesc {
            name: "lines",
            spirv: shader!("lines"),
            topology: vk::PrimitiveTopology::TRIANGLE_STRIP,
            blend: Blend::Premultiplied,
        });
        Self { pipeline }
    }

    /// Draws `segments` projected through `camera`.
    pub fn draw(&self, pass: &mut Pass, segments: &[LineInstance], camera: &Camera, time: f32) {
        if segments.is_empty() {
            return;
        }
        let Some(instances) = pass.write_transient(segments) else {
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
            time,
            padding: 0.0,
        };
        pass.bind(self.pipeline, &constants);
        pass.draw(4, segments.len() as u32);
    }
}
