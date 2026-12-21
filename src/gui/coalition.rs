//! Floating Coalition Relations window for quickly assigning Friendly, Neutral, or Hostile
//! allegiances to every detected faction/country in the active mission.

use egui::{Color32, RichText, ScrollArea, Ui, Vec2};

use super::{Command, Status};
use crate::config::Controller;
use crate::tactical::{self, Affiliation};

#[derive(Default)]
pub struct CoalitionWindow {
    pub open: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AllegianceOverride {
    Auto,
    Friendly,
    Neutral,
    Hostile,
}

const OVERRIDE_CHOICES: [(AllegianceOverride, &str); 4] = [
    (AllegianceOverride::Auto, "Auto"),
    (AllegianceOverride::Friendly, "Friendly"),
    (AllegianceOverride::Neutral, "Neutral"),
    (AllegianceOverride::Hostile, "Hostile"),
];

impl CoalitionWindow {
    pub fn show(&mut self, ui: &Ui, status: &Status, commands: &mut Vec<Command>) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        let mut ctrl = status.config.controller.clone();
        let mut changed = false;

        egui::Window::new("Coalition Relations")
            .open(&mut open)
            .resizable(true)
            .default_size(Vec2::new(430.0, 280.0))
            .min_size(Vec2::new(360.0, 180.0))
            .show(ui.ctx(), |ui| {
                changed |= show_header(ui, status, &mut ctrl);
                ui.add_space(4.0);
                ui.weak("Override how each detected faction is classified (Friendly, Neutral, or Hostile).");
                ui.separator();
                changed |= show_relations_table(ui, status, &mut ctrl);
            });

        self.open = open;
        if !changed {
            return;
        }
        let mut next = status.config.clone();
        next.controller = ctrl;
        commands.push(Command::SetConfig(Box::new(next)));
    }
}

fn show_header(ui: &mut Ui, status: &Status, ctrl: &mut Controller) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label("Controlled side:");
        changed |= show_side_combo(ui, status, ctrl);

        let has_overrides =
            !ctrl.allies.is_empty() || !ctrl.neutrals.is_empty() || !ctrl.hostiles.is_empty();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let reset = ui.add_enabled(has_overrides, egui::Button::new("Reset Overrides").small());
            if reset.clicked() {
                ctrl.allies.clear();
                ctrl.neutrals.clear();
                ctrl.hostiles.clear();
                changed = true;
            }
        });
    });
    changed
}

fn show_side_combo(ui: &mut Ui, status: &Status, ctrl: &mut Controller) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt("coalition_window_side")
        .selected_text(side_label(&ctrl.coalition))
        .show_ui(ui, |ui| {
            changed |= show_side_options(ui, status, ctrl);
        });
    changed
}

fn show_side_options(ui: &mut Ui, status: &Status, ctrl: &mut Controller) -> bool {
    let ctrl_norm = tactical::normalize_coalition(&ctrl.coalition);
    let mut changed = false;

    if ui
        .selectable_label(ctrl_norm.is_empty() || ctrl_norm == "blufor", "Blufor (Auto)")
        .clicked()
    {
        ctrl.coalition = "blufor".into();
        changed = true;
    }
    if ui
        .selectable_label(ctrl_norm == "redfor", "Redfor (Auto)")
        .clicked()
    {
        ctrl.coalition = "redfor".into();
        changed = true;
    }
    if status.active_coalitions.is_empty() {
        return changed;
    }

    ui.separator();
    for (name, count) in &status.active_coalitions {
        let norm = tactical::normalize_coalition(name);
        if !ui
            .selectable_label(ctrl_norm == norm, format!("{name} ({count})"))
            .clicked()
        {
            continue;
        }
        ctrl.coalition = name.clone();
        remove_from(&mut ctrl.hostiles, &norm);
        remove_from(&mut ctrl.neutrals, &norm);
        changed = true;
    }
    changed
}

fn show_relations_table(ui: &mut Ui, status: &Status, ctrl: &mut Controller) -> bool {
    if status.active_coalitions.is_empty() {
        ui.weak("No coalitions detected in the current mission yet.");
        return false;
    }

    let mut changed = false;
    ScrollArea::vertical().show(ui, |ui| {
        egui::Grid::new("coalition_relations_grid")
            .num_columns(3)
            .spacing([12.0, 6.0])
            .striped(true)
            .show(ui, |ui| {
                ui.strong("Coalition");
                ui.strong("Effective");
                ui.strong("Override");
                ui.end_row();

                for (name, count) in &status.active_coalitions {
                    changed |= show_relation_row(ui, name, *count, ctrl);
                }
            });
    });
    changed
}

fn show_relation_row(ui: &mut Ui, name: &str, count: usize, ctrl: &mut Controller) -> bool {
    ui.label(format!("{name} ({count})"));

    let effective = tactical::classify_affiliation_for(name, "", ctrl);
    let (eff_text, eff_color) = affiliation_badge(effective);
    ui.label(RichText::new(eff_text).monospace().color(eff_color));

    let current = current_override(ctrl, name);
    let mut picked = None;
    ui.horizontal(|ui| {
        for (choice, label) in OVERRIDE_CHOICES {
            if ui.selectable_label(current == choice, label).clicked() && current != choice {
                picked = Some(choice);
            }
        }
    });
    ui.end_row();

    let Some(choice) = picked else {
        return false;
    };
    set_override(ctrl, name, choice);
    true
}

fn side_label(coalition: &str) -> String {
    match tactical::normalize_coalition(coalition).as_str() {
        "" | "blufor" => "Blufor (Auto)".into(),
        "redfor" => "Redfor (Auto)".into(),
        _ => coalition.trim().to_owned(),
    }
}

fn affiliation_badge(aff: Affiliation) -> (&'static str, Color32) {
    match aff {
        Affiliation::Friendly => ("Friendly", Color32::from_rgb(0x42, 0xb8, 0xff)),
        Affiliation::Hostile => ("Hostile", Color32::from_rgb(0xff, 0x4b, 0x55)),
        Affiliation::Neutral => ("Neutral", Color32::from_rgb(0x4b, 0xe0, 0x8a)),
        Affiliation::Unknown => ("Unknown", Color32::from_rgb(0xff, 0xc9, 0x47)),
    }
}

fn current_override(ctrl: &Controller, name: &str) -> AllegianceOverride {
    let norm = tactical::normalize_coalition(name);
    if contains(&ctrl.hostiles, &norm) {
        AllegianceOverride::Hostile
    } else if contains(&ctrl.allies, &norm) {
        AllegianceOverride::Friendly
    } else if contains(&ctrl.neutrals, &norm) {
        AllegianceOverride::Neutral
    } else {
        AllegianceOverride::Auto
    }
}

fn set_override(ctrl: &mut Controller, name: &str, choice: AllegianceOverride) {
    let norm = tactical::normalize_coalition(name);
    remove_from(&mut ctrl.allies, &norm);
    remove_from(&mut ctrl.neutrals, &norm);
    remove_from(&mut ctrl.hostiles, &norm);
    match choice {
        AllegianceOverride::Auto => {}
        AllegianceOverride::Friendly => ctrl.allies.push(name.to_owned()),
        AllegianceOverride::Neutral => ctrl.neutrals.push(name.to_owned()),
        AllegianceOverride::Hostile => ctrl.hostiles.push(name.to_owned()),
    }
}

fn contains(list: &[String], norm: &str) -> bool {
    list.iter()
        .any(|item| tactical::normalize_coalition(item) == norm)
}

fn remove_from(list: &mut Vec<String>, norm: &str) {
    list.retain(|item| tactical::normalize_coalition(item) != norm);
}
