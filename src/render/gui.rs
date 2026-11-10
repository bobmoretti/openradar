//! Draws the egui overlay into the frame.

use egui_ash_renderer::allocator::DefaultAllocator;
use egui_ash_renderer::{DynamicRendering, Options, RenderMode, Renderer};
use orng_gpu::ash::{self, vk};
use orng_gpu::{Device, FRAMES_IN_FLIGHT, Pass, VulkanCore};

/// One frame of egui output, ready to draw.
pub struct GuiFrame {
    pub primitives: Vec<egui::ClippedPrimitive>,
    pub textures: egui::TexturesDelta,
    pub pixels_per_point: f32,
}

/// Must be dropped before the [`VulkanCore`] it was made from, with the GPU idle.
pub(super) struct GuiRenderer {
    renderer: Renderer<DefaultAllocator>,
    device: ash::Device,
    upload_pool: vk::CommandPool,
    /// The color attachment format the renderer's pipeline is built for.
    format: vk::Format,
    /// Textures the last frame was the final one to use.
    retired: Vec<egui::TextureId>,
}

impl GuiRenderer {
    pub fn new(core: &VulkanCore) -> Self {
        let device = core.device();
        let format = core.format();
        let renderer = Renderer::with_default_allocator(
            core.instance(),
            device.gpu,
            device.raw.clone(),
            render_mode(format),
            Options {
                in_flight_frames: FRAMES_IN_FLIGHT,
                srgb_framebuffer: is_srgb(format),
                ..Default::default()
            },
        )
        .expect("Failed to create the GUI renderer.");

        let pool_ci = vk::CommandPoolCreateInfo::default()
            .queue_family_index(device.queue_family)
            .flags(vk::CommandPoolCreateFlags::TRANSIENT);
        let upload_pool = unsafe { device.raw.create_command_pool(&pool_ci, None) }
            .expect("Failed to create the GUI upload pool.");
        device.set_name(upload_pool, "GUI texture upload pool");

        Self {
            renderer,
            device: device.raw.clone(),
            upload_pool,
            format,
            retired: Vec::new(),
        }
    }

    /// Applies egui's texture changes, leaving `delta` empty. Must run for every frame egui
    /// produced, drawn or not, before the frame that uses them is recorded.
    pub fn update_textures(&mut self, device: &Device, delta: &mut egui::TexturesDelta) {
        if !self.retired.is_empty() || !delta.set.is_empty() {
            // Frames still in flight may be sampling the textures about to change. This is
            // rare: the font atlas only changes when new glyphs or sizes show up.
            unsafe { device.raw.device_wait_idle() }.expect("Failed to wait for device idle.");
            for id in self.retired.drain(..) {
                self.renderer
                    .free_texture(id)
                    .expect("Failed to free a GUI texture.");
            }
            for (id, deltas) in delta.set.drain() {
                for delta in &deltas {
                    self.renderer
                        .set_texture(device.queue, self.upload_pool, id, delta)
                        .expect("Failed to upload a GUI texture.");
                }
            }
        }
        self.retired.extend(delta.free.drain());
    }

    /// Records the draw calls for `frame`. Call after everything the GUI goes on top of; it
    /// leaves its own viewport and scissor set.
    pub fn draw(&mut self, pass: &mut Pass, frame: &GuiFrame) {
        // A rebuilt swapchain can have another format. Nothing has been submitted since the
        // rebuild, which waited for the GPU, so the old pipeline is free to go.
        if self.format != pass.format() {
            self.renderer
                .set_render_mode(render_mode(pass.format()))
                .expect("Failed to rebuild the GUI pipeline.");
            self.format = pass.format();
        }
        self.renderer
            .cmd_draw(
                pass.cmd(),
                pass.extent(),
                frame.pixels_per_point,
                &frame.primitives,
            )
            .expect("Failed to record the GUI.");
    }
}

impl Drop for GuiRenderer {
    fn drop(&mut self) {
        unsafe { self.device.destroy_command_pool(self.upload_pool, None) };
    }
}

fn render_mode(format: vk::Format) -> RenderMode {
    RenderMode::DynamicRendering(DynamicRendering {
        color_attachment_format: format,
        depth_attachment_format: None,
        stencil_attachment_format: None,
    })
}

fn is_srgb(format: vk::Format) -> bool {
    matches!(
        format,
        vk::Format::B8G8R8A8_SRGB | vk::Format::R8G8B8A8_SRGB | vk::Format::A8B8G8R8_SRGB_PACK32
    )
}
