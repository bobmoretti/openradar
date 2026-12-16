//! Compact GCI Threat Alerts overlay docked at the top-right of the scope so an overworked
//! controller is immediately warned about critical or locked friendly flights (even offscreen).

use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Id, Layout, Margin, Order, RichText, Sense,
    Stroke, Ui, Vec2,
};

use super::hud::{aspect_color, draw_aspect_arrow, tier_colors};
use super::{Command, Status};
use crate::threats::{GciAlert, ThreatTier};

#[derive(Default)]
pub struct Alerts {
    collapsed: bool,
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
            .inner_margin(Margin::symmetric(9, 7));

        egui::Area::new(Id::new("gci threat alerts"))
            .anchor(Align2::RIGHT_TOP, Vec2::new(-10.0, 34.0))
            .order(Order::Middle)
            .interactable(true)
            .show(ui.ctx(), |ui| {
                frame.show(ui, |ui| {
                    ui.set_min_width(if self.collapsed { 150.0 } else { 296.0 });
                    ui.set_max_width(400.0);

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
            });
    }
}

/// Renders one clickable alert card; returns true when clicked to fly-to & select the friendly.
fn draw_alert_card(ui: &mut Ui, alert: &GciAlert, show_bullseye: bool) -> bool {
    let t = &alert.threat;
    let (tier_fg, pill_bg, _) = tier_colors(t.tier);
    let [tr, tg, tb, _] = tier_fg.to_array();

    let card_id = ui.id().with(("alert", idx_key(alert)));
    let response = ui
        .scope_builder(
            egui::UiBuilder::new().id_salt(card_id).sense(Sense::click()),
            |ui| {
                let hovered = ui.rect_contains_pointer(ui.max_rect());
                let bg = if hovered {
                    Color32::from_rgba_unmultiplied(28, 36, 48, 235)
                } else {
                    Color32::from_rgba_unmultiplied(18, 24, 34, 215)
                };
                let stroke = if hovered {
                    Stroke::new(1.1, tier_fg)
                } else {
                    Stroke::new(
                        0.9,
                        Color32::from_rgba_unmultiplied(tr, tg, tb, if t.locked_on_ref { 170 } else { 85 }),
                    )
                };

                Frame::NONE
                    .fill(bg)
                    .stroke(stroke)
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(7, 5))
                    .show(ui, |ui| {
                        // Line 1: tier pill + optional LOCK + friendly flight name + OFFSCREEN tag.
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            Frame::NONE
                                .fill(pill_bg)
                                .stroke(Stroke::new(0.8, tier_fg))
                                .corner_radius(CornerRadius::same(3))
                                .inner_margin(Margin::symmetric(4, 1))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(format!("{} {:>2}", t.tier.label(), t.score))
                                            .monospace()
                                            .size(10.5)
                                            .color(tier_fg),
                                    );
                                });
                            if t.locked_on_ref {
                                Frame::NONE
                                    .fill(Color32::from_rgb(0xc8, 0x22, 0x22))
                                    .corner_radius(CornerRadius::same(3))
                                    .inner_margin(Margin::symmetric(4, 1))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new("LCK")
                                                .monospace()
                                                .strong()
                                                .size(10.0)
                                                .color(Color32::from_rgb(0xff, 0xee, 0xee)),
                                        );
                                    });
                            }
                            ui.label(
                                RichText::new(&alert.friendly_label)
                                    .strong()
                                    .size(12.0)
                                    .color(Color32::from_rgb(0xf0, 0xf6, 0xff)),
                            );
                            if alert.offscreen {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    Frame::NONE
                                        .fill(Color32::from_rgba_unmultiplied(92, 62, 16, 200))
                                        .stroke(Stroke::new(
                                            0.8,
                                            Color32::from_rgb(0xff, 0xb8, 0x48),
                                        ))
                                        .corner_radius(CornerRadius::same(3))
                                        .inner_margin(Margin::symmetric(4, 1))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new("OFFSCREEN")
                                                    .monospace()
                                                    .size(9.2)
                                                    .color(Color32::from_rgb(0xff, 0xd2, 0x78)),
                                            );
                                        });
                                });
                            }
                        });

                        ui.add_space(2.0);

                        // Line 2: compact radio-ready threat callout + 360° aspect arrow.
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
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
                                RichText::new(format!("FL{}", t.alt_str))
                                    .monospace()
                                    .size(11.0)
                                    .color(Color32::from_rgb(0xb8, 0xc8, 0xdc)),
                            );

                            // Mini 360° aspect arrow + brevity.
                            let asp_c = aspect_color(t.aspect_brevity);
                            let (arrow_rect, _) =
                                ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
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

                            if show_bullseye && let Some((be_b, be_r)) = t.bullseye {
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
                    });
            },
        )
        .response;

    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Click to jump camera to this flight and inspect")
        .clicked()
}

fn idx_key(alert: &GciAlert) -> u64 {
    alert.friendly_ids.first().map_or(0, |id| id.0)
}
