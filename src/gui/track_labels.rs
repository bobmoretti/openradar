//! Visual 3x3 Label Editor with live sample preview, presets, Copy From..., Undo history,
//! syntax diagnostics, and clickable token chips.

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, Key, Layout, Modifiers, Pos2, Rect,
    RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use super::label_completion;
use super::{Command, Status, menu};
use crate::config::{CategoryLabels, IconSet, LabelGroup, LabelSlot, LabelsConfig};
use crate::label_template::{CompiledTemplate, LabelContext, LabelPreset, TOKEN_DOCS};

const MAX_UNDO: usize = 50;

const BG_SCOPE: Color32 = Color32::from_rgb(16, 22, 29);
const SLOT_BG: Color32 = Color32::from_rgb(24, 32, 42);
const SLOT_BG_HOVER: Color32 = Color32::from_rgb(30, 42, 56);
const SLOT_BG_SELECTED: Color32 = Color32::from_rgb(32, 52, 74);
const SLOT_BORDER: Color32 = Color32::from_rgb(52, 66, 82);
const SLOT_BORDER_SELECTED: Color32 = Color32::from_rgb(96, 174, 255);
const SLOT_BORDER_ERROR: Color32 = Color32::from_rgb(235, 85, 85);
const BADGE_HOVER: Color32 = Color32::from_rgb(245, 190, 80);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(238, 243, 248);
const TEXT_SECONDARY: Color32 = Color32::from_rgb(188, 200, 214);
const TEXT_DIMMED: Color32 = Color32::from_rgb(122, 134, 148);
const TEXT_OK: Color32 = Color32::from_rgb(106, 214, 138);
const TEXT_ERR: Color32 = Color32::from_rgb(242, 108, 108);

pub struct TrackLabelsWindow {
    pub open: bool,
    active_group: LabelGroup,
    selected_slot: LabelSlot,
    preview_hover: bool,
    undo_stack: Vec<LabelsConfig>,
    /// Tracks whether the current text-edit focus burst has already recorded an undo snapshot.
    typing_snapshot_taken: bool,
}

impl Default for TrackLabelsWindow {
    fn default() -> Self {
        Self {
            open: false,
            active_group: LabelGroup::FixedWingFriendly,
            selected_slot: LabelSlot::Right,
            preview_hover: false,
            undo_stack: Vec::new(),
            typing_snapshot_taken: false,
        }
    }
}

impl TrackLabelsWindow {
    pub fn show(&mut self, ui: &Ui, status: &Status, commands: &mut Vec<Command>) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        let original = status.config.labels.clone();
        let mut edited = original.clone();
        let mut changed = false;

        egui::Window::new("Label Editor")
            .open(&mut open)
            .resizable(true)
            .default_size(Vec2::new(580.0, 610.0))
            .min_size(Vec2::new(440.0, 480.0))
            .show(ui.ctx(), |ui| {
                // Allow Ctrl+Z to undo when no TextEdit currently owns keyboard focus.
                if !ui.ctx().egui_wants_keyboard_input()
                    && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z))
                    && let Some(prev) = self.undo_stack.pop()
                {
                    edited = prev;
                    self.typing_snapshot_taken = false;
                    changed = true;
                }

                self.category_tabs(ui, &edited);
                ui.add_space(4.0);
                changed |= self.toolbar(ui, &original, &mut edited);
                ui.separator();

                ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    self.grid_preview(ui, &edited, status.config.radar.icon_set);
                    ui.add_space(8.0);
                    changed |= self.slot_editor(ui, &original, &mut edited);
                    ui.add_space(8.0);
                    changed |= self.token_chips(ui, &original, &mut edited);
                });
            });

        self.open = open;
        if !changed || edited == original {
            return;
        }
        let mut next = status.config.clone();
        next.labels = edited;
        commands.push(Command::SetConfig(Box::new(next)));
    }

    fn push_undo(&mut self, snapshot: &LabelsConfig) {
        if self.undo_stack.last() == Some(snapshot) {
            return;
        }
        if self.undo_stack.len() >= MAX_UNDO {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(snapshot.clone());
    }

    fn category_tabs(&mut self, ui: &mut Ui, labels: &LabelsConfig) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for group in LabelGroup::ALL {
                let selected = self.active_group == group;
                let has_err = group_has_error(labels.group(group));
                let text = if has_err {
                    RichText::new(format!("{} !", group.label())).color(TEXT_ERR)
                } else {
                    RichText::new(group.label())
                };
                if ui.selectable_label(selected, text).clicked() && !selected {
                    self.active_group = group;
                    self.typing_snapshot_taken = false;
                }
            }
        });
    }

    fn toolbar(
        &mut self,
        ui: &mut Ui,
        original: &LabelsConfig,
        edited: &mut LabelsConfig,
    ) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            menu::submenu(ui, "Presets ▾", |ui| {
                for preset in LabelPreset::ALL {
                    menu::submenu(ui, preset.label(), |ui| {
                        if menu::item(ui, "Apply to Current Tab").clicked() {
                            self.push_undo(original);
                            self.typing_snapshot_taken = false;
                            *edited.group_mut(self.active_group) =
                                preset.category_labels(self.active_group);
                            changed = true;
                            ui.close();
                        }
                        if menu::item(ui, "Apply to All Tabs").clicked() {
                            self.push_undo(original);
                            self.typing_snapshot_taken = false;
                            *edited = preset.full_config();
                            changed = true;
                            ui.close();
                        }
                    });
                }
            });

            menu::submenu(ui, "Copy From ▾", |ui| {
                for other in LabelGroup::ALL {
                    if other == self.active_group {
                        continue;
                    }
                    if menu::item(ui, other.label()).clicked() {
                        self.push_undo(original);
                        self.typing_snapshot_taken = false;
                        let copied = edited.group(other).clone();
                        *edited.group_mut(self.active_group) = copied;
                        changed = true;
                        ui.close();
                    }
                }
            });

            let default_tab = LabelPreset::DefaultGci.category_labels(self.active_group);
            if ui
                .add_enabled(
                    edited.group(self.active_group) != &default_tab,
                    egui::Button::new("Reset Tab"),
                )
                .on_hover_text("Reset this category tab to Default GCI")
                .clicked()
            {
                self.push_undo(original);
                self.typing_snapshot_taken = false;
                *edited.group_mut(self.active_group) = default_tab;
                changed = true;
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let undo_label = if self.undo_stack.is_empty() {
                    "Undo".to_owned()
                } else {
                    format!("Undo ({})", self.undo_stack.len())
                };
                if ui
                    .add_enabled(!self.undo_stack.is_empty(), egui::Button::new(undo_label))
                    .on_hover_text("Undo last template change (Ctrl+Z)")
                    .clicked()
                    && let Some(prev) = self.undo_stack.pop()
                {
                    *edited = prev;
                    self.typing_snapshot_taken = false;
                    changed = true;
                }
            });
        });
        changed
    }

    fn grid_preview(&mut self, ui: &mut Ui, labels: &LabelsConfig, icon_set: IconSet) {
        let sample = LabelContext::sample(self.active_group);
        let category = labels.group(self.active_group);

        Frame::new()
            .fill(BG_SCOPE)
            .stroke(Stroke::new(1.0, SLOT_BORDER))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(8.0)
            .show(ui, |ui| {
                let avail_w = ui.available_width();
                let gap = 6.0;
                let cell_w = ((avail_w - gap * 2.0) / 3.0).max(96.0);
                let cell_h = 62.0;

                const ROWS: [[Option<LabelSlot>; 3]; 3] = [
                    [
                        Some(LabelSlot::TopLeft),
                        Some(LabelSlot::Top),
                        Some(LabelSlot::TopRight),
                    ],
                    [Some(LabelSlot::Left), None, Some(LabelSlot::Right)],
                    [
                        Some(LabelSlot::BottomLeft),
                        Some(LabelSlot::Bottom),
                        Some(LabelSlot::BottomRight),
                    ],
                ];

                for (r_idx, row) in ROWS.iter().enumerate() {
                    if r_idx > 0 {
                        ui.add_space(gap);
                    }
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for cell in row {
                            match cell {
                                Some(slot) => {
                                    self.slot_cell(
                                        ui,
                                        *slot,
                                        category,
                                        &sample,
                                        Vec2::new(cell_w, cell_h),
                                    );
                                }
                                None => {
                                    self.center_cell(ui, Vec2::new(cell_w, cell_h), icon_set);
                                }
                            }
                        }
                    });
                }
            });
    }

    fn slot_cell(
        &mut self,
        ui: &mut Ui,
        slot: LabelSlot,
        category: &CategoryLabels,
        sample: &LabelContext<'_>,
        size: Vec2,
    ) {
        let cfg = category.slot(slot);
        let selected = self.selected_slot == slot;
        let parsed = if cfg.format.trim().is_empty() {
            Ok(None)
        } else {
            CompiledTemplate::parse(&cfg.format).map(Some)
        };
        let has_err = parsed.is_err();

        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        if response.clicked() {
            self.selected_slot = slot;
            self.typing_snapshot_taken = false;
        }

        let bg = if selected {
            SLOT_BG_SELECTED
        } else if response.hovered() {
            SLOT_BG_HOVER
        } else {
            SLOT_BG
        };
        let border = if has_err {
            Stroke::new(1.5, SLOT_BORDER_ERROR)
        } else if selected {
            Stroke::new(1.5, SLOT_BORDER_SELECTED)
        } else {
            Stroke::new(1.0, SLOT_BORDER)
        };

        let painter = ui.painter_at(rect);
        painter.rect(rect, CornerRadius::same(4), bg, border, StrokeKind::Inside);

        // Subtle slot corner label + optional Hover-only badge.
        let header_font = FontId::proportional(9.5);
        painter.text(
            rect.left_top() + Vec2::new(5.0, 3.0),
            Align2::LEFT_TOP,
            slot.short_label(),
            header_font.clone(),
            if selected {
                SLOT_BORDER_SELECTED
            } else {
                TEXT_DIMMED
            },
        );
        if cfg.hover_only {
            painter.text(
                rect.right_top() + Vec2::new(-5.0, 3.0),
                Align2::RIGHT_TOP,
                "HOVER",
                header_font,
                BADGE_HOVER,
            );
        }

        // Render sample output inside the cell body.
        let body = Rect::from_min_max(
            Pos2::new(rect.left() + 6.0, rect.top() + 16.0),
            Pos2::new(rect.right() - 6.0, rect.bottom() - 4.0),
        );
        let body_painter = ui.painter_at(body);
        let mono = FontId::monospace(11.0);

        match parsed {
            Err(_) => {
                body_painter.text(
                    body.center(),
                    Align2::CENTER_CENTER,
                    "Syntax error",
                    FontId::proportional(11.0),
                    TEXT_ERR,
                );
            }
            Ok(None) => {
                body_painter.text(
                    body.center(),
                    Align2::CENTER_CENTER,
                    "—",
                    mono,
                    Color32::from_rgb(76, 88, 102),
                );
            }
            Ok(Some(tpl)) => {
                let lines = tpl.render(sample);
                if lines.is_empty() {
                    body_painter.text(
                        body.center(),
                        Align2::CENTER_CENTER,
                        "(empty)",
                        FontId::proportional(10.5),
                        TEXT_DIMMED,
                    );
                    return;
                }
                let dimmed = cfg.hover_only && !self.preview_hover;
                let line_h = 13.5;
                let total_h = lines.len().min(3) as f32 * line_h;
                let start_y = (body.center().y - total_h * 0.5).max(body.top());
                let (_, _, align_x, _) = slot.anchor_layout();
                let (x, h_align) = if align_x < 0.25 {
                    (body.left(), Align::LEFT)
                } else if align_x > 0.75 {
                    (body.right(), Align::RIGHT)
                } else {
                    (body.center().x, Align::Center)
                };

                for (i, line) in lines.iter().take(3).enumerate() {
                    let color = if dimmed {
                        TEXT_DIMMED
                    } else if i == 0 {
                        TEXT_PRIMARY
                    } else {
                        TEXT_SECONDARY
                    };
                    body_painter.text(
                        Pos2::new(x, start_y + i as f32 * line_h),
                        Align2([h_align, Align::TOP]),
                        line,
                        mono.clone(),
                        color,
                    );
                }
            }
        }
    }

    fn center_cell(&mut self, ui: &mut Ui, size: Vec2, icon_set: IconSet) {
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let painter = ui.painter_at(rect);
        let sym_center = Pos2::new(rect.center().x, rect.top() + 22.0);
        paint_sample_symbol(&painter, sym_center, self.active_group, icon_set);

        // Compact hover-preview toggle pinned at bottom of center cell.
        // Use `new_child` so this overlay doesn't mutate the parent horizontal row's cursor.
        let toggle_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 8.0, rect.bottom() - 22.0),
            Pos2::new(rect.right() - 8.0, rect.bottom() - 3.0),
        );
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(toggle_rect));
        child.centered_and_justified(|ui| {
            ui.toggle_value(&mut self.preview_hover, "Preview Hover")
                .on_hover_text("Toggle Hover / Selected preview for hover-only slots");
        });
    }

    fn slot_editor(
        &mut self,
        ui: &mut Ui,
        original: &LabelsConfig,
        edited: &mut LabelsConfig,
    ) -> bool {
        let mut changed = false;
        let slot_cfg = edited.group_mut(self.active_group).slot_mut(self.selected_slot);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} — {} Slot",
                    self.active_group.label(),
                    self.selected_slot.label()
                ))
                .strong(),
            );
            ui.add_space(8.0);
            if ui
                .checkbox(&mut slot_cfg.hover_only, "Hover / Selected only")
                .on_hover_text("Hide this slot until the contact is hovered or selected")
                .changed()
            {
                self.push_undo(original);
                self.typing_snapshot_taken = false;
                changed = true;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let is_empty = slot_cfg.format.is_empty() && !slot_cfg.hover_only;
                if ui
                    .add_enabled(!is_empty, egui::Button::new("Clear Slot").small())
                    .clicked()
                {
                    self.push_undo(original);
                    self.typing_snapshot_taken = false;
                    slot_cfg.format.clear();
                    slot_cfg.hover_only = false;
                    changed = true;
                }
            });
        });

        ui.add_space(4.0);

        let editor_id =
            ui.make_persistent_id(("label_editor_text", self.active_group, self.selected_slot));
        let completion = label_completion::show_with_completion(
            ui,
            editor_id,
            &mut slot_cfg.format,
            "Empty slot — type { for token suggestions or click chips below, e.g.\n{name}\n{fl} {spd}",
        );
        if completion.accepted.is_some() {
            self.push_undo(original);
            self.typing_snapshot_taken = false;
            changed = true;
        } else if completion.text_edit.response.changed() {
            if !self.typing_snapshot_taken {
                self.push_undo(original);
                self.typing_snapshot_taken = true;
            }
            changed = true;
        }
        if completion.text_edit.response.lost_focus() {
            self.typing_snapshot_taken = false;
        }

        // Syntax validation & live single-line summary.
        ui.add_space(2.0);
        if slot_cfg.format.trim().is_empty() {
            ui.weak("Empty slot (not drawn on scope).");
        } else {
            match CompiledTemplate::parse(&slot_cfg.format) {
                Ok(tpl) => {
                    let sample = LabelContext::sample(self.active_group);
                    let preview = tpl.render(&sample).join("  |  ");
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Valid").color(TEXT_OK).strong());
                        ui.weak("Sample:");
                        ui.label(RichText::new(preview).monospace());
                    });
                }
                Err(err) => {
                    ui.label(RichText::new(format!("Syntax error: {err}")).color(TEXT_ERR));
                }
            }
        }

        changed
    }

    fn token_chips(
        &mut self,
        ui: &mut Ui,
        original: &LabelsConfig,
        edited: &mut LabelsConfig,
    ) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Insert Token").strong());
            ui.weak("(format specs supported: {hdg:03}, {mach:.2}, {be_rng:.1f})");
        });
        ui.add_space(2.0);

        const GROUPS: [&str; 4] = ["Identity", "Kinematics", "Tactical", "Conditionals"];
        for cat in GROUPS {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(78.0, 18.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.weak(cat);
                    },
                );
                for doc in TOKEN_DOCS.iter().filter(|d| d.category == cat) {
                    let chip = ui
                        .add(egui::Button::new(RichText::new(doc.label).monospace().size(11.0)).small())
                        .on_hover_text(format!("Insert {}\nExample: {}", doc.snippet, doc.example));
                    if chip.clicked() {
                        self.push_undo(original);
                        self.typing_snapshot_taken = false;
                        let fmt = &mut edited
                            .group_mut(self.active_group)
                            .slot_mut(self.selected_slot)
                            .format;
                        if !fmt.is_empty() && !fmt.ends_with([' ', '\n', '\t']) {
                            fmt.push(' ');
                        }
                        fmt.push_str(doc.snippet);
                        changed = true;
                    }
                }
            });
        }
        changed
    }
}

fn group_has_error(cat: &CategoryLabels) -> bool {
    LabelSlot::ALL.iter().any(|&slot| {
        let fmt = &cat.slot(slot).format;
        !fmt.trim().is_empty() && CompiledTemplate::parse(fmt).is_err()
    })
}

fn paint_sample_symbol(
    painter: &egui::Painter,
    center: Pos2,
    group: LabelGroup,
    icon_set: IconSet,
) {
    let blue = Color32::from_rgb(0x42, 0xb8, 0xff);
    let red = Color32::from_rgb(0xff, 0x4b, 0x55);
    let yellow = Color32::from_rgb(0xff, 0xc9, 0x47);
    let color = match group {
        LabelGroup::FixedWingFriendly | LabelGroup::RotaryWing | LabelGroup::Sea => blue,
        LabelGroup::FixedWingHostile | LabelGroup::Ground => red,
        LabelGroup::Missile | LabelGroup::Other => yellow,
    };
    let stroke = Stroke::new(2.0, color);
    let r = 9.0_f32;

    if icon_set == IconSet::Classic {
        match group {
            LabelGroup::FixedWingFriendly | LabelGroup::FixedWingHostile => {
                let rect = Rect::from_center_size(center, Vec2::splat(r * 1.7));
                painter.rect_stroke(rect, CornerRadius::ZERO, stroke, StrokeKind::Middle);
                painter.circle_filled(center, 1.8, color);
            }
            LabelGroup::RotaryWing => {
                let rect = Rect::from_center_size(center, Vec2::splat(r * 1.7));
                painter.rect_stroke(rect, CornerRadius::ZERO, stroke, StrokeKind::Middle);
                painter.line_segment(
                    [center + Vec2::new(-4.5, -3.5), center + Vec2::new(4.5, -3.5)],
                    Stroke::new(1.5, color),
                );
            }
            LabelGroup::Missile => {
                let pts = vec![
                    center + Vec2::new(0.0, -7.0),
                    center + Vec2::new(7.0, 0.0),
                    center + Vec2::new(0.0, 7.0),
                    center + Vec2::new(-7.0, 0.0),
                ];
                painter.add(egui::Shape::closed_line(pts, stroke));
            }
            LabelGroup::Ground => {
                painter.circle_stroke(center, r * 0.85, stroke);
                painter.circle_filled(center, 1.6, color);
            }
            LabelGroup::Sea => {
                let hull = vec![
                    center + Vec2::new(-9.0, 0.0),
                    center + Vec2::new(9.0, 0.0),
                    center + Vec2::new(5.5, 5.5),
                    center + Vec2::new(-5.5, 5.5),
                ];
                painter.add(egui::Shape::closed_line(hull, stroke));
                painter.line_segment(
                    [center + Vec2::new(0.0, 0.0), center + Vec2::new(0.0, -7.5)],
                    Stroke::new(1.6, color),
                );
            }
            LabelGroup::Other => {
                let pts = vec![
                    center + Vec2::new(0.0, -7.0),
                    center + Vec2::new(8.0, 4.0),
                    center + Vec2::new(-8.0, 4.0),
                ];
                painter.add(egui::Shape::closed_line(pts, stroke));
            }
        }
        return;
    }

    let skirt = if icon_set == IconSet::Ntds { 0.0 } else { 3.5 };
    match group {
        LabelGroup::FixedWingFriendly | LabelGroup::RotaryWing => {
            // Semicircular top arch (plus optional skirts for Modern) + center dot.
            let mut pts: Vec<Pos2> = (0..=12)
                .map(|i| {
                    let a = std::f32::consts::PI * (i as f32 / 12.0);
                    center + Vec2::new(-a.cos() * r, -a.sin() * r)
                })
                .collect();
            if skirt > 0.0 {
                pts.insert(0, center + Vec2::new(-r, skirt));
                pts.push(center + Vec2::new(r, skirt));
            }
            painter.add(egui::Shape::line(pts, stroke));
            painter.circle_filled(center, 1.8, color);
            if group == LabelGroup::RotaryWing {
                painter.line_segment(
                    [center + Vec2::new(-4.5, -3.5), center + Vec2::new(4.5, -3.5)],
                    Stroke::new(1.5, color),
                );
            }
        }
        LabelGroup::FixedWingHostile => {
            let mut pts = vec![
                center + Vec2::new(-r, 0.0),
                center + Vec2::new(0.0, -r),
                center + Vec2::new(r, 0.0),
            ];
            if skirt > 0.0 {
                pts.insert(0, center + Vec2::new(-r, skirt));
                pts.push(center + Vec2::new(r, skirt));
            }
            painter.add(egui::Shape::line(pts, stroke));
            painter.circle_filled(center, 1.8, color);
        }
        LabelGroup::Missile => {
            if icon_set == IconSet::Ntds {
                painter.line_segment(
                    [center + Vec2::new(0.0, -8.5), center + Vec2::new(0.0, 7.5)],
                    stroke,
                );
                painter.add(egui::Shape::line(
                    vec![
                        center + Vec2::new(-5.5, -1.5),
                        center + Vec2::new(0.0, -8.5),
                        center + Vec2::new(5.5, -1.5),
                    ],
                    stroke,
                ));
            } else {
                let pts = vec![
                    center + Vec2::new(0.0, -9.0),
                    center + Vec2::new(5.0, 7.0),
                    center + Vec2::new(0.0, 3.0),
                    center + Vec2::new(-5.0, 7.0),
                ];
                painter.add(egui::Shape::closed_line(pts, stroke));
            }
        }
        LabelGroup::Ground => {
            let pts = vec![
                center + Vec2::new(0.0, -9.0),
                center + Vec2::new(9.0, 0.0),
                center + Vec2::new(0.0, 9.0),
                center + Vec2::new(-9.0, 0.0),
            ];
            painter.add(egui::Shape::closed_line(pts, stroke));
            if icon_set == IconSet::Ntds {
                painter.line_segment(
                    [center + Vec2::new(-6.0, 10.5), center + Vec2::new(6.0, 10.5)],
                    Stroke::new(1.5, color),
                );
            }
        }
        LabelGroup::Sea => {
            painter.circle_stroke(center, 8.0, stroke);
            if icon_set == IconSet::Ntds {
                painter.circle_filled(center, 1.8, color);
            } else {
                painter.line_segment(
                    [center + Vec2::new(-5.0, 0.0), center + Vec2::new(5.0, 0.0)],
                    Stroke::new(1.5, color),
                );
            }
        }
        LabelGroup::Other => {
            let pts = vec![
                center + Vec2::new(0.0, -7.5),
                center + Vec2::new(7.5, 0.0),
                center + Vec2::new(0.0, 7.5),
                center + Vec2::new(-7.5, 0.0),
            ];
            painter.add(egui::Shape::closed_line(pts, stroke));
        }
    }
}
