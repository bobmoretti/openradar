//! Floating Track Information window inspecting the currently selected contact.

use egui::{Color32, RichText, Ui};

use super::{Command, GroupSnapshot, SelectedInspect, Status, contact_menu::ContactMenu, menu};
use crate::tactical::{Affiliation, Category, TrackSnapshot};

#[derive(Default)]
pub struct TrackInfo {
    pub open: bool,
}

impl TrackInfo {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        status: &Status,
        contact_menu: &mut ContactMenu,
        commands: &mut Vec<Command>,
    ) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        egui::Window::new("Track Information")
            .open(&mut open)
            .default_width(280.0)
            .resizable(true)
            .show(ui.ctx(), |ui| match &status.selected {
                Some(SelectedInspect::Track(track)) => {
                    contents(ui, track, contact_menu, commands)
                }
                Some(SelectedInspect::Group(group)) => group_contents(ui, group, commands),
                None => {
                    ui.weak("Click a contact or cluster on the scope to inspect its telemetry.");
                }
            });
        self.open = open;
    }
}

fn group_contents(ui: &mut Ui, group: &GroupSnapshot, commands: &mut Vec<Command>) {
    ui.horizontal(|ui| {
        let title_color = if group.is_furball {
            Color32::from_rgb(0xff, 0x9c, 0x3b)
        } else {
            Color32::from_rgb(0xe8, 0xf2, 0xff)
        };
        ui.label(RichText::new(&group.title).strong().size(15.0).color(title_color));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button("Zoom to Split")
                .on_hover_text("Fly in close enough to separate individual aircraft")
                .clicked()
            {
                commands.push(Command::ZoomToPoint(group.center_world));
            }
        });
    });
    if let Some((brg, dist)) = group.bullseye {
        ui.weak(format!(
            "Bullseye {:03.0}\u{00b0} / {:.1} NM",
            brg.round() % 360.0,
            dist
        ));
    }
    ui.separator();

    egui::ScrollArea::vertical()
        .max_height(320.0)
        .show(ui, |ui| {
            egui::Grid::new("group members grid")
                .num_columns(2)
                .spacing([12.0, 4.0])
                .striped(true)
                .show(ui, |ui| {
                    for member in &group.members {
                        let [r, g, b] = member.color.0;
                        let color = Color32::from_rgb(r, g, b);
                        if ui
                            .link(RichText::new(&member.label).color(color))
                            .clicked()
                        {
                            commands.push(Command::SelectTrack(Some(member.id)));
                        }
                        ui.label(RichText::new(&member.telemetry).monospace());
                        ui.end_row();
                    }
                });
        });
}

fn contents(
    ui: &mut Ui,
    track: &TrackSnapshot,
    contact_menu: &mut ContactMenu,
    commands: &mut Vec<Command>,
) {
    let [r, g, b] = track.color.0;
    let color = Color32::from_rgb(r, g, b);
    let title = if track.display_name.is_empty() {
        format!("{}", track.id)
    } else {
        track.display_name.clone()
    };

    ui.horizontal(|ui| {
        ui.label(RichText::new(&title).strong().size(15.0).color(color));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.weak(format!(
                "{} {}",
                affiliation_label(track.affiliation),
                category_label(track.category)
            ));
        });
    });

    // Quick per-contact override bar (same actions available via right-click on the scope).
    ui.horizontal(|ui| {
        if ui
            .small_button("Rename")
            .on_hover_text("Override callsign for this contact")
            .clicked()
        {
            contact_menu.open_callsign_editor(track.id, title.clone(), &track.overrides);
        }
        if ui
            .small_button("Color")
            .on_hover_text("Override color for this contact")
            .clicked()
        {
            contact_menu.open_color_editor(track.id, title.clone(), track.color, &track.overrides);
        }
        ui.menu_button("Declare", |ui| {
            menu::apply_menu_style(ui);
            for (aff, label) in [
                (Affiliation::Friendly, "Friendly"),
                (Affiliation::Hostile, "Hostile"),
                (Affiliation::Neutral, "Neutral"),
                (Affiliation::Unknown, "Unknown"),
            ] {
                let selected = track.overrides.affiliation == Some(aff);
                if menu::radio_row(ui, selected, label).clicked() {
                    commands.push(Command::SetContactAffiliation {
                        id: track.id,
                        affiliation: Some(aff),
                    });
                    ui.close();
                }
            }
            ui.separator();
            if menu::item_indented(ui, track.overrides.affiliation.is_some(), "Auto (Reset)")
                .clicked()
            {
                commands.push(Command::SetContactAffiliation {
                    id: track.id,
                    affiliation: None,
                });
                ui.close();
            }
        });
        if !track.overrides.is_empty()
            && ui
                .small_button("Reset")
                .on_hover_text("Clear callsign, color, and affiliation overrides")
                .clicked()
        {
            commands.push(Command::ClearContactOverrides(track.id));
        }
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
                let (lat_ddm, lon_ddm) = crate::tactical::format_ddm(track.lat, track.lon);
                let decimal_tip = format!("{:.5}, {:.5}", track.lat, track.lon);
                ui.weak("Latitude");
                ui.label(RichText::new(lat_ddm).monospace())
                    .on_hover_text(&decimal_tip);
                ui.end_row();
                ui.weak("Longitude");
                ui.label(RichText::new(lon_ddm).monospace())
                    .on_hover_text(&decimal_tip);
                ui.end_row();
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
