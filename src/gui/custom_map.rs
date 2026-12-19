//! Runtime Custom Map Picker dialog: browse for an arbitrary PNG/JPG/KTX2 chart image,
//! set theater size (km) and magnetic variation, and save it into `[maps]` for instant switching.

use std::collections::BTreeMap;
use std::path::Path;

use egui::{Grid, RichText, Ui};

use super::{Command, Status};
use crate::config::MapInfo;
use crate::theater::MapEntry;

const SIZE_PRESETS_KM: &[f64] = &[512.0, 1024.0, 2048.0];

pub struct CustomMapDialog {
    pub open: bool,
    path: String,
    name: String,
    size_km: f64,
    mag_var_deg: f64,
    error: Option<String>,
}

impl Default for CustomMapDialog {
    fn default() -> Self {
        Self {
            open: false,
            path: String::new(),
            name: String::new(),
            size_km: 1024.0,
            mag_var_deg: 0.0,
            error: None,
        }
    }
}

impl CustomMapDialog {
    /// Opens the dialog ready to pick a new custom map image.
    pub fn open_new(&mut self) {
        self.open = true;
        self.error = None;
    }

    /// Opens the dialog pre-filled with `path` (e.g. from drag-and-drop or editing the current map).
    pub fn open_for_path(&mut self, path: &str, overrides: &BTreeMap<String, MapInfo>) {
        self.open = true;
        self.apply_path(path, overrides);
    }

    /// Updates the dialog after the native file picker returns a chosen image file.
    pub fn set_picked_path(&mut self, path: &Path, overrides: &BTreeMap<String, MapInfo>) {
        self.open = true;
        self.apply_path(&path.to_string_lossy(), overrides);
    }

    fn apply_path(&mut self, path: &str, overrides: &BTreeMap<String, MapInfo>) {
        self.path = path.to_owned();
        let entry = MapEntry::new(path, overrides);
        self.name = entry.name;
        self.size_km = entry.size_km;
        self.mag_var_deg = entry.magnetic_variation_deg;
        self.error = None;
    }

    pub fn show(&mut self, ui: &Ui, status: &Status, commands: &mut Vec<Command>) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        let mut close_now = false;

        egui::Window::new("Load Custom Map")
            .open(&mut open)
            .resizable(false)
            .default_width(430.0)
            .show(ui.ctx(), |ui| {
                ui.weak(
                    "Choose any PNG, JPEG, or KTX2 map image and specify the square theater \
                     width it covers. Saved entries remain in the Map menu.",
                );
                ui.add_space(6.0);

                Grid::new("custom_map_grid")
                    .num_columns(2)
                    .spacing([10.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Image File");
                        ui.horizontal(|ui| {
                            let te = egui::TextEdit::singleline(&mut self.path)
                                .desired_width(245.0)
                                .hint_text("Path to .png, .jpg, or .ktx2");
                            if ui.add(te).changed() {
                                self.error = None;
                            }
                            if ui
                                .add_enabled(status.can_open_file, egui::Button::new("Browse..."))
                                .clicked()
                            {
                                commands.push(Command::OpenMapFileDialog);
                            }
                        });
                        ui.end_row();

                        ui.label("Display Name");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.name)
                                .desired_width(315.0)
                                .hint_text("Optional (defaults to file name)"),
                        );
                        ui.end_row();

                        ui.label("Theater Size");
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::DragValue::new(&mut self.size_km)
                                    .range(64.0..=8192.0)
                                    .speed(16.0)
                                    .fixed_decimals(0)
                                    .suffix(" km"),
                            );
                            for &preset in SIZE_PRESETS_KM {
                                let selected = (self.size_km - preset).abs() < 0.5;
                                if ui
                                    .selectable_label(selected, format!("{preset:.0}"))
                                    .clicked()
                                {
                                    self.size_km = preset;
                                }
                            }
                        });
                        ui.end_row();

                        ui.label("Mag Variation");
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::DragValue::new(&mut self.mag_var_deg)
                                    .range(-45.0..=45.0)
                                    .speed(0.25)
                                    .fixed_decimals(1)
                                    .suffix("\u{00b0}"),
                            );
                            ui.weak("East +, West - (e.g. -7.5 Korea, +4.0 Balkans)");
                        });
                        ui.end_row();
                    });

                if let Some(err) = &self.error {
                    ui.add_space(4.0);
                    ui.label(RichText::new(err).color(ui.visuals().error_fg_color));
                }

                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    let is_builtin = status
                        .available_maps
                        .iter()
                        .any(|m| m == self.path.trim());
                    if ui.button("Load Map").clicked() {
                        let trimmed = self.path.trim();
                        if trimmed.is_empty() {
                            self.error = Some("Select a map image file first.".into());
                        } else if !is_builtin && !Path::new(trimmed).is_file() {
                            self.error = Some(format!("File not found: {trimmed}"));
                        } else if !self.size_km.is_finite() || self.size_km <= 0.0 {
                            self.error = Some("Theater size must be greater than zero.".into());
                        } else {
                            let mut next = status.config.clone();
                            let name_trimmed = self.name.trim();
                            let name = (!name_trimmed.is_empty()).then(|| name_trimmed.to_owned());
                            next.maps.insert(
                                trimmed.to_owned(),
                                MapInfo {
                                    name,
                                    size_km: Some(self.size_km),
                                    magnetic_variation_deg: Some(self.mag_var_deg),
                                },
                            );
                            next.map.current = trimmed.to_owned();
                            commands.push(Command::SetConfig(Box::new(next)));
                            commands.push(Command::FitTheater);
                            self.error = None;
                            close_now = true;
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        close_now = true;
                    }
                });
            });

        self.open = open && !close_now;
    }
}
