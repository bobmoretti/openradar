mod assets;
mod graphics;

use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    raw_window_handle::{HasDisplayHandle, HasWindowHandle},
    window::Window,
};

struct App {
    #[allow(dead_code)] // nothing loads assets yet
    assets: assets::Assets,
    state: Option<Running>,
}

struct Running {
    // order matters here, as the VulkanCore instance can't be dropped after the window
    vulkan: graphics::VulkanCore,
    window: Window,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let window = event_loop
            .create_window(Window::default_attributes())
            .unwrap();
        let vulkan = graphics::VulkanCore::new(
            window.window_handle().unwrap(),
            window.display_handle().unwrap(),
            window.inner_size(),
        );
        self.state = Some(Running { vulkan, window });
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
