//! The interface drawn over the map: a menu bar and the settings window.

mod settings;

use std::path::Path;

use winit::event::{ElementState, WindowEvent};
use winit::window::Window;

use crate::config::Config;
use crate::render::GuiFrame;

/// User request for the application to execute.
pub enum Command {
    /// Apply and save this validated configuration.
    SetConfig(Box<Config>),
    FitTheater,
    ToggleMap,
    Quit,
}

/// Application state displayed in the current frame.
pub struct Status<'a> {
    pub config: &'a Config,
    pub config_path: Option<&'a Path>,
    /// Asset paths of available maps.
    pub available_maps: &'a [String],
    pub fps: f64,
}

pub struct Gui {
    ctx: egui::Context,
    winit: egui_winit::State,
    settings: settings::Settings,
}

impl Gui {
    pub fn new(window: &Window) -> Self {
        let ctx = egui::Context::default();
        // The config has its own file; egui's zoom shortcuts would fight the map's zoom keys.
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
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
            settings: settings::Settings::default(),
        }
    }

    /// Passes an event to the interface. Returns true if the interface consumes it.
    pub fn window_event(&mut self, window: &Window, event: &WindowEvent) -> bool {
        let consumed = self.winit.on_window_event(window, event).consumed;
        // Forward releases to the map to clear held inputs, even when the UI consumes the event.
        let starts_something = match event {
            WindowEvent::MouseInput { state, .. } => *state == ElementState::Pressed,
            WindowEvent::KeyboardInput { event, .. } => event.state == ElementState::Pressed,
            WindowEvent::MouseWheel { .. } | WindowEvent::PinchGesture { .. } => true,
            _ => false,
        };
        consumed && starts_something
    }

    pub fn toggle_settings(&mut self) {
        self.settings.open = !self.settings.open;
    }

    /// Displays an error from executing a [`Command`].
    pub fn show_problem(&mut self, problem: String) {
        self.settings.problem = Some(problem);
        self.settings.open = true;
    }

    /// Lays out the interface for this frame.
    pub fn frame(&mut self, window: &Window, status: &Status) -> (GuiFrame, Vec<Command>) {
        let mut commands = Vec::new();
        let input = self.winit.take_egui_input(window);
        let settings = &mut self.settings;
        let output = self.ctx.run_ui(input, |ui| {
            menu_bar(ui, status, settings, &mut commands);
            settings.show(ui, status, &mut commands);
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

fn menu_bar(
    ui: &mut egui::Ui,
    status: &Status,
    settings: &mut settings::Settings,
    commands: &mut Vec<Command>,
) {
    let keys = &status.config.keys;
    let shortcut = |chords: &[crate::config::KeyChord]| {
        chords.first().map(ToString::to_string).unwrap_or_default()
    };
    egui::Panel::top("menu bar").show(ui, |ui| {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("Quit").clicked() {
                    commands.push(Command::Quit);
                }
            });
            ui.menu_button("View", |ui| {
                let fit =
                    egui::Button::new("Fit theater").shortcut_text(shortcut(&keys.fit_theater));
                if ui.add(fit).clicked() {
                    commands.push(Command::FitTheater);
                }
                let map = egui::Button::new("Toggle map").shortcut_text(shortcut(&keys.toggle_map));
                if ui.add(map).clicked() {
                    commands.push(Command::ToggleMap);
                }
                ui.separator();
                let label = egui::Button::new("Settings")
                    .selected(settings.open)
                    .shortcut_text(shortcut(&keys.toggle_settings));
                if ui.add(label).clicked() {
                    settings.open = !settings.open;
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.weak(format!("{:.0} fps", status.fps));
            });
        });
    });
}
