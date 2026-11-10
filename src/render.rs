//! What orng draws: the theater map with the interface over it.

use std::path::Path;

use orng_gpu::ash::vk;
use orng_gpu::{PresentMode, Texture, TextureHandle, VulkanCore};
use winit::raw_window_handle::{DisplayHandle, WindowHandle};

mod gui;
mod map;

pub use gui::GuiFrame;
use gui::GuiRenderer;
use map::MapPipeline;
pub use map::Quad;

use crate::config::Vsync;

/// What to draw in a frame.
#[derive(Default)]
pub struct FrameView {
    /// The theater map texture and where it goes on screen.
    pub map: Option<(TextureHandle, Quad)>,
    /// The interface drawn over it.
    pub gui: Option<GuiFrame>,
}

pub struct Renderer {
    // Before `core`, so it is dropped while the device is still there.
    gui: GuiRenderer,
    map: MapPipeline,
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
    ) -> Self {
        let mut core = VulkanCore::new(window, display, width, height, present_mode(vsync));
        let map = MapPipeline::new(&mut core);
        let gui = GuiRenderer::new(&core);
        Self {
            gui,
            map,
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

    /// Starts loading a KTX2 texture in the background; see [`Renderer::texture`].
    pub fn load_texture(&mut self, path: &Path, name: &str) -> TextureHandle {
        self.core.load_texture(path, name)
    }

    /// The texture, once it has finished loading.
    pub fn texture(&self, handle: TextureHandle) -> Option<&Texture> {
        self.core.texture(handle)
    }

    pub fn unload_texture(&mut self, handle: TextureHandle) {
        self.core.unload_texture(handle);
    }

    /// Draws and presents `view`; see [`VulkanCore::render_frame`].
    pub fn render_frame(&mut self, view: &mut FrameView) -> Result<(), vk::Result> {
        let Self { gui, map, core, .. } = self;
        // Even a frame that ends up not drawn has to keep the GUI's textures in step.
        if let Some(frame) = &mut view.gui {
            gui.update_textures(core.device(), &mut frame.textures);
        }
        core.render_frame(self.clear_color, |pass| {
            if let Some((texture, quad)) = view.map {
                map.draw(pass, quad, texture);
            }
            if let Some(frame) = &view.gui {
                gui.draw(pass, frame);
            }
        })
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // The GUI renderer frees what frames in flight may still be drawing with.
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
