//! Visual 3x3 Label Editor with live sample preview, presets, Copy From..., Undo history,
//! syntax diagnostics, and clickable token chips.

use egui::{
    Align, Align2, Area, Color32, CornerRadius, FontId, Frame, Id, Key, Layout, Modifiers, Order,
    Pos2, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2,
    text::{CCursor, CCursorRange},
};

use super::{Command, Status, menu};
use crate::config::{CategoryLabels, LabelGroup, LabelSlot, LabelsConfig};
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

const POPUP_BG: Color32 = Color32::from_rgb(20, 27, 35);
const POPUP_ROW_SELECTED: Color32 = Color32::from_rgb(46, 84, 130);
const POPUP_ROW_HOVER: Color32 = Color32::from_rgb(34, 54, 78);

pub struct TrackLabelsWindow {
    pub open: bool,
    active_group: LabelGroup,
    selected_slot: LabelSlot,
    preview_hover: bool,
    undo_stack: Vec<LabelsConfig>,
    /// Tracks whether the current text-edit focus burst has already recorded an undo snapshot.
    typing_snapshot_taken: bool,
    /// Highlighted row in the `{` autocomplete popup.
    completion_index: usize,
    /// Last query string inside `{...` used to reset selection when the prefix changes.
    completion_last_query: String,
    /// If the user pressed Escape, suppresses reopening for the same `(group, slot, open_brace)`.
    completion_dismissed_at: Option<(LabelGroup, LabelSlot, usize)>,
    /// Previous frame's popup screen rect so clicking a suggestion keeps the popup alive across pointer-down.
    completion_popup_rect: Option<Rect>,
    /// Remembered caret character index & popup screen anchor while clicking a suggestion.
    completion_last_cursor: Option<usize>,
    completion_anchor_pos: Option<Pos2>,
    /// True for one frame after Up/Down keyboard navigation so the highlighted row scrolls into view.
    completion_scroll_to_selected: bool,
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
            completion_index: 0,
            completion_last_query: String::new(),
            completion_dismissed_at: None,
            completion_popup_rect: None,
            completion_last_cursor: None,
            completion_anchor_pos: None,
            completion_scroll_to_selected: false,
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
                    self.grid_preview(ui, &edited);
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

    fn grid_preview(&mut self, ui: &mut Ui, labels: &LabelsConfig) {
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
                                    self.center_cell(ui, Vec2::new(cell_w, cell_h));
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

    fn center_cell(&mut self, ui: &mut Ui, size: Vec2) {
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let painter = ui.painter_at(rect);
        let sym_center = Pos2::new(rect.center().x, rect.top() + 22.0);
        paint_sample_symbol(&painter, sym_center, self.active_group);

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

        let editor_id = ui.make_persistent_id(("label_editor_text", self.active_group, self.selected_slot));
        let editor_focused_before = ui.ctx().memory(|m| m.has_focus(editor_id));
        let pre_cursor_char: Option<usize> = TextEdit::load_state(ui.ctx(), editor_id)
            .and_then(|s| s.cursor.char_range())
            .map(|r| r.primary.index.into());

        // Handle autocomplete keyboard navigation & Tab/Enter acceptance BEFORE TextEdit
        // consumes those keys, so Tab never steals focus and Enter never inserts a newline.
        if editor_focused_before
            && let Some(cursor_idx) = pre_cursor_char
            && let Some(span) = active_completion_span(&slot_cfg.format, cursor_idx)
            && self.completion_dismissed_at
                != Some((self.active_group, self.selected_slot, span.open_brace))
        {
            if span.query != self.completion_last_query {
                self.completion_index = 0;
                self.completion_last_query = span.query.clone();
            }
            self.completion_index = self.completion_index.min(span.items.len() - 1);

            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.completion_dismissed_at =
                    Some((self.active_group, self.selected_slot, span.open_brace));
                self.completion_popup_rect = None;
            } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
                self.completion_index = (self.completion_index + 1) % span.items.len();
                self.completion_scroll_to_selected = true;
            } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
                self.completion_index =
                    (self.completion_index + span.items.len() - 1) % span.items.len();
                self.completion_scroll_to_selected = true;
            } else if ui.input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::Tab) || i.consume_key(Modifiers::NONE, Key::Enter)
            }) {
                let item = &span.items[self.completion_index];
                self.push_undo(original);
                self.typing_snapshot_taken = false;
                let new_caret = apply_completion(&mut slot_cfg.format, &span, item);
                set_editor_cursor(ui.ctx(), editor_id, new_caret);
                ui.ctx().memory_mut(|m| m.request_focus(editor_id));
                self.completion_last_query.clear();
                self.completion_index = 0;
                self.completion_dismissed_at = None;
                self.completion_popup_rect = None;
                changed = true;
            }
        }

        let output = TextEdit::multiline(&mut slot_cfg.format)
            .id(editor_id)
            .code_editor()
            .desired_rows(3)
            .desired_width(f32::INFINITY)
            .hint_text(
                "Empty slot — type { for token suggestions or click chips below, e.g.\n{name}\n{fl} {spd}",
            )
            .show(ui);
        let resp = output.response;
        if resp.changed() {
            if !self.typing_snapshot_taken {
                self.push_undo(original);
                self.typing_snapshot_taken = true;
            }
            self.completion_dismissed_at = None;
            changed = true;
        }
        if resp.lost_focus() {
            self.typing_snapshot_taken = false;
        }

        // Compute active completion state and render floating suggestions popup under the caret.
        let editor_focused_now = resp.has_focus();
        let pointer_in_popup = self.completion_popup_rect.is_some_and(|rect| {
            ui.ctx()
                .pointer_latest_pos()
                .is_some_and(|p| rect.contains(p))
        });

        if editor_focused_now
            && let Some(range) = output.cursor_range
        {
            self.completion_last_cursor = Some(range.primary.index.into());
            let cursor_rect = output.galley.pos_from_cursor(range.primary);
            self.completion_anchor_pos =
                Some(output.galley_pos + cursor_rect.left_bottom().to_vec2() + Vec2::new(0.0, 2.0));
        }

        let active_cursor: Option<usize> = if editor_focused_now {
            output.cursor_range.map(|r| r.primary.index.into())
        } else if pointer_in_popup {
            self.completion_last_cursor
        } else {
            None
        };

        let mut next_popup_rect = None;
        if let Some(cursor_idx) = active_cursor
            && let Some(span) = active_completion_span(&slot_cfg.format, cursor_idx)
            && self.completion_dismissed_at
                != Some((self.active_group, self.selected_slot, span.open_brace))
        {
            if span.query != self.completion_last_query {
                self.completion_index = 0;
                self.completion_last_query = span.query.clone();
            }
            self.completion_index = self.completion_index.min(span.items.len() - 1);

            let anchor = self
                .completion_anchor_pos
                .unwrap_or_else(|| Pos2::new(resp.rect.left(), resp.rect.bottom() + 2.0));
            let (popup_rect, accepted) = self.show_completion_popup(ui.ctx(), editor_id, anchor, &span);
            next_popup_rect = Some(popup_rect);

            if let Some(idx) = accepted {
                let item = &span.items[idx];
                self.push_undo(original);
                self.typing_snapshot_taken = false;
                let new_caret = apply_completion(&mut slot_cfg.format, &span, item);
                set_editor_cursor(ui.ctx(), editor_id, new_caret);
                ui.ctx().memory_mut(|m| m.request_focus(editor_id));
                self.completion_last_query.clear();
                self.completion_index = 0;
                self.completion_dismissed_at = None;
                next_popup_rect = None;
                changed = true;
            }
        } else if !editor_focused_now && !pointer_in_popup {
            self.completion_last_cursor = None;
        }
        self.completion_popup_rect = next_popup_rect;
        self.completion_scroll_to_selected = false;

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

    fn show_completion_popup(
        &mut self,
        ctx: &egui::Context,
        editor_id: Id,
        anchor: Pos2,
        span: &CompletionSpan,
    ) -> (Rect, Option<usize>) {
        let popup_w = 340.0_f32;
        let screen = ctx.content_rect();
        let x = anchor
            .x
            .min((screen.right() - popup_w - 8.0).max(screen.left() + 8.0))
            .max(screen.left() + 8.0);
        let y = anchor.y.min((screen.bottom() - 120.0).max(screen.top() + 8.0));

        let mut accepted = None;
        let area_resp = Area::new(editor_id.with("completion_popup"))
            .order(Order::Foreground)
            .fixed_pos(Pos2::new(x, y))
            .interactable(true)
            .show(ctx, |ui| {
                Frame::popup(ui.style())
                    .fill(POPUP_BG)
                    .stroke(Stroke::new(1.0, SLOT_BORDER_SELECTED))
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(4.0)
                    .show(ui, |ui| {
                        ui.set_width(popup_w);
                        ScrollArea::vertical()
                            .max_height(210.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                for (idx, item) in span.items.iter().enumerate() {
                                    let is_selected = idx == self.completion_index;
                                    let row_h = 22.0;
                                    let (row_rect, row_resp) = ui.allocate_exact_size(
                                        Vec2::new(ui.available_width(), row_h),
                                        Sense::click(),
                                    );
                                    if row_resp.hovered() {
                                        self.completion_index = idx;
                                    }
                                    if row_resp.clicked() {
                                        accepted = Some(idx);
                                    }
                                    if is_selected && self.completion_scroll_to_selected {
                                        row_resp.scroll_to_me(None);
                                    }

                                    let bg = if is_selected {
                                        POPUP_ROW_SELECTED
                                    } else if row_resp.hovered() {
                                        POPUP_ROW_HOVER
                                    } else {
                                        Color32::TRANSPARENT
                                    };
                                    let painter = ui.painter_at(row_rect);
                                    if bg != Color32::TRANSPARENT {
                                        painter.rect_filled(row_rect, CornerRadius::same(3), bg);
                                    }

                                    let cy = row_rect.center().y;
                                    let token_color = if is_selected {
                                        Color32::WHITE
                                    } else {
                                        TEXT_PRIMARY
                                    };
                                    let detail_color = if is_selected {
                                        Color32::from_rgb(218, 232, 248)
                                    } else {
                                        TEXT_DIMMED
                                    };
                                    painter.text(
                                        Pos2::new(row_rect.left() + 6.0, cy),
                                        Align2::LEFT_CENTER,
                                        &item.display,
                                        FontId::monospace(11.5),
                                        token_color,
                                    );
                                    painter.text(
                                        Pos2::new(row_rect.right() - 6.0, cy),
                                        Align2::RIGHT_CENTER,
                                        item.detail,
                                        FontId::proportional(10.5),
                                        detail_color,
                                    );
                                }
                            });
                        ui.separator();
                        ui.label(
                            RichText::new("Tab / Enter insert  •  ↑↓ select  •  Esc close")
                                .size(10.0)
                                .color(TEXT_DIMMED),
                        );
                    });
            });

        (area_resp.response.rect, accepted)
    }
}

struct CompletionItem {
    insert: String,
    display: String,
    detail: &'static str,
    /// Bytes from the end of `insert` where the caret should land (0 = right after `insert`).
    cursor_back_bytes: usize,
}

struct CompletionSpan {
    replace_start: usize,
    replace_end: usize,
    open_brace: usize,
    query: String,
    items: Vec<CompletionItem>,
}

const NUMERIC_TOKENS: &[&str] = &[
    "fl", "alt_ft", "alt_m", "alt_k", "mach", "cas", "tas", "hdg", "be_brg", "be_rng", "fuel",
    "health",
];

const FORMAT_SPEC_SUGGESTIONS: &[(&str, &str)] = &[
    ("03", "Zero-pad to 3 digits (e.g. 045)"),
    (".0", "Round to integer (e.g. 42)"),
    (".1", "1 decimal place (e.g. 42.4)"),
    (".2", "2 decimal places (e.g. 0.86)"),
    (".1f", "Fixed 1 decimal (e.g. 42.4)"),
    ("04.0", "Zero-pad to 4 digits (e.g. 0240)"),
];

fn char_to_byte_index(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(byte_idx, _)| byte_idx)
}

fn set_editor_cursor(ctx: &egui::Context, editor_id: Id, char_idx: usize) {
    if let Some(mut state) = TextEdit::load_state(ctx, editor_id) {
        state
            .cursor
            .set_char_range(Some(CCursorRange::one(CCursor::new(char_idx))));
        state.store(ctx, editor_id);
    }
}

/// Detects an active `{...` token or format-specifier span immediately before `cursor_char_idx`
/// and returns ranked completion suggestions.
fn active_completion_span(text: &str, cursor_char_idx: usize) -> Option<CompletionSpan> {
    let cursor_byte = char_to_byte_index(text, cursor_char_idx);
    let before = &text[..cursor_byte];

    let mut open_brace = None;
    for (idx, ch) in before.char_indices().rev() {
        match ch {
            '{' => {
                open_brace = Some(idx);
                break;
            }
            '}' | '\n' | '\r' => return None,
            _ => {}
        }
    }
    let open_brace = open_brace?;

    // Even number of consecutive `{` means an escaped literal `{{`, not an open token.
    let leading_braces = before[..=open_brace]
        .bytes()
        .rev()
        .take_while(|&b| b == b'{')
        .count();
    if leading_braces % 2 == 0 {
        return None;
    }

    let typed = &text[open_brace + 1..cursor_byte];
    let trailing_close = usize::from(text[cursor_byte..].starts_with('}'));

    // Mode 1: Format specifier suggestions after `{token:`.
    if let Some(colon_rel) = typed.find(':') {
        if typed.starts_with('?') {
            // Inside conditional body text (`{?be:...`); nested `{` is handled by scanning backwards.
            return None;
        }
        let token_name = typed[..colon_rel].trim().to_ascii_lowercase();
        if !NUMERIC_TOKENS.contains(&token_name.as_str()) {
            return None;
        }
        let spec_prefix = &typed[colon_rel + 1..];
        if spec_prefix.chars().any(char::is_whitespace) {
            return None;
        }
        let prefix_lower = spec_prefix.to_ascii_lowercase();
        let items: Vec<CompletionItem> = FORMAT_SPEC_SUGGESTIONS
            .iter()
            .filter(|(spec, _)| spec.to_ascii_lowercase().starts_with(&prefix_lower))
            .map(|(spec, detail)| CompletionItem {
                insert: format!("{spec}}}"),
                display: format!(":{spec}"),
                detail,
                cursor_back_bytes: 0,
            })
            .collect();
        if items.is_empty() {
            return None;
        }
        return Some(CompletionSpan {
            replace_start: open_brace + 1 + colon_rel + 1,
            replace_end: cursor_byte + trailing_close,
            open_brace,
            query: typed.to_owned(),
            items,
        });
    }

    if typed.chars().any(char::is_whitespace) {
        return None;
    }

    // Mode 2: Conditional completion after `{?`.
    if let Some(cond_query) = typed.strip_prefix('?') {
        let q = cond_query.to_ascii_lowercase();
        let mut items = Vec::new();
        for doc in TOKEN_DOCS.iter().filter(|d| d.snippet.starts_with("{?")) {
            if q.is_empty()
                || doc.label.to_ascii_lowercase().contains(&q)
                || doc.snippet.to_ascii_lowercase().contains(&q)
            {
                items.push(CompletionItem {
                    insert: doc.snippet.to_owned(),
                    display: doc.snippet.to_owned(),
                    detail: doc.example,
                    cursor_back_bytes: 0,
                });
            }
        }
        for doc in TOKEN_DOCS.iter().filter(|d| !d.snippet.starts_with("{?")) {
            let lbl = doc.label.to_ascii_lowercase();
            if q.is_empty() || lbl.starts_with(&q) || lbl.contains(&q) {
                items.push(CompletionItem {
                    insert: format!("{{?{}:}}", doc.label),
                    display: format!("{{?{}:...}}", doc.label),
                    detail: doc.example,
                    cursor_back_bytes: 1,
                });
            }
        }
        if items.is_empty() {
            return None;
        }
        return Some(CompletionSpan {
            replace_start: open_brace,
            replace_end: cursor_byte + trailing_close,
            open_brace,
            query: typed.to_owned(),
            items,
        });
    }

    // Mode 3: Standard token & conditional suggestions after `{`.
    let q = typed.to_ascii_lowercase();
    let mut ranked: Vec<(u8, CompletionItem)> = Vec::new();
    for doc in TOKEN_DOCS {
        let rank = if q.is_empty() || doc.label.to_ascii_lowercase().starts_with(&q) {
            0
        } else if doc.snippet.to_ascii_lowercase().contains(&q) {
            1
        } else if doc.example.to_ascii_lowercase().contains(&q) {
            2
        } else {
            continue;
        };
        ranked.push((
            rank,
            CompletionItem {
                insert: doc.snippet.to_owned(),
                display: doc.snippet.to_owned(),
                detail: doc.example,
                cursor_back_bytes: 0,
            },
        ));
    }
    if ranked.is_empty() {
        return None;
    }
    ranked.sort_by_key(|(rank, _)| *rank);
    Some(CompletionSpan {
        replace_start: open_brace,
        replace_end: cursor_byte + trailing_close,
        open_brace,
        query: typed.to_owned(),
        items: ranked.into_iter().map(|(_, item)| item).collect(),
    })
}

/// Replaces `span` with `item` and returns the new caret position in characters.
fn apply_completion(text: &mut String, span: &CompletionSpan, item: &CompletionItem) -> usize {
    text.replace_range(span.replace_start..span.replace_end, &item.insert);
    let caret_byte = span.replace_start + item.insert.len() - item.cursor_back_bytes;
    text[..caret_byte].chars().count()
}

fn group_has_error(cat: &CategoryLabels) -> bool {
    LabelSlot::ALL.iter().any(|&slot| {
        let fmt = &cat.slot(slot).format;
        !fmt.trim().is_empty() && CompiledTemplate::parse(fmt).is_err()
    })
}

fn paint_sample_symbol(painter: &egui::Painter, center: Pos2, group: LabelGroup) {
    match group {
        LabelGroup::FixedWingFriendly => {
            let color = Color32::from_rgb(0x42, 0xb8, 0xff);
            painter.circle_stroke(center, 9.0, Stroke::new(2.0, color));
            painter.line_segment(
                [center + Vec2::new(0.0, -9.0), center + Vec2::new(0.0, -16.0)],
                Stroke::new(1.5, color),
            );
        }
        LabelGroup::FixedWingHostile => {
            let color = Color32::from_rgb(0xff, 0x4b, 0x55);
            let pts = vec![
                center + Vec2::new(0.0, -10.0),
                center + Vec2::new(10.0, 0.0),
                center + Vec2::new(0.0, 10.0),
                center + Vec2::new(-10.0, 0.0),
            ];
            painter.add(egui::Shape::closed_line(pts, Stroke::new(2.0, color)));
        }
        LabelGroup::RotaryWing => {
            let color = Color32::from_rgb(0x42, 0xb8, 0xff);
            let pts = vec![
                center + Vec2::new(0.0, -9.0),
                center + Vec2::new(9.0, 8.0),
                center + Vec2::new(-9.0, 8.0),
            ];
            painter.add(egui::Shape::closed_line(pts, Stroke::new(2.0, color)));
        }
        LabelGroup::Missile => {
            let color = Color32::from_rgb(0xff, 0xc9, 0x47);
            let pts = vec![
                center + Vec2::new(0.0, -9.0),
                center + Vec2::new(5.0, 7.0),
                center + Vec2::new(0.0, 3.0),
                center + Vec2::new(-5.0, 7.0),
            ];
            painter.add(egui::Shape::closed_line(pts, Stroke::new(2.0, color)));
        }
        LabelGroup::Ground => {
            let color = Color32::from_rgb(0xff, 0x4b, 0x55);
            let r = Rect::from_center_size(center, Vec2::splat(14.0));
            painter.rect_stroke(r, CornerRadius::ZERO, Stroke::new(2.0, color), StrokeKind::Middle);
        }
        LabelGroup::Sea => {
            let color = Color32::from_rgb(0x42, 0xb8, 0xff);
            painter.circle_stroke(center, 8.0, Stroke::new(2.0, color));
            painter.line_segment(
                [center + Vec2::new(-8.0, 0.0), center + Vec2::new(8.0, 0.0)],
                Stroke::new(1.5, color),
            );
        }
        LabelGroup::Other => {
            let color = Color32::from_rgb(0xff, 0xc9, 0x47);
            let r = Rect::from_center_size(center, Vec2::splat(13.0));
            painter.rect_stroke(r, CornerRadius::same(2), Stroke::new(2.0, color), StrokeKind::Middle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_and_filters_token_completions_on_brace() {
        let all = active_completion_span("{", 1).expect("bare { triggers all tokens");
        assert_eq!(all.items.len(), TOKEN_DOCS.len());

        let hdg = active_completion_span("{name}\n{hd", 10).expect("prefix {hd matches hdg");
        assert_eq!(hdg.items[0].insert, "{hdg}");

        // Escaped `{{` should not trigger autocomplete.
        assert!(active_completion_span("{{", 2).is_none());
        // Closed token should not trigger autocomplete.
        assert!(active_completion_span("{name} ", 7).is_none());
    }

    #[test]
    fn replaces_existing_closing_brace_and_supports_nested_and_format_specs() {
        let mut s = "{na}".to_owned();
        let span = active_completion_span(&s, 3).unwrap();
        let caret = apply_completion(&mut s, &span, &span.items[0]);
        assert_eq!(s, "{name}");
        assert_eq!(caret, "{name}".chars().count());

        // Inside conditional body `{?be:BE {`, inner `{` triggers normal token completions.
        let mut nested = "{?be:BE {b".to_owned();
        let n_span = active_completion_span(&nested, nested.chars().count()).unwrap();
        assert_eq!(n_span.items[0].insert, "{be}");
        let _ = apply_completion(&mut nested, &n_span, &n_span.items[0]);
        assert_eq!(nested, "{?be:BE {be}");

        // Format specifier suggestions after `{hdg:`.
        let mut fmt = "{hdg:0".to_owned();
        let f_span = active_completion_span(&fmt, fmt.chars().count()).unwrap();
        assert_eq!(f_span.items[0].display, ":03");
        let _ = apply_completion(&mut fmt, &f_span, &f_span.items[0]);
        assert_eq!(fmt, "{hdg:03}");

        // Conditional prefix `{?hd` puts caret between `:` and `}`.
        let mut cond = "{?hd".to_owned();
        let c_span = active_completion_span(&cond, cond.chars().count()).unwrap();
        assert_eq!(c_span.items[0].insert, "{?hdg:}");
        let caret = apply_completion(&mut cond, &c_span, &c_span.items[0]);
        assert_eq!(cond, "{?hdg:}");
        assert_eq!(caret, "{?hdg:".chars().count());
    }
}
