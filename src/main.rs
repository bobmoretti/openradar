mod assets;
mod graphics;

use winit::{
    application::ApplicationHandler,
    event::{ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    raw_window_handle::{HasDisplayHandle, HasWindowHandle},
    window::Window,
};

const MAP: &str = "maps/Korea_Blue_AWACS_Map_8k.png";

struct App {
    assets: assets::Assets,
    state: Option<Running>,
}

struct Running {
    // order matters here, as the VulkanCore instance can't be dropped after the window
    vulkan: graphics::VulkanCore,
    window: Window,
    map: Option<graphics::TextureHandle>,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let window = event_loop
            .create_window(Window::default_attributes())
            .unwrap();
        let mut vulkan = graphics::VulkanCore::new(
            window.window_handle().unwrap(),
            window.display_handle().unwrap(),
            window.inner_size(),
        );
        let map = Some(vulkan.load_texture(&self.assets.texture(MAP), MAP));
        self.state = Some(Running {
            vulkan,
            window,
            map,
        });
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: winit::window::WindowId,
        event: winit::event::WindowEvent,
    ) {
        let Some(state) = &mut self.state else { return };
        match event {
            WindowEvent::CloseRequested => {
                log::info!("Close button pressed; stopping");
                event_loop.exit()
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && !event.repeat
                    && event.physical_key == PhysicalKey::Code(KeyCode::KeyT) =>
            {
                match state.map.take() {
                    Some(map) => {
                        let resident = state.vulkan.texture(map).is_some();
                        log::info!("Unloading {MAP} (resident: {resident})");
                        state.vulkan.unload_texture(map);
                    }
                    None => {
                        state.map = Some(state.vulkan.load_texture(&self.assets.texture(MAP), MAP))
                    }
                }
            }
            WindowEvent::Resized(size) => {
                state.vulkan.resize(size);
            }
            WindowEvent::RedrawRequested => {
                if let Err(err) = state.vulkan.render_frame() {
                    log::error!("Failed to render frame: {err}");
                }
            }
            _ => (),
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(state) = &self.state {
            state.window.request_redraw();
        }
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let event_loop = EventLoop::new().expect("Failed to create event loop.");
    event_loop.set_control_flow(winit::event_loop::ControlFlow::Poll);
    let mut app = App {
        assets: assets::Assets::init(),
        state: None,
    };
    event_loop.run_app(&mut app).unwrap();
}
