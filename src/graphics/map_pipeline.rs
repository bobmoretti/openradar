//! Draws a textured rectangle in screen space; used for the theater map.

use std::ffi::CStr;
use std::io::Cursor;

use ash::vk;

use super::device::Device;

const SPIRV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/map.spv"));

/// A texture drawn over a rectangle of the screen: `ndc` is the top-left and bottom-right
/// corners in normalized device coordinates, `uv` the texture coordinates at those corners.
#[derive(Clone, Copy, Debug)]
pub struct Quad {
    pub ndc: [f32; 4],
    pub uv: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PushConstants {
    ndc: [f32; 4],
    uv: [f32; 4],
    texture: u32,
}

pub(super) struct MapPipeline {
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pub format: vk::Format,
}

impl MapPipeline {
    pub fn new(device: &Device, set_layout: vk::DescriptorSetLayout, format: vk::Format) -> Self {
        let push_ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
            .size(size_of::<PushConstants>() as u32)];
        let set_layouts = [set_layout];
        let layout_ci = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&set_layouts)
            .push_constant_ranges(&push_ranges);
        let layout = unsafe { device.raw.create_pipeline_layout(&layout_ci, None) }
            .expect("Failed to create map pipeline layout.");
        device.set_name(layout, "map pipeline layout");

        let code = ash::util::read_spv(&mut Cursor::new(SPIRV)).expect("Invalid map shader.");
        let module_ci = vk::ShaderModuleCreateInfo::default().code(&code);
        let module = unsafe { device.raw.create_shader_module(&module_ci, None) }
            .expect("Failed to create map shader module.");

        const VERTEX: &CStr = c"vertexMain";
        const FRAGMENT: &CStr = c"fragmentMain";
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(module)
                .name(VERTEX),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(module)
                .name(FRAGMENT),
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_STRIP);
        let viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let attachments = [vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let color_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let formats = [format];
        let mut rendering =
            vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
        let pipeline_ci = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport)
            .rasterization_state(&rasterization)
            .multisample_state(&multisample)
            .color_blend_state(&color_blend)
            .dynamic_state(&dynamic)
            .layout(layout)
            .push_next(&mut rendering);
        let pipeline = unsafe {
            device
                .raw
                .create_graphics_pipelines(vk::PipelineCache::null(), &[pipeline_ci], None)
        }
        .map_err(|(_, err)| err)
        .expect("Failed to create map pipeline.")[0];
        device.set_name(pipeline, "map pipeline");
        unsafe { device.raw.destroy_shader_module(module, None) };

        Self {
            layout,
            pipeline,
            format,
        }
    }

    /// Records the necessary draw commands. Expects to be inside a rendering
    /// pass with viewport and scissor set.
    pub fn draw(
        &self,
        device: &Device,
        cmd: vk::CommandBuffer,
        set: vk::DescriptorSet,
        quad: Quad,
        texture: u32,
    ) {
        let dev = &device.raw;
        let push = PushConstants {
            ndc: quad.ndc,
            uv: quad.uv,
            texture,
        };
        // SAFETY: PushConstants is repr(C) plain data with no padding.
        let bytes = unsafe {
            std::slice::from_raw_parts((&raw const push).cast::<u8>(), size_of::<PushConstants>())
        };
        unsafe {
            dev.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
            dev.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                self.layout,
                0,
                &[set],
                &[],
            );
            dev.cmd_push_constants(
                cmd,
                self.layout,
                vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                0,
                bytes,
            );
            dev.cmd_draw(cmd, 4, 1, 0, 0);
        }
    }

    /// # Safety
    /// The GPU must no longer be using the pipeline.
    pub unsafe fn destroy(&mut self, device: &Device) {
        unsafe {
            device.raw.destroy_pipeline(self.pipeline, None);
            device.raw.destroy_pipeline_layout(self.layout, None);
        }
    }
}
