//! Draws the egui overlay into the frame.

use std::mem::ManuallyDrop;

use ash::vk;
use egui_ash_renderer::allocator::DefaultAllocator;
use egui_ash_renderer::{DynamicRendering, Options, RenderMode, Renderer};

use super::NUM_FRAMES_IN_FLIGHT;
use super::device::Device;

/// One frame of egui output, ready to draw.
pub struct GuiFrame {
    pub primitives: Vec<egui::ClippedPrimitive>,
    pub textures: egui::TexturesDelta,
    pub pixels_per_point: f32,
}

pub(super) struct GuiRenderer {
    // ManuallyDrop so it can be dropped before the device is destroyed.
    renderer: ManuallyDrop<Renderer<DefaultAllocator>>,
    upload_pool: vk::CommandPool,
    /// Textures the last frame was the final one to use.
    retired: Vec<egui::TextureId>,
}

impl GuiRenderer {
    pub fn new(instance: &ash::Instance, device: &Device, format: vk::Format) -> Self {
        let renderer = Renderer::with_default_allocator(
            instance,
            device.gpu,
            device.raw.clone(),
            render_mode(format),
            Options {
                in_flight_frames: NUM_FRAMES_IN_FLIGHT,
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
            renderer: ManuallyDrop::new(renderer),
            upload_pool,
            retired: Vec::new(),
        }
    }

    /// Rebuilds the pipeline for a swapchain of a different format.
    pub fn set_format(&mut self, format: vk::Format) {
        self.renderer
            .set_render_mode(render_mode(format))
            .expect("Failed to rebuild the GUI pipeline.");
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

    /// Records the draw calls for `frame`. Call inside the color pass, after everything the
    /// GUI goes on top of; it leaves its own viewport and scissor set.
    pub fn draw(&mut self, cmd: vk::CommandBuffer, extent: vk::Extent2D, frame: &GuiFrame) {
        self.renderer
            .cmd_draw(cmd, extent, frame.pixels_per_point, &frame.primitives)
            .expect("Failed to record the GUI.");
    }

    /// # Safety
    /// The GPU must no longer be using anything the GUI drew with.
    pub unsafe fn destroy(&mut self, device: &Device) {
        unsafe {
            ManuallyDrop::drop(&mut self.renderer);
            device.raw.destroy_command_pool(self.upload_pool, None);
        }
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
