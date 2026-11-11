//! Renders the theater map, entity markers and interface overlay.

use std::path::Path;

use orng_gpu::ash::vk;
use orng_gpu::{PresentMode, Texture, TextureHandle, VulkanCore};
use orng_world::Kinematics;
use winit::raw_window_handle::{DisplayHandle, WindowHandle};

mod gui;
mod map;
mod markers;

pub use gui::GuiFrame;
use gui::GuiRenderer;
use map::MapPipeline;
pub use map::Quad;
use markers::Markers;

use crate::config::Vsync;
use crate::view::Camera;

/// Content to render in one frame.
#[derive(Default)]
pub struct FrameView<'a> {
    /// Theater map texture and screen rectangle.
    pub map: Option<(TextureHandle, Quad)>,
    /// Entities to mark and the camera used to project them.
    pub entities: Option<(&'a [Kinematics], Camera)>,
    /// Interface overlay.
    pub gui: Option<GuiFrame>,
}

pub struct Renderer {
    // Drop before `core` while the Vulkan device is still valid.
    gui: GuiRenderer,
    map: MapPipeline,
    markers: Markers,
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
        let markers = Markers::new(&mut core);
        let gui = GuiRenderer::new(&core);
        Self {
            gui,
            map,
            markers,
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
            core,
            ..
        } = self;
        // Apply GUI texture changes even when the frame is not rendered.
        if let Some(frame) = &mut view.gui {
            gui.update_textures(core.device(), &mut frame.textures);
        }
        core.render_frame(self.clear_color, |pass| {
            if let Some((texture, quad)) = view.map {
                map.draw(pass, quad, texture);
            }
            if let Some((entities, camera)) = &view.entities {
                markers.draw(pass, entities, camera);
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
