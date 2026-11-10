mod assets;
mod config;
mod graphics;
mod gui;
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
    dpi::LogicalSize,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    raw_window_handle::{HasDisplayHandle, HasWindowHandle},
    window::Window,
};

use config::Config;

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

    /// Settings file to use instead of the one next to the executable or in the user's config
    /// directory.
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
}

enum UserEvent {
    /// The config file was saved and loaded cleanly.
    ConfigChanged(Box<Config>),
}

struct App {
    assets: assets::Assets,
    config: Config,
    /// The config as the file has it; `config` runs ahead of it while there are unsaved
    /// edits from the settings window.
    saved: Config,
    config_path: Option<PathBuf>,
    replay: Option<Replay>,
    state: Option<Running>,
}

impl App {
    /// Puts a new config into effect, touching only what changed.
    fn apply_config(&mut self, new: Config) {
        let old = std::mem::replace(&mut self.config, new);
        let new = &self.config;
        if *new == old {
            return;
        }
        let Some(state) = &mut self.state else { return };
        if new.camera != old.camera {
            state.view.set_config(new.camera);
        }
        if new.keys != old.keys || new.mouse != old.mouse {
            let bindings = view::Bindings::new(&new.keys, &new.mouse);
            state.input.set_bindings(&mut state.view, bindings);
        }
        if new.map.background != old.map.background {
            state.vulkan.set_clear_color(new.map.background.to_linear());
        }
        if new.graphics.vsync != old.graphics.vsync {
            state.vulkan.set_vsync(new.graphics.vsync);
        }
        if new.map.default != old.map.default {
            state.unload_map();
            state.load_map(&self.assets, new);
        } else if new.theaters != old.theaters {
            let theater = theater::Theater::for_map(&new.map.default, &new.theaters);
            state.view.set_theater(theater.rect());
        }
    }

    fn toggle_map(&mut self) {
        let Some(state) = &mut self.state else { return };
        match state.map {
            Some(map) => {
                let resident = state.vulkan.texture(map).is_some();
                log::info!("Unloading {} (resident: {resident})", self.config.map.default);
                state.unload_map();
            }
            None => state.load_map(&self.assets, &self.config),
        }
    }

    fn save_config(&mut self) {
        let result = match &self.config_path {
            Some(path) => config::save(path, &self.config).map_err(|err| err.to_string()),
            None => Err("There is no config file to save to.".into()),
        };
        match result {
            Ok(()) => self.saved = self.config.clone(),
            Err(problem) => {
                log::error!("{problem}");
                if let Some(state) = &mut self.state {
                    state.gui.show_problem(problem);
                }
            }
        }
    }

    fn run(&mut self, command: gui::Command, event_loop: &ActiveEventLoop) {
        match command {
            gui::Command::SetConfig(config) => self.apply_config(*config),
            gui::Command::SaveConfig => self.save_config(),
            gui::Command::RevertConfig => self.apply_config(self.saved.clone()),
            gui::Command::FitTheater => {
                if let Some(state) = &mut self.state {
                    state.view.fit_theater();
                }
            }
            gui::Command::ToggleMap => self.toggle_map(),
            gui::Command::Quit => event_loop.exit(),
        }
    }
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
    map: Option<graphics::TextureHandle>,
    view: view::Controller,
    input: view::Input,
    gui: gui::Gui,
    last_frame: Instant,
    /// Smoothed frame rate, for display.
    fps: f64,
}

impl Running {
    /// Starts loading the configured map and shows its theater.
    fn load_map(&mut self, assets: &assets::Assets, config: &Config) {
        let name = &config.map.default;
        match assets.texture(name) {
            Ok(path) => self.map = Some(self.vulkan.load_texture(&path, name)),
            Err(err) => log::error!("Can't load map {name}: {err}"),
        }
        let theater = theater::Theater::for_map(name, &config.theaters);
        self.view.set_theater(theater.rect());
    }

    fn unload_map(&mut self) {
        if let Some(map) = self.map.take() {
            self.vulkan.unload_texture(map);
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let config = &self.config;
        let mut attributes = Window::default_attributes().with_maximized(config.window.maximized);
        if let Some([width, height]) = config.window.size {
            attributes = attributes.with_inner_size(LogicalSize::new(width.max(1), height.max(1)));
        }
        let window = event_loop.create_window(attributes).unwrap();
        let vulkan = graphics::VulkanCore::new(
            window.window_handle().unwrap(),
            window.display_handle().unwrap(),
            window.inner_size(),
            config.map.background.to_linear(),
            config.graphics.vsync,
        );
        let size = window.inner_size();
        let viewport = DVec2::new(size.width.max(1) as f64, size.height.max(1) as f64);
        let theater = theater::Theater::for_map(&config.map.default, &config.theaters);
        let view = view::Controller::new(viewport, theater.rect(), config.camera);
        let bindings = view::Bindings::new(&config.keys, &config.mouse);
        let input = view::Input::new(&window, bindings);
        let gui = gui::Gui::new(&window);
        let state = self.state.insert(Running {
            vulkan,
            window,
            map: None,
            view,
            input,
            gui,
            last_frame: Instant::now(),
            fps: 0.0,
        });
        state.load_map(&self.assets, config);
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::ConfigChanged(config) => {
                if *config != self.saved {
                    log::info!("Config reloaded");
                    if config.window != self.saved.window {
                        log::info!("[window] settings apply the next time orng starts");
                    }
                    self.saved = (*config).clone();
                    self.apply_config(*config);
                }
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: winit::window::WindowId,
        event: winit::event::WindowEvent,
    ) {
        let Some(state) = &mut self.state else { return };
        let action = if state.gui.window_event(&state.window, &event) {
            None
        } else {
            state
                .input
                .window_event(&mut state.view, &state.window, &event)
        };
        match action {
            Some(config::Action::ToggleMap) => return self.toggle_map(),
            Some(config::Action::ToggleSettings) => return state.gui.toggle_settings(),
            _ => (),
        }
        match event {
            WindowEvent::CloseRequested => {
                log::info!("Close button pressed; stopping");
                event_loop.exit()
            }
            WindowEvent::Resized(size) => {
                state.vulkan.resize(size);
            }
            WindowEvent::RedrawRequested => {
                let now = Instant::now();
                let dt = (now - state.last_frame).as_secs_f64().min(0.1);
                state.last_frame = now;
                state.view.update(dt);
                if dt > 0.0 {
                    state.fps += (1.0 / dt - state.fps) * 0.05;
                }
                let status = gui::Status {
                    config: &self.config,
                    saved: &self.saved,
                    config_path: self.config_path.as_deref(),
                    fps: state.fps,
                };
                let (gui, commands) = state.gui.frame(&state.window, &status);
                let mut frame = graphics::FrameView {
                    map: state.map.zip(state.view.theater_quad()).map(|(map, quad)| {
                        (map, graphics::Quad { ndc: quad.ndc, uv: quad.uv })
                    }),
                    gui: Some(gui),
                };
                if let Err(err) = state.vulkan.render_frame(&mut frame) {
                    log::error!("Failed to render frame: {err}");
                }
                for command in commands {
                    self.run(command, event_loop);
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

    let location = config::locate(cli.config.as_deref());
    let config = match &location {
        Some(location) => match config::open(location) {
            Ok(config) => {
                log::info!("Settings: {}", location.path.display());
                config
            }
            Err(err) if cli.config.is_some() => {
                eprintln!("orng: {err}");
                return ExitCode::from(2);
            }
            Err(err) => {
                log::error!("{err}\nUsing the default settings.");
                Config::default()
            }
        },
        None => {
            log::warn!("No user config directory; using the default settings");
            Config::default()
        }
    };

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

    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .expect("Failed to create event loop.");
    event_loop.set_control_flow(winit::event_loop::ControlFlow::Poll);

    let config_path = location.map(|location| location.path);
    let _config_watcher = config_path.clone().and_then(|path| {
        let proxy = event_loop.create_proxy();
        config::watch(path, move |config| {
            let _ = proxy.send_event(UserEvent::ConfigChanged(Box::new(config)));
        })
        .inspect_err(|err| log::warn!("Settings won't reload when edited: {err}"))
        .ok()
    });

    let mut app = App {
        assets,
        saved: config.clone(),
        config,
        config_path,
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
