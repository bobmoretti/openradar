//! The interface drawn over the map: menu bar, status/playback bar, HUD, and floating windows.

mod alerts;
mod coalition;
mod contact_menu;
mod custom_map;
mod hud;
mod label_completion;
mod notepad;
mod playback;
mod server;
mod settings;
mod track_info;
mod track_labels;

pub(crate) use etch_egui::menu;

use std::collections::BTreeMap;
use std::path::Path;

pub use contact_menu::ContextTarget;
use orng_world::{LiveStatus, ObjectId, TimelineEvent};
use winit::event::{ElementState, WindowEvent};
use winit::window::Window;

use crate::cluster::AffiliationCounts;
use crate::config::{
    AlertBeacons, BullseyeLabelMode, BullseyePointer, Color, ColorMode, Config, Controller,
    HoverFollow, IconSet, MapInfo, Server, TrailScope, TrailStyle,
};
use crate::render::GuiFrame;
use crate::tactical::{self, Affiliation, TrackSnapshot};
use crate::theater;
use crate::threats::{GciAlert, ThreatCallout, ThreatTier};

/// User request for the application to execute.
pub enum Command {
    /// Apply and save this validated configuration.
    SetConfig(Box<Config>),
    ConnectLive(Server),
    DisconnectLive,
    OpenRecordingDialog,
    RestartReplay,
    CloseReplay,
    OpenIniDialog,
    ClearIni,
    OpenMapFileDialog,
    SaveNotepadDialog,
    LoadNotepadDialog,
    TogglePause,
    SetPlaybackSpeed(f64),
    /// Jump replay playback to `time` (seconds). When `preview` is true (active scrubber drag),
    /// playback pauses temporarily until [`Command::EndScrubReplay`].
    SeekReplay {
        time: f64,
        preview: bool,
    },
    EndScrubReplay,
    SelectTrack(Option<ObjectId>),
    SetContactCallsign {
        id: ObjectId,
        callsign: Option<String>,
    },
    SetContactColor {
        id: ObjectId,
        color: Option<Color>,
    },
    SetContactAffiliation {
        id: ObjectId,
        affiliation: Option<Affiliation>,
    },
    ClearContactOverrides(ObjectId),
    ZoomToPoint([f32; 2]),
    FocusAlert {
        pos: [f32; 2],
        ids: Vec<ObjectId>,
    },
    CycleAlertBeacons,
    FitTheater,
    ToggleMap,
    DragWindow,
    Quit,
}

/// One member row shown in a cluster hover tooltip or Group Track Information window.
pub struct GroupMemberRow {
    pub id: ObjectId,
    pub label: String,
    pub telemetry: String,
    pub color: Color,
}

/// Summary of a selected cluster for the Track Information panel.
pub struct GroupSnapshot {
    pub title: String,
    pub center_world: [f32; 2],
    pub bullseye: Option<(f64, f64)>,
    pub is_furball: bool,
    pub members: Vec<GroupMemberRow>,
}

/// Active selection displayed in the Track Information window.
pub enum SelectedInspect {
    Track(Box<TrackSnapshot>),
    Group(GroupSnapshot),
}

/// Theater-wide summary badge or mixed-affiliation Furball Pill drawn on the scope.
pub struct SummaryPill {
    pub screen_logical: [f32; 2],
    pub counts: AffiliationCounts,
    pub is_furball: bool,
    pub is_mixed: bool,
    pub primary_color: Color,
    pub hovered: bool,
    pub selected: bool,
}

/// Unified hover tooltip showing cluster members and/or ranked threat callouts.
pub struct HoverCard {
    pub cursor_logical: [f32; 2],
    pub title: String,
    pub subtitle: Option<String>,
    pub members: Vec<GroupMemberRow>,
    pub overflow: usize,
    pub threats: Vec<ThreatCallout>,
}

/// One ranked threat group linked visually on the scope while hovering a contact.
pub struct ThreatLinkTarget {
    pub rank: usize,
    pub tier: ThreatTier,
    pub locked: bool,
    pub screen_logical: [f32; 2],
}

/// On-scope leader lines and numbered rank badges connecting a hovered contact to its threats.
pub struct ThreatLinks {
    pub origin_logical: [f32; 2],
    pub targets: Vec<ThreatLinkTarget>,
}

/// Flashing/pulsating priority warning beacon drawn around an alerted friendly onscreen,
/// or along the viewport boundary pointing toward an offscreen friendly under threat.
pub struct AlertBeacon {
    pub screen_logical: [f32; 2],
    pub world_pos: [f32; 2],
    pub ids: Vec<ObjectId>,
    pub offscreen: bool,
    pub tier: ThreatTier,
    pub locked: bool,
    pub score: u8,
    pub label: String,
}

/// Cursor polar readouts shown near the pointer while hovering the map.
pub struct CursorReadout {
    pub cursor_logical: [f32; 2],
    /// `(bearing_deg, distance_nm)` from bullseye.
    pub bullseye: Option<(f64, f64)>,
    /// `(bearing_deg, distance_nm)` from active BRAA ruler drag origin.
    pub braa: Option<(f64, f64)>,
}

/// Time and entity count from the active world (replay or live telemetry).
pub struct WorldTime<'a> {
    pub reference_time: &'a str,
    pub sim_time: f64,
    pub entity_count: usize,
}

/// Replay-specific status shown in the bottom bar and timeline scrubber.
pub struct ReplayStatus<'a> {
    pub name: &'a str,
    pub status: orng_world::Status,
    pub events: &'a [TimelineEvent],
}

/// Bullseye screen geometry for directional cursor / edge pointers.
pub struct BullseyeHud {
    pub screen_logical: [f32; 2],
    pub dist_from_center_nm: f64,
}

/// Application state displayed in the current frame.
pub struct Status<'a> {
    pub config: &'a Config,
    pub config_path: Option<&'a Path>,
    /// Asset paths of available maps.
    pub available_maps: &'a [String],
    pub fps: f64,
    pub can_open_file: bool,
    pub world_time: Option<WorldTime<'a>>,
    pub replay: Option<ReplayStatus<'a>>,
    pub live: Option<&'a LiveStatus>,
    /// Non-empty coalitions present in the active world `(name, entity_count)`.
    pub active_coalitions: Vec<(String, usize)>,
    pub has_annotations: bool,
    pub selected: Option<SelectedInspect>,
    pub summary_pills: Vec<SummaryPill>,
    pub hover_card: Option<HoverCard>,
    pub threat_links: Option<ThreatLinks>,
    pub gci_alerts: Vec<GciAlert>,
    pub gci_alerts_total: usize,
    pub alert_beacons: Vec<AlertBeacon>,
    pub cursor_readout: Option<CursorReadout>,
    pub bullseye_hud: Option<BullseyeHud>,
    /// Logical pixels per world meter, for the scale bar.
    pub pixels_per_meter: f64,
    /// Elapsed wall-clock seconds for subtle HUD animations (e.g. alert pulse rings).
    pub time_s: f32,
    /// Brief fading HUD status pill shown after toggling a mode via hotkey `(text, opacity 0..1)`.
    pub mode_toast: Option<(String, f32)>,
    /// True when OS window decorations are hidden (`--borderless`).
    pub borderless: bool,
}

pub struct Gui {
    ctx: egui::Context,
    winit: egui_winit::State,
    scale_override: Option<f64>,
    settings: settings::Settings,
    track_info: track_info::TrackInfo,
    track_labels: track_labels::TrackLabelsWindow,
    server: server::ServerWindow,
    custom_map: custom_map::CustomMapDialog,
    notepad: notepad::NotepadWindow,
    coalition: coalition::CoalitionWindow,
    contact_menu: contact_menu::ContactMenu,
    alerts: alerts::Alerts,
    /// Dismissible notice (e.g. failed recording load) shown below the menu bar.
    notice: Option<String>,
}

impl Gui {
    pub fn new(window: &Window, scale_override: Option<f64>) -> Self {
        let ctx = egui::Context::default();
        // The config has its own file; egui's zoom shortcuts would fight the map's zoom keys.
        ctx.options_mut(|options| {
            options.zoom_with_keyboard = false;
            if let Some(scale) = scale_override {
                options.zoom_factor = (scale / window.scale_factor()) as f32;
            }
        });
        let winit = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            window,
            Some(window.scale_factor() as f32),
            window.theme(),
            None,
        );
        Self {
            ctx,
            winit,
            scale_override,
            settings: settings::Settings::default(),
            track_info: track_info::TrackInfo::default(),
            track_labels: track_labels::TrackLabelsWindow::default(),
            server: server::ServerWindow::default(),
            custom_map: custom_map::CustomMapDialog::default(),
            notepad: notepad::NotepadWindow::default(),
            coalition: coalition::CoalitionWindow::default(),
            contact_menu: contact_menu::ContactMenu::default(),
            alerts: alerts::Alerts::default(),
            notice: None,
        }
    }

    /// Passes an event to the interface. Returns true if the interface consumes it.
    pub fn window_event(&mut self, window: &Window, event: &WindowEvent) -> bool {
        let consumed = self.winit.on_window_event(window, event).consumed;
        if let WindowEvent::ScaleFactorChanged { scale_factor, .. } = event
            && let Some(scale) = self.scale_override
        {
            self.ctx.set_zoom_factor((scale / *scale_factor) as f32);
        }
        // Forward releases to the map to clear held inputs, even when the UI consumes the event.
        let starts_something = match event {
            WindowEvent::MouseInput { state, .. } => *state == ElementState::Pressed,
            WindowEvent::KeyboardInput { event, .. } => event.state == ElementState::Pressed,
            WindowEvent::MouseWheel { .. } | WindowEvent::PinchGesture { .. } => true,
            _ => false,
        };
        let menu_captures_key = matches!(
            event,
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed
        ) && (menu::is_open(&self.ctx) || self.contact_menu.is_open());
        (consumed && starts_something) || menu_captures_key
    }

    pub fn wants_pointer(&self) -> bool {
        self.ctx.is_pointer_over_egui() || self.ctx.egui_wants_pointer_input()
    }

    pub fn open_track_info(&mut self) {
        self.track_info.open = true;
    }

    pub fn open_contact_menu(&mut self, target: ContextTarget) {
        self.contact_menu.open_context(target);
    }

    pub fn toggle_settings(&mut self) {
        self.settings.open = !self.settings.open;
    }

    pub fn toggle_notepad(&mut self) {
        self.notepad.open = !self.notepad.open;
    }

    pub fn toggle_label_editor(&mut self) {
        self.track_labels.open = !self.track_labels.open;
    }

    /// Opens the Custom Map dialog pre-populated with a picked or drag-and-dropped image file.
    pub fn set_picked_map_path(&mut self, path: &Path, overrides: &BTreeMap<String, MapInfo>) {
        self.custom_map.set_picked_path(path, overrides);
    }

    /// Displays an error from saving or validating settings.
    pub fn show_problem(&mut self, problem: String) {
        self.settings.problem = Some(problem);
        self.settings.open = true;
    }

    /// Displays a non-blocking error banner (e.g. when a recording can't be opened).
    pub fn show_notice(&mut self, message: String) {
        self.notice = Some(message);
    }

    /// Lays out the interface for this frame.
    pub fn frame(&mut self, window: &Window, status: &Status) -> (GuiFrame, Vec<Command>) {
        let mut commands = Vec::new();
        let input = self.winit.take_egui_input(window);
        let settings = &mut self.settings;
        let track_info = &mut self.track_info;
        let track_labels = &mut self.track_labels;
        let server = &mut self.server;
        let custom_map = &mut self.custom_map;
        let notepad = &mut self.notepad;
        let coalition = &mut self.coalition;
        let contact_menu = &mut self.contact_menu;
        let alerts = &mut self.alerts;
        let notice = &mut self.notice;
        let output = self.ctx.run_ui(input, |ui| {
            menu_bar(
                ui,
                status,
                settings,
                track_info,
                track_labels,
                server,
                custom_map,
                notepad,
                coalition,
                &mut commands,
            );
            notice_bar(ui, notice);
            playback::show(ui, status, server, &mut commands);
            hud::show(ui, status, &mut commands);
            alerts.show(ui, status, &mut commands);
            track_info.show(ui, status, contact_menu, &mut commands);
            track_labels.show(ui, status, &mut commands);
            server.show(ui, status, &mut commands);
            custom_map.show(ui, status, &mut commands);
            notepad.show(ui, status, &mut commands);
            coalition.show(ui, status, &mut commands);
            contact_menu.show(ui, &mut commands);
            settings.show(ui, status, &mut commands);
            handle_global_menu_shortcuts(ui.ctx(), status, &mut commands);
        });
        self.winit
            .handle_platform_output(window, output.platform_output);
        let frame = GuiFrame {
            primitives: self.ctx.tessellate(output.shapes, output.pixels_per_point),
            textures: output.textures_delta,
            pixels_per_point: output.pixels_per_point,
        };
        (frame, commands)
    }
}

fn notice_bar(ui: &mut egui::Ui, notice: &mut Option<String>) {
    let Some(message) = notice.clone() else {
        return;
    };
    egui::Panel::top("notice bar").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.colored_label(ui.visuals().error_fg_color, message);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Dismiss").clicked() {
                    *notice = None;
                }
            });
        });
    });
}

fn first_shortcut(chords: &[crate::config::KeyChord]) -> String {
    chords.first().map(ToString::to_string).unwrap_or_default()
}

const CMD_MOD_LABEL: &str = if cfg!(target_os = "macos") {
    "Cmd"
} else {
    "Ctrl"
};

fn handle_global_menu_shortcuts(ctx: &egui::Context, status: &Status, commands: &mut Vec<Command>) {
    if ctx.text_edit_focused() || menu::is_open(ctx) {
        return;
    }
    let open_rec = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::O);
    let open_ini = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::I);
    let quit = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Q);

    if status.can_open_file && ctx.input_mut(|i| i.consume_shortcut(&open_rec)) {
        commands.push(Command::OpenRecordingDialog);
    } else if status.can_open_file && ctx.input_mut(|i| i.consume_shortcut(&open_ini)) {
        commands.push(Command::OpenIniDialog);
    } else if ctx.input_mut(|i| i.consume_shortcut(&quit)) {
        commands.push(Command::Quit);
    }
}

#[allow(clippy::too_many_arguments)]
fn menu_bar(
    ui: &mut egui::Ui,
    status: &Status,
    settings: &mut settings::Settings,
    track_info: &mut track_info::TrackInfo,
    track_labels: &mut track_labels::TrackLabelsWindow,
    server: &mut server::ServerWindow,
    custom_map: &mut custom_map::CustomMapDialog,
    notepad: &mut notepad::NotepadWindow,
    coalition: &mut coalition::CoalitionWindow,
    commands: &mut Vec<Command>,
) {
    egui::Panel::top("menu bar").show(ui, |ui| {
        menu::bar(ui, |ui| {
            menu::bar_menu(ui, "&File", |ui| {
                file_menu(ui, status, server, custom_map, commands);
            });
            menu::bar_menu(ui, "&View", |ui| {
                view_menu(
                    ui,
                    status,
                    settings,
                    track_info,
                    track_labels,
                    server,
                    notepad,
                    coalition,
                    commands,
                );
            });
            menu::bar_menu(ui, "&Map", |ui| {
                map_menu(ui, status, custom_map, commands);
            });
            menu::bar_menu(ui, "&Layers", |ui| {
                layers_menu(ui, status, track_labels, commands);
            });
            menu::bar_menu(ui, "&Controller", |ui| {
                controller_menu(ui, status, coalition, commands);
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.weak(concat!("v", env!("CARGO_PKG_VERSION")));
                ui.separator();
                ui.label(
                    egui::RichText::new(format!("{:>3.0} fps", status.fps))
                        .monospace()
                        .weak(),
                );
                ui.separator();
                let (side_text, side_color) = controller_badge(&status.config.controller);
                ui.label(
                    egui::RichText::new(side_text)
                        .monospace()
                        .strong()
                        .color(side_color),
                )
                .on_hover_text("Controlled GCI side (change in Controller menu)");
                if status.borderless {
                    let available = ui.available_size();
                    if available.x > 0.0 && available.y > 0.0 {
                        let drag =
                            ui.allocate_response(available, egui::Sense::click_and_drag());
                        if drag.drag_started_by(egui::PointerButton::Primary) {
                            commands.push(Command::DragWindow);
                        }
                    }
                }
            });
        });
    });
}

fn file_menu(
    ui: &mut egui::Ui,
    status: &Status,
    server: &mut server::ServerWindow,
    custom_map: &mut custom_map::CustomMapDialog,
    commands: &mut Vec<Command>,
) {
    if menu::item(ui, "&Connect to Telemetry Server...").clicked() {
        server.open = true;
        ui.close();
    }
    if menu::item_enabled(ui, status.live.is_some(), "&Disconnect Server").clicked() {
        commands.push(Command::DisconnectLive);
        ui.close();
    }
    ui.separator();
    if menu::item_enabled_shortcut(
        ui,
        status.can_open_file,
        "&Open Recording...",
        &format!("{CMD_MOD_LABEL}+O"),
    )
    .clicked()
    {
        commands.push(Command::OpenRecordingDialog);
        ui.close();
    }
    let has_replay = status.replay.is_some();
    if menu::item_enabled(ui, has_replay, "&Restart Recording").clicked() {
        commands.push(Command::RestartReplay);
        ui.close();
    }
    if menu::item_enabled(ui, has_replay, "C&lose Recording").clicked() {
        commands.push(Command::CloseReplay);
        ui.close();
    }
    ui.separator();
    if menu::item_enabled_shortcut(
        ui,
        status.can_open_file,
        "Load Mission &INI...",
        &format!("{CMD_MOD_LABEL}+I"),
    )
    .clicked()
    {
        commands.push(Command::OpenIniDialog);
        ui.close();
    }
    if menu::item_enabled(ui, status.has_annotations, "Clear &Mission INI").clicked() {
        commands.push(Command::ClearIni);
        ui.close();
    }
    ui.separator();
    if menu::item(ui, "Load Custom Ma&p...").clicked() {
        custom_map.open_new();
        ui.close();
    }
    ui.separator();
    if menu::item_shortcut(ui, "&Quit", &format!("{CMD_MOD_LABEL}+Q")).clicked() {
        commands.push(Command::Quit);
        ui.close();
    }
}

#[allow(clippy::too_many_arguments)]
fn view_menu(
    ui: &mut egui::Ui,
    status: &Status,
    settings: &mut settings::Settings,
    track_info: &mut track_info::TrackInfo,
    track_labels: &mut track_labels::TrackLabelsWindow,
    server: &mut server::ServerWindow,
    notepad: &mut notepad::NotepadWindow,
    coalition: &mut coalition::CoalitionWindow,
    commands: &mut Vec<Command>,
) {
    let keys = &status.config.keys;
    if menu::item_shortcut_indented(ui, "&Fit theater", &first_shortcut(&keys.fit_theater))
        .clicked()
    {
        commands.push(Command::FitTheater);
        ui.close();
    }
    if menu::item_shortcut_indented(ui, "Toggle &map", &first_shortcut(&keys.toggle_map)).clicked()
    {
        commands.push(Command::ToggleMap);
        ui.close();
    }
    ui.separator();
    if menu::toggle_item(ui, server.open, "&Telemetry Server", "").clicked() {
        server.open = !server.open;
        ui.close();
    }
    if menu::toggle_item(ui, track_info.open, "Track &Information", "").clicked() {
        track_info.open = !track_info.open;
        ui.close();
    }
    if menu::toggle_item(
        ui,
        track_labels.open,
        "&Label Editor",
        &first_shortcut(&keys.toggle_label_editor),
    )
    .clicked()
    {
        track_labels.open = !track_labels.open;
        ui.close();
    }
    if menu::toggle_item(
        ui,
        notepad.open,
        "&GCI Scratchpad",
        &first_shortcut(&keys.toggle_notepad),
    )
    .clicked()
    {
        notepad.open = !notepad.open;
        ui.close();
    }
    if menu::toggle_item(ui, coalition.open, "&Coalition Relations", "").clicked() {
        coalition.open = !coalition.open;
        ui.close();
    }
    if menu::toggle_item(
        ui,
        settings.open,
        "&Settings",
        &first_shortcut(&keys.toggle_settings),
    )
    .clicked()
    {
        settings.open = !settings.open;
        ui.close();
    }
}

fn map_menu(
    ui: &mut egui::Ui,
    status: &Status,
    custom_map: &mut custom_map::CustomMapDialog,
    commands: &mut Vec<Command>,
) {
    let keys = &status.config.keys;
    if menu::item_indented(ui, true, "&Load Custom Map...").clicked() {
        custom_map.open_new();
        ui.close();
    }
    if menu::item_indented(ui, true, "&Edit Current Map Settings...").clicked() {
        custom_map.open_for_path(&status.config.map.current, &status.config.maps);
        ui.close();
    }
    let current_is_custom = !status
        .available_maps
        .iter()
        .any(|m| m == &status.config.map.current)
        && status.config.maps.contains_key(&status.config.map.current);
    if current_is_custom && menu::item_indented(ui, true, "&Remove Current Custom Map").clicked() {
        let mut next = status.config.clone();
        next.maps.remove(&status.config.map.current);
        if let Some(fallback) = status.available_maps.first() {
            next.map.current = fallback.clone();
        }
        commands.push(Command::SetConfig(Box::new(next)));
        commands.push(Command::FitTheater);
        ui.close();
    }
    ui.separator();
    if menu::item_shortcut_indented(ui, "&Toggle Map", &first_shortcut(&keys.toggle_map)).clicked()
    {
        commands.push(Command::ToggleMap);
        ui.close();
    }
    if menu::item_shortcut_indented(ui, "&Fit Theater", &first_shortcut(&keys.fit_theater))
        .clicked()
    {
        commands.push(Command::FitTheater);
        ui.close();
    }
    ui.separator();

    let maps = theater::catalog(
        status.available_maps,
        &status.config.map.current,
        &status.config.maps,
    );
    egui::ScrollArea::vertical()
        .max_height(420.0)
        .show(ui, |ui| {
            for entry in &maps {
                let selected = entry.path == status.config.map.current;
                let is_builtin = status.available_maps.iter().any(|m| m == &entry.path);
                let label = if is_builtin {
                    entry.name.clone()
                } else {
                    format!("{} ({:.0} km)", entry.name, entry.size_km)
                };
                if menu::radio_row(ui, selected, &label).clicked() && !selected {
                    let mut next = status.config.clone();
                    next.map.current = entry.path.clone();
                    commands.push(Command::SetConfig(Box::new(next)));
                    ui.close();
                }
            }
        });
}

fn layers_menu(
    ui: &mut egui::Ui,
    status: &Status,
    track_labels: &mut track_labels::TrackLabelsWindow,
    commands: &mut Vec<Command>,
) {
    let keys = &status.config.keys;
    let mut layers = status.config.layers;
    let mut radar = status.config.radar;
    let mut trails = status.config.trails;
    let mut threats = status.config.threats;
    let mut mouse = status.config.mouse.clone();
    let mut changed = false;

    changed |= menu::checkbox(ui, &mut layers.fixed_wing, "&Fixed Wing").changed();
    changed |= menu::checkbox(ui, &mut layers.rotary_wing, "&Rotary Wing").changed();
    changed |= menu::checkbox(ui, &mut layers.missiles, "&Missiles").changed();
    changed |= menu::checkbox(ui, &mut layers.ground, "&Ground").changed();
    changed |= menu::checkbox(ui, &mut layers.sea, "&Sea").changed();
    menu::submenu_indented(ui, "C&olor Mode", |ui| {
        for (mode, label) in [
            (ColorMode::Affiliation, "&Affiliation (MIL-STD-2525)"),
            (ColorMode::Tacview, "&Tacview Team Colors"),
        ] {
            if menu::radio(ui, &mut radar.color_mode, mode, label).changed() {
                changed = true;
            }
        }
    });
    menu::submenu_indented(ui, "&Icon Set", |ui| {
        for set in IconSet::ALL {
            if menu::radio(ui, &mut radar.icon_set, set, set.label()).changed() {
                changed = true;
            }
        }
    });
    ui.separator();
    changed |= menu::checkbox(ui, &mut layers.bullseye, "&Bullseye").changed();
    changed |= menu::checkbox(ui, &mut layers.bullseye_spokes, "Bullseye S&pokes").changed();
    changed |=
        menu::checkbox(ui, &mut radar.bullseye_dynamic_grid, "&Dynamic Bullseye Grid").changed();
    menu::submenu_indented(ui, "Bullseye Poi&nter", |ui| {
        for (mode, label) in [
            (BullseyePointer::Both, "&Cursor + Offscreen Edge"),
            (BullseyePointer::Cursor, "Cursor &Only"),
            (BullseyePointer::Edge, "Offscreen &Edge Only"),
            (BullseyePointer::Off, "O&ff"),
        ] {
            if menu::radio(ui, &mut radar.bullseye_pointer, mode, label).changed() {
                changed = true;
            }
        }
    });
    menu::submenu_indented(ui, "B&ullseye Labels", |ui| {
        for (mode, label) in [
            (BullseyeLabelMode::Sticky, "&Sticky Radial"),
            (BullseyeLabelMode::Dynamic, "&Dynamic Best Fit"),
            (BullseyeLabelMode::North, "Magnetic &North Only"),
        ] {
            if menu::radio(ui, &mut radar.bullseye_labels, mode, label).changed() {
                changed = true;
            }
        }
    });
    ui.separator();
    changed |= menu::checkbox(ui, &mut layers.velocity_vectors, "&Velocity Vectors").changed();
    changed |= menu::checkbox_shortcut(
        ui,
        &mut layers.trails,
        "&Track Trails",
        &first_shortcut(&keys.toggle_trails),
    )
    .changed();
    menu::submenu_indented(ui, "Trail St&yle", |ui| {
        for style in [TrailStyle::Line, TrailStyle::Dots] {
            if menu::radio(ui, &mut trails.style, style, style.label()).changed() {
                changed = true;
            }
        }
    });
    menu::submenu_indented(ui, "Trail Scope", |ui| {
        for scope in [
            TrailScope::AllAirAndMissiles,
            TrailScope::AllAir,
            TrailScope::SelectedOnly,
        ] {
            if menu::radio(ui, &mut trails.scope, scope, scope.label()).changed() {
                changed = true;
            }
        }
    });
    changed |= menu::checkbox(ui, &mut layers.lock_lines, "Loc&k Lines").changed();
    changed |= menu::checkbox(ui, &mut layers.surface_labels, "Ground / Sea Labels").changed();
    if menu::item_shortcut_indented(
        ui,
        "&Label Editor...",
        &first_shortcut(&keys.toggle_label_editor),
    )
    .clicked()
    {
        track_labels.open = true;
        ui.close();
    }
    changed |= menu::checkbox(ui, &mut layers.annotations, "Mission INI &Annotations").changed();
    changed |= menu::checkbox_shortcut(
        ui,
        &mut layers.clustering,
        "&Cluster Air Contacts",
        &first_shortcut(&keys.toggle_clustering),
    )
    .changed();
    ui.separator();
    changed |= menu::checkbox(ui, &mut threats.enabled, "&Hover Threat Callouts").changed();
    menu::submenu_indented(ui, "Hover Follo&w", |ui| {
        for mode in HoverFollow::ALL {
            if menu::radio(ui, &mut mouse.hover_follow, mode, mode.label()).changed() {
                changed = true;
            }
        }
    });
    changed |=
        menu::checkbox(ui, &mut threats.show_map_links, "Threat Map Links && Badges").changed();
    changed |= menu::checkbox(ui, &mut threats.show_bullseye, "Threat Bullseye Column").changed();
    changed |= menu::checkbox(ui, &mut threats.alerts_enabled, "GCI Threat Al&erts").changed();
    let beacon_menu_label = match keys.cycle_alert_beacons.first() {
        Some(chord) => format!("Alert Beacons ({chord})"),
        None => "Alert Beacons".into(),
    };
    menu::submenu_indented(ui, &beacon_menu_label, |ui| {
        for mode in [AlertBeacons::Off, AlertBeacons::Edge, AlertBeacons::All] {
            if menu::radio(ui, &mut threats.alert_beacons, mode, mode.label()).changed() {
                changed = true;
            }
        }
    });
    ui.separator();
    changed |= menu::checkbox(ui, &mut layers.other, "Other (Chaff / Scenery)").changed();

    if !changed {
        return;
    }
    let mut next = status.config.clone();
    next.layers = layers;
    next.radar = radar;
    next.trails = trails;
    next.threats = threats;
    next.mouse = mouse;
    commands.push(Command::SetConfig(Box::new(next)));
}

fn controller_menu(
    ui: &mut egui::Ui,
    status: &Status,
    coalition: &mut coalition::CoalitionWindow,
    commands: &mut Vec<Command>,
) {
    let mut ctrl = status.config.controller.clone();
    let mut changed = false;
    let ctrl_norm = tactical::normalize_coalition(&ctrl.coalition);

    if menu::radio_row(ui, ctrl_norm == "blufor" || ctrl_norm.is_empty(), "&Blufor (Auto)").clicked()
    {
        ctrl.coalition = "blufor".into();
        changed = true;
        ui.close();
    }
    if menu::radio_row(ui, ctrl_norm == "redfor", "&Redfor (Auto)").clicked() {
        ctrl.coalition = "redfor".into();
        changed = true;
        ui.close();
    }

    if !status.active_coalitions.is_empty() {
        ui.separator();
        for (name, count) in &status.active_coalitions {
            let norm = tactical::normalize_coalition(name);
            let label = format!("{name} ({count})");
            if menu::radio_row(ui, ctrl_norm == norm, &label).clicked() {
                ctrl.coalition = name.clone();
                // Ensure the newly controlled coalition isn't stuck in hostiles or neutrals.
                ctrl.hostiles
                    .retain(|h| tactical::normalize_coalition(h) != norm);
                ctrl.neutrals
                    .retain(|n| tactical::normalize_coalition(n) != norm);
                changed = true;
                ui.close();
            }
        }

        ui.separator();
        menu::submenu_indented(ui, "Coalition &Allegiances", |ui| {
            for (name, _) in &status.active_coalitions {
                changed |= coalition_allegiance_submenu(ui, name, &mut ctrl);
            }
            if !ctrl.allies.is_empty() || !ctrl.neutrals.is_empty() || !ctrl.hostiles.is_empty() {
                ui.separator();
                if menu::item(ui, "Re&set Allegiances").clicked() {
                    ctrl.allies.clear();
                    ctrl.neutrals.clear();
                    ctrl.hostiles.clear();
                    changed = true;
                    ui.close();
                }
            }
        });
    }

    ui.separator();
    if menu::item_indented(ui, true, "&Coalition Relations...").clicked() {
        coalition.open = true;
        ui.close();
    }

    if !changed {
        return;
    }
    let mut next = status.config.clone();
    next.controller = ctrl;
    commands.push(Command::SetConfig(Box::new(next)));
}

fn coalition_allegiance_submenu(ui: &mut egui::Ui, name: &str, ctrl: &mut Controller) -> bool {
    let norm = tactical::normalize_coalition(name);
    let in_allies = ctrl
        .allies
        .iter()
        .any(|a| tactical::normalize_coalition(a) == norm);
    let in_neutrals = ctrl
        .neutrals
        .iter()
        .any(|n| tactical::normalize_coalition(n) == norm);
    let in_hostiles = ctrl
        .hostiles
        .iter()
        .any(|h| tactical::normalize_coalition(h) == norm);
    let tag = if in_allies {
        format!("{name} [Ally]")
    } else if in_neutrals {
        format!("{name} [Neutral]")
    } else if in_hostiles {
        format!("{name} [Hostile]")
    } else {
        name.to_owned()
    };

    let mut changed = false;
    menu::submenu(ui, tag, |ui| {
        if menu::radio_row(ui, !in_allies && !in_neutrals && !in_hostiles, "&Auto").clicked() {
            ctrl.allies.retain(|a| tactical::normalize_coalition(a) != norm);
            ctrl.neutrals.retain(|n| tactical::normalize_coalition(n) != norm);
            ctrl.hostiles.retain(|h| tactical::normalize_coalition(h) != norm);
            changed = true;
            ui.close();
        }
        if menu::radio_row(ui, in_allies, "&Friendly (Ally)").clicked() {
            ctrl.neutrals.retain(|n| tactical::normalize_coalition(n) != norm);
            ctrl.hostiles.retain(|h| tactical::normalize_coalition(h) != norm);
            if !in_allies {
                ctrl.allies.push(name.to_owned());
            }
            changed = true;
            ui.close();
        }
        if menu::radio_row(ui, in_neutrals, "&Neutral").clicked() {
            ctrl.allies.retain(|a| tactical::normalize_coalition(a) != norm);
            ctrl.hostiles.retain(|h| tactical::normalize_coalition(h) != norm);
            if !in_neutrals {
                ctrl.neutrals.push(name.to_owned());
            }
            changed = true;
            ui.close();
        }
        if menu::radio_row(ui, in_hostiles, "&Hostile").clicked() {
            ctrl.allies.retain(|a| tactical::normalize_coalition(a) != norm);
            ctrl.neutrals.retain(|n| tactical::normalize_coalition(n) != norm);
            if !in_hostiles {
                ctrl.hostiles.push(name.to_owned());
            }
            changed = true;
            ui.close();
        }
    });
    changed
}

fn controller_badge(ctrl: &Controller) -> (String, egui::Color32) {
    let blue = egui::Color32::from_rgb(0x64, 0xb0, 0xff);
    let red = egui::Color32::from_rgb(0xff, 0x64, 0x64);
    let custom = egui::Color32::from_rgb(0x58, 0xd8, 0xc8);

    let norm = tactical::normalize_coalition(&ctrl.coalition);
    let (base, color) = match norm.as_str() {
        "" | "blufor" => ("BLUFOR".to_owned(), blue),
        "redfor" => ("REDFOR".to_owned(), red),
        _ => {
            let color = match tactical::classify_affiliation(&ctrl.coalition, "") {
                Affiliation::Friendly => blue,
                Affiliation::Hostile => red,
                Affiliation::Neutral | Affiliation::Unknown => custom,
            };
            (ctrl.coalition.trim().to_owned(), color)
        }
    };

    if ctrl.allies.is_empty() && ctrl.neutrals.is_empty() && ctrl.hostiles.is_empty() {
        (base, color)
    } else {
        (format!("{base}*"), color)
    }
}
