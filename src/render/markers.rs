//! Draws a diamond marker at each entity's map position.

use bytemuck::{Pod, Zeroable};
use glam::DVec2;
use orng_gpu::ash::vk;
use orng_gpu::{
    Blend, BufferHandle, GpuSlice, Pass, PipelineDesc, PipelineHandle, VulkanCore, shader,
};
use orng_world::Kinematics;

use crate::view::Camera;

/// Distance from marker center to corner, in pixels.
pub(super) const HALF_SIZE_PX: f64 = 5.0;

/// Linear RGBA.
const COLOR: [f32; 4] = [1.0, 0.62, 0.05, 1.0];

/// The diamond's corners in units of its half-size, and the two triangles that fill it.
const CORNERS: [[f32; 2]; 4] = [[0.0, -1.0], [1.0, 0.0], [0.0, 1.0], [-1.0, 0.0]];
const TRIANGLES: [u16; 6] = [0, 1, 2, 0, 2, 3];

/// `Markers` in `shaders/markers.slang`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PushConstants {
    positions: GpuSlice<[f32; 2]>,
    shape: GpuSlice<[f32; 2]>,
    color: [f32; 4],
    origin: [f32; 2],
    scale: [f32; 2],
    size: [f32; 2],
    padding: [f32; 2],
}

pub(super) struct Markers {
    pipeline: PipelineHandle<PushConstants>,
    corners: BufferHandle<[f32; 2]>,
    triangles: BufferHandle<u16>,
    /// Position buffer reused between frames.
    positions: Vec<[f32; 2]>,
}

impl Markers {
    pub fn new(core: &mut VulkanCore) -> Self {
        let pipeline = core.create_pipeline(&PipelineDesc {
            name: "markers",
            spirv: shader!("markers"),
            topology: vk::PrimitiveTopology::TRIANGLE_LIST,
            blend: Blend::Opaque,
        });
        Self {
            pipeline,
            corners: core.create_buffer(&CORNERS, "marker corners"),
            triangles: core.create_buffer(&TRIANGLES, "marker triangles"),
            positions: Vec::new(),
        }
    }

    /// Draws entity markers projected through `camera`.
    pub fn draw(&mut self, pass: &mut Pass, entities: &[Kinematics], camera: &Camera) {
        if entities.is_empty() {
            return;
        }
        self.positions.clear();
        self.positions.extend(entities.iter().map(|k| k.pos));
        let (Some(positions), Some(shape)) = (
            pass.write_transient(&self.positions),
            pass.buffer(self.corners),
        ) else {
            return;
        };

        let origin = camera.screen_to_world(DVec2::ZERO);
        // The top of the viewport is at NDC Y = -1, so negate the Y scale to
        // keep north up.
        let to_ndc = DVec2::new(2.0, -2.0) * camera.scale() / camera.viewport();
        let size = 2.0 * HALF_SIZE_PX / camera.viewport();
        let constants = PushConstants {
            positions,
            shape,
            color: COLOR,
            origin: origin.as_vec2().to_array(),
            scale: to_ndc.as_vec2().to_array(),
            size: size.as_vec2().to_array(),
            padding: [0.0; 2],
        };
        pass.bind(self.pipeline, &constants);
        pass.draw_indexed(self.triangles, entities.len() as u32);
    }
}
