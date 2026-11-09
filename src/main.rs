mod assets;
mod graphics;
mod platform;
mod theater;
mod view;

use std::{
    fs::File,
    path::PathBuf,
    process::ExitCode,
    time::Instant,
};

use clap::Parser;
use glam::DVec2;
use orng_world::{Playback, Session};
use winit::{
    application::ApplicationHandler,
    event::{ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    raw_window_handle::{HasDisplayHandle, HasWindowHandle},
    window::Window,
};

const MAP: &str = "maps/Korea_Blue_AWACS_Map_8k.png";

#[derive(Parser)]
#[command(version, about = "OpenRadar NG")]
struct Cli {
    /// Play an ACMI recording: a file, or part of a recording's path in assets.toml. Without a
    /// value, plays the only recording in assets.toml.
    #[arg(long, value_name = "RECORDING", num_args = 0..=1, default_missing_value = "")]
    replay: Option<String>,

    /// Show the terminal inspector for the replay. The log goes to a file meanwhile.
    #[arg(long, requires = "replay")]
    inspector: bool,

    /// Log file to use while the inspector has the terminal [default: orng.log in the temp dir]
    #[arg(long, value_name = "FILE", requires = "inspector")]
    log_file: Option<PathBuf>,
}

struct App {
    assets: assets::Assets,
    replay: Option<Replay>,
    state: Option<Running>,
}

struct Replay {
    session: Session,
    inspector: Option<orng_inspector::Host>,
    last_tick: Instant,
    ended: bool,
}

impl Replay {
    /// Advances playback. Returns false when the inspector asked to quit.
    fn tick(&mut self) -> bool {
        let now = Instant::now();
        let stats = self.session.tick(now - self.last_tick);
        self.last_tick = now;
        let keep_running = match &mut self.inspector {
            Some(inspector) => inspector.pump(&mut self.session, stats),
            None => true,
        };
        if !self.ended {
            match self.session.status().playback {
                Playback::Ended => log::info!("Replay finished"),
                Playback::Failed(err) => log::error!("Replay failed: {err}"),
                _ => return keep_running,
            }
            self.ended = true;
        }
        // Nothing draws the world yet, so nothing else consumes the change tracking.
        self.session.world_mut().clear_dirty();
        keep_running
    }
}

struct Running {
    // order matters here, as the VulkanCore instance can't be dropped after the window
    vulkan: graphics::VulkanCore,
    window: Window,
    size_move: platform::SizeMove,
    map: Option<graphics::TextureHandle>,
    view: view::Controller,
    input: view::Input,
    last_frame: Instant,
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
        let size = window.inner_size();
        let viewport = DVec2::new(size.width.max(1) as f64, size.height.max(1) as f64);
        let view = view::Controller::new(viewport, theater::Theater::for_map(MAP).rect());
        let input = view::Input::new(&window);
        let size_move = platform::SizeMove::new(&window);
        self.state = Some(Running {
            vulkan,
            window,
            size_move,
            map,
            view,
            input,
            last_frame: Instant::now(),
        });
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: winit::window::WindowId,
        event: winit::event::WindowEvent,
    ) {
        let Some(state) = &mut self.state else { return };
        state.input.window_event(&mut state.view, &state.window, &event);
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
                        state.map = Some(state.vulkan.load_texture(&self.assets.texture(MAP), MAP));
                        state
                            .view
                            .set_theater(theater::Theater::for_map(MAP).rect());
                    }
                }
            }
            WindowEvent::Resized(size) => {
                state.vulkan.resize(size);
            }
            WindowEvent::RedrawRequested => {
                let resizing = state.size_move.resizing();
                // Without a way to drop the image acquired before the resize, drawing during
                // the drag would show stale frames and block the resize loop; wait it out.
                if resizing && !state.vulkan.draws_while_resizing() {
                    return;
                }
                let now = Instant::now();
                let dt = (now - state.last_frame).as_secs_f64().min(0.1);
                state.last_frame = now;
                state.view.update(dt);
                let frame = graphics::FrameView {
                    map: state.map.zip(state.view.theater_quad()).map(|(map, quad)| {
                        (map, graphics::Quad { ndc: quad.ndc, uv: quad.uv })
                    }),
                };
                if let Err(err) = state.vulkan.render_frame(&frame, resizing) {
                    log::error!("Failed to render frame: {err}");
                }
            }
            _ => (),
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(replay) = &mut self.replay
            && !replay.tick()
        {
            event_loop.exit();
        }
        if let Some(state) = &self.state {
            state.window.request_redraw();
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    let mut logger = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    let log_file = cli
        .inspector
        .then(|| cli.log_file.clone().unwrap_or_else(|| std::env::temp_dir().join("orng.log")));
    if let Some(path) = &log_file {
        match File::create(path) {
            Ok(file) => {
                logger.target(env_logger::Target::Pipe(Box::new(file)));
            }
            Err(err) => {
                eprintln!("orng: can't create log file {}: {err}", path.display());
                return ExitCode::FAILURE;
            }
        }
    }
    logger.init();

    let assets = assets::Assets::init();
    let replay = match cli.replay.as_deref() {
        None => None,
        Some(query) => match start_replay(&assets, query, cli.inspector) {
            Ok(replay) => Some(replay),
            Err(err) => {
                eprintln!("orng: {err}");
                return ExitCode::from(2);
            }
        },
    };

    let event_loop = EventLoop::new().expect("Failed to create event loop.");
    event_loop.set_control_flow(winit::event_loop::ControlFlow::Poll);
    let mut app = App {
        assets,
        replay,
        state: None,
    };
    let result = event_loop.run_app(&mut app);

    // Give the terminal back before printing anything.
    let inspector = app.replay.take().and_then(|r| r.inspector);
    let inspector_result = inspector.map(|i| i.finish());
    if let Some(path) = &log_file {
        eprintln!("log written to {}", path.display());
    }
    if let Some(Err(err)) = inspector_result {
        eprintln!("orng: inspector: {err}");
        return ExitCode::FAILURE;
    }
    result.unwrap();
    ExitCode::SUCCESS
}

fn start_replay(assets: &assets::Assets, query: &str, inspector: bool) -> Result<Replay, String> {
    let path = assets.recording(Some(query).filter(|q| !q.is_empty()))?;
    let session = Session::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    log::info!("Replaying {}", path.display());
    let inspector = inspector
        .then(orng_inspector::spawn)
        .transpose()
        .map_err(|e| format!("inspector: {e}"))?;
    Ok(Replay {
        session,
        inspector,
        last_tick: Instant::now(),
        ended: false,
    })
}
