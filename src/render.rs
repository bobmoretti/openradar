//! Renders the theater map, entity markers, their labels and the interface overlay.

use std::path::Path;

use orng_gpu::ash::vk;
use orng_gpu::{PresentMode, Texture, TextureHandle, VulkanCore};
use orng_world::World;
use winit::raw_window_handle::{DisplayHandle, WindowHandle};

mod gui;
mod labels;
mod map;
mod markers;

pub use gui::GuiFrame;
use gui::GuiRenderer;
pub use labels::LabelStyle;
use labels::Labels;
use map::MapPipeline;
pub use map::Quad;
use markers::Markers;

use crate::config::{Layers, Radar, Vsync};
use crate::view::Camera;

/// Content to render in one frame.
pub struct FrameView<'a> {
    /// Theater map texture, screen rectangle, and opacity (`0..=1`).
    pub map: Option<(TextureHandle, Quad, f32)>,
    /// World whose entities to mark and label, and the camera used to project them.
    pub entities: Option<(&'a World, Camera)>,
    pub layers: Layers,
    pub radar: Radar,
    pub scale_factor: f64,
    /// Interface overlay.
    pub gui: Option<GuiFrame>,
}

pub struct Renderer {
    // Drop before `core` while the Vulkan device is still valid.
    gui: GuiRenderer,
    map: MapPipeline,
    markers: Markers,
    labels: Labels,
    /// Linear RGBA the frame is cleared to before the map is drawn.
    clear_color: [f32; 4],
    core: VulkanCore,
}

impl Renderer {
    pub fn new(
        window: WindowHandle,
        display: DisplayHandle,
        width: u32,
        height: u32,
        clear_color: [f32; 4],
        vsync: Vsync,
        label_font: Vec<u8>,
        label_style: LabelStyle,
    ) -> Self {
        let mut core = VulkanCore::new(window, display, width, height, present_mode(vsync));
        let map = MapPipeline::new(&mut core);
        let markers = Markers::new(&mut core);
        let labels = Labels::new(&mut core, label_font, label_style);
        let gui = GuiRenderer::new(&core);
        Self {
            gui,
            map,
            markers,
            labels,
            clear_color,
            core,
        }
    }

    /// Records the new window size; see [`VulkanCore::resize`].
    pub fn resize(&mut self, width: u32, height: u32) {
        self.core.resize(width, height);
    }

    pub fn set_clear_color(&mut self, linear_rgba: [f32; 4]) {
        self.clear_color = linear_rgba;
    }

    pub fn set_vsync(&mut self, vsync: Vsync) {
        self.core.set_present_mode(present_mode(vsync));
    }

    /// Applies `style` to map labels. A new size takes effect at once with the existing
    /// glyphs stretched to fit; [`Renderer::sharpen_labels`] replaces them.
    pub fn set_label_style(&mut self, style: LabelStyle) {
        self.labels.set_style(style);
    }

    /// Starts rasterizing label glyphs at the current size in the background. The labels
    /// switch to them once all are ready.
    pub fn sharpen_labels(&mut self) {
        self.labels.sharpen();
    }

    /// Starts loading a KTX2 texture in the background; see [`Renderer::texture`].
    pub fn load_texture(&mut self, path: &Path, name: &str) -> TextureHandle {
        self.core.load_texture(path, name)
    }

    /// Returns the texture if loading has completed.
    pub fn texture(&self, handle: TextureHandle) -> Option<&Texture> {
        self.core.texture(handle)
    }

    pub fn unload_texture(&mut self, handle: TextureHandle) {
        self.core.unload_texture(handle);
    }

    /// Draws and presents `view`; see [`VulkanCore::render_frame`].
    pub fn render_frame(&mut self, view: &mut FrameView) -> Result<(), vk::Result> {
        let Self {
            gui,
            map,
            markers,
            labels,
            core,
            ..
        } = self;

        // Apply egui's texture changes before calling core.render_frame(). It
        // may return without drawing if no swapchain image is available
        // (minimized etc.)
        if let Some(frame) = &mut view.gui {
            gui.update_textures(core.device(), &mut frame.textures);
        }
        if let Some((world, camera)) = &view.entities {
            labels.prepare(
                core,
                world,
                camera,
                &view.layers,
                &view.radar,
                view.scale_factor,
            );
        }
        core.render_frame(self.clear_color, |pass| {
            if let Some((texture, quad, opacity)) = view.map {
                map.draw(pass, quad, texture, opacity);
            }
            if let Some((world, camera)) = &view.entities {
                markers.draw(
                    pass,
                    world,
                    camera,
                    &view.layers,
                    &view.radar,
                    view.scale_factor,
                );
                labels.draw(pass);
            }
            if let Some(frame) = &view.gui {
                gui.draw(pass, frame);
            }
        })
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // Wait for pending GUI draws to finish before dropping any resources they use
        self.core.wait_idle();
    }
}

fn present_mode(vsync: Vsync) -> PresentMode {
    match vsync {
        Vsync::On => PresentMode::Vsync,
        Vsync::Relaxed => PresentMode::RelaxedVsync,
        Vsync::Off => PresentMode::Immediate,
    }
}
