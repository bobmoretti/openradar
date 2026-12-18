//! Right-click contact context menu and per-contact override editors (Change Callsign,
//! Change Color, and Declare Affiliation).

use egui::{
    Color32, CornerRadius, Frame, Id, Key, Margin, Order, Pos2, RichText, Sense, Stroke, TextEdit,
    Ui, Vec2,
};
use orng_world::ObjectId;

use super::{Command, GroupMemberRow, menu};
use crate::config::Color;
use crate::tactical::{Affiliation, ContactOverride};

const PRESET_COLORS: &[(&str, [u8; 3])] = &[
    ("Cyan", [0x38, 0xd9, 0xf5]),
    ("Blue", [0x4c, 0x9c, 0xff]),
    ("Green", [0x46, 0xd8, 0x72]),
    ("Yellow", [0xf5, 0xd5, 0x3b]),
    ("Orange", [0xff, 0x95, 0x2b]),
    ("Red", [0xff, 0x4b, 0x4b]),
    ("Magenta", [0xe8, 0x5c, 0xd8]),
    ("White", [0xf0, 0xf4, 0xfa]),
];

/// Contact or cluster targeted by a right-click on the scope.
pub enum ContextTarget {
    Track {
        id: ObjectId,
        display_name: String,
        color: Color,
        affiliation: Affiliation,
        overrides: ContactOverride,
        pos_logical: [f32; 2],
    },
    Group {
        title: String,
        center_world: [f32; 2],
        members: Vec<GroupMemberRow>,
        pos_logical: [f32; 2],
    },
}

struct CallsignEditor {
    id: ObjectId,
    original_name: String,
    input: String,
    has_override: bool,
    just_opened: bool,
}

struct ColorEditor {
    id: ObjectId,
    label: String,
    rgb: [u8; 3],
    has_override: bool,
}

#[derive(Default)]
pub struct ContactMenu {
    popup: Option<ContextTarget>,
    callsign_editor: Option<CallsignEditor>,
    color_editor: Option<ColorEditor>,
    recent_colors: Vec<[u8; 3]>,
}

impl ContactMenu {
    pub fn open_context(&mut self, target: ContextTarget) {
        self.popup = Some(target);
    }

    pub fn open_callsign_editor(
        &mut self,
        id: ObjectId,
        current_name: String,
        overrides: &ContactOverride,
    ) {
        self.popup = None;
        self.callsign_editor = Some(CallsignEditor {
            id,
            original_name: current_name.clone(),
            input: overrides.callsign.clone().unwrap_or(current_name),
            has_override: overrides.callsign.is_some(),
            just_opened: true,
        });
    }

    pub fn open_color_editor(
        &mut self,
        id: ObjectId,
        label: String,
        current_color: Color,
        overrides: &ContactOverride,
    ) {
        self.popup = None;
        self.color_editor = Some(ColorEditor {
            id,
            label,
            rgb: overrides.color.unwrap_or(current_color).0,
            has_override: overrides.color.is_some(),
        });
    }

    pub fn show(&mut self, ui: &mut Ui, commands: &mut Vec<Command>) {
        self.show_popup(ui, commands);
        self.show_callsign_editor(ui, commands);
        self.show_color_editor(ui, commands);
    }

    fn show_popup(&mut self, ui: &mut Ui, commands: &mut Vec<Command>) {
        let Some(target) = self.popup.take() else {
            return;
        };
        let ctx = ui.ctx();
        let screen = ctx.content_rect();
        let raw_pos = match &target {
            ContextTarget::Track { pos_logical, .. } | ContextTarget::Group { pos_logical, .. } => {
                Pos2::new(pos_logical[0], pos_logical[1])
            }
        };
        let clamped_pos = Pos2::new(
            raw_pos.x.clamp(screen.left() + 8.0, (screen.right() - 220.0).max(screen.left() + 8.0)),
            raw_pos.y.clamp(screen.top() + 30.0, (screen.bottom() - 220.0).max(screen.top() + 30.0)),
        );

        let mut keep_open = true;
        let mut open_callsign: Option<(ObjectId, String, ContactOverride)> = None;
        let mut open_color: Option<(ObjectId, String, Color, ContactOverride)> = None;

        let frame = Frame::NONE
            .fill(Color32::from_rgba_unmultiplied(16, 21, 29, 248))
            .stroke(Stroke::new(1.0, Color32::from_rgba_unmultiplied(115, 138, 165, 160)))
            .corner_radius(CornerRadius::same(5))
            .inner_margin(Margin::symmetric(4, 5));

        let area_resp = egui::Area::new(Id::new("contact context menu"))
            .fixed_pos(clamped_pos)
            .order(Order::Foreground)
            .interactable(true)
            .show(ctx, |ui| {
                frame.show(ui, |ui| {
                    menu::apply_menu_style(ui);
                    ui.set_width(210.0);
                    ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                        match &target {
                            ContextTarget::Track {
                                id,
                                display_name,
                                color,
                                affiliation,
                                overrides,
                                ..
                            } => {
                                let [r, g, b] = color.0;
                                let title = if display_name.is_empty() {
                                    format!("{id}")
                                } else {
                                    display_name.clone()
                                };
                                ui.horizontal(|ui| {
                                    ui.add_space(10.0);
                                    ui.label(
                                        RichText::new(&title)
                                            .strong()
                                            .color(Color32::from_rgb(r, g, b)),
                                    );
                                    ui.weak(affiliation_short(*affiliation));
                                });
                                ui.separator();

                                if menu::item(ui, "Change Callsign...").clicked() {
                                    open_callsign = Some((*id, title.clone(), overrides.clone()));
                                    keep_open = false;
                                }
                                if menu::item(ui, "Change Color...").clicked() {
                                    open_color =
                                        Some((*id, title.clone(), *color, overrides.clone()));
                                    keep_open = false;
                                }

                                menu::submenu(ui, "Declare Affiliation", |ui| {
                                    for (aff, label) in [
                                        (Affiliation::Friendly, "Friendly"),
                                        (Affiliation::Hostile, "Hostile"),
                                        (Affiliation::Neutral, "Neutral"),
                                        (Affiliation::Unknown, "Unknown"),
                                    ] {
                                        let selected = overrides.affiliation == Some(aff);
                                        if menu::radio_row(ui, selected, label).clicked() {
                                            commands.push(Command::SetContactAffiliation {
                                                id: *id,
                                                affiliation: Some(aff),
                                            });
                                            keep_open = false;
                                            ui.close();
                                        }
                                    }
                                    ui.separator();
                                    if menu::item_indented(
                                        ui,
                                        overrides.affiliation.is_some(),
                                        "Auto (Reset)",
                                    )
                                    .clicked()
                                    {
                                        commands.push(Command::SetContactAffiliation {
                                            id: *id,
                                            affiliation: None,
                                        });
                                        keep_open = false;
                                        ui.close();
                                    }
                                });

                                ui.separator();
                                if menu::item(ui, "Inspect Track").clicked() {
                                    commands.push(Command::SelectTrack(Some(*id)));
                                    keep_open = false;
                                }
                                if menu::item_enabled(
                                    ui,
                                    !overrides.is_empty(),
                                    "Reset All Overrides",
                                )
                                .clicked()
                                {
                                    commands.push(Command::ClearContactOverrides(*id));
                                    keep_open = false;
                                }
                            }
                            ContextTarget::Group {
                                title,
                                center_world,
                                members,
                                ..
                            } => {
                                ui.horizontal(|ui| {
                                    ui.add_space(10.0);
                                    ui.label(RichText::new(title).strong());
                                });
                                ui.separator();
                                if menu::item(ui, "Zoom to Split").clicked() {
                                    commands.push(Command::ZoomToPoint(*center_world));
                                    keep_open = false;
                                }
                                if !members.is_empty() {
                                    ui.separator();
                                    ui.horizontal(|ui| {
                                        ui.add_space(10.0);
                                        ui.weak("Inspect member:");
                                    });
                                    for member in members.iter().take(8) {
                                        let [r, g, b] = member.color.0;
                                        if menu::item_colored(
                                            ui,
                                            &member.label,
                                            Color32::from_rgb(r, g, b),
                                        )
                                        .clicked()
                                        {
                                            commands.push(Command::SelectTrack(Some(member.id)));
                                            keep_open = false;
                                        }
                                    }
                                }
                            }
                        }
                    });
                });
            });

        // Close on Escape or any click outside the popup area (ignoring submenus owned by egui).
        let esc = ctx.input(|i| i.key_pressed(Key::Escape));
        let clicked_outside = ctx.input(|i| i.pointer.any_pressed())
            && !area_resp.response.contains_pointer()
            && !ctx.is_pointer_over_egui();
        if esc || clicked_outside {
            keep_open = false;
        }

        if let Some((id, name, ov)) = open_callsign {
            self.open_callsign_editor(id, name, &ov);
        } else if let Some((id, name, color, ov)) = open_color {
            self.open_color_editor(id, name, color, &ov);
        } else if keep_open {
            self.popup = Some(target);
        }
    }

    fn show_callsign_editor(&mut self, ui: &mut Ui, commands: &mut Vec<Command>) {
        let Some(mut editor) = self.callsign_editor.take() else {
            return;
        };
        let ctx = ui.ctx();
        let mut open = true;
        let mut cancel = false;
        let mut commit = false;
        let mut reset = false;

        egui::Window::new("Change Callsign")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(280.0)
            .show(ctx, |ui| {
                ui.weak(format!("Track {} ({})", editor.id, editor.original_name));
                ui.add_space(4.0);
                let resp = ui.add(
                    TextEdit::singleline(&mut editor.input)
                        .desired_width(250.0)
                        .hint_text("Enter custom callsign..."),
                );
                if editor.just_opened {
                    resp.request_focus();
                    editor.just_opened = false;
                }
                if ui.input(|i| i.key_pressed(Key::Enter)) {
                    commit = true;
                }
                if ui.input(|i| i.key_pressed(Key::Escape)) {
                    cancel = true;
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Apply").clicked() {
                        commit = true;
                    }
                    if ui
                        .add_enabled(editor.has_override, egui::Button::new("Reset"))
                        .clicked()
                    {
                        reset = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });

        if reset {
            commands.push(Command::SetContactCallsign {
                id: editor.id,
                callsign: None,
            });
        } else if commit {
            let trimmed = editor.input.trim();
            commands.push(Command::SetContactCallsign {
                id: editor.id,
                callsign: (!trimmed.is_empty()).then(|| trimmed.to_owned()),
            });
        } else if open && !cancel {
            self.callsign_editor = Some(editor);
        }
    }

    fn show_color_editor(&mut self, ui: &mut Ui, commands: &mut Vec<Command>) {
        let Some(mut editor) = self.color_editor.take() else {
            return;
        };
        let ctx = ui.ctx();
        let mut open = true;
        let mut cancel = false;
        let mut apply = false;
        let mut reset = false;

        egui::Window::new("Contact Color")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(270.0)
            .show(ctx, |ui| {
                ui.label(RichText::new(&editor.label).strong());
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label("Color");
                    ui.color_edit_button_srgb(&mut editor.rgb);
                    ui.weak(format!(
                        "#{:02x}{:02x}{:02x}",
                        editor.rgb[0], editor.rgb[1], editor.rgb[2]
                    ));
                });

                ui.add_space(4.0);
                ui.weak("Quick presets:");
                ui.horizontal_wrapped(|ui| {
                    for &(name, rgb) in PRESET_COLORS {
                        if color_swatch(ui, rgb, editor.rgb == rgb)
                            .on_hover_text(name)
                            .clicked()
                        {
                            editor.rgb = rgb;
                            apply = true;
                        }
                    }
                });

                if !self.recent_colors.is_empty() {
                    ui.add_space(4.0);
                    ui.weak("Recent:");
                    ui.horizontal_wrapped(|ui| {
                        for &rgb in &self.recent_colors {
                            if color_swatch(ui, rgb, editor.rgb == rgb)
                                .on_hover_text(format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]))
                                .clicked()
                            {
                                editor.rgb = rgb;
                                apply = true;
                            }
                        }
                    });
                }

                if ui.input(|i| i.key_pressed(Key::Escape)) {
                    cancel = true;
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Apply").clicked() {
                        apply = true;
                    }
                    if ui
                        .add_enabled(editor.has_override, egui::Button::new("Reset Color"))
                        .clicked()
                    {
                        reset = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });

        if reset {
            commands.push(Command::SetContactColor {
                id: editor.id,
                color: None,
            });
        } else if apply {
            if !self.recent_colors.contains(&editor.rgb) {
                self.recent_colors.insert(0, editor.rgb);
                self.recent_colors.truncate(8);
            }
            commands.push(Command::SetContactColor {
                id: editor.id,
                color: Some(Color(editor.rgb)),
            });
        } else if open && !cancel {
            self.color_editor = Some(editor);
        }
    }
}

fn color_swatch(ui: &mut Ui, rgb: [u8; 3], selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
    let fill = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    let stroke = if selected || resp.hovered() {
        Stroke::new(2.0, Color32::WHITE)
    } else {
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(15, 20, 28, 220))
    };
    ui.painter().rect_filled(rect, CornerRadius::same(4), fill);
    ui.painter()
        .rect_stroke(rect, CornerRadius::same(4), stroke, egui::StrokeKind::Inside);
    resp
}

fn affiliation_short(aff: Affiliation) -> &'static str {
    match aff {
        Affiliation::Friendly => "FRD",
        Affiliation::Hostile => "HST",
        Affiliation::Neutral => "NEU",
        Affiliation::Unknown => "UNK",
    }
}
