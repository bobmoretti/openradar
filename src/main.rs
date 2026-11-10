mod assets;
mod config;
mod gui;
mod render;
mod state;
mod theater;
mod view;

use std::{
    fs::File,
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant},
};

use clap::Parser;
use glam::DVec2;
use orng_world::{Playback, Session};
use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    raw_window_handle::{HasDisplayHandle, HasWindowHandle},
    window::Window,
};

use config::Config;

/// How long after an edit in the settings window the config file is written, so dragging a
/// slider is one save rather than hundreds.
const AUTOSAVE_DELAY: Duration = Duration::from_millis(500);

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
    /// The config as the file has it; `config` runs ahead of it between an edit in the
    /// settings window and the save that follows.
    saved: Config,
    config_path: Option<PathBuf>,
    /// When the oldest edit not yet saved was made.
    unsaved_since: Option<Instant>,
    /// Asset paths of the maps there are to choose from.
    available_maps: Vec<String>,
    /// Where the window is, to put it back there next time. `None` until something is known.
    window_state: Option<state::WindowState>,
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
            state.renderer.set_clear_color(new.map.background.to_linear());
        }
        if new.graphics.vsync != old.graphics.vsync {
            state.renderer.set_vsync(new.graphics.vsync);
        }
        if new.map.current != old.map.current {
            state.unload_map();
            state.load_map(&self.assets, new);
        } else if new.maps != old.maps {
            let theater = theater::Theater::for_map(&new.map.current, &new.maps);
            state.view.set_theater(theater.rect());
        }
    }

    fn toggle_map(&mut self) {
        let Some(state) = &mut self.state else { return };
        match state.map {
            Some(map) => {
                let resident = state.renderer.texture(map).is_some();
                log::info!("Unloading {} (resident: {resident})", self.config.map.current);
                state.unload_map();
            }
            None => state.load_map(&self.assets, &self.config),
        }
    }

    /// Writes edits made in the app to the config file.
    fn save_config(&mut self) {
        self.unsaved_since = None;
        let Some(path) = &self.config_path else { return };
        match config::save(path, &self.config) {
            Ok(()) => self.saved = self.config.clone(),
            Err(err) => {
                log::error!("{err}");
                if let Some(state) = &mut self.state {
                    state.gui.show_problem(err.to_string());
                }
            }
        }
    }

    /// Notes where the window is now. A maximized window keeps the size and position it
    /// will go back to; a minimized one has neither worth keeping.
    fn track_window(&mut self) {
        let Some(state) = &self.state else { return };
        let window = &state.window;
        let size = window.inner_size();
        if window.is_minimized() == Some(true) || size.width == 0 || size.height == 0 {
            return;
        }
        let maximized = window.is_maximized();
        match &mut self.window_state {
            Some(remembered) if maximized => remembered.maximized = true,
            remembered => {
                *remembered = Some(state::WindowState {
                    size: [size.width, size.height],
                    position: window.outer_position().ok().map(|p| [p.x, p.y]),
                    maximized,
                });
            }
        }
    }

    fn run(&mut self, command: gui::Command, event_loop: &ActiveEventLoop) {
        match command {
            gui::Command::SetConfig(config) => {
                self.apply_config(*config);
                self.unsaved_since.get_or_insert_with(Instant::now);
            }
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
        // The markers are drawn afresh every frame, so nothing consumes the change tracking.
        self.session.world_mut().clear_dirty();
        keep_running
    }
}

struct Running {
    // order matters here, as the renderer can't be dropped after the window
    renderer: render::Renderer,
    window: Window,
    map: Option<orng_gpu::TextureHandle>,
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
        let name = &config.map.current;
        match assets.texture(name) {
            Ok(path) => self.map = Some(self.renderer.load_texture(&path, name)),
            Err(err) => log::error!("Can't load map {name}: {err}"),
        }
        let theater = theater::Theater::for_map(name, &config.maps);
        self.view.set_theater(theater.rect());
    }

    fn unload_map(&mut self) {
        if let Some(map) = self.map.take() {
            self.renderer.unload_texture(map);
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let config = &self.config;
        let mut attributes = Window::default_attributes();
        if let Some(remembered) = self.window_state {
            let [width, height] = remembered.size;
            attributes = attributes
                .with_inner_size(PhysicalSize::new(width.max(1), height.max(1)))
                .with_maximized(remembered.maximized);
            // A monitor that has since gone away would leave the window out of reach.
            let on_a_monitor = |[x, y]: [i32; 2]| {
                let grab = (x + 64, y + 16);
                event_loop.available_monitors().any(|monitor| {
                    let (origin, size) = (monitor.position(), monitor.size());
                    (origin.x..origin.x + size.width as i32).contains(&grab.0)
                        && (origin.y..origin.y + size.height as i32).contains(&grab.1)
                })
            };
            if let Some(position) = remembered.position.filter(|&p| on_a_monitor(p)) {
                attributes = attributes.with_position(PhysicalPosition::new(position[0], position[1]));
            }
        }
        let window = event_loop.create_window(attributes).unwrap();
        let size = window.inner_size();
        let renderer = render::Renderer::new(
            window.window_handle().unwrap(),
            window.display_handle().unwrap(),
            size.width,
            size.height,
            config.map.background.to_linear(),
            config.graphics.vsync,
        );
        let viewport = DVec2::new(size.width.max(1) as f64, size.height.max(1) as f64);
        let theater = theater::Theater::for_map(&config.map.current, &config.maps);
        let view = view::Controller::new(viewport, theater.rect(), config.camera);
        let bindings = view::Bindings::new(&config.keys, &config.mouse);
        let input = view::Input::new(&window, bindings);
        let gui = gui::Gui::new(&window);
        let state = self.state.insert(Running {
            renderer,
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
                state.renderer.resize(size.width, size.height);
                self.track_window();
            }
            WindowEvent::Moved(_) => self.track_window(),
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
                    config_path: self.config_path.as_deref(),
                    available_maps: &self.available_maps,
                    fps: state.fps,
                };
                let (gui, commands) = state.gui.frame(&state.window, &status);
                let mut frame = render::FrameView {
                    map: state.map.zip(state.view.theater_quad()).map(|(map, quad)| {
                        (map, render::Quad { ndc: quad.ndc, uv: quad.uv })
                    }),
                    entities: self.replay.as_ref().map(|replay| {
                        let entities = replay.session.world().entities();
                        (entities.kinematics(), *state.view.camera())
                    }),
                    gui: Some(gui),
                };
                if let Err(err) = state.renderer.render_frame(&mut frame) {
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
        if self
            .unsaved_since
            .is_some_and(|since| since.elapsed() >= AUTOSAVE_DELAY)
        {
            self.save_config();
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

    let state_path = location
        .as_ref()
        .map(|location| state::path_beside(&location.path));
    let remembered = state_path.as_deref().map(state::load).unwrap_or_default();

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
        available_maps: assets.maps(),
        assets,
        saved: config.clone(),
        config,
        config_path,
        unsaved_since: None,
        window_state: remembered.window,
        replay,
        state: None,
    };
    let result = event_loop.run_app(&mut app);

    if app.unsaved_since.is_some() {
        app.save_config();
    }
    let state = state::State {
        window: app.window_state,
    };
    if let Some(path) = &state_path
        && state != remembered
        && let Err(err) = state::save(path, &state)
    {
        log::warn!("Can't write {}: {err}", path.display());
    }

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
