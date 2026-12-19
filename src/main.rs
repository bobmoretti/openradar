mod assets;
mod bms_ini;
mod cluster;
mod config;
mod gui;
mod render;
mod state;
mod tactical;
mod theater;
mod threats;
mod view;

use std::{
    fs::File,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use clap::Parser;
use glam::DVec2;
use orng_world::{LiveConfig, LiveSession, ObjectId, Playback, Session};
use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::{ElementState, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
    raw_window_handle::{HasDisplayHandle, HasWindowHandle},
    window::{Window, WindowAttributes},
};

use config::Config;

// Timeout when dragging any slider before we save the config to disk
const AUTOSAVE_DELAY: Duration = Duration::from_millis(500);

// Timeout when dragging a font size slider before we rasterize a new set of glyphs
const LABEL_SETTLE_DELAY: Duration = Duration::from_millis(200);

const LABEL_FONT: &str = "fonts/B612-Regular.ttf";

fn label_style(config: &config::Text, scale_factor: f64) -> render::LabelStyle {
    let with_alpha = |color: config::Color, alpha: f64| {
        let [r, g, b] = color.0;
        [r, g, b, (alpha * 255.0).round() as u8]
    };
    render::LabelStyle {
        size: (config.size * scale_factor) as f32,
        scale: config.scale,
        color: with_alpha(config.color, 1.0),
        background: with_alpha(config.background, config.background_opacity),
    }
}

#[derive(Parser)]
#[command(version, about = "OpenRadar NG")]
struct Cli {
    /// Play an ACMI recording: a file, or part of a recording's path in assets.toml. Without a
    /// value, plays the only recording in assets.toml.
    #[arg(long, value_name = "RECORDING", num_args = 0..=1, default_missing_value = "", conflicts_with = "connect")]
    replay: Option<String>,

    /// Connect to a live Tacview Real-Time Telemetry server (`host` or `host:port`). Without a
    /// value, connects using `[server]` from config.
    #[arg(long, value_name = "HOST[:PORT]", num_args = 0..=1, default_missing_value = "", conflicts_with = "replay")]
    connect: Option<String>,

    /// Show the terminal inspector for the replay. The log goes to a file meanwhile.
    #[arg(long, requires = "replay")]
    inspector: bool,

    /// Logging level: off, error, warn, info, debug or trace. Overrides RUST_LOG.
    ///
    /// Use debug for Vulkan validation information or trace for verbose messages.
    /// Validation requires debug assertions and VK_LAYER_KHRONOS_validation.
    #[arg(long, value_name = "LEVEL")]
    log_level: Option<log::LevelFilter>,

    /// Log file to use while the inspector has the terminal [default: orng.log in the temp dir]
    #[arg(long, value_name = "FILE", requires = "inspector")]
    log_file: Option<PathBuf>,

    /// Load a Falcon BMS `.ini` mission file (steerpoint lines and PPT threat rings).
    #[arg(long, value_name = "FILE")]
    ini: Option<PathBuf>,

    /// Settings file to use instead of the one next to the executable or in the user's config
    /// directory.
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
}

enum UserEvent {
    /// A valid configuration read by the file watcher.
    ConfigChanged(Box<Config>),
    /// User picked a recording from the native file dialog (or cancelled).
    RecordingPicked(Option<PathBuf>),
    /// User picked a Falcon BMS `.ini` file from the native file dialog (or cancelled).
    IniPicked(Option<PathBuf>),
    /// User picked a custom map image file from the native file dialog (or cancelled).
    MapPicked(Option<PathBuf>),
}

struct App {
    assets: assets::Assets,
    config: Config,
    /// Last configuration read from or saved to disk.
    /// `config` may contain pending edits from the settings window.
    saved: Config,
    config_path: Option<PathBuf>,
    /// When the oldest edit not yet saved was made.
    unsaved_since: Option<Instant>,
    available_maps: Vec<String>,
    /// Window state to restore on the next launch; `None` until geometry is available.
    window_state: Option<state::WindowState>,
    proxy: EventLoopProxy<UserEvent>,
    file_dialog_open: Arc<AtomicBool>,
    session: Option<ActiveSession>,
    overrides: tactical::ContactOverrides,
    annotations: Option<bms_ini::MissionAnnotations>,
    /// Preserved across closing/reopening a recording when launched with `--inspector`.
    detached_inspector: Option<orng_inspector::Host>,
    state: Option<Running>,
}

impl App {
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
            state
                .renderer
                .set_clear_color(new.map.background.to_linear());
        }
        if new.graphics.vsync != old.graphics.vsync {
            state.renderer.set_vsync(new.graphics.vsync);
        }
        if new.text != old.text {
            let resized = new.text.size != old.text.size || new.text.scale != old.text.scale;
            state.restyle_labels(&new.text, resized);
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
                log::info!(
                    "Unloading {} (resident: {resident})",
                    self.config.map.current
                );
                state.unload_map();
            }
            None => state.load_map(&self.assets, &self.config),
        }
    }

    fn cycle_alert_beacons(&mut self) {
        let mut next = self.config.clone();
        next.threats.alert_beacons = next.threats.alert_beacons.next();
        let label = next.threats.alert_beacons.label();
        self.apply_config(next);
        self.unsaved_since.get_or_insert_with(Instant::now);
        if let Some(state) = &mut self.state {
            state.mode_toast = Some((format!("Alert Beacons: {label}"), Instant::now()));
        }
    }

    fn toggle_trails(&mut self) {
        let mut next = self.config.clone();
        next.layers.trails = !next.layers.trails;
        let on = next.layers.trails;
        self.apply_config(next);
        self.unsaved_since.get_or_insert_with(Instant::now);
        if let Some(state) = &mut self.state {
            state.mode_toast = Some((
                format!("Track Trails: {}", if on { "On" } else { "Off" }),
                Instant::now(),
            ));
        }
    }

    fn seek_replay(&mut self, time: f64, preview: bool) {
        let Some(replay) = self.session.as_mut().and_then(ActiveSession::as_replay_mut) else {
            return;
        };
        if preview && replay.scrub_was_paused.is_none() {
            replay.scrub_was_paused = Some(replay.session.is_paused());
            replay.session.set_paused(true);
        }
        if replay.session.seek(time) {
            replay.ended = false;
            replay.last_tick = Instant::now();
            if let Some(state) = &mut self.state {
                state.clusters = cluster::ClusterState::default();
            }
        }
    }

    fn end_scrub_replay(&mut self) {
        if let Some(replay) = self.session.as_mut().and_then(ActiveSession::as_replay_mut)
            && let Some(was_paused) = replay.scrub_was_paused.take()
        {
            replay.session.set_paused(was_paused);
            replay.last_tick = Instant::now();
        }
    }

    fn seek_replay_by(&mut self, delta_s: f64) {
        let Some(replay) = self.session.as_mut().and_then(ActiveSession::as_replay_mut) else {
            return;
        };
        let target = replay.session.status().sim_time + delta_s;
        if replay.session.seek(target) {
            replay.ended = false;
            replay.last_tick = Instant::now();
            let landed = replay.session.status().sim_time;
            if let Some(state) = &mut self.state {
                state.clusters = cluster::ClusterState::default();
                let sign = if delta_s >= 0.0 { "+" } else { "" };
                let secs = landed.max(0.0).floor() as u64;
                let h = secs / 3600;
                let m = (secs % 3600) / 60;
                let s = secs % 60;
                let stamp = if h > 0 {
                    format!("{h}:{m:02}:{s:02}")
                } else {
                    format!("{m:02}:{s:02}")
                };
                state.mode_toast = Some((
                    format!("Seek {sign}{}s ({stamp})", delta_s as i64),
                    Instant::now(),
                ));
            }
        } else if !replay.session.is_indexed()
            && let Some(state) = &mut self.state
        {
            state.mode_toast = Some(("Indexing timeline...".into(), Instant::now()));
        }
    }

    fn save_config(&mut self) {
        self.unsaved_since = None;
        let Some(path) = &self.config_path else {
            return;
        };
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

    // Keep the unmaximized geometry for restoring the window.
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

    fn open_recording_dialog(&self) {
        if self.file_dialog_open.swap(true, Ordering::AcqRel) {
            return;
        }
        let proxy = self.proxy.clone();
        let flag = Arc::clone(&self.file_dialog_open);
        std::thread::Builder::new()
            .name("file-dialog".into())
            .spawn(move || {
                let picked = rfd::FileDialog::new()
                    .set_title("Open ACMI Recording")
                    .add_filter("ACMI Recordings", &["acmi", "zip", "txt"])
                    .pick_file();
                flag.store(false, Ordering::Release);
                let _ = proxy.send_event(UserEvent::RecordingPicked(picked));
            })
            .expect("Failed to spawn file dialog thread");
    }

    fn clear_scope_selection(&mut self) {
        self.overrides.clear_all();
        if let Some(state) = &mut self.state {
            state.hovered = None;
            state.selected.clear();
            state.clusters.reset();
        }
    }

    fn take_replay_inspector(&mut self) -> Option<orng_inspector::Host> {
        match self.session.take() {
            Some(ActiveSession::Replay(r)) => r.inspector,
            Some(ActiveSession::Live(mut l)) => {
                l.disconnect();
                None
            }
            None => None,
        }
    }

    fn connect_live(&mut self, server: &config::Server) {
        if let Some(inspector) = self.take_replay_inspector() {
            self.detached_inspector = Some(inspector);
        }
        let live_cfg = live_config_from_server(server);
        match LiveSession::connect(live_cfg) {
            Ok(live) => {
                log::info!(
                    "Starting live telemetry session to {}:{}",
                    server.address,
                    server.port
                );
                self.session = Some(ActiveSession::Live(Box::new(live)));
                self.clear_scope_selection();
            }
            Err(err) => {
                let msg = format!("Can't start telemetry client: {err}");
                log::error!("{msg}");
                if let Some(state) = &mut self.state {
                    state.gui.show_notice(msg);
                }
            }
        }
    }

    fn disconnect_live(&mut self) {
        if let Some(ActiveSession::Live(mut live)) = self.session.take() {
            live.disconnect();
            log::info!("Disconnected live telemetry session");
            self.clear_scope_selection();
        }
    }

    fn open_recording(&mut self, path: &Path, speed: f64) {
        let session = match Session::open(path) {
            Ok(mut session) => {
                session.set_speed(speed);
                session
            }
            Err(err) => {
                let msg = format!("Can't open {}: {err}", path.display());
                log::error!("{msg}");
                if let Some(state) = &mut self.state {
                    state.gui.show_notice(msg);
                }
                return;
            }
        };
        log::info!("Replaying {}", path.display());
        let inspector = self
            .take_replay_inspector()
            .or_else(|| self.detached_inspector.take());
        self.session = Some(ActiveSession::Replay(Box::new(Replay {
            name: recording_display_name(path),
            session,
            inspector,
            last_tick: Instant::now(),
            ended: false,
            scrub_was_paused: None,
        })));
        self.clear_scope_selection();
    }

    fn close_replay(&mut self) {
        if matches!(self.session, Some(ActiveSession::Replay(_)))
            && let Some(ActiveSession::Replay(replay)) = self.session.take()
        {
            if let Some(inspector) = replay.inspector {
                self.detached_inspector = Some(inspector);
            }
            log::info!("Closed recording {}", replay.name);
            self.clear_scope_selection();
        }
    }

    fn restart_replay(&mut self) {
        let Some((path, speed)) = self
            .session
            .as_ref()
            .and_then(ActiveSession::as_replay)
            .map(|r| (r.session.path().to_path_buf(), r.session.speed()))
        else {
            return;
        };
        self.open_recording(&path, speed);
    }

    fn open_ini_dialog(&self) {
        if self.file_dialog_open.swap(true, Ordering::AcqRel) {
            return;
        }
        let proxy = self.proxy.clone();
        let flag = Arc::clone(&self.file_dialog_open);
        std::thread::Builder::new()
            .name("file-dialog".into())
            .spawn(move || {
                let picked = rfd::FileDialog::new()
                    .set_title("Load Falcon BMS Mission INI")
                    .add_filter("BMS Mission INI", &["ini"])
                    .pick_file();
                flag.store(false, Ordering::Release);
                let _ = proxy.send_event(UserEvent::IniPicked(picked));
            })
            .expect("Failed to spawn file dialog thread");
    }

    fn open_map_file_dialog(&self) {
        if self.file_dialog_open.swap(true, Ordering::AcqRel) {
            return;
        }
        let proxy = self.proxy.clone();
        let flag = Arc::clone(&self.file_dialog_open);
        std::thread::Builder::new()
            .name("file-dialog".into())
            .spawn(move || {
                let picked = rfd::FileDialog::new()
                    .set_title("Select Custom Map Image")
                    .add_filter("Map Images", &["png", "jpg", "jpeg", "ktx2"])
                    .pick_file();
                flag.store(false, Ordering::Release);
                let _ = proxy.send_event(UserEvent::MapPicked(picked));
            })
            .expect("Failed to spawn file dialog thread");
    }

    fn load_ini(&mut self, path: &Path) {
        match bms_ini::MissionAnnotations::load(path) {
            Ok(ann) => {
                log::info!(
                    "Loaded {} ({} lines, {} PPT threats)",
                    ann.name,
                    ann.lines.len(),
                    ann.threats.len()
                );
                self.annotations = Some(ann);
            }
            Err(err) => {
                let msg = format!("Can't load {}: {err}", path.display());
                log::error!("{msg}");
                if let Some(state) = &mut self.state {
                    state.gui.show_notice(msg);
                }
            }
        }
    }

    fn run(&mut self, command: gui::Command, event_loop: &ActiveEventLoop) {
        match command {
            gui::Command::SetConfig(config) => {
                self.apply_config(*config);
                self.unsaved_since.get_or_insert_with(Instant::now);
            }
            gui::Command::ConnectLive(server) => self.connect_live(&server),
            gui::Command::DisconnectLive => self.disconnect_live(),
            gui::Command::OpenRecordingDialog => self.open_recording_dialog(),
            gui::Command::RestartReplay => self.restart_replay(),
            gui::Command::CloseReplay => self.close_replay(),
            gui::Command::OpenIniDialog => self.open_ini_dialog(),
            gui::Command::ClearIni => {
                if let Some(ann) = self.annotations.take() {
                    log::info!("Cleared mission INI {}", ann.name);
                }
            }
            gui::Command::OpenMapFileDialog => self.open_map_file_dialog(),
            gui::Command::TogglePause => {
                if let Some(replay) = self.session.as_mut().and_then(ActiveSession::as_replay_mut) {
                    replay.session.toggle_paused();
                }
            }
            gui::Command::SetPlaybackSpeed(speed) => {
                if let Some(replay) = self.session.as_mut().and_then(ActiveSession::as_replay_mut) {
                    replay.session.set_speed(speed);
                }
            }
            gui::Command::SeekReplay { time, preview } => self.seek_replay(time, preview),
            gui::Command::EndScrubReplay => self.end_scrub_replay(),
            gui::Command::SelectTrack(id) => {
                if let Some(state) = &mut self.state {
                    state.selected.clear();
                    if let Some(id) = id {
                        state.selected.push(id);
                        state.gui.open_track_info();
                    }
                }
            }
            gui::Command::SetContactCallsign { id, callsign } => {
                self.overrides.set_callsign(id, callsign);
            }
            gui::Command::SetContactColor { id, color } => {
                self.overrides.set_color(id, color);
            }
            gui::Command::SetContactAffiliation { id, affiliation } => {
                self.overrides.set_affiliation(id, affiliation);
            }
            gui::Command::ClearContactOverrides(id) => {
                self.overrides.clear_contact(id);
            }
            gui::Command::ZoomToPoint(pos) => {
                if let Some(state) = &mut self.state {
                    let scale_factor = state.window.scale_factor();
                    let target_px_per_nm =
                        (self.config.clustering.kinematic_below_px_per_nm * 1.4).max(18.0);
                    let target_scale = target_px_per_nm * scale_factor / tactical::NM_TO_METERS;
                    state
                        .view
                        .fly_to(DVec2::new(pos[0] as f64, pos[1] as f64), target_scale.ln());
                }
            }
            gui::Command::FocusAlert { pos, ids } => {
                if let Some(state) = &mut self.state {
                    state.selected = ids;
                    if !state.selected.is_empty() {
                        state.gui.open_track_info();
                    }
                    let scale_factor = state.window.scale_factor();
                    let min_px_per_nm = 10.0;
                    let min_scale = min_px_per_nm * scale_factor / tactical::NM_TO_METERS;
                    let target_log_zoom = state.view.camera().log_zoom().max(min_scale.ln());
                    state
                        .view
                        .fly_to(DVec2::new(pos[0] as f64, pos[1] as f64), target_log_zoom);
                }
            }
            gui::Command::CycleAlertBeacons => self.cycle_alert_beacons(),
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

enum ActiveSession {
    Replay(Box<Replay>),
    Live(Box<LiveSession>),
}

impl ActiveSession {
    fn world(&self) -> &orng_world::World {
        match self {
            Self::Replay(r) => r.session.world(),
            Self::Live(l) => l.world(),
        }
    }

    fn world_mut(&mut self) -> &mut orng_world::World {
        match self {
            Self::Replay(r) => r.session.world_mut(),
            Self::Live(l) => l.world_mut(),
        }
    }

    fn as_replay(&self) -> Option<&Replay> {
        match self {
            Self::Replay(r) => Some(r),
            Self::Live(_) => None,
        }
    }

    fn as_replay_mut(&mut self) -> Option<&mut Replay> {
        match self {
            Self::Replay(r) => Some(r),
            Self::Live(_) => None,
        }
    }

    fn as_live(&self) -> Option<&LiveSession> {
        match self {
            Self::Live(l) => Some(l),
            Self::Replay(_) => None,
        }
    }

    fn tick(&mut self) -> bool {
        match self {
            Self::Replay(r) => r.tick(),
            Self::Live(l) => {
                l.tick();
                l.world_mut().clear_dirty();
                true
            }
        }
    }
}

struct Replay {
    name: String,
    session: Session,
    inspector: Option<orng_inspector::Host>,
    last_tick: Instant,
    ended: bool,
    /// Pre-drag pause state while the user is actively scrubbing the timeline thumb.
    scrub_was_paused: Option<bool>,
}

impl Replay {
    /// Returns false when the inspector asks to quit.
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
    // Drop the renderer before the window.
    renderer: render::Renderer,
    window: Window,
    map: Option<orng_gpu::TextureHandle>,
    view: view::Controller,
    input: view::Input,
    gui: gui::Gui,
    started_at: Instant,
    last_frame: Instant,
    /// Smoothed for display.
    fps: f64,
    /// Last size change; cleared when rasterization is requested.
    labels_resized: Option<Instant>,
    /// Persistent air-contact clustering state (hysteresis across frames).
    clusters: cluster::ClusterState,
    /// Last frame's clustered display picture, used to resolve click selection.
    last_picture: cluster::DisplayPicture,
    /// Contact or cluster currently under the cursor.
    hovered: Option<cluster::PickTarget>,
    /// Selected track ID (len == 1) or group member IDs (len >= 2).
    selected: Vec<ObjectId>,
    /// Left-button press origin `(screen_px, world_m)` for click-to-select vs drag BRAA ruler.
    left_press: Option<(DVec2, DVec2)>,
    /// True once left-button movement exceeds drag threshold (active BRAA ruler).
    ruler_active: bool,
    /// Right-button press origin (`screen_px`) to distinguish right-click menu from right-drag pan.
    right_press: Option<DVec2>,
    /// True once right-button movement exceeds drag threshold.
    right_dragged: bool,
    /// Brief HUD toast `(text, shown_at)` for hotkey mode switches.
    mode_toast: Option<(String, Instant)>,
}

impl Running {
    /// `resized` indicates a change in pixel size, including display scaling.
    fn restyle_labels(&mut self, config: &config::Text, resized: bool) {
        let style = label_style(config, self.window.scale_factor());
        self.renderer.set_label_style(style);
        if resized {
            self.labels_resized = Some(Instant::now());
        }
    }

    fn load_map(&mut self, assets: &assets::Assets, config: &Config) {
        let name = &config.map.current;
        match assets.texture(name) {
            Ok(path) => self.map = Some(self.renderer.load_texture(&path, name)),
            Err(err) => {
                let msg = format!("Can't load map {name}: {err}");
                log::error!("{msg}");
                self.gui.show_notice(msg);
            }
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
        let mut attributes = WindowAttributes::default().with_title("OpenRadar");
        if let Some(icon) = load_window_icon() {
            attributes = attributes.with_window_icon(Some(icon.clone()));
            #[cfg(target_os = "windows")]
            {
                use winit::platform::windows::WindowAttributesExtWindows;
                attributes = attributes.with_taskbar_icon(Some(icon));
            }
        }
        if let Some(remembered) = self.window_state {
            let [width, height] = remembered.size;
            attributes = attributes
                .with_inner_size(PhysicalSize::new(width.max(1), height.max(1)))
                .with_maximized(remembered.maximized);
            // Avoid restoring the window outside the currently available monitors.
            let on_a_monitor = |[x, y]: [i32; 2]| {
                let grab = (x + 64, y + 16);
                event_loop.available_monitors().any(|monitor| {
                    let (origin, size) = (monitor.position(), monitor.size());
                    (origin.x..origin.x + size.width as i32).contains(&grab.0)
                        && (origin.y..origin.y + size.height as i32).contains(&grab.1)
                })
            };
            if let Some(position) = remembered.position.filter(|&p| on_a_monitor(p)) {
                attributes =
                    attributes.with_position(PhysicalPosition::new(position[0], position[1]));
            }
        }
        let window = event_loop.create_window(attributes).unwrap();
        let size = window.inner_size();
        let font_path = self.assets.path(LABEL_FONT);
        let label_font = std::fs::read(&font_path)
            .unwrap_or_else(|err| panic!("Can't read {}: {err}", font_path.display()));
        let renderer = render::Renderer::new(
            window.window_handle().unwrap(),
            window.display_handle().unwrap(),
            size.width,
            size.height,
            config.map.background.to_linear(),
            config.graphics.vsync,
            label_font,
            label_style(&config.text, window.scale_factor()),
        );
        let viewport = DVec2::new(size.width.max(1) as f64, size.height.max(1) as f64);
        let theater = theater::Theater::for_map(&config.map.current, &config.maps);
        let view = view::Controller::new(viewport, theater.rect(), config.camera);
        let bindings = view::Bindings::new(&config.keys, &config.mouse);
        let input = view::Input::new(&window, bindings);
        let gui = gui::Gui::new(&window);
        let now = Instant::now();
        let state = self.state.insert(Running {
            renderer,
            window,
            map: None,
            view,
            input,
            gui,
            started_at: now,
            last_frame: now,
            fps: 0.0,
            labels_resized: None,
            clusters: cluster::ClusterState::default(),
            last_picture: cluster::DisplayPicture::default(),
            hovered: None,
            selected: Vec::new(),
            left_press: None,
            ruler_active: false,
            right_press: None,
            right_dragged: false,
            mode_toast: None,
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
            UserEvent::RecordingPicked(Some(path)) => {
                let speed = self
                    .session
                    .as_ref()
                    .and_then(ActiveSession::as_replay)
                    .map_or(1.0, |r| r.session.speed());
                self.open_recording(&path, speed);
            }
            UserEvent::RecordingPicked(None) => (),
            UserEvent::IniPicked(Some(path)) => self.load_ini(&path),
            UserEvent::IniPicked(None) => (),
            UserEvent::MapPicked(Some(path)) => {
                if let Some(state) = &mut self.state {
                    state.gui.set_picked_map_path(&path, &self.config.maps);
                }
            }
            UserEvent::MapPicked(None) => (),
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: winit::window::WindowId,
        event: winit::event::WindowEvent,
    ) {
        let Some(state) = &mut self.state else { return };
        let ui_consumed = state.gui.window_event(&state.window, &event);
        let action = if ui_consumed {
            None
        } else {
            state
                .input
                .window_event(&mut state.view, &state.window, &event)
        };
        match action {
            Some(config::Action::ToggleMap) => return self.toggle_map(),
            Some(config::Action::ToggleSettings) => return state.gui.toggle_settings(),
            Some(config::Action::TogglePause) => {
                if let Some(replay) = self.session.as_mut().and_then(ActiveSession::as_replay_mut) {
                    replay.session.toggle_paused();
                }
                return;
            }
            Some(config::Action::ToggleClustering) => {
                let mut next = self.config.clone();
                next.layers.clustering = !next.layers.clustering;
                let on = next.layers.clustering;
                self.apply_config(next);
                self.unsaved_since.get_or_insert_with(Instant::now);
                if let Some(state) = &mut self.state {
                    state.mode_toast = Some((
                        format!("Air Clustering: {}", if on { "On" } else { "Off" }),
                        Instant::now(),
                    ));
                }
                return;
            }
            Some(config::Action::ToggleTrails) => {
                self.toggle_trails();
                return;
            }
            Some(config::Action::CycleAlertBeacons) => {
                self.cycle_alert_beacons();
                return;
            }
            Some(config::Action::SeekBack) => {
                self.seek_replay_by(-10.0);
                return;
            }
            Some(config::Action::SeekForward) => {
                self.seek_replay_by(10.0);
                return;
            }
            Some(config::Action::SeekBackLarge) => {
                self.seek_replay_by(-60.0);
                return;
            }
            Some(config::Action::SeekForwardLarge) => {
                self.seek_replay_by(60.0);
                return;
            }
            _ => (),
        }
        // Left-button click selects a track; left-button drag operates the BRAA ruler (unless
        // the user bound left-button to map panning).
        let left_is_pan = self
            .config
            .mouse
            .pan_buttons
            .contains(&config::MouseButton::Left);
        if !left_is_pan {
            match &event {
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button: MouseButton::Left,
                    ..
                } if !ui_consumed => {
                    if let Some(cursor) = state.view.cursor() {
                        let world = state.view.camera().screen_to_world(cursor);
                        state.left_press = Some((cursor, world));
                        state.ruler_active = false;
                    }
                }
                WindowEvent::CursorMoved { position, .. } => {
                    if let Some((start_px, _)) = state.left_press {
                        let cur = DVec2::new(position.x, position.y);
                        if cur.distance(start_px) >= self.config.camera.drag_threshold {
                            state.ruler_active = true;
                        }
                    }
                }
                WindowEvent::MouseInput {
                    state: ElementState::Released,
                    button: MouseButton::Left,
                    ..
                } => {
                    if state.left_press.take().is_some() {
                        let was_ruler = std::mem::take(&mut state.ruler_active);
                        if !was_ruler && !ui_consumed {
                            state.selected.clear();
                            match state.hovered {
                                Some(cluster::PickTarget::Track(id)) => {
                                    state.selected.push(id);
                                    state.gui.open_track_info();
                                }
                                Some(cluster::PickTarget::Group(idx)) => {
                                    if let Some(group) = state.last_picture.groups.get(idx) {
                                        state.selected.extend_from_slice(&group.members);
                                        state.gui.open_track_info();
                                    }
                                }
                                None => (),
                            }
                        }
                    }
                }
                WindowEvent::Focused(false) => {
                    state.left_press = None;
                    state.ruler_active = false;
                }
                _ => (),
            }
        }
        // Right-click (without dragging past pan threshold) opens the per-contact context menu.
        match &event {
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } if !ui_consumed => {
                state.right_press = state.view.cursor();
                state.right_dragged = false;
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(start_px) = state.right_press {
                    let cur = DVec2::new(position.x, position.y);
                    if cur.distance(start_px) >= self.config.camera.drag_threshold {
                        state.right_dragged = true;
                    }
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Right,
                ..
            } => {
                if let Some(press_px) = state.right_press.take() {
                    let was_drag = std::mem::take(&mut state.right_dragged);
                    if !was_drag
                        && !ui_consumed
                        && let Some(session) = &self.session
                    {
                        let cursor_px = state.view.cursor().unwrap_or(press_px);
                        let scale_factor = state.window.scale_factor();
                        let pos_logical = [
                            (cursor_px.x / scale_factor) as f32,
                            (cursor_px.y / scale_factor) as f32,
                        ];
                        let world = session.world();
                        let picked = state.hovered.or_else(|| {
                            state.last_picture.pick_nearest(
                                world,
                                state.view.camera(),
                                cursor_px,
                                40.0 * scale_factor,
                            )
                        });
                        if let Some(target) = picked
                            && let Some(ctx_target) = build_context_target(
                                world,
                                &state.last_picture,
                                target,
                                pos_logical,
                                &self.config.radar,
                                &self.config.controller,
                                &self.overrides,
                            )
                        {
                            state.gui.open_contact_menu(ctx_target);
                        }
                    }
                }
            }
            WindowEvent::Focused(false) => {
                state.right_press = None;
                state.right_dragged = false;
            }
            _ => (),
        }
        match event {
            WindowEvent::CloseRequested => {
                log::info!("Close button pressed; stopping");
                event_loop.exit()
            }
            WindowEvent::DroppedFile(path) => {
                if is_ini_path(&path) {
                    self.load_ini(&path);
                } else if is_acmi_path(&path) {
                    let speed = self
                        .session
                        .as_ref()
                        .and_then(ActiveSession::as_replay)
                        .map_or(1.0, |r| r.session.speed());
                    self.open_recording(&path, speed);
                } else if is_map_image_path(&path) {
                    state.gui.set_picked_map_path(&path, &self.config.maps);
                }
            }
            WindowEvent::Resized(size) => {
                state.renderer.resize(size.width, size.height);
                self.track_window();
            }
            WindowEvent::Moved(_) => self.track_window(),
            WindowEvent::ScaleFactorChanged { .. } => {
                state.restyle_labels(&self.config.text, true);
            }
            WindowEvent::RedrawRequested => {
                let now = Instant::now();
                let dt = (now - state.last_frame).as_secs_f64().min(0.1);
                state.last_frame = now;
                state.view.update(dt);
                if dt > 0.0 {
                    state.fps += (1.0 / dt - state.fps) * 0.05;
                }
                let scale_factor = state.window.scale_factor();
                let camera = *state.view.camera();
                let theater =
                    theater::Theater::for_map(&self.config.map.current, &self.config.maps);
                let world = self.session.as_ref().map(ActiveSession::world);
                let data_recorder = world
                    .map(|w| w.str(w.globals().data_recorder))
                    .unwrap_or("");
                let mag_var_deg = tactical::effective_mag_var_deg(
                    self.config.navigation.north,
                    theater.magnetic_variation_deg,
                    data_recorder,
                );

                // Build clustered display picture for this frame.
                let picture = match world {
                    Some(world) => state.clusters.build(
                        world,
                        &camera,
                        &self.config.layers,
                        &self.config.radar,
                        &self.config.clustering,
                        &self.config.controller,
                        &self.overrides,
                        scale_factor,
                    ),
                    None => cluster::DisplayPicture::default(),
                };

                // Hover picking and cursor bullseye / BRAA polar readout when pointer is on map.
                let map_cursor = (!state.gui.wants_pointer())
                    .then(|| state.view.cursor())
                    .flatten();
                state.hovered = match (world, map_cursor) {
                    (Some(world), Some(cursor)) => {
                        picture.pick_nearest(world, &camera, cursor, 40.0 * scale_factor)
                    }
                    _ => None,
                };
                let braa_ruler = match (state.ruler_active, state.left_press, state.view.cursor()) {
                    (true, Some((_, start_w)), Some(cursor_px)) => {
                        let end_w = camera.screen_to_world(cursor_px);
                        Some((start_w, end_w))
                    }
                    _ => None,
                };
                let bullseye_world = world
                    .and_then(tactical::find_bullseye)
                    .map(|be| DVec2::from(be.map(f64::from)));
                let bullseye_hud = bullseye_world.map(|be_w| {
                    let be_px = camera.world_to_screen(be_w);
                    let view_center_w = camera.screen_to_world(camera.viewport() * 0.5);
                    gui::BullseyeHud {
                        screen_logical: [
                            (be_px.x / scale_factor) as f32,
                            (be_px.y / scale_factor) as f32,
                        ],
                        dist_from_center_nm: tactical::world_distance_nm(view_center_w, be_w),
                    }
                });
                let cursor_readout = map_cursor.map(|cursor_px| {
                    let cursor_w = camera.screen_to_world(cursor_px);
                    let braa = braa_ruler.map(|(start_w, end_w)| {
                        (
                            tactical::world_bearing_deg(start_w, end_w, mag_var_deg),
                            tactical::world_distance_nm(start_w, end_w),
                        )
                    });
                    let bullseye = bullseye_world.map(|be_w| {
                        (
                            tactical::world_bearing_deg(be_w, cursor_w, mag_var_deg),
                            tactical::world_distance_nm(be_w, cursor_w),
                        )
                    });
                    gui::CursorReadout {
                        cursor_logical: [
                            (cursor_px.x / scale_factor) as f32,
                            (cursor_px.y / scale_factor) as f32,
                        ],
                        bullseye,
                        braa,
                    }
                });

                // Build theater summary / Furball Pills, unified hover card (members + threats),
                // on-scope threat links, and global GCI threat alerts.
                let mut summary_pills = Vec::new();
                for (idx, group) in picture.groups.iter().enumerate() {
                    if let cluster::GroupKind::Summary(s) = &group.kind {
                        let is_selected = !state.selected.is_empty()
                            && group.members.iter().any(|m| state.selected.contains(m));
                        summary_pills.push(gui::SummaryPill {
                            screen_logical: [
                                (group.screen_px.x / scale_factor) as f32,
                                (group.screen_px.y / scale_factor) as f32,
                            ],
                            counts: s.counts,
                            is_furball: s.is_furball,
                            is_mixed: s.is_mixed,
                            primary_color: s.primary_color,
                            hovered: state.hovered == Some(cluster::PickTarget::Group(idx)),
                            selected: is_selected,
                        });
                    }
                }
                let hostile_groups = match world {
                    Some(world)
                        if self.config.threats.enabled || self.config.threats.alerts_enabled =>
                    {
                        threats::collect_hostile_fixed_wing(
                            world,
                            self.config.threats.group_radius_nm,
                            &self.config.controller,
                            &self.overrides,
                        )
                    }
                    _ => Vec::new(),
                };
                let (hover_card, threat_links) =
                    match (world, state.hovered, map_cursor, braa_ruler) {
                        (Some(world), Some(target), Some(cursor_px), None) => build_hover_card(
                            world,
                            &picture,
                            target,
                            &hostile_groups,
                            bullseye_world,
                            mag_var_deg,
                            &camera,
                            scale_factor,
                            [
                                (cursor_px.x / scale_factor) as f32,
                                (cursor_px.y / scale_factor) as f32,
                            ],
                            &self.config.radar,
                            &self.config.threats,
                            &self.config.controller,
                            &self.overrides,
                        ),
                        _ => (None, None),
                    };
                let viewport = camera.viewport();
                let is_onscreen = |world_pos: [f32; 2]| {
                    let p = camera
                        .world_to_screen(DVec2::new(world_pos[0] as f64, world_pos[1] as f64));
                    p.x >= 0.0 && p.x <= viewport.x && p.y >= 0.0 && p.y <= viewport.y
                };
                let alert_summary = match world {
                    Some(world)
                        if self.config.threats.alerts_enabled && !hostile_groups.is_empty() =>
                    {
                        threats::evaluate_gci_alerts(
                            world,
                            &hostile_groups,
                            bullseye_world,
                            mag_var_deg,
                            &self.config.threats,
                            &self.config.controller,
                            &self.overrides,
                            is_onscreen,
                        )
                    }
                    _ => threats::GciAlertSummary::default(),
                };
                let gci_alerts = alert_summary.alerts;
                let gci_alerts_total = alert_summary.total_count;
                let alert_beacons: Vec<gui::AlertBeacon> = gci_alerts
                    .iter()
                    .map(|a| {
                        let p = camera.world_to_screen(DVec2::new(
                            a.friendly_pos[0] as f64,
                            a.friendly_pos[1] as f64,
                        ));
                        gui::AlertBeacon {
                            screen_logical: [
                                (p.x / scale_factor) as f32,
                                (p.y / scale_factor) as f32,
                            ],
                            world_pos: a.friendly_pos,
                            ids: a.friendly_ids.clone(),
                            offscreen: a.offscreen,
                            tier: a.threat.tier,
                            locked: a.threat.locked_on_ref,
                            score: a.threat.score,
                            label: a.friendly_label.clone(),
                        }
                    })
                    .collect();
                let time_s = state.started_at.elapsed().as_secs_f32();
                const TOAST_HOLD_S: f32 = 1.1;
                const TOAST_FADE_S: f32 = 0.6;
                let mode_toast = state.mode_toast.as_ref().and_then(|(text, since)| {
                    let age = since.elapsed().as_secs_f32();
                    if age >= TOAST_HOLD_S + TOAST_FADE_S {
                        None
                    } else {
                        let alpha = if age <= TOAST_HOLD_S {
                            1.0
                        } else {
                            1.0 - (age - TOAST_HOLD_S) / TOAST_FADE_S
                        };
                        Some((text.clone(), alpha))
                    }
                });
                if mode_toast.is_none() {
                    state.mode_toast = None;
                }
                let selected = match world {
                    Some(world) if state.selected.len() == 1 => tactical::snapshot_track(
                        world,
                        state.selected[0],
                        mag_var_deg,
                        &self.config.radar,
                        &self.config.controller,
                        &self.overrides,
                    )
                    .map(|t| gui::SelectedInspect::Track(Box::new(t))),
                    Some(world) if state.selected.len() > 1 => build_group_snapshot(
                        world,
                        &state.selected,
                        mag_var_deg,
                        &self.config.radar,
                        &self.config.controller,
                        &self.overrides,
                    )
                    .map(gui::SelectedInspect::Group),
                    _ => None,
                };
                let active_coalitions = world
                    .map(tactical::list_world_coalitions)
                    .unwrap_or_default();

                let world_time = world.map(|world| gui::WorldTime {
                    reference_time: world.str(world.globals().reference_time),
                    sim_time: world.time(),
                    entity_count: world.entities().len(),
                });
                let replay_status = self
                    .session
                    .as_ref()
                    .and_then(ActiveSession::as_replay)
                    .map(|replay| gui::ReplayStatus {
                        name: &replay.name,
                        status: replay.session.status(),
                        events: replay.session.timeline_events(),
                    });
                let live_status = self
                    .session
                    .as_ref()
                    .and_then(ActiveSession::as_live)
                    .map(LiveSession::status);
                let status = gui::Status {
                    config: &self.config,
                    config_path: self.config_path.as_deref(),
                    available_maps: &self.available_maps,
                    fps: state.fps,
                    can_open_file: !self.file_dialog_open.load(Ordering::Relaxed),
                    world_time,
                    replay: replay_status,
                    live: live_status.as_ref(),
                    active_coalitions,
                    has_annotations: self.annotations.is_some(),
                    selected,
                    summary_pills,
                    hover_card,
                    threat_links,
                    gci_alerts,
                    gci_alerts_total,
                    alert_beacons,
                    cursor_readout,
                    bullseye_hud,
                    pixels_per_meter: camera.scale() / scale_factor,
                    time_s,
                    mode_toast,
                };
                let (gui, commands) = state.gui.frame(&state.window, &status);
                state.last_picture = picture;
                let mut frame = render::FrameView {
                    map: state.map.zip(state.view.theater_quad()).map(|(map, quad)| {
                        (
                            map,
                            render::Quad {
                                ndc: quad.ndc,
                                uv: quad.uv,
                            },
                            self.config.map.opacity as f32,
                        )
                    }),
                    entities: self
                        .session
                        .as_mut()
                        .map(|session| (session.world_mut(), &state.last_picture, camera)),
                    annotations: self.annotations.as_ref(),
                    annotation_style: self.config.annotations,
                    camera,
                    layers: self.config.layers,
                    radar: self.config.radar,
                    trails: self.config.trails,
                    controller: &self.config.controller,
                    mag_var_deg,
                    scale_factor,
                    time_s,
                    hovered: state.hovered,
                    selected_ids: &state.selected,
                    overrides: &self.overrides,
                    braa_ruler: braa_ruler
                        .map(|(a, b)| (a.as_vec2().to_array(), b.as_vec2().to_array())),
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
        if let Some(session) = &mut self.session
            && !session.tick()
        {
            event_loop.exit();
        }
        if self
            .unsaved_since
            .is_some_and(|since| since.elapsed() >= AUTOSAVE_DELAY)
        {
            self.save_config();
        }
        if let Some(state) = &mut self.state {
            if state
                .labels_resized
                .is_some_and(|since| since.elapsed() >= LABEL_SETTLE_DELAY)
            {
                state.labels_resized = None;
                state.renderer.sharpen_labels();
            }
            state.window.request_redraw();
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    let mut logger = log_builder(cli.log_level);
    let log_file = cli.inspector.then(|| {
        cli.log_file
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("orng.log"))
    });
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
    let session = match (cli.replay.as_deref(), cli.connect.as_deref()) {
        (Some(query), _) => match start_replay(&assets, query, cli.inspector) {
            Ok(replay) => Some(ActiveSession::Replay(Box::new(replay))),
            Err(err) => {
                eprintln!("orng: {err}");
                return ExitCode::from(2);
            }
        },
        (None, Some(spec)) => {
            let mut server = config.server.clone();
            if let Err(err) = apply_connect_spec(&mut server, spec) {
                eprintln!("orng: --connect: {err}");
                return ExitCode::from(2);
            }
            match LiveSession::connect(live_config_from_server(&server)) {
                Ok(live) => Some(ActiveSession::Live(Box::new(live))),
                Err(err) => {
                    eprintln!("orng: can't start telemetry client: {err}");
                    return ExitCode::from(2);
                }
            }
        }
        (None, None) if config.server.autoconnect => {
            match LiveSession::connect(live_config_from_server(&config.server)) {
                Ok(live) => Some(ActiveSession::Live(Box::new(live))),
                Err(err) => {
                    log::error!("Autoconnect failed to start telemetry client: {err}");
                    None
                }
            }
        }
        (None, None) => None,
    };

    let annotations = match cli.ini.as_deref() {
        None => None,
        Some(path) => match bms_ini::MissionAnnotations::load(path) {
            Ok(ann) => {
                log::info!(
                    "Loaded {} ({} lines, {} PPT threats)",
                    ann.name,
                    ann.lines.len(),
                    ann.threats.len()
                );
                Some(ann)
            }
            Err(err) => {
                eprintln!("orng: {}: {err}", path.display());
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

    let proxy = event_loop.create_proxy();
    let mut app = App {
        available_maps: assets.maps(),
        assets,
        saved: config.clone(),
        config,
        config_path,
        unsaved_since: None,
        window_state: remembered.window,
        proxy,
        file_dialog_open: Arc::new(AtomicBool::new(false)),
        session,
        overrides: tactical::ContactOverrides::default(),
        annotations,
        detached_inspector: None,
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
    let inspector = app
        .take_replay_inspector()
        .or_else(|| app.detached_inspector.take());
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

fn live_config_from_server(server: &config::Server) -> LiveConfig {
    LiveConfig {
        host: server.address.clone(),
        port: server.port,
        password: server.password.clone(),
        client_name: server.client_name.clone(),
        max_retries: server.retries,
        ..LiveConfig::default()
    }
}

/// Applies a CLI `--connect` spec (`""`, `"host"`, `"host:port"`, or `"[::1]:port"`) onto `server`.
fn apply_connect_spec(server: &mut config::Server, spec: &str) -> Result<(), String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return Err(format!("missing closing ']' in {trimmed:?}"));
        };
        if host.is_empty() {
            return Err("empty host address".into());
        }
        server.address = host.to_owned();
        if let Some(port_str) = after.strip_prefix(':') {
            let port: u16 = port_str
                .parse()
                .map_err(|_| format!("invalid port {port_str:?}"))?;
            if port == 0 {
                return Err("port must be 1..=65535".into());
            }
            server.port = port;
        } else if !after.is_empty() {
            return Err(format!("unexpected suffix {after:?} after ']'"));
        }
        return Ok(());
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':')
        && !host.contains(':')
    {
        if host.trim().is_empty() {
            return Err("empty host address".into());
        }
        let port: u16 = port_str
            .parse()
            .map_err(|_| format!("invalid port {port_str:?}"))?;
        if port == 0 {
            return Err("port must be 1..=65535".into());
        }
        server.address = host.trim().to_owned();
        server.port = port;
        return Ok(());
    }
    server.address = trimmed.to_owned();
    Ok(())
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
        name: recording_display_name(&path),
        session,
        inspector,
        last_tick: Instant::now(),
        ended: false,
        scrub_was_paused: None,
    })
}

fn recording_display_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn is_acmi_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(ext.to_ascii_lowercase().as_str(), "acmi" | "zip" | "txt")
}

fn is_ini_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ini"))
}

fn is_map_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("png")
                || ext.eq_ignore_ascii_case("jpg")
                || ext.eq_ignore_ascii_case("jpeg")
                || ext.eq_ignore_ascii_case("ktx2")
        })
}

fn load_window_icon() -> Option<winit::window::Icon> {
    const ICON_PNG: &[u8] = include_bytes!("../resources/icons/OpenRadarIcon.png");
    let img = image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    let (w, h) = img.dimensions();
    winit::window::Icon::from_rgba(img.into_raw(), w, h).ok()
}

#[allow(clippy::too_many_arguments)]
fn build_context_target(
    world: &orng_world::World,
    picture: &cluster::DisplayPicture,
    target: cluster::PickTarget,
    pos_logical: [f32; 2],
    radar: &config::Radar,
    controller: &config::Controller,
    overrides: &tactical::ContactOverrides,
) -> Option<gui::ContextTarget> {
    match target {
        cluster::PickTarget::Track(id) => {
            let entities = world.entities();
            let row = entities.row_of(id)?;
            let vis = entities.visual()[row];
            let meta = entities.meta()[row];
            let (_, affiliation, color) =
                tactical::resolve_contact_color(world, id, vis, radar, controller, overrides);
            let display_name = tactical::display_name_with(world, id, &meta, overrides);
            Some(gui::ContextTarget::Track {
                id,
                display_name,
                color,
                affiliation,
                overrides: overrides.get(id).cloned().unwrap_or_default(),
                pos_logical,
            })
        }
        cluster::PickTarget::Group(idx) => {
            let group = picture.groups.get(idx)?;
            let title = match &group.kind {
                cluster::GroupKind::Kinematic(g) => g.title.clone(),
                cluster::GroupKind::Summary(s) if s.is_furball => {
                    format!("Furball ({}F / {}H)", s.counts.friendly, s.counts.hostile)
                }
                cluster::GroupKind::Summary(s) => format!("{} Aircraft", s.counts.total()),
            };
            let members = group
                .members
                .iter()
                .filter_map(|&id| member_row(world, id, radar, controller, overrides))
                .collect();
            Some(gui::ContextTarget::Group {
                title,
                center_world: group.pos,
                members,
                pos_logical,
            })
        }
    }
}

fn member_row(
    world: &orng_world::World,
    id: ObjectId,
    radar: &config::Radar,
    controller: &config::Controller,
    overrides: &tactical::ContactOverrides,
) -> Option<gui::GroupMemberRow> {
    let entities = world.entities();
    let row = entities.row_of(id)?;
    let kin = entities.kinematics()[row];
    let vis = entities.visual()[row];
    let flight = entities.flight()[row];
    let meta = entities.meta()[row];

    let (_, _, color) =
        tactical::resolve_contact_color(world, id, vis, radar, controller, overrides);
    let name = tactical::display_name_with(world, id, &meta, overrides);
    let label = if name.is_empty() {
        format!("{id}")
    } else {
        name
    };
    let telemetry = tactical::air_telemetry_line(&kin, &flight).unwrap_or_default();
    Some(gui::GroupMemberRow {
        id,
        label,
        telemetry,
        color,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_hover_card(
    world: &orng_world::World,
    picture: &cluster::DisplayPicture,
    target: cluster::PickTarget,
    hostiles: &[threats::HostileGroup],
    bullseye_world: Option<DVec2>,
    mag_var_deg: f64,
    camera: &view::Camera,
    scale_factor: f64,
    cursor_logical: [f32; 2],
    radar: &config::Radar,
    threat_cfg: &config::Threats,
    controller: &config::Controller,
    overrides: &tactical::ContactOverrides,
) -> (Option<gui::HoverCard>, Option<gui::ThreatLinks>) {
    let to_logical = |world_pos: [f32; 2]| {
        let p = camera.world_to_screen(DVec2::new(world_pos[0] as f64, world_pos[1] as f64));
        [(p.x / scale_factor) as f32, (p.y / scale_factor) as f32]
    };

    let make_links = |origin_world: [f32; 2], callouts: &[threats::ThreatCallout]| {
        if callouts.is_empty() {
            return None;
        }
        Some(gui::ThreatLinks {
            origin_logical: to_logical(origin_world),
            targets: callouts
                .iter()
                .map(|t| gui::ThreatLinkTarget {
                    rank: t.rank,
                    tier: t.tier,
                    locked: t.locked_on_ref,
                    screen_logical: to_logical(t.group_pos),
                })
                .collect(),
        })
    };

    match target {
        cluster::PickTarget::Group(idx) => {
            let Some(group) = picture.groups.get(idx) else {
                return (None, None);
            };
            let title = match &group.kind {
                cluster::GroupKind::Kinematic(g) => g.title.clone(),
                cluster::GroupKind::Summary(s) if s.is_furball => {
                    format!("Furball ({}F / {}H)", s.counts.friendly, s.counts.hostile)
                }
                cluster::GroupKind::Summary(s) => format!("{} Aircraft", s.counts.total()),
            };
            const MAX_PREVIEW: usize = 8;
            let mut members = Vec::new();
            for &id in group.members.iter().take(MAX_PREVIEW) {
                if let Some(row) = member_row(world, id, radar, controller, overrides) {
                    members.push(row);
                }
            }
            let overflow = group.members.len().saturating_sub(MAX_PREVIEW);

            // Evaluate hostile fixed-wing threats if the group contains any non-hostile aircraft.
            let mut callouts = Vec::new();
            let mut ref_world = group.pos;
            if threat_cfg.enabled && !hostiles.is_empty() {
                let entities = world.entities();
                let kinematics = entities.kinematics();
                let visuals = entities.visual();
                let flights = entities.flight();
                let mut sum_pos = DVec2::ZERO;
                let mut sum_vel = DVec2::ZERO;
                let mut sum_alt = 0.0_f32;
                let mut ref_ids = Vec::new();
                for &id in &group.members {
                    let Some(row) = entities.row_of(id) else {
                        continue;
                    };
                    let vis = visuals[row];
                    let aff = tactical::resolve_affiliation(world, id, vis, controller, overrides);
                    if aff == tactical::Affiliation::Hostile {
                        continue;
                    }
                    let kin = kinematics[row];
                    let fl = flights[row];
                    let tas_kt = threats::estimate_tas_kt(kin.cas, kin.alt, fl.tas, fl.mach);
                    sum_pos += DVec2::new(kin.pos[0] as f64, kin.pos[1] as f64);
                    let (s, c) = (kin.heading as f64).to_radians().sin_cos();
                    sum_vel += DVec2::new(s, c) * tas_kt;
                    sum_alt += kin.alt;
                    ref_ids.push(id);
                }
                if !ref_ids.is_empty() {
                    let n = ref_ids.len() as f64;
                    let centroid = sum_pos / n;
                    ref_world = [centroid.x as f32, centroid.y as f32];
                    callouts = threats::evaluate_threats(
                        centroid,
                        sum_vel / n,
                        sum_alt / ref_ids.len() as f32,
                        &ref_ids,
                        hostiles,
                        bullseye_world,
                        mag_var_deg,
                        threat_cfg,
                    );
                }
            }

            let links = make_links(ref_world, &callouts);
            let card = gui::HoverCard {
                cursor_logical,
                title,
                subtitle: None,
                members,
                overflow,
                threats: callouts,
            };
            (Some(card), links)
        }
        cluster::PickTarget::Track(id) => {
            if !threat_cfg.enabled || hostiles.is_empty() {
                return (None, None);
            }
            let entities = world.entities();
            let Some(row) = entities.row_of(id) else {
                return (None, None);
            };
            let vis = entities.visual()[row];
            let aff = tactical::resolve_affiliation(world, id, vis, controller, overrides);
            if aff == tactical::Affiliation::Hostile {
                return (None, None);
            }
            let kin = entities.kinematics()[row];
            let flight = entities.flight()[row];
            let meta = entities.meta()[row];
            let ref_pos = DVec2::new(kin.pos[0] as f64, kin.pos[1] as f64);
            let (s, c) = (kin.heading as f64).to_radians().sin_cos();
            let ref_tas_kt = threats::estimate_tas_kt(kin.cas, kin.alt, flight.tas, flight.mach);
            let ref_vel_kt = DVec2::new(s, c) * ref_tas_kt;

            let callouts = threats::evaluate_threats(
                ref_pos,
                ref_vel_kt,
                kin.alt,
                &[id],
                hostiles,
                bullseye_world,
                mag_var_deg,
                threat_cfg,
            );
            if callouts.is_empty() {
                return (None, None);
            }

            let name = tactical::display_name_with(world, id, &meta, overrides);
            let title = if name.is_empty() {
                format!("{id}")
            } else {
                name
            };
            let subtitle = tactical::air_telemetry_line(&kin, &flight);
            let links = make_links(kin.pos, &callouts);
            let card = gui::HoverCard {
                cursor_logical,
                title,
                subtitle,
                members: Vec::new(),
                overflow: 0,
                threats: callouts,
            };
            (Some(card), links)
        }
    }
}

fn build_group_snapshot(
    world: &orng_world::World,
    ids: &[ObjectId],
    mag_var_deg: f64,
    radar: &config::Radar,
    controller: &config::Controller,
    overrides: &tactical::ContactOverrides,
) -> Option<gui::GroupSnapshot> {
    let entities = world.entities();
    let mut members = Vec::new();
    let mut sum_x = 0.0_f64;
    let mut sum_y = 0.0_f64;
    let mut has_friendly = false;
    let mut has_hostile = false;

    for &id in ids {
        let Some(row) = entities.row_of(id) else {
            continue;
        };
        let pos = entities.kinematics()[row].pos;
        sum_x += pos[0] as f64;
        sum_y += pos[1] as f64;
        let vis = entities.visual()[row];
        match tactical::resolve_affiliation(world, id, vis, controller, overrides) {
            tactical::Affiliation::Friendly => has_friendly = true,
            tactical::Affiliation::Hostile => has_hostile = true,
            _ => (),
        }
        if let Some(m) = member_row(world, id, radar, controller, overrides) {
            members.push(m);
        }
    }
    if members.is_empty() {
        return None;
    }
    let n = members.len() as f64;
    let center = DVec2::new(sum_x / n, sum_y / n);
    let bullseye = tactical::find_bullseye(world).map(|be| {
        let be_w = DVec2::from(be.map(f64::from));
        (
            tactical::world_bearing_deg(be_w, center, mag_var_deg),
            tactical::world_distance_nm(be_w, center),
        )
    });
    let is_furball = has_friendly && has_hostile;
    let title = if is_furball {
        format!("Furball ({} Aircraft)", members.len())
    } else {
        format!("Group ({} Aircraft)", members.len())
    };
    Some(gui::GroupSnapshot {
        title,
        center_world: center.as_vec2().to_array(),
        bullseye,
        is_furball,
        members,
    })
}

fn log_builder(level: Option<log::LevelFilter>) -> env_logger::Builder {
    match level {
        Some(level) => {
            let mut builder = env_logger::Builder::new();
            builder.filter_level(level);
            builder
        }
        None => env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")),
    }
}

#[cfg(test)]
mod cli_tests {
    use super::*;
    use log::Log;

    #[test]
    fn logging_levels_parse_and_filter_validation_messages() {
        for (name, level) in [
            ("off", log::LevelFilter::Off),
            ("error", log::LevelFilter::Error),
            ("warn", log::LevelFilter::Warn),
            ("info", log::LevelFilter::Info),
            ("debug", log::LevelFilter::Debug),
            ("trace", log::LevelFilter::Trace),
        ] {
            let cli = Cli::try_parse_from(["orng", "--log-level", name]).unwrap();
            assert_eq!(cli.log_level, Some(level));
            let logger = log_builder(cli.log_level).build();
            for severity in [
                log::Level::Error,
                log::Level::Warn,
                log::Level::Info,
                log::Level::Debug,
                log::Level::Trace,
            ] {
                let metadata = log::Metadata::builder()
                    .target("vulkan")
                    .level(severity)
                    .build();
                assert_eq!(
                    logger.enabled(&metadata),
                    severity.to_level_filter() <= level
                );
            }
        }
    }

    #[test]
    fn logging_level_is_optional_and_rejects_invalid_values() {
        assert_eq!(Cli::try_parse_from(["orng"]).unwrap().log_level, None);
        assert!(Cli::try_parse_from(["orng", "--log-level", "verbose"]).is_err());
    }

    #[test]
    fn connect_spec_parses_host_and_optional_port() {
        let mut s = config::Server::default();
        apply_connect_spec(&mut s, "").unwrap();
        assert_eq!(s.address, "localhost");
        assert_eq!(s.port, 42674);

        apply_connect_spec(&mut s, "192.168.1.50").unwrap();
        assert_eq!(s.address, "192.168.1.50");
        assert_eq!(s.port, 42674);

        apply_connect_spec(&mut s, "bms.example.com:50000").unwrap();
        assert_eq!(s.address, "bms.example.com");
        assert_eq!(s.port, 50000);

        apply_connect_spec(&mut s, "[::1]:42675").unwrap();
        assert_eq!(s.address, "::1");
        assert_eq!(s.port, 42675);

        assert!(apply_connect_spec(&mut s, "host:0").is_err());
        assert!(apply_connect_spec(&mut s, "host:notaport").is_err());
        assert!(Cli::try_parse_from(["orng", "--connect", "localhost", "--replay"]).is_err());
    }

    #[test]
    fn app_window_icon_decodes_cleanly() {
        assert!(load_window_icon().is_some());
    }
}
