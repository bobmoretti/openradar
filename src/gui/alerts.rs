//! Compact GCI Threat Alerts overlay docked at the top-right of the scope so an overworked
//! controller is immediately warned about critical or locked friendly flights (even offscreen).

use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Id, Label, Layout, Margin, Order, Pos2, Rect,
    RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use super::hud::{aspect_color, draw_aspect_arrow, tier_colors};
use super::{Command, Status};
use crate::threats::{GciAlert, ThreatTier};

const PANEL_MARGIN: Margin = Margin::symmetric(9, 7);
const DEFAULT_MIN_WIDTH: f32 = 296.0;
const DEFAULT_MAX_WIDTH: f32 = 400.0;
const MIN_RESIZE_WIDTH: f32 = 240.0;
const MAX_RESIZE_WIDTH: f32 = 760.0;

#[derive(Default)]
pub struct Alerts {
    collapsed: bool,
    /// User-dragged inner width (`None` = auto-fit between `DEFAULT_MIN_WIDTH` and `DEFAULT_MAX_WIDTH`).
    width: Option<f32>,
}

impl Alerts {
    pub fn show(&mut self, ui: &mut Ui, status: &Status, commands: &mut Vec<Command>) {
        if !status.config.threats.alerts_enabled || status.gci_alerts.is_empty() {
            return;
        }

        let top_tier = status
            .gci_alerts
            .iter()
            .map(|a| a.threat.tier)
            .max()
            .unwrap_or(ThreatTier::High);
        let any_locked = status.gci_alerts.iter().any(|a| a.threat.locked_on_ref);
        let (accent, _, _) = tier_colors(top_tier);
        let [ar, ag, ab, _] = accent.to_array();
        let border_alpha = if any_locked || top_tier == ThreatTier::Critical {
            215
        } else {
            150
        };

        let frame = Frame::NONE
            .fill(Color32::from_rgba_unmultiplied(11, 15, 22, 232))
            .stroke(Stroke::new(
                1.2,
                Color32::from_rgba_unmultiplied(ar, ag, ab, border_alpha),
            ))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(PANEL_MARGIN);

        let max_width = (ui.available_rect_before_wrap().width() - 32.0)
            .clamp(MIN_RESIZE_WIDTH, MAX_RESIZE_WIDTH);

        egui::Area::new(Id::NULL.with("gci threat alerts"))
            .anchor(Align2::RIGHT_TOP, Vec2::new(-10.0, 34.0))
            .order(Order::Middle)
            .interactable(true)
            .show(ui.ctx(), |ui| {
                let frame_resp = frame.show(ui, |ui| {
                    if self.collapsed {
                        ui.set_min_width(150.0);
                        ui.set_max_width(DEFAULT_MAX_WIDTH);
                    } else if let Some(w) = self.width {
                        let clamped = w.clamp(MIN_RESIZE_WIDTH, max_width);
                        self.width = Some(clamped);
                        ui.set_width(clamped);
                    } else {
                        ui.set_min_width(DEFAULT_MIN_WIDTH);
                        ui.set_max_width(DEFAULT_MAX_WIDTH);
                    }

                    // Header row.
                    let total = status.gci_alerts_total.max(status.gci_alerts.len());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("\u{26a0} THREAT ALERTS ({total})"))
                                .strong()
                                .size(12.0)
                                .color(accent),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let toggle = if self.collapsed { "+" } else { "\u{2212}" };
                            if ui
                                .small_button(toggle)
                                .on_hover_text(if self.collapsed {
                                    "Expand GCI Threat Alerts"
                                } else {
                                    "Collapse GCI Threat Alerts"
                                })
                                .clicked()
                            {
                                self.collapsed = !self.collapsed;
                            }
                            let mode = status.config.threats.alert_beacons;
                            let key_hint = status
                                .config
                                .keys
                                .cycle_alert_beacons
                                .first()
                                .map(|c| format!(" ({c})"))
                                .unwrap_or_default();
                            if ui
                                .small_button(
                                    RichText::new(mode.short_label())
                                        .monospace()
                                        .size(10.0),
                                )
                                .on_hover_text(format!(
                                    "Alert Beacons: {} — click or press{} to cycle (Off / Borders / Everywhere)",
                                    mode.label(),
                                    key_hint
                                ))
                                .clicked()
                            {
                                commands.push(Command::CycleAlertBeacons);
                            }
                        });
                    });

                    if self.collapsed {
                        return;
                    }

                    ui.add_space(4.0);
                    for (idx, alert) in status.gci_alerts.iter().enumerate() {
                        if idx > 0 {
                            ui.add_space(4.0);
                        }
                        if draw_alert_card(ui, alert, status.config.threats.show_bullseye) {
                            commands.push(Command::FocusAlert {
                                pos: alert.friendly_pos,
                                ids: alert.friendly_ids.clone(),
                            });
                        }
                    }

                    let hidden = total.saturating_sub(status.gci_alerts.len());
                    if hidden > 0 {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("+{hidden} more active alerts"))
                                .monospace()
                                .size(10.5)
                                .color(Color32::from_rgb(0xa4, 0xb6, 0xcc)),
                        );
                    }
                });

                if !self.collapsed {
                    handle_left_edge_resize(
                        ui,
                        frame_resp.response.rect,
                        accent,
                        max_width,
                        &mut self.width,
                    );
                }
            });
    }
}

/// Interactive left-edge grip on the top-right docked alert panel for width-only resizing
/// (dragging left widens, dragging right narrows, double-clicking resets to auto width).
fn handle_left_edge_resize(
    ui: &mut Ui,
    panel_rect: Rect,
    accent: Color32,
    max_width: f32,
    width: &mut Option<f32>,
) {
    let grip_rect = Rect::from_min_max(
        Pos2::new(panel_rect.left() - 4.0, panel_rect.top() + 4.0),
        Pos2::new(panel_rect.left() + 4.0, panel_rect.bottom() - 4.0),
    );
    let grip = ui
        .interact(
            grip_rect,
            Id::NULL.with("gci threat alerts resize"),
            Sense::click_and_drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        .on_hover_text("Drag to resize width (double-click to reset)");

    if grip.double_clicked() {
        *width = None;
    } else if grip.dragged() {
        let current = width.unwrap_or((panel_rect.width() - PANEL_MARGIN.sum().x).max(MIN_RESIZE_WIDTH));
        *width = Some((current - grip.drag_delta().x).clamp(MIN_RESIZE_WIDTH, max_width));
    }

    if grip.hovered() || grip.dragged() {
        let [r, g, b, _] = accent.to_array();
        let alpha = if grip.dragged() { 230 } else { 150 };
        let bar = Rect::from_min_max(
            Pos2::new(panel_rect.left() + 1.0, panel_rect.top() + 6.0),
            Pos2::new(panel_rect.left() + 3.0, panel_rect.bottom() - 6.0),
        );
        ui.painter().rect_filled(
            bar,
            CornerRadius::same(1),
            Color32::from_rgba_unmultiplied(r, g, b, alpha),
        );
    }
}

const CARD_MARGIN: Margin = Margin::symmetric(7, 5);

/// Renders one clickable alert card; returns true when clicked to fly-to & select the friendly.
fn draw_alert_card(ui: &mut Ui, alert: &GciAlert, show_bullseye: bool) -> bool {
    draw_alert_card_rect(ui, alert, show_bullseye).0
}

fn draw_alert_card_rect(ui: &mut Ui, alert: &GciAlert, show_bullseye: bool) -> (bool, Rect) {
    let t = &alert.threat;
    let (tier_fg, pill_bg, _) = tier_colors(t.tier);
    let [tr, tg, tb, _] = tier_fg.to_array();

    // Measure and allocate with a fixed stroke-free frame so hovering never changes card height
    // or shifts lower cards in the alert stack, and stretch every card to the panel's full width
    // so non-offscreen cards match offscreen cards without inflating the Area on sizing passes.
    let target_w = if ui.is_sizing_pass() {
        ui.min_rect().width()
    } else {
        ui.available_width()
    };
    let mut prepared = Frame::NONE
        .corner_radius(CornerRadius::same(4))
        .inner_margin(CARD_MARGIN)
        .begin(ui);
    prepared
        .content_ui
        .set_min_width((target_w - CARD_MARGIN.sum().x).max(0.0));
    draw_alert_header(&mut prepared.content_ui, alert, tier_fg, pill_bg);
    prepared.content_ui.add_space(2.0);
    draw_alert_threat_line(&mut prepared.content_ui, &alert.threat, show_bullseye);

    let rect = prepared.allocate_space(ui).rect;
    let card_id = ui.scope_id().with(("alert", idx_key(alert)));
    let response = ui.interact(rect, card_id, Sense::click());
    let hovered = response.hovered();

    prepared.frame.fill = if hovered {
        Color32::from_rgba_unmultiplied(28, 36, 48, 235)
    } else {
        Color32::from_rgba_unmultiplied(18, 24, 34, 215)
    };
    prepared.paint(ui);

    // Draw the border strictly inside the allocated rect so hover emphasis never alters layout.
    let border = if hovered {
        Stroke::new(1.5, tier_fg)
    } else {
        Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(tr, tg, tb, if t.locked_on_ref { 170 } else { 85 }),
        )
    };
    ui.painter()
        .rect_stroke(rect, CornerRadius::same(4), border, StrokeKind::Inside);

    let clicked = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Click to jump camera to this flight and inspect")
        .clicked();
    (clicked, rect)
}

fn draw_badge(
    ui: &mut Ui,
    text: impl Into<String>,
    size: f32,
    bold: bool,
    fg: Color32,
    bg: Color32,
    stroke: Stroke,
) {
    let mut rt = RichText::new(text.into()).monospace().size(size).color(fg);
    if bold {
        rt = rt.strong();
    }
    Frame::NONE
        .fill(bg)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(4, 1))
        .show(ui, |ui| {
            ui.label(rt);
        });
}

fn draw_alert_header(ui: &mut Ui, alert: &GciAlert, tier_fg: Color32, pill_bg: Color32) {
    let t = &alert.threat;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        draw_badge(
            ui,
            format!("{} {:>2}", t.tier.label(), t.score),
            10.5,
            false,
            tier_fg,
            pill_bg,
            Stroke::new(0.8, tier_fg),
        );
        if t.locked_on_ref {
            draw_badge(
                ui,
                "LCK",
                10.0,
                true,
                Color32::from_rgb(0xff, 0xee, 0xee),
                Color32::from_rgb(0xc8, 0x22, 0x22),
                Stroke::NONE,
            );
        }
        let name = RichText::new(&alert.friendly_label)
            .strong()
            .size(12.0)
            .color(Color32::from_rgb(0xf0, 0xf6, 0xff));
        if !alert.offscreen {
            ui.add(Label::new(name).truncate());
            return;
        }
        if ui.is_sizing_pass() {
            ui.label(name);
        } else {
            let max_label_w = (ui.available_width() - 74.0).max(32.0);
            ui.scope(|ui| {
                ui.set_max_width(max_label_w);
                ui.add(Label::new(name).truncate());
            });
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            draw_badge(
                ui,
                "OFFSCREEN",
                9.2,
                false,
                Color32::from_rgb(0xff, 0xd2, 0x78),
                Color32::from_rgba_unmultiplied(92, 62, 16, 200),
                Stroke::new(0.8, Color32::from_rgb(0xff, 0xb8, 0x48)),
            );
        });
    });
}

fn draw_alert_threat_line(
    ui: &mut Ui,
    t: &crate::threats::ThreatCallout,
    show_bullseye: bool,
) {
    // ALSSA THREAT brevity read order: BRAA, Altitude, Aspect, Strength/Type, [Bullseye].
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let brg = t.braa.0.round().rem_euclid(360.0);
        let braa = if t.braa.1 < 10.0 {
            format!("{brg:03.0}\u{00b0}/{:.1}", t.braa.1)
        } else {
            format!("{brg:03.0}\u{00b0}/{:.0}", t.braa.1)
        };
        ui.label(
            RichText::new(braa)
                .monospace()
                .size(11.0)
                .color(Color32::from_rgb(0xf4, 0xd8, 0x9c)),
        );
        ui.label(
            RichText::new(&t.alt_str)
                .monospace()
                .size(11.0)
                .color(Color32::from_rgb(0xb8, 0xc8, 0xdc)),
        );

        let asp_c = aspect_color(t.aspect_brevity);
        let (arrow_rect, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
        draw_aspect_arrow(
            ui.painter(),
            arrow_rect.center(),
            6.2,
            t.aspect_rel_deg,
            asp_c,
        );
        ui.label(
            RichText::new(t.aspect_brevity)
                .monospace()
                .size(11.0)
                .color(asp_c),
        );

        let grp = if t.count > 1 {
            format!("{}\u{00d7} {}", t.count, t.type_label)
        } else {
            t.type_label.clone()
        };
        ui.label(
            RichText::new(grp)
                .monospace()
                .size(11.0)
                .color(Color32::from_rgb(0xe2, 0xec, 0xf8)),
        );

        if show_bullseye
            && let Some((be_b, be_r)) = t.bullseye
        {
            ui.label(
                RichText::new(format!(
                    "BE {:03.0}\u{00b0}/{:.0}",
                    be_b.round().rem_euclid(360.0),
                    be_r
                ))
                .monospace()
                .size(10.5)
                .color(Color32::from_rgb(0x88, 0x9e, 0xb6)),
            );
        }
    });
}

fn idx_key(alert: &GciAlert) -> u64 {
    alert.friendly_ids.first().map_or(0, |id| id.0)
}

#[cfg(test)]
mod tests {
    use orng_world::ObjectId;

    use super::*;
    use crate::threats::ThreatCallout;

    fn sample_alert(id: u64, label: &str, offscreen: bool) -> GciAlert {
        GciAlert {
            friendly_ids: vec![ObjectId(id)],
            friendly_label: label.into(),
            friendly_pos: [0.0, 0.0],
            offscreen,
            threat: ThreatCallout {
                rank: 1,
                tier: ThreatTier::Critical,
                score: 92,
                count: 2,
                type_label: "MiG-29S".into(),
                alt_str: "24k".into(),
                aspect_brevity: "HOT",
                aspect_rel_deg: 0.0,
                braa: (045.0, 22.0),
                bullseye: Some((270.0, 35.0)),
                locked_on_ref: true,
                group_pos: [1000.0, 1000.0],
            },
        }
    }

    #[test]
    fn alert_cards_keep_uniform_width_and_do_not_shift_on_hover() {
        let ctx = egui::Context::default();
        let alerts = [
            sample_alert(1, "Viper11", false),
            sample_alert(2, "Viper12", true),
        ];

        let run = |input: egui::RawInput| {
            let mut rects = [Rect::NOTHING; 2];
            let mut out = ctx.run_ui(input, |ui| {
                egui::Area::new(Id::NULL.with("test alerts"))
                    .anchor(Align2::RIGHT_TOP, Vec2::new(-10.0, 34.0))
                    .show(ui.ctx(), |ui| {
                        Frame::NONE
                            .inner_margin(Margin::symmetric(9, 7))
                            .show(ui, |ui| {
                                ui.set_min_width(296.0);
                                ui.set_max_width(400.0);
                                rects[0] = draw_alert_card_rect(ui, &alerts[0], true).1;
                                ui.add_space(4.0);
                                rects[1] = draw_alert_card_rect(ui, &alerts[1], true).1;
                            });
                    });
            });
            out.textures_delta.clear();
            rects
        };

        // Run one warmup pass so the auto-sizing Area settles, then capture idle layout.
        run(egui::RawInput::default());
        let idle = run(egui::RawInput::default());

        assert!(
            (idle[0].width() - idle[1].width()).abs() < 0.5,
            "onscreen and offscreen alert cards must share uniform full width ({} vs {})",
            idle[0].width(),
            idle[1].width()
        );
        assert!(
            idle[0].width() >= 295.0,
            "alert card should fill the panel min width (got {})",
            idle[0].width()
        );

        let mut hover_first = egui::RawInput::default();
        hover_first
            .events
            .push(egui::Event::PointerMoved(idle[0].center()));
        let hovered = run(hover_first);

        assert_eq!(
            idle[0], hovered[0],
            "hovering top alert card must not change its allocated rect"
        );
        assert_eq!(
            idle[1], hovered[1],
            "hovering top alert card must not shift lower alert cards"
        );
    }

    #[test]
    fn left_edge_drag_widens_panel_and_double_click_resets() {
        let ctx = egui::Context::default();
        let mut width: Option<f32> = None;
        let panel_rect = Rect::from_min_max(Pos2::new(600.0, 34.0), Pos2::new(914.0, 200.0));
        let edge_pt = Pos2::new(panel_rect.left(), panel_rect.center().y);

        let mut run = |input: egui::RawInput| {
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    handle_left_edge_resize(ui, panel_rect, Color32::RED, MAX_RESIZE_WIDTH, &mut width);
                });
            });
            out.textures_delta.clear();
        };

        // Warmup frame registers the grip rect.
        run(egui::RawInput::default());

        // Press on left edge and drag 80 px left -> width increases by ~80 px.
        let mut press = egui::RawInput::default();
        press.events.push(egui::Event::PointerMoved(edge_pt));
        press.events.push(egui::Event::PointerButton {
            pos: edge_pt,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        run(press);

        let mut drag = egui::RawInput::default();
        drag.events
            .push(egui::Event::PointerMoved(Pos2::new(edge_pt.x - 80.0, edge_pt.y)));
        run(drag);

        let widened = width.expect("dragging left edge should set explicit panel width");
        assert!(
            widened > 360.0,
            "dragging 80px left from ~296px inner width should widen panel (got {widened})"
        );
    }
}
