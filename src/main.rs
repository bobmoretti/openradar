mod assets;
mod bms_ini;
mod cluster;
mod config;
mod dialogs;
mod gui;
mod interaction;
mod label_template;
mod render;
mod scope_view;
mod session;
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
use orng_world::{LiveSession, Session};
use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
    window::{Window, WindowAttributes},
};

use config::Config;
use interaction::ScopeInteraction;
use session::{ActiveSession, Replay, apply_connect_spec, live_config_from_server, start_replay};

// Timeout when dragging any slider before we save the config to disk
const AUTOSAVE_DELAY: Duration = Duration::from_millis(500);

// Timeout when dragging a font size slider before we rasterize a new set of glyphs
const LABEL_SETTLE_DELAY: Duration = Duration::from_millis(200);

// Interval between menu-bar FPS readout updates (windowed frame count / elapsed time).
const FPS_UPDATE_INTERVAL: Duration = Duration::from_millis(500);
const FPS_INITIAL_INTERVAL: Duration = Duration::from_millis(100);

struct FpsCounter {
    window_start: Instant,
    frames: u32,
    fps: f64,
}

impl FpsCounter {
    fn new(now: Instant) -> Self {
        Self {
            window_start: now,
            frames: 0,
            fps: 0.0,
        }
    }

    fn tick(&mut self, now: Instant) -> f64 {
        self.frames += 1;
        let elapsed = now.saturating_duration_since(self.window_start);
        let interval = if self.fps == 0.0 {
            FPS_INITIAL_INTERVAL
        } else {
            FPS_UPDATE_INTERVAL
        };
        if elapsed >= interval {
            self.fps = self.frames as f64 / elapsed.as_secs_f64();
            self.window_start = now;
            self.frames = 0;
        }
        self.fps
    }

    fn value(&self) -> f64 {
        self.fps
    }
}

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
    /// Validation requires `--vk-validation` (or OS layer configuration) and
    /// VK_LAYER_KHRONOS_validation.
    #[arg(long, value_name = "LEVEL")]
    log_level: Option<log::LevelFilter>,

    /// Enable Vulkan validation (`VK_LAYER_KHRONOS_validation`, if present on the system).
    /// Omit both flags to leave layer selection to standard OS Vulkan layer discovery (e.g.
    /// `vkconfig` or `VK_INSTANCE_LAYERS`).
    #[arg(long, visible_alias = "vk-val", conflicts_with = "no_vk_validation")]
    vk_validation: bool,

    /// Disable Vulkan validation checks, even if enabled via standard OS Vulkan layer discovery.
    #[arg(long, visible_alias = "no-vk-val", conflicts_with = "vk_validation")]
    no_vk_validation: bool,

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

    /// Force initial window client size in physical pixels (e.g. `1920x1080`).
    /// Opens unmaximized without overwriting saved window state.
    #[arg(long, value_name = "WIDTHxHEIGHT", value_parser = parse_window_size)]
    size: Option<[u32; 2]>,

    /// Hide OS window title bar and borders; drag empty space on the menu bar to move the window.
    #[arg(long)]
    borderless: bool,

    /// Force UI and radar scale factor instead of the OS display scale (0.25 to 4.0, e.g. `1.0`).
    #[arg(long, value_name = "FACTOR", value_parser = parse_scale_factor)]
    scale: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default)]
struct WindowOverrides {
    size: Option<[u32; 2]>,
    borderless: bool,
    scale: Option<f64>,
}

fn parse_window_size(raw: &str) -> Result<[u32; 2], String> {
    let (w, h) = raw
        .split_once(['x', 'X'])
        .ok_or_else(|| format!("expected WIDTHxHEIGHT (e.g. 1920x1080), got '{raw}'"))?;
    let width: u32 = w
        .parse()
        .map_err(|_| format!("invalid width '{w}' in '{raw}'"))?;
    let height: u32 = h
        .parse()
        .map_err(|_| format!("invalid height '{h}' in '{raw}'"))?;
    if !(1..=16384).contains(&width) || !(1..=16384).contains(&height) {
        return Err(format!(
            "window size must be between 1x1 and 16384x16384, got {width}x{height}"
        ));
    }
    Ok([width, height])
}

fn parse_scale_factor(raw: &str) -> Result<f64, String> {
    let value: f64 = raw
        .parse()
        .map_err(|_| format!("invalid scale factor '{raw}'"))?;
    if !value.is_finite() || !(0.25..=4.0).contains(&value) {
        return Err(format!(
            "scale factor must be between 0.25 and 4.0, got '{raw}'"
        ));
    }
    Ok(value)
}

impl Cli {
    fn vulkan_validation(&self) -> etch_gpu::Validation {
        if self.vk_validation {
            etch_gpu::Validation::Enabled
        } else if self.no_vk_validation {
            etch_gpu::Validation::Disabled
        } else {
            etch_gpu::Validation::Auto
        }
    }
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
    /// User picked a path to save GCI scratchpad notes to (or cancelled).
    NotepadSavePicked(Option<PathBuf>),
    /// User picked a text file to load into GCI scratchpad notes (or cancelled).
    NotepadLoadPicked(Option<PathBuf>),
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
    window_overrides: WindowOverrides,
    proxy: EventLoopProxy<UserEvent>,
    file_dialog_open: Arc<AtomicBool>,
    session: Option<ActiveSession>,
    overrides: tactical::ContactOverrides,
    annotations: Option<bms_ini::MissionAnnotations>,
    /// Preserved across closing/reopening a recording when launched with `--inspector`.
    detached_inspector: Option<orng_inspector::Host>,
    vulkan_validation: etch_gpu::Validation,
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

    fn show_toast(&mut self, message: impl Into<String>) {
        if let Some(state) = &mut self.state {
            state.mode_toast = Some((message.into(), Instant::now()));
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
        self.show_toast(format!("Alert Beacons: {label}"));
    }

    fn toggle_trails(&mut self) {
        let mut next = self.config.clone();
        next.layers.trails = !next.layers.trails;
        let on = next.layers.trails;
        self.apply_config(next);
        self.unsaved_since.get_or_insert_with(Instant::now);
        self.show_toast(format!("Track Trails: {}", if on { "On" } else { "Off" }));
    }

    fn toggle_clustering(&mut self) {
        let mut next = self.config.clone();
        next.layers.clustering = !next.layers.clustering;
        let on = next.layers.clustering;
        self.apply_config(next);
        self.unsaved_since.get_or_insert_with(Instant::now);
        self.show_toast(format!("Air Clustering: {}", if on { "On" } else { "Off" }));
    }

    fn seek_replay(&mut self, time: f64, preview: bool) {
        let Some(replay) = self.session.as_mut().and_then(ActiveSession::as_replay_mut) else {
            return;
        };
        if replay.seek(time, preview)
            && let Some(state) = &mut self.state
        {
            state.clusters = cluster::ClusterState::default();
        }
    }

    fn end_scrub_replay(&mut self) {
        if let Some(replay) = self.session.as_mut().and_then(ActiveSession::as_replay_mut) {
            replay.end_scrub();
        }
    }

    fn seek_replay_by(&mut self, delta_s: f64) {
        let Some(replay) = self.session.as_mut().and_then(ActiveSession::as_replay_mut) else {
            return;
        };
        let target = replay.session.status().sim_time + delta_s;
        if replay.seek(target, false) {
            let landed = replay.session.status().sim_time;
            if let Some(state) = &mut self.state {
                state.clusters = cluster::ClusterState::default();
            }
            let sign = if delta_s >= 0.0 { "+" } else { "" };
            let stamp = format_seek_stamp(landed);
            self.show_toast(format!("Seek {sign}{}s ({stamp})", delta_s as i64));
        } else if !replay.session.is_indexed() {
            self.show_toast("Indexing timeline...");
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
        if self.window_overrides.size.is_some() {
            return;
        }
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

    fn clear_scope_selection(&mut self) {
        self.overrides.clear_all();
        if let Some(state) = &mut self.state {
            state.interaction.clear();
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
            Ok(mut live) => {
                live.enable_smoothing();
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
        let Some(ActiveSession::Live(mut live)) = self.session.take() else {
            return;
        };
        live.disconnect();
        log::info!("Disconnected live telemetry session");
        self.clear_scope_selection();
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
        self.session = Some(ActiveSession::Replay(Box::new(Replay::new(
            path, session, inspector,
        ))));
        self.clear_scope_selection();
    }

    fn close_replay(&mut self) {
        if !matches!(self.session, Some(ActiveSession::Replay(_))) {
            return;
        }
        let Some(ActiveSession::Replay(replay)) = self.session.take() else {
            return;
        };
        if let Some(inspector) = replay.inspector {
            self.detached_inspector = Some(inspector);
        }
        log::info!("Closed recording {}", replay.name);
        self.clear_scope_selection();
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

    fn handle_action(&mut self, action: config::Action) -> bool {
        match action {
            config::Action::ToggleMap => self.toggle_map(),
            config::Action::ToggleSettings => {
                if let Some(state) = &mut self.state {
                    state.gui.toggle_settings();
                }
            }
            config::Action::ToggleNotepad => {
                if let Some(state) = &mut self.state {
                    state.gui.toggle_notepad();
                }
            }
            config::Action::ToggleLabelEditor => {
                if let Some(state) = &mut self.state {
                    state.gui.toggle_label_editor();
                }
            }
            config::Action::TogglePause => {
                if let Some(replay) = self.session.as_mut().and_then(ActiveSession::as_replay_mut) {
                    replay.session.toggle_paused();
                }
            }
            config::Action::ToggleClustering => self.toggle_clustering(),
            config::Action::ToggleTrails => self.toggle_trails(),
            config::Action::CycleAlertBeacons => self.cycle_alert_beacons(),
            config::Action::SeekBack => self.seek_replay_by(-10.0),
            config::Action::SeekForward => self.seek_replay_by(10.0),
            config::Action::SeekBackLarge => self.seek_replay_by(-60.0),
            config::Action::SeekForwardLarge => self.seek_replay_by(60.0),
            _ => return false,
        }
        true
    }

    fn run(&mut self, command: gui::Command, event_loop: &ActiveEventLoop) {
        match command {
            gui::Command::SetConfig(config) => {
                self.apply_config(*config);
                self.unsaved_since.get_or_insert_with(Instant::now);
            }
            gui::Command::ConnectLive(server) => self.connect_live(&server),
            gui::Command::DisconnectLive => self.disconnect_live(),
            gui::Command::OpenRecordingDialog => dialogs::spawn_file_dialog(
                &self.file_dialog_open,
                &self.proxy,
                "Open ACMI Recording",
                "ACMI Recordings",
                &["acmi", "zip", "txt"],
                UserEvent::RecordingPicked,
            ),
            gui::Command::RestartReplay => self.restart_replay(),
            gui::Command::CloseReplay => self.close_replay(),
            gui::Command::OpenIniDialog => dialogs::spawn_file_dialog(
                &self.file_dialog_open,
                &self.proxy,
                "Load Falcon BMS Mission INI",
                "BMS Mission INI",
                &["ini"],
                UserEvent::IniPicked,
            ),
            gui::Command::ClearIni => {
                if let Some(ann) = self.annotations.take() {
                    log::info!("Cleared mission INI {}", ann.name);
                }
            }
            gui::Command::OpenMapFileDialog => dialogs::spawn_file_dialog(
                &self.file_dialog_open,
                &self.proxy,
                "Select Custom Map Image",
                "Map Images",
                &["png", "jpg", "jpeg", "ktx2"],
                UserEvent::MapPicked,
            ),
            gui::Command::SaveNotepadDialog => dialogs::spawn_save_dialog(
                &self.file_dialog_open,
                &self.proxy,
                "Save GCI Scratchpad",
                "scratchpad.txt",
                "Text Files",
                &["txt", "md"],
                UserEvent::NotepadSavePicked,
            ),
            gui::Command::LoadNotepadDialog => dialogs::spawn_file_dialog(
                &self.file_dialog_open,
                &self.proxy,
                "Load GCI Scratchpad",
                "Text Files",
                &["txt", "md"],
                UserEvent::NotepadLoadPicked,
            ),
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
                if let Some(state) = &mut self.state
                    && state.interaction.select_track(id)
                {
                    state.gui.open_track_info();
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
                let Some(state) = &mut self.state else { return };
                let scale_factor = state.scale_factor();
                let target_px_per_nm =
                    (self.config.clustering.kinematic_below_px_per_nm * 1.4).max(18.0);
                let target_scale = target_px_per_nm * scale_factor / tactical::NM_TO_METERS;
                state
                    .view
                    .fly_to(DVec2::new(pos[0] as f64, pos[1] as f64), target_scale.ln());
            }
            gui::Command::FocusAlert { pos, ids } => {
                let Some(state) = &mut self.state else { return };
                if state.interaction.select_ids(ids) {
                    state.gui.open_track_info();
                }
                let scale_factor = state.scale_factor();
                let min_scale = 10.0 * scale_factor / tactical::NM_TO_METERS;
                let target_log_zoom = state.view.camera().log_zoom().max(min_scale.ln());
                state
                    .view
                    .fly_to(DVec2::new(pos[0] as f64, pos[1] as f64), target_log_zoom);
            }
            gui::Command::CycleAlertBeacons => self.cycle_alert_beacons(),
            gui::Command::FitTheater => {
                if let Some(state) = &mut self.state {
                    state.view.fit_theater();
                }
            }
            gui::Command::ToggleMap => self.toggle_map(),
            gui::Command::DragWindow => {
                if let Some(state) = &self.state
                    && state.window.has_focus()
                    && let Err(err) = state.window.drag_window()
                {
                    log::warn!("Can't start window drag: {err}");
                }
            }
            gui::Command::Quit => event_loop.exit(),
        }
    }

    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        let Some(state) = &mut self.state else { return };

        let now = Instant::now();
        let dt = (now - state.last_frame).as_secs_f64().min(0.1);
        state.last_frame = now;
        state.view.update(dt);
        state.fps.tick(now);

        let scale_factor = state.scale_factor();
        let camera = *state.view.camera();
        let theater = theater::Theater::for_map(&self.config.map.current, &self.config.maps);
        let world = self.session.as_ref().map(ActiveSession::world);
        let data_recorder = world
            .map(|w| w.str(w.globals().data_recorder))
            .unwrap_or("");
        let mag_var_deg = tactical::effective_mag_var_deg(
            self.config.navigation.north,
            theater.magnetic_variation_deg,
            data_recorder,
        );

        let picture = match world {
            Some(world) => state.clusters.build(&cluster::ClusterContext {
                world,
                camera: &camera,
                layers: &self.config.layers,
                radar: &self.config.radar,
                cfg: &self.config.clustering,
                controller: &self.config.controller,
                overrides: &self.overrides,
                scale_factor,
            }),
            None => cluster::DisplayPicture::default(),
        };

        let raw_map_cursor = (!state.gui.wants_pointer())
            .then(|| state.view.cursor())
            .flatten();
        let map_cursor = state.interaction.update_hover(
            &state.window,
            interaction::HoverContext {
                mode: self.config.mouse.hover_follow,
                world,
                picture: &picture,
                camera: &camera,
                cursor: raw_map_cursor,
                scale_factor,
            },
        );
        let braa_ruler = state
            .interaction
            .active_braa_ruler(&camera, state.view.cursor());
        let bullseye_world = world
            .and_then(tactical::find_bullseye)
            .map(|be| DVec2::from(be.map(f64::from)));

        let bullseye_hud = scope_view::build_bullseye_hud(bullseye_world, &camera, scale_factor);
        let cursor_readout = scope_view::build_cursor_readout(
            map_cursor,
            braa_ruler,
            bullseye_world,
            mag_var_deg,
            &camera,
            scale_factor,
        );
        let summary_pills = scope_view::build_summary_pills(
            &picture,
            state.interaction.hovered,
            &state.interaction.selected,
            scale_factor,
        );

        let hostile_groups = match world {
            Some(world) if self.config.threats.enabled || self.config.threats.alerts_enabled => {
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
            match (world, state.interaction.hovered, map_cursor, braa_ruler) {
                (Some(world), Some(target), Some(cursor_px), None) => scope_view::build_hover_card(
                    target,
                    &scope_view::HoverCardContext {
                        world,
                        picture: &picture,
                        hostiles: &hostile_groups,
                        bullseye_world,
                        mag_var_deg,
                        camera: &camera,
                        scale_factor,
                        cursor_logical: [
                            (cursor_px.x / scale_factor) as f32,
                            (cursor_px.y / scale_factor) as f32,
                        ],
                        radar: &self.config.radar,
                        threats: &self.config.threats,
                        controller: &self.config.controller,
                        overrides: &self.overrides,
                    },
                ),
                _ => (None, None),
            };

        let viewport = camera.viewport();
        let is_onscreen = |world_pos: [f32; 2]| {
            let p = camera.world_to_screen(DVec2::new(world_pos[0] as f64, world_pos[1] as f64));
            p.x >= 0.0 && p.x <= viewport.x && p.y >= 0.0 && p.y <= viewport.y
        };
        let alert_summary = match world {
            Some(world) if self.config.threats.alerts_enabled && !hostile_groups.is_empty() => {
                threats::evaluate_gci_alerts(
                    &threats::GciAlertContext {
                        world,
                        hostiles: &hostile_groups,
                        bullseye_world,
                        mag_var_deg,
                        cfg: &self.config.threats,
                        controller: &self.config.controller,
                        overrides: &self.overrides,
                    },
                    is_onscreen,
                )
            }
            _ => threats::GciAlertSummary::default(),
        };
        let alert_beacons =
            scope_view::build_alert_beacons(&alert_summary.alerts, &camera, scale_factor);

        let time_s = state.started_at.elapsed().as_secs_f32();
        let mode_toast = active_mode_toast(&mut state.mode_toast);
        let selected = scope_view::build_selected_inspect(
            world,
            &state.interaction.selected,
            mag_var_deg,
            &self.config.radar,
            &self.config.controller,
            &self.overrides,
        );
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
            fps: state.fps.value(),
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
            gci_alerts: alert_summary.alerts,
            gci_alerts_total: alert_summary.total_count,
            alert_beacons,
            cursor_readout,
            bullseye_hud,
            pixels_per_meter: camera.scale() / scale_factor,
            time_s,
            mode_toast,
            borderless: self.window_overrides.borderless,
        };
        let (gui, commands) = state.gui.frame(&state.window, &status);
        state.last_picture = picture;

        let sim_moving = match &self.session {
            Some(ActiveSession::Replay(r)) => {
                r.session.status().playback == orng_world::Playback::Playing
            }
            Some(ActiveSession::Live(_)) => true,
            None => false,
        };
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
            labels: &self.config.labels,
            trails: self.config.trails,
            controller: &self.config.controller,
            mag_var_deg,
            scale_factor,
            time_s,
            sim_moving,
            hovered: state.interaction.hovered,
            selected_ids: &state.interaction.selected,
            overrides: &self.overrides,
            braa_ruler: braa_ruler.map(|(a, b)| (a.as_vec2().to_array(), b.as_vec2().to_array())),
            gui: Some(gui),
        };
        if let Err(err) = state.renderer.render_frame(&mut frame) {
            log::error!("Failed to render frame: {err}");
        }
        for command in commands {
            self.run(command, event_loop);
        }
    }
}

struct Running {
    renderer: render::Renderer,
    window: Arc<Window>,
    scale_override: Option<f64>,
    map: Option<etch_gpu::TextureHandle>,
    view: view::Controller,
    input: view::Input,
    gui: gui::Gui,
    started_at: Instant,
    last_frame: Instant,
    /// Windowed frame rate for display.
    fps: FpsCounter,
    /// Last size change; cleared when rasterization is requested.
    labels_resized: Option<Instant>,
    /// Persistent air-contact clustering state (hysteresis across frames).
    clusters: cluster::ClusterState,
    /// Last frame's clustered display picture, used to resolve click selection.
    last_picture: cluster::DisplayPicture,
    /// Pointer selection, hover, BRAA ruler, and right-click context state.
    interaction: ScopeInteraction,
    /// Brief fading HUD toast shown after toggling modes via hotkey.
    mode_toast: Option<(String, Instant)>,
}

impl Running {
    fn scale_factor(&self) -> f64 {
        self.scale_override
            .unwrap_or_else(|| self.window.scale_factor())
    }

    /// Applies the label style; marks `resized` when the size changed so glyphs re-rasterize.
    fn restyle_labels(&mut self, config: &config::Text, resized: bool) {
        let style = label_style(config, self.scale_factor());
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
        let mut attributes =
            WindowAttributes::default().with_title(concat!("OpenRadar NG v", env!("CARGO_PKG_VERSION")));
        if self.window_overrides.borderless {
            attributes = attributes.with_decorations(false);
        }
        if let Some(icon) = load_window_icon() {
            attributes = attributes.with_window_icon(Some(icon.clone()));
            #[cfg(target_os = "windows")]
            {
                use winit::platform::windows::WindowAttributesExtWindows;
                attributes = attributes.with_taskbar_icon(Some(icon));
            }
        }
        if let Some([width, height]) = self.window_overrides.size {
            attributes = attributes
                .with_inner_size(PhysicalSize::new(width, height))
                .with_maximized(false);
            if let Some(monitor) = event_loop.primary_monitor() {
                let origin = monitor.position();
                let msize = monitor.size();
                let x = origin.x + (msize.width.saturating_sub(width) / 2) as i32;
                let y = origin.y + (msize.height.saturating_sub(height) / 2) as i32;
                attributes = attributes.with_position(PhysicalPosition::new(x, y));
            }
        } else if let Some(remembered) = self.window_state {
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
        let window = Arc::new(event_loop.create_window(attributes).unwrap());
        let size = window.inner_size();
        let scale_factor = self
            .window_overrides
            .scale
            .unwrap_or_else(|| window.scale_factor());
        let font_path = self.assets.path(LABEL_FONT);
        let label_font = std::fs::read(&font_path)
            .unwrap_or_else(|err| panic!("Can't read {}: {err}", font_path.display()));
        let renderer = render::Renderer::new(
            Arc::clone(&window),
            [size.width, size.height],
            render::RendererConfig {
                clear_color: config.map.background.to_linear(),
                vsync: config.graphics.vsync,
                validation: self.vulkan_validation,
                label_font,
                label_style: label_style(&config.text, scale_factor),
            },
        );
        let theater = theater::Theater::for_map(&config.map.current, &config.maps);
        let view = view::Controller::new(
            DVec2::new(size.width as f64, size.height as f64),
            theater.rect(),
            config.camera,
        );
        let bindings = view::Bindings::new(&config.keys, &config.mouse);
        let input = view::Input::new(&window, bindings);
        let gui = gui::Gui::new(&window, self.window_overrides.scale);
        let now = Instant::now();
        let state = self.state.insert(Running {
            renderer,
            window,
            scale_override: self.window_overrides.scale,
            map: None,
            view,
            input,
            gui,
            started_at: now,
            last_frame: now,
            fps: FpsCounter::new(now),
            labels_resized: None,
            clusters: cluster::ClusterState::default(),
            last_picture: cluster::DisplayPicture::default(),
            interaction: ScopeInteraction::default(),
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
            UserEvent::NotepadSavePicked(Some(path)) => {
                if let Err(err) = std::fs::write(&path, &self.config.notepad.notes) {
                    let msg = format!("Could not save scratchpad to {}: {err}", path.display());
                    log::error!("{msg}");
                    if let Some(state) = &mut self.state {
                        state.gui.show_notice(msg);
                    }
                } else {
                    log::info!("Saved scratchpad to {}", path.display());
                }
            }
            UserEvent::NotepadSavePicked(None) => (),
            UserEvent::NotepadLoadPicked(Some(path)) => match std::fs::read_to_string(&path) {
                Ok(text) => {
                    let mut next = self.config.clone();
                    next.notepad.notes = text;
                    self.apply_config(next);
                    self.unsaved_since.get_or_insert_with(Instant::now);
                    log::info!("Loaded scratchpad from {}", path.display());
                }
                Err(err) => {
                    let msg = format!("Could not load scratchpad from {}: {err}", path.display());
                    log::error!("{msg}");
                    if let Some(state) = &mut self.state {
                        state.gui.show_notice(msg);
                    }
                }
            },
            UserEvent::NotepadLoadPicked(None) => (),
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
        if let Some(action) = action
            && self.handle_action(action)
        {
            return;
        }

        let Some(state) = &mut self.state else { return };
        state
            .interaction
            .handle_hover_event(&event, state.scale_factor());
        let left_is_pan = self
            .config
            .mouse
            .pan_buttons
            .contains(&config::MouseButton::Left);
        if state.interaction.handle_left_event(
            &event,
            ui_consumed,
            left_is_pan,
            self.config.camera.drag_threshold,
            &state.view,
            &state.last_picture,
        ) {
            state.gui.open_track_info();
        }
        if let Some(ctx_target) = state.interaction.handle_right_event(
            &event,
            &interaction::RightClickContext {
                ui_consumed,
                drag_threshold: self.config.camera.drag_threshold,
                scale_factor: state.scale_factor(),
                view: &state.view,
                world: self.session.as_ref().map(ActiveSession::world),
                picture: &state.last_picture,
                config: &self.config,
                overrides: &self.overrides,
            },
        ) {
            state.gui.open_contact_menu(ctx_target);
        }

        match event {
            WindowEvent::CloseRequested => {
                log::info!("Close button pressed; stopping");
                event_loop.exit();
            }
            WindowEvent::DroppedFile(path) => {
                if dialogs::is_ini_path(&path) {
                    self.load_ini(&path);
                } else if dialogs::is_acmi_path(&path) {
                    let speed = self
                        .session
                        .as_ref()
                        .and_then(ActiveSession::as_replay)
                        .map_or(1.0, |r| r.session.speed());
                    self.open_recording(&path, speed);
                } else if dialogs::is_map_image_path(&path) {
                    state.gui.set_picked_map_path(&path, &self.config.maps);
                }
            }
            WindowEvent::Resized(size) => {
                state.renderer.resize(size.width, size.height);
                self.track_window();
            }
            WindowEvent::Moved(_) => self.track_window(),
            WindowEvent::ScaleFactorChanged { .. } => {
                if state.scale_override.is_none() {
                    state.restyle_labels(&self.config.text, true);
                }
            }
            WindowEvent::RedrawRequested => self.redraw(event_loop),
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

fn active_mode_toast(toast: &mut Option<(String, Instant)>) -> Option<(String, f32)> {
    const TOAST_HOLD_S: f32 = 1.1;
    const TOAST_FADE_S: f32 = 0.6;
    let active = toast.as_ref().and_then(|(text, since)| {
        let age = since.elapsed().as_secs_f32();
        if age >= TOAST_HOLD_S + TOAST_FADE_S {
            return None;
        }
        let alpha = if age <= TOAST_HOLD_S {
            1.0
        } else {
            1.0 - (age - TOAST_HOLD_S) / TOAST_FADE_S
        };
        Some((text.clone(), alpha))
    });
    if active.is_none() {
        *toast = None;
    }
    active
}

fn format_seek_stamp(seconds: f64) -> String {
    let secs = seconds.max(0.0).floor() as u64;
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn load_window_icon() -> Option<winit::window::Icon> {
    const ICON_PNG: &[u8] = include_bytes!("../resources/icons/OpenRadarIcon.png");
    let img = image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    let (w, h) = img.dimensions();
    winit::window::Icon::from_rgba(img.into_raw(), w, h).ok()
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
                Ok(mut live) => {
                    live.enable_smoothing();
                    Some(ActiveSession::Live(Box::new(live)))
                }
                Err(err) => {
                    eprintln!("orng: can't start telemetry client: {err}");
                    return ExitCode::from(2);
                }
            }
        }
        (None, None) if config.server.autoconnect => {
            match LiveSession::connect(live_config_from_server(&config.server)) {
                Ok(mut live) => {
                    live.enable_smoothing();
                    Some(ActiveSession::Live(Box::new(live)))
                }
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
        window_overrides: WindowOverrides {
            size: cli.size,
            borderless: cli.borderless,
            scale: cli.scale,
        },
        proxy,
        file_dialog_open: Arc::new(AtomicBool::new(false)),
        session,
        overrides: tactical::ContactOverrides::default(),
        annotations,
        detached_inspector: None,
        vulkan_validation: cli.vulkan_validation(),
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
        assert!(Cli::try_parse_from(["orng", "--connect", "localhost", "--replay"]).is_err());
    }

    #[test]
    fn vulkan_validation_flags_and_aliases_are_tristate() {
        assert_eq!(
            Cli::try_parse_from(["orng"]).unwrap().vulkan_validation(),
            etch_gpu::Validation::Auto
        );
        for flag in ["--vk-validation", "--vk-val"] {
            assert_eq!(
                Cli::try_parse_from(["orng", flag])
                    .unwrap()
                    .vulkan_validation(),
                etch_gpu::Validation::Enabled
            );
        }
        for flag in ["--no-vk-validation", "--no-vk-val"] {
            assert_eq!(
                Cli::try_parse_from(["orng", flag])
                    .unwrap()
                    .vulkan_validation(),
                etch_gpu::Validation::Disabled
            );
        }
        assert!(Cli::try_parse_from(["orng", "--vk-validation", "--no-vk-validation"]).is_err());
        assert!(Cli::try_parse_from(["orng", "--vk-val", "--no-vk-validation"]).is_err());
        assert!(Cli::try_parse_from(["orng", "--vk-validation", "--no-vk-val"]).is_err());
        assert!(Cli::try_parse_from(["orng", "--vk-val", "--no-vk-val"]).is_err());
    }

    #[test]
    fn app_window_icon_decodes_cleanly() {
        assert!(load_window_icon().is_some());
    }

    #[test]
    fn window_override_flags_parse_and_validate() {
        let cli = Cli::try_parse_from([
            "orng",
            "--size",
            "1920x1080",
            "--borderless",
            "--scale",
            "1.25",
        ])
        .unwrap();
        assert_eq!(cli.size, Some([1920, 1080]));
        assert!(cli.borderless);
        assert_eq!(cli.scale, Some(1.25));

        let upper = Cli::try_parse_from(["orng", "--size", "1280X720"]).unwrap();
        assert_eq!(upper.size, Some([1280, 720]));
        assert!(!upper.borderless);
        assert_eq!(upper.scale, None);

        for bad_size in ["1920", "0x1080", "1920x0", "1920x1080x60", "axb", "20000x1080"] {
            assert!(
                Cli::try_parse_from(["orng", "--size", bad_size]).is_err(),
                "expected --size {bad_size} to fail"
            );
        }
        for bad_scale in ["0", "-1", "0.1", "5.0", "NaN", "inf", "abc"] {
            assert!(
                Cli::try_parse_from(["orng", "--scale", bad_scale]).is_err(),
                "expected --scale {bad_scale} to fail"
            );
        }
    }

    #[test]
    fn fps_counter_is_unbiased_under_frame_jitter() {
        let start = Instant::now();
        let mut counter = FpsCounter::new(start);
        let mut t = start;
        // Alternate 3.0 ms and 5.3333... ms intervals: true average is 4.1667 ms = 240.0 fps.
        let mut fps = 0.0;
        for i in 0..240 {
            let step_us = if i % 2 == 0 { 3_000 } else { 5_333 };
            t += Duration::from_micros(step_us);
            fps = counter.tick(t);
        }
        assert!(
            (fps - 240.0).abs() < 1.0,
            "expected ~240 fps under alternating jitter, got {fps:.2}"
        );
    }
}
