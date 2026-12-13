//! Floating Track Information window inspecting the currently selected contact.

use egui::{Color32, RichText, Ui};

use super::{Command, Status};
use crate::tactical::{Affiliation, Category, TrackSnapshot};

#[derive(Default)]
pub struct TrackInfo {
    pub open: bool,
}

impl TrackInfo {
    pub fn show(&mut self, ui: &mut Ui, status: &Status, commands: &mut Vec<Command>) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        egui::Window::new("Track Information")
            .open(&mut open)
            .default_width(270.0)
            .resizable(true)
            .show(ui.ctx(), |ui| match &status.selected_track {
                Some(track) => contents(ui, track, commands),
                None => {
                    ui.weak("Click a contact on the scope to inspect its telemetry.");
                }
            });
        self.open = open;
    }
}

fn contents(ui: &mut Ui, track: &TrackSnapshot, commands: &mut Vec<Command>) {
    let [r, g, b] = track.color.0;
    let color = Color32::from_rgb(r, g, b);
    let title = if track.display_name.is_empty() {
        format!("{}", track.id)
    } else {
        track.display_name.clone()
    };

    ui.horizontal(|ui| {
        ui.label(RichText::new(title).strong().size(15.0).color(color));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.weak(format!(
                "{} {}",
                affiliation_label(track.affiliation),
                category_label(track.category)
            ));
        });
    });
    ui.separator();

    egui::Grid::new("track telemetry grid")
        .num_columns(2)
        .spacing([12.0, 4.0])
        .striped(true)
        .show(ui, |ui| {
            row_opt(ui, "Callsign", &track.callsign);
            row_opt(ui, "Pilot", &track.pilot);
            row_opt(ui, "Type", &track.aircraft_name);
            row_opt(ui, "Group", &track.group);
            row_opt(ui, "Coalition", &track.coalition);
            row_opt(ui, "Country", &track.country);

            row(ui, "Altitude", &format!("{:.0} ft ({:.0} m)", track.alt_ft, track.alt_m));

            let hdg = match track.heading_mag {
                Some(mag) => format!(
                    "{:03.0}\u{00b0}M ({:03.0}\u{00b0}T)",
                    mag.round() % 360.0,
                    track.heading_true.round() % 360.0
                ),
                None => format!("{:03.0}\u{00b0}T", track.heading_true.round() % 360.0),
            };
            row(ui, "Heading", &hdg);

            if track.cas_kt > 0.5 || track.mach > 0.01 {
                row(
                    ui,
                    "Speed",
                    &format!("{:.0} kt CAS  M{:.2}", track.cas_kt, track.mach),
                );
            }
            if track.ias_kt > 0.5 || track.tas_kt > 0.5 {
                row(
                    ui,
                    "IAS / TAS",
                    &format!("{:.0} / {:.0} kt", track.ias_kt, track.tas_kt),
                );
            }
            if let Some((brg, dist)) = track.bullseye {
                row(
                    ui,
                    "Bullseye",
                    &format!("{:03.0}\u{00b0} / {:.1} NM", brg.round() % 360.0, dist),
                );
            }
            if track.fuel_weight > 0.0 {
                row(ui, "Fuel", &format!("{:.0} kg", track.fuel_weight));
            }
            if track.aoa.abs() > 0.01 {
                row(ui, "AOA", &format!("{:.1}\u{00b0}", track.aoa));
            }
            if track.health > 0.0 {
                row(ui, "Health", &format!("{:.0}%", track.health * 100.0));
            }
            if track.lat != 0.0 || track.lon != 0.0 {
                row(ui, "Lat / Lon", &format!("{:.4}, {:.4}", track.lat, track.lon));
            }
            row(ui, "Object ID", &format!("{}", track.id));
        });

    if !track.locked_targets.is_empty() {
        ui.add_space(6.0);
        ui.label(RichText::new("Locked Targets").strong());
        for target in &track.locked_targets {
            if ui.link(&target.label).clicked() {
                commands.push(Command::SelectTrack(Some(target.id)));
            }
        }
    }
}

fn row(ui: &mut Ui, label: &str, value: &str) {
    ui.weak(label);
    ui.label(RichText::new(value).monospace());
    ui.end_row();
}

fn row_opt(ui: &mut Ui, label: &str, value: &str) {
    if !value.is_empty() {
        row(ui, label, value);
    }
}

fn category_label(category: Category) -> &'static str {
    match category {
        Category::FixedWing => "Fixed Wing",
        Category::RotaryWing => "Rotary Wing",
        Category::Missile => "Missile",
        Category::Ground => "Ground",
        Category::Sea => "Naval",
        Category::Bullseye => "Bullseye",
        Category::Other => "Other",
    }
}

fn affiliation_label(affiliation: Affiliation) -> &'static str {
    match affiliation {
        Affiliation::Friendly => "Friendly",
        Affiliation::Hostile => "Hostile",
        Affiliation::Neutral => "Neutral",
        Affiliation::Unknown => "Unknown",
    }
}
