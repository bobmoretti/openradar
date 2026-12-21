//! Persistent GCI Scratchpad / Notepad window for callsigns, frequencies, CAP stations,
//! and bogey dope notes. Persists automatically to `[notepad].notes` in `orng.toml`.

use egui::{ScrollArea, TextEdit, Ui, Vec2};

use super::{Command, Status};

#[derive(Default)]
pub struct NotepadWindow {
    pub open: bool,
}

impl NotepadWindow {
    pub fn show(&mut self, ui: &Ui, status: &Status, commands: &mut Vec<Command>) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        let mut notes = status.config.notepad.notes.clone();
        let mut changed = false;

        egui::Window::new("GCI Scratchpad")
            .open(&mut open)
            .resizable(true)
            .default_size(Vec2::new(340.0, 260.0))
            .min_size(Vec2::new(220.0, 150.0))
            .show(ui.ctx(), |ui| {
                ui.horizontal(|ui| {
                    ui.weak("Callsigns, freqs, CAP stations (auto-saved)");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(!notes.is_empty(), egui::Button::new("Clear").small())
                            .on_hover_text("Clear all scratchpad notes")
                            .clicked()
                        {
                            notes.clear();
                            changed = true;
                        }
                        if ui
                            .add_enabled(status.can_open_file, egui::Button::new("Load...").small())
                            .on_hover_text("Load scratchpad notes from a text file")
                            .clicked()
                        {
                            commands.push(Command::LoadNotepadDialog);
                        }
                        if ui
                            .add_enabled(status.can_open_file, egui::Button::new("Save...").small())
                            .on_hover_text("Save scratchpad notes to a text file")
                            .clicked()
                        {
                            commands.push(Command::SaveNotepadDialog);
                        }
                    });
                });
                ui.add_space(4.0);

                let avail = ui.available_size();
                ScrollArea::vertical().show(ui, |ui| {
                    let editor = TextEdit::multiline(&mut notes)
                        .code_editor()
                        .lock_focus(true)
                        .hint_text("e.g.\nViper1  UHF 305.0  CAP Bull 270/40\nMagic   UHF 249.8")
                        .desired_width(f32::INFINITY)
                        .min_size(Vec2::new(avail.x.max(180.0), (avail.y - 6.0).max(100.0)));
                    if ui.add(editor).changed() {
                        changed = true;
                    }
                });
            });

        self.open = open;
        if !changed {
            return;
        }
        let mut next = status.config.clone();
        next.notepad.notes = notes;
        commands.push(Command::SetConfig(Box::new(next)));
    }
}
