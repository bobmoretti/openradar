//! Graphics pipelines the way this renderer uses them, so a new one only states what differs.
//!
//! Every pipeline draws into the swapchain image with dynamic viewport and scissor, takes
//! the bindless set as set 0, and gets its per-draw parameters from one push-constant block
//! visible to both stages. Geometry comes from the vertex index alone, or from buffers the
//! shader reads by address, so there is no vertex input state. Its shader is one Slang file
//! with `vertexMain` and `fragmentMain`.

use std::ffi::CStr;
use std::io::Cursor;
use std::marker::PhantomData;

use ash::vk;

use super::bindless::Bindless;
use super::device::Device;

const STAGES: vk::ShaderStageFlags = vk::ShaderStageFlags::from_raw(
    vk::ShaderStageFlags::VERTEX.as_raw() | vk::ShaderStageFlags::FRAGMENT.as_raw(),
);

/// The SPIR-V that the calling crate's build script compiled from `shaders/<name>.slang` with
/// `orng_gpu_build::compile_shaders`.
#[macro_export]
macro_rules! shader {
    ($name:literal) => {
        include_bytes!(concat!(env!("OUT_DIR"), "/", $name, ".spv")).as_slice()
    };
}

/// How a pipeline's output combines with what is already in the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
    /// Replaces it.
    Opaque,
    /// Covers it by the output's alpha; for colors with alpha kept separate.
    Alpha,
    /// As `Alpha`, for colors already multiplied by their alpha.
    Premultiplied,
    /// Adds to it.
    Additive,
}

impl Blend {
    fn attachment(self) -> vk::PipelineColorBlendAttachmentState {
        let state = vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::RGBA);
        let (src, dst) = match self {
            Blend::Opaque => return state,
            Blend::Alpha => (
                vk::BlendFactor::SRC_ALPHA,
                vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
            ),
            Blend::Premultiplied => (vk::BlendFactor::ONE, vk::BlendFactor::ONE_MINUS_SRC_ALPHA),
            Blend::Additive => (vk::BlendFactor::ONE, vk::BlendFactor::ONE),
        };
        state
            .blend_enable(true)
            .color_blend_op(vk::BlendOp::ADD)
            .src_color_blend_factor(src)
            .dst_color_blend_factor(dst)
            .alpha_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(dst)
    }
}

/// What sets one pipeline apart from another.
#[derive(Clone, Copy)]
pub struct PipelineDesc {
    /// For debug names and error messages.
    pub name: &'static str,
    /// From [`shader!`](crate::shader).
    pub spirv: &'static [u8],
    pub topology: vk::PrimitiveTopology,
    pub blend: Blend,
}

/// Refers to a pipeline made by `VulkanCore::create_pipeline` whose shader takes a `P` as its
/// push constants.
pub struct PipelineHandle<P> {
    pub(super) index: u32,
    pub(super) constants: PhantomData<fn(&P)>,
}

impl<P> Clone for PipelineHandle<P> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<P> Copy for PipelineHandle<P> {}

pub(super) struct Pipeline {
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    /// Size of the shader's push-constant block; zero for a shader without one.
    push_size: u32,
}

impl Pipeline {
    /// Builds the pipeline to draw into color attachments of `format`.
    pub fn new(
        device: &Device,
        bindless: &Bindless,
        format: vk::Format,
        desc: &PipelineDesc,
        push_size: u32,
    ) -> Self {
        let name = desc.name;
        let push_ranges = [vk::PushConstantRange::default()
            .stage_flags(STAGES)
            .size(push_size)];
        let set_layouts = [bindless.layout];
        let mut layout_ci = vk::PipelineLayoutCreateInfo::default().set_layouts(&set_layouts);
        if push_size > 0 {
            layout_ci = layout_ci.push_constant_ranges(&push_ranges);
        }
        let layout = unsafe { device.raw.create_pipeline_layout(&layout_ci, None) }
            .unwrap_or_else(|err| panic!("Failed to create {name} pipeline layout: {err}"));
        device.set_name(layout, &format!("{name} pipeline layout"));

        let code = ash::util::read_spv(&mut Cursor::new(desc.spirv))
            .unwrap_or_else(|err| panic!("Invalid {name} shader: {err}"));
        let module_ci = vk::ShaderModuleCreateInfo::default().code(&code);
        let module = unsafe { device.raw.create_shader_module(&module_ci, None) }
            .unwrap_or_else(|err| panic!("Failed to create {name} shader module: {err}"));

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
        let input_assembly =
            vk::PipelineInputAssemblyStateCreateInfo::default().topology(desc.topology);
        let viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let attachments = [desc.blend.attachment()];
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
        .unwrap_or_else(|(_, err)| panic!("Failed to create {name} pipeline: {err}"))[0];
        device.set_name(pipeline, &format!("{name} pipeline"));
        unsafe { device.raw.destroy_shader_module(module, None) };

        Self {
            layout,
            pipeline,
            push_size,
        }
    }

    /// Makes this the pipeline the following draw calls use, with `constants` as their
    /// parameters.
    pub fn bind(
        &self,
        device: &Device,
        cmd: vk::CommandBuffer,
        bindless: &Bindless,
        constants: &[u8],
    ) {
        let dev = &device.raw;
        unsafe {
            dev.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
            dev.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                self.layout,
                0,
                &[bindless.set],
                &[],
            );
        }
        self.push(device, cmd, constants);
    }

    /// Changes the parameters for the draw calls that follow, while this pipeline is bound.
    pub fn push(&self, device: &Device, cmd: vk::CommandBuffer, constants: &[u8]) {
        debug_assert_eq!(constants.len(), self.push_size as usize);
        if self.push_size > 0 {
            unsafe {
                device
                    .raw
                    .cmd_push_constants(cmd, self.layout, STAGES, 0, constants)
            };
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
