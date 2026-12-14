//! Non-interactive scope HUD overlays: cursor bullseye / BRAA readout, bullseye directional
//! pointers (cursor chevron and offscreen window-edge arrow), and dynamic NM scale bar.

use egui::{
    Color32, CornerRadius, FontId, LayerId, Order, Painter, Pos2, Rect, Shape, Stroke, Ui, Vec2,
};

use super::{AlertRing, HoverCard, Status, SummaryPill, ThreatLinks};
use crate::config::{BullseyePointer, RadarColors};
use crate::tactical::NM_TO_METERS;
use crate::threats::ThreatTier;

const SCALE_STEPS_NM: &[f64] = &[1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0];

pub fn show(ui: &mut Ui, status: &Status) {
    let ctx = ui.ctx();
    let screen = ctx.content_rect();
    let hud_scale = status.config.text.scale.hud as f32;

    // 0a. Subtle pulsing alert rings around threatened friendlies (below windows/menus).
    if !status.alert_rings.is_empty() {
        let ring_painter =
            ctx.layer_painter(LayerId::new(Order::Background, egui::Id::new("alert rings")));
        for ring in &status.alert_rings {
            draw_alert_ring(&ring_painter, ring, status.time_s);
        }
    }

    // 0b. Theater summary badges & Furball Pills drawn below floating windows/menus.
    if !status.summary_pills.is_empty() {
        let bg_painter =
            ctx.layer_painter(LayerId::new(Order::Background, egui::Id::new("cluster pills")));
        let pill_scale = status.config.text.scale.aircraft as f32;
        for pill in &status.summary_pills {
            draw_summary_pill(
                &bg_painter,
                pill,
                &status.config.radar.colors,
                pill_scale,
            );
        }
    }

    // 0c. On-scope threat leader lines and numbered rank badges while hovering a contact.
    if status.config.threats.show_map_links
        && let Some(links) = &status.threat_links
    {
        let link_painter =
            ctx.layer_painter(LayerId::new(Order::Background, egui::Id::new("threat links")));
        draw_threat_links(&link_painter, screen, links, hud_scale, status.time_s);
    }

    let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::new("scope hud")));

    // 1. Directional bullseye pointer(s): cursor chevron and/or offscreen window-edge arrow.
    let pointer_mode = status.config.radar.bullseye_pointer;
    if status.config.layers.bullseye
        && pointer_mode != BullseyePointer::Off
        && let Some(be) = &status.bullseye_hud
    {
        let be_pos = Pos2::new(be.screen_logical[0], be.screen_logical[1]);

        if matches!(pointer_mode, BullseyePointer::Cursor | BullseyePointer::Both)
            && let Some(readout) = &status.cursor_readout
            && readout.braa.is_none()
        {
            let cursor = Pos2::new(readout.cursor_logical[0], readout.cursor_logical[1]);
            draw_cursor_be_pointer(&painter, cursor, be_pos);
        }

        if matches!(pointer_mode, BullseyePointer::Edge | BullseyePointer::Both) {
            draw_edge_be_pointer(&painter, screen, be_pos, be.dist_from_center_nm, hud_scale);
        }
    }

    // 2. Cursor BRAA or Bullseye polar readout.
    if let Some(readout) = &status.cursor_readout {
        let (text, accent) = match readout.braa {
            Some((brg, dist_nm)) => (
                format!("{:03.0}\u{00b0} / {:.1} NM", brg.round() % 360.0, dist_nm),
                Color32::from_rgb(0xff, 0x9c, 0x3b),
            ),
            None => match readout.bullseye {
                Some((brg, dist_nm)) => (
                    format!("BE {:03.0}\u{00b0} / {:.0} NM", brg.round() % 360.0, dist_nm),
                    Color32::from_rgb(0xe8, 0xf0, 0xfa),
                ),
                None => (String::new(), Color32::WHITE),
            },
        };
        if !text.is_empty() {
            let font = FontId::monospace((12.5 * hud_scale).clamp(6.0, 96.0));
            let galley = painter.layout_no_wrap(text, font, accent);
            let pad = Vec2::new(7.0, 3.5) * hud_scale.clamp(0.7, 2.0);
            let cursor = Pos2::new(readout.cursor_logical[0], readout.cursor_logical[1]);
            let mut pos = cursor + Vec2::new(18.0, -galley.size().y - 14.0);
            if pos.x + galley.size().x + pad.x * 2.0 > screen.right() - 8.0 {
                pos.x = cursor.x - galley.size().x - pad.x * 2.0 - 18.0;
            }
            if pos.y < screen.top() + 30.0 {
                pos.y = cursor.y + 20.0;
            }
            let bg_rect = Rect::from_min_size(pos, galley.size() + pad * 2.0);
            painter.rect_filled(
                bg_rect,
                CornerRadius::same(4),
                Color32::from_rgba_unmultiplied(12, 16, 22, 215),
            );
            painter.rect_stroke(
                bg_rect,
                CornerRadius::same(4),
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(90, 110, 135, 115)),
                egui::StrokeKind::Inside,
            );
            painter.galley(pos + pad, galley, accent);
        }
    }

    // 3. Dynamic nautical-mile scale bar (bottom-left above the status bar).
    if status.pixels_per_meter > 0.0
        && let Some((nm, bar_px)) = pick_scale_bar(status.pixels_per_meter)
    {
        let label_font = FontId::monospace((11.5 * hud_scale).clamp(6.0, 96.0));
        let label_galley = painter.layout_no_wrap(
            format!("{nm:.0} NM"),
            label_font,
            Color32::from_rgb(0xe2, 0xec, 0xf8),
        );
        let pad = Vec2::new(10.0, 6.0);
        let box_w = bar_px.max(label_galley.size().x) + pad.x * 2.0;
        let box_h = label_galley.size().y + 16.0;
        let min = Pos2::new(screen.left() + 12.0, screen.bottom() - box_h - 38.0);
        let bg_rect = Rect::from_min_size(min, Vec2::new(box_w, box_h));
        painter.rect_filled(
            bg_rect,
            CornerRadius::same(4),
            Color32::from_rgba_unmultiplied(12, 16, 22, 195),
        );
        painter.rect_stroke(
            bg_rect,
            CornerRadius::same(4),
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(90, 110, 135, 95)),
            egui::StrokeKind::Inside,
        );

        let mid_x = bg_rect.center().x;
        let left_x = mid_x - bar_px * 0.5;
        let right_x = mid_x + bar_px * 0.5;
        let y = bg_rect.bottom() - 7.0;
        let stroke = Stroke::new(1.5, Color32::from_rgb(0xd8, 0xe4, 0xf2));
        painter.line_segment([Pos2::new(left_x, y), Pos2::new(right_x, y)], stroke);
        painter.line_segment([Pos2::new(left_x, y - 5.0), Pos2::new(left_x, y + 1.0)], stroke);
        painter.line_segment([Pos2::new(right_x, y - 5.0), Pos2::new(right_x, y + 1.0)], stroke);
        painter.line_segment(
            [Pos2::new(mid_x, y - 3.0), Pos2::new(mid_x, y + 1.0)],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(216, 228, 242, 160)),
        );

        painter.galley(
            Pos2::new(mid_x - label_galley.size().x * 0.5, bg_rect.top() + 4.0),
            label_galley,
            Color32::from_rgb(0xe2, 0xec, 0xf8),
        );
    }

    // 4. Unified hover card: cluster members and/or ranked threat callout table.
    if let Some(card) = &status.hover_card {
        draw_hover_card(
            &painter,
            screen,
            card,
            status.config.threats.show_bullseye,
            hud_scale,
        );
    }
}

/// Draws a theater-wide affiliation count badge or a multi-side Furball Pill.
fn draw_summary_pill(
    painter: &Painter,
    pill: &SummaryPill,
    palette: &RadarColors,
    scale: f32,
) {
    let center = Pos2::new(pill.screen_logical[0], pill.screen_logical[1]);
    let font = FontId::monospace((12.5 * scale).clamp(8.0, 48.0));
    let to_c32 = |c: crate::config::Color| Color32::from_rgb(c.0[0], c.0[1], c.0[2]);

    if !pill.is_mixed {
        let accent = to_c32(pill.primary_color);
        let text = format!("{}", pill.counts.total());
        let galley = painter.layout_no_wrap(text, font, accent);
        let pad = Vec2::new(8.0, 3.5) * scale.clamp(0.7, 2.0);
        let size = Vec2::new(
            (galley.size().x + pad.x * 2.0).max(galley.size().y + pad.y * 2.0),
            galley.size().y + pad.y * 2.0,
        );
        let rect = Rect::from_center_size(center, size);
        let radius = CornerRadius::same((size.y * 0.45).round().clamp(4.0, 24.0) as u8);
        let bg = Color32::from_rgba_unmultiplied(10, 14, 22, 228);
        let border_color = if pill.selected {
            Color32::WHITE
        } else if pill.hovered {
            Color32::from_rgb(0xe8, 0xf2, 0xff)
        } else {
            accent
        };
        let border_w = if pill.selected || pill.hovered { 2.2 } else { 1.7 };
        painter.rect_filled(rect, radius, bg);
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(border_w, border_color),
            egui::StrokeKind::Inside,
        );
        painter.galley(rect.center() - galley.size() * 0.5, galley, accent);
        return;
    }

    // Mixed-affiliation / Furball Pill: segmented colored counts separated by subtle dividers.
    let sides = [
        (pill.counts.friendly, to_c32(palette.blue)),
        (pill.counts.hostile, to_c32(palette.red)),
        (pill.counts.neutral, to_c32(palette.green)),
        (pill.counts.unknown, to_c32(palette.yellow)),
    ];
    let mut galleys = Vec::new();
    for (count, color) in sides {
        if count > 0 {
            let g = painter.layout_no_wrap(format!("{count}"), font.clone(), color);
            galleys.push((g, color));
        }
    }
    if galleys.is_empty() {
        return;
    }

    let s = scale.clamp(0.7, 2.0);
    let pad = Vec2::new(8.0 * s, 4.0 * s);
    let dot_r = 3.2 * s;
    let dot_gap = 4.5 * s;
    let seg_gap = 12.0 * s;

    let mut content_w = 0.0_f32;
    let mut max_h = 0.0_f32;
    for (idx, (g, _)) in galleys.iter().enumerate() {
        if idx > 0 {
            content_w += seg_gap;
        }
        content_w += dot_r * 2.0 + dot_gap + g.size().x;
        max_h = max_h.max(g.size().y);
    }

    let size = Vec2::new(content_w + pad.x * 2.0, max_h + pad.y * 2.0);
    let rect = Rect::from_center_size(center, size);
    let radius = CornerRadius::same((size.y * 0.5).round().clamp(6.0, 28.0) as u8);

    // Outer dark halo + glass body + amber furball border (bright white when hovered/selected).
    painter.rect_filled(
        rect.expand(1.5),
        radius,
        Color32::from_rgba_unmultiplied(6, 9, 14, 210),
    );
    painter.rect_filled(rect, radius, Color32::from_rgba_unmultiplied(12, 16, 24, 236));
    let border_color = if pill.selected {
        Color32::WHITE
    } else if pill.hovered {
        Color32::from_rgb(0xff, 0xd4, 0x80)
    } else if pill.is_furball {
        Color32::from_rgb(0xff, 0x9c, 0x3b)
    } else {
        Color32::from_rgb(0x9a, 0xb0, 0xc8)
    };
    let border_w = if pill.selected || pill.hovered { 2.3 } else { 1.8 };
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(border_w, border_color),
        egui::StrokeKind::Inside,
    );

    let mut x = rect.left() + pad.x;
    let cy = rect.center().y;
    for (idx, (g, color)) in galleys.into_iter().enumerate() {
        if idx > 0 {
            let div_x = x + seg_gap * 0.5;
            painter.line_segment(
                [Pos2::new(div_x, rect.top() + 4.0), Pos2::new(div_x, rect.bottom() - 4.0)],
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(140, 160, 185, 95)),
            );
            x += seg_gap;
        }
        painter.circle_filled(Pos2::new(x + dot_r, cy), dot_r, color);
        x += dot_r * 2.0 + dot_gap;
        let w = g.size().x;
        let h = g.size().y;
        painter.galley(Pos2::new(x, cy - h * 0.5), g, color);
        x += w;
    }
}

/// Color palette `(accent_fg, pill_bg, badge_bg)` for a threat tier.
pub(super) fn tier_colors(tier: ThreatTier) -> (Color32, Color32, Color32) {
    match tier {
        ThreatTier::Critical => (
            Color32::from_rgb(0xff, 0x5c, 0x5c),
            Color32::from_rgba_unmultiplied(120, 22, 26, 210),
            Color32::from_rgb(0xdc, 0x32, 0x32),
        ),
        ThreatTier::High => (
            Color32::from_rgb(0xff, 0xa4, 0x3b),
            Color32::from_rgba_unmultiplied(112, 58, 14, 200),
            Color32::from_rgb(0xd8, 0x7a, 0x18),
        ),
        ThreatTier::Medium => (
            Color32::from_rgb(0xeb, 0xd4, 0x55),
            Color32::from_rgba_unmultiplied(92, 80, 18, 185),
            Color32::from_rgb(0xb8, 0xa0, 0x24),
        ),
        ThreatTier::Low => (
            Color32::from_rgb(0x94, 0xaf, 0xcc),
            Color32::from_rgba_unmultiplied(36, 48, 64, 175),
            Color32::from_rgb(0x4c, 0x62, 0x7c),
        ),
    }
}

/// Aspect urgency color matching brevity (`HOT` vivid red-orange, `FLK` amber, `BM` pale gold, `DRG` cool slate).
pub(super) fn aspect_color(brevity: &str) -> Color32 {
    match brevity {
        "HOT" => Color32::from_rgb(0xff, 0x5c, 0x52),
        "FLK" => Color32::from_rgb(0xff, 0xae, 0x42),
        "BM" => Color32::from_rgb(0xe8, 0xd8, 0x6e),
        _ => Color32::from_rgb(0x88, 0xaa, 0xcc),
    }
}

/// Paints a crisp 360° rotated aspect vector arrow centered at `center` within `radius`.
/// `aspect_rel_deg`: `180°` = pure HOT (↓ toward ref), `90°` = beam right (→),
/// `270°` = beam left (←), `0°` = pure DRG (↑ away from ref).
pub(super) fn draw_aspect_arrow(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    aspect_rel_deg: f32,
    color: Color32,
) {
    // Subtle dark compass ring behind the arrow so 360° orientation reads instantaneously.
    painter.circle_filled(
        center,
        radius,
        Color32::from_rgba_unmultiplied(18, 25, 36, 200),
    );
    painter.circle_stroke(
        center,
        radius,
        Stroke::new(0.8, Color32::from_rgba_unmultiplied(110, 132, 160, 90)),
    );

    let rad = aspect_rel_deg.to_radians();
    // In egui screen coordinates (+X right, +Y down):
    // 0° -> (0, -1) up (DRG), 90° -> (+1, 0) right, 180° -> (0, +1) down (HOT), 270° -> (-1, 0) left.
    let dir = Vec2::new(rad.sin(), -rad.cos());
    let perp = Vec2::new(-dir.y, dir.x);

    let r = radius * 0.72;
    let tip = center + dir * r;
    let tail = center - dir * (r * 0.85);
    let head_base = tip - dir * (r * 0.78);
    let wing_l = head_base + perp * (r * 0.56);
    let wing_r = head_base - perp * (r * 0.56);

    painter.line_segment([tail, head_base], Stroke::new((radius * 0.24).max(1.3), color));
    painter.add(Shape::convex_polygon(
        vec![tip, wing_l, wing_r],
        color,
        Stroke::NONE,
    ));
}

/// Draws a subtle pulsing warning ring around an alerted friendly on the scope.
fn draw_alert_ring(painter: &Painter, ring: &AlertRing, time_s: f32) {
    let center = Pos2::new(ring.screen_logical[0], ring.screen_logical[1]);
    let (accent, _, _) = tier_colors(ring.tier);
    let speed = if ring.locked || ring.tier == ThreatTier::Critical {
        1.15
    } else {
        0.75
    };
    let phase = (time_s * speed).fract();
    let base_r = 15.0;
    let pulse_r = base_r + phase * 18.0;
    let pulse_alpha = ((1.0 - phase).powf(1.3) * 165.0) as u8;

    let [r, g, b, _] = accent.to_array();
    // Steady inner indicator halo.
    painter.circle_stroke(
        center,
        base_r,
        Stroke::new(
            1.6,
            Color32::from_rgba_unmultiplied(r, g, b, if ring.locked { 195 } else { 135 }),
        ),
    );
    // Expanding pulse wave.
    painter.circle_stroke(
        center,
        pulse_r,
        Stroke::new(1.5, Color32::from_rgba_unmultiplied(r, g, b, pulse_alpha)),
    );
}

/// Draws dashed leader lines and numbered rank badges (`1`, `2`, `3`) linking a hovered contact
/// to its top ranked threat groups on the scope (clamping badges to the viewport edge if offscreen).
fn draw_threat_links(
    painter: &Painter,
    screen: Rect,
    links: &ThreatLinks,
    hud_scale: f32,
    time_s: f32,
) {
    let origin = Pos2::new(links.origin_logical[0], links.origin_logical[1]);
    let s = hud_scale.clamp(0.75, 2.0);
    let badge_font = FontId::monospace((11.0 * s).clamp(8.0, 28.0));
    let safe = Rect::from_min_max(
        Pos2::new(screen.left() + 16.0, screen.top() + 36.0),
        Pos2::new(screen.right() - 16.0, screen.bottom() - 38.0),
    );

    for target in &links.targets {
        let dest = Pos2::new(target.screen_logical[0], target.screen_logical[1]);
        let (accent, _, badge_bg) = tier_colors(target.tier);
        let [r, g, b, _] = accent.to_array();

        let delta = dest - origin;
        let len = delta.length();
        if len > 26.0 {
            let dir = delta / len;
            let start = origin + dir * 13.0;
            let end = dest - dir * 13.0;
            let seg_len = (end - start).length();
            let dash = 8.0;
            let gap = 5.0;
            let period = dash + gap;
            let phase = if target.locked {
                (time_s * 34.0) % period
            } else {
                0.0
            };
            let line_alpha = if target.locked { 220 } else { 155 };
            let width = if target.locked { 2.0 } else { 1.4 };
            let line_color = Color32::from_rgba_unmultiplied(r, g, b, line_alpha);
            let halo_color = Color32::from_rgba_unmultiplied(8, 12, 18, 175);

            let mut d = phase - period;
            while d < seg_len {
                let d0 = d.max(0.0);
                let d1 = (d + dash).min(seg_len);
                if d1 > d0 {
                    let p0 = start + dir * d0;
                    let p1 = start + dir * d1;
                    painter.line_segment([p0, p1], Stroke::new(width + 1.8, halo_color));
                    painter.line_segment([p0, p1], Stroke::new(width, line_color));
                }
                d += period;
            }
        }

        // Numbered circular rank badge (`1`, `2`, `3`) tucked top-right of the threat group,
        // or clamped to the viewport border along the leader line if the threat is offscreen.
        let badge_r = (8.5 * s).clamp(7.0, 18.0);
        let badge_pos = if safe.contains(dest) {
            dest + Vec2::new(14.0 * s, -14.0 * s)
        } else {
            intersect_ray_rect_edge(safe, origin, dest).unwrap_or_else(|| {
                Pos2::new(
                    dest.x.clamp(safe.left(), safe.right()),
                    dest.y.clamp(safe.top(), safe.bottom()),
                )
            })
        };
        painter.circle_filled(
            badge_pos,
            badge_r + 1.6,
            Color32::from_rgba_unmultiplied(8, 12, 18, 235),
        );
        painter.circle_filled(badge_pos, badge_r, badge_bg);
        painter.circle_stroke(
            badge_pos,
            badge_r,
            Stroke::new(1.1, Color32::from_rgb(0xf4, 0xf8, 0xff)),
        );
        let g = painter.layout_no_wrap(
            format!("{}", target.rank),
            badge_font.clone(),
            Color32::WHITE,
        );
        painter.galley(badge_pos - g.size() * 0.5, g, Color32::WHITE);
    }
}

/// Intersects the ray from `origin` toward `target` with `rect`'s boundary.
fn intersect_ray_rect_edge(rect: Rect, origin: Pos2, target: Pos2) -> Option<Pos2> {
    if !rect.is_positive() {
        return None;
    }
    let start = Pos2::new(
        origin.x.clamp(rect.left(), rect.right()),
        origin.y.clamp(rect.top(), rect.bottom()),
    );
    let delta = target - start;
    if delta.length_sq() < 1e-4 {
        return None;
    }
    let tx = if delta.x > 0.0 {
        (rect.right() - start.x) / delta.x
    } else if delta.x < 0.0 {
        (rect.left() - start.x) / delta.x
    } else {
        f32::INFINITY
    };
    let ty = if delta.y > 0.0 {
        (rect.bottom() - start.y) / delta.y
    } else if delta.y < 0.0 {
        (rect.top() - start.y) / delta.y
    } else {
        f32::INFINITY
    };
    let t = tx.min(ty);
    if !t.is_finite() || t <= 0.0 {
        return None;
    }
    Some(start + delta * t.min(1.0))
}

fn format_braa(brg_deg: f64, range_nm: f64) -> String {
    let brg = brg_deg.round().rem_euclid(360.0);
    if range_nm < 10.0 {
        format!("{brg:03.0}\u{00b0}/{range_nm:.1}")
    } else {
        format!("{brg:03.0}\u{00b0}/{range_nm:.0}")
    }
}

fn draw_hover_card(
    painter: &Painter,
    screen: Rect,
    card: &HoverCard,
    show_bullseye: bool,
    hud_scale: f32,
) {
    let s = hud_scale.clamp(0.75, 2.2);
    let title_font = FontId::proportional((12.5 * hud_scale).clamp(8.0, 48.0));
    let sub_font = FontId::monospace((11.0 * hud_scale).clamp(7.0, 44.0));
    let row_font = FontId::monospace((11.3 * hud_scale).clamp(7.0, 44.0));
    let hdr_font = FontId::monospace((9.8 * hud_scale).clamp(6.5, 36.0));
    let pill_font = FontId::monospace((10.2 * hud_scale).clamp(6.5, 38.0));

    let title_color = Color32::from_rgb(0xf2, 0xf6, 0xff);
    let muted_color = Color32::from_rgb(0x98, 0xaa, 0xc0);
    let hdr_color = Color32::from_rgb(0x7c, 0x92, 0xac);

    let title_g = painter.layout_no_wrap(card.title.clone(), title_font, title_color);
    let sub_g = card
        .subtitle
        .as_ref()
        .map(|sub| painter.layout_no_wrap(sub.clone(), sub_font, muted_color));

    let header_w = match &sub_g {
        Some(sg) => title_g.size().x + 10.0 * s + sg.size().x,
        None => title_g.size().x,
    };
    let header_h = title_g
        .size()
        .y
        .max(sub_g.as_ref().map_or(0.0, |sg| sg.size().y));

    let mut max_w = header_w;
    let mut total_h = header_h;

    // Member rows (for hovered clusters).
    let mut member_rows = Vec::with_capacity(card.members.len() + 1);
    if !card.members.is_empty() {
        total_h += 5.0 * s;
        for m in &card.members {
            let text = if m.telemetry.is_empty() {
                m.label.clone()
            } else {
                format!("{:<14} {}", m.label, m.telemetry)
            };
            let color = Color32::from_rgb(m.color.0[0], m.color.0[1], m.color.0[2]);
            let g = painter.layout_no_wrap(text, row_font.clone(), color);
            max_w = max_w.max(g.size().x);
            total_h += g.size().y + 2.0 * s;
            member_rows.push((g, color));
        }
        if card.overflow > 0 {
            let g = painter.layout_no_wrap(
                format!("+{} more", card.overflow),
                row_font.clone(),
                muted_color,
            );
            max_w = max_w.max(g.size().x);
            total_h += g.size().y + 2.0 * s;
            member_rows.push((g, muted_color));
        }
    }

    // Pre-layout threat table columns so everything aligns cleanly.
    let show_be_col = show_bullseye && card.threats.iter().any(|t| t.bullseye.is_some());
    struct ThreatRowLayout {
        rank: usize,
        tier: ThreatTier,
        aspect_rel_deg: f32,
        aspect_color: Color32,
        thr_g: std::sync::Arc<egui::Galley>,
        lck_g: Option<std::sync::Arc<egui::Galley>>,
        grp_g: std::sync::Arc<egui::Galley>,
        fl_g: std::sync::Arc<egui::Galley>,
        asp_g: std::sync::Arc<egui::Galley>,
        braa_g: std::sync::Arc<egui::Galley>,
        be_g: Option<std::sync::Arc<egui::Galley>>,
        row_h: f32,
    }

    let col_gap = 9.0 * s;
    let rank_d = (14.0 * s).clamp(11.0, 26.0);
    let arrow_r = (6.8 * s).clamp(5.0, 14.0);
    let thr_pad = Vec2::new(4.5 * s, 1.5 * s);
    let lck_gap = 4.0 * s;

    let mut threat_hdrs = Vec::new();
    let mut threat_rows: Vec<ThreatRowLayout> = Vec::with_capacity(card.threats.len());
    let mut col_w = [rank_d, 0.0_f32, 0.0, 0.0, 0.0, 0.0, 0.0]; // #, THR, GROUP, FL, ASP, BRAA, BE
    let mut table_hdr_h = 0.0_f32;

    if !card.threats.is_empty() {
        let hdr_labels = if show_be_col {
            vec!["#", "THR", "GROUP", "FL", "ASP", "BRAA", "BE"]
        } else {
            vec!["#", "THR", "GROUP", "FL", "ASP", "BRAA"]
        };
        for (i, label) in hdr_labels.into_iter().enumerate() {
            let g = painter.layout_no_wrap(label.to_owned(), hdr_font.clone(), hdr_color);
            col_w[i] = col_w[i].max(g.size().x);
            table_hdr_h = table_hdr_h.max(g.size().y);
            threat_hdrs.push(g);
        }

        for t in &card.threats {
            let (tier_fg, _, _) = tier_colors(t.tier);
            let thr_text = format!("{} {:>2}", t.tier.label(), t.score);
            let thr_g = painter.layout_no_wrap(thr_text, pill_font.clone(), tier_fg);
            let lck_g = t.locked_on_ref.then(|| {
                painter.layout_no_wrap(
                    "LCK".to_owned(),
                    pill_font.clone(),
                    Color32::from_rgb(0xff, 0xe8, 0xe8),
                )
            });
            let thr_cell_w = thr_g.size().x
                + thr_pad.x * 2.0
                + lck_g
                    .as_ref()
                    .map_or(0.0, |lg| lck_gap + lg.size().x + thr_pad.x * 1.4);

            let grp_text = if t.count > 1 {
                format!("{}\u{00d7} {}", t.count, t.type_label)
            } else {
                t.type_label.clone()
            };
            let grp_g = painter.layout_no_wrap(grp_text, row_font.clone(), title_color);
            let fl_g = painter.layout_no_wrap(
                t.alt_str.clone(),
                row_font.clone(),
                Color32::from_rgb(0xd4, 0xe0, 0xee),
            );
            let asp_c = aspect_color(t.aspect_brevity);
            let asp_g = painter.layout_no_wrap(t.aspect_brevity.to_owned(), row_font.clone(), asp_c);
            let braa_g = painter.layout_no_wrap(
                format_braa(t.braa.0, t.braa.1),
                row_font.clone(),
                Color32::from_rgb(0xf4, 0xd8, 0x9c),
            );
            let be_g = show_be_col.then(|| {
                let text = match t.bullseye {
                    Some((b, r)) => format_braa(b, r),
                    None => "\u{2014}".to_owned(),
                };
                painter.layout_no_wrap(text, row_font.clone(), muted_color)
            });

            col_w[1] = col_w[1].max(thr_cell_w);
            col_w[2] = col_w[2].max(grp_g.size().x);
            col_w[3] = col_w[3].max(fl_g.size().x);
            col_w[4] = col_w[4].max(arrow_r * 2.0 + 5.0 * s + asp_g.size().x);
            col_w[5] = col_w[5].max(braa_g.size().x);
            if let Some(bg) = &be_g {
                col_w[6] = col_w[6].max(bg.size().x);
            }

            let row_h = (thr_g.size().y + thr_pad.y * 2.0)
                .max(grp_g.size().y)
                .max(rank_d)
                .max(arrow_r * 2.0);
            threat_rows.push(ThreatRowLayout {
                rank: t.rank,
                tier: t.tier,
                aspect_rel_deg: t.aspect_rel_deg,
                aspect_color: asp_c,
                thr_g,
                lck_g,
                grp_g,
                fl_g,
                asp_g,
                braa_g,
                be_g,
                row_h,
            });
        }

        let num_cols = if show_be_col { 7 } else { 6 };
        let table_w: f32 =
            col_w[..num_cols].iter().sum::<f32>() + col_gap * (num_cols - 1) as f32;
        max_w = max_w.max(table_w);
        // Divider + header row + data rows.
        total_h += 8.0 * s + table_hdr_h + 4.0 * s;
        for row in &threat_rows {
            total_h += row.row_h + 3.5 * s;
        }
    }

    let pad = Vec2::new(9.0 * s, 7.0 * s);
    let box_size = Vec2::new(max_w + pad.x * 2.0, total_h + pad.y * 2.0);
    let cursor = Pos2::new(card.cursor_logical[0], card.cursor_logical[1]);
    let mut pos = cursor + Vec2::new(18.0, 18.0);
    if pos.x + box_size.x > screen.right() - 8.0 {
        pos.x = (cursor.x - box_size.x - 18.0).max(screen.left() + 8.0);
    }
    if pos.y + box_size.y > screen.bottom() - 36.0 {
        pos.y = (cursor.y - box_size.y - 18.0).max(screen.top() + 30.0);
    }

    let rect = Rect::from_min_size(pos, box_size);
    let border_accent = card.threats.first().map_or(
        Color32::from_rgba_unmultiplied(105, 128, 155, 135),
        |top| {
            let (c, _, _) = tier_colors(top.tier);
            let [r, g, b, _] = c.to_array();
            Color32::from_rgba_unmultiplied(r, g, b, if top.locked_on_ref { 215 } else { 145 })
        },
    );
    painter.rect_filled(
        rect,
        CornerRadius::same(5),
        Color32::from_rgba_unmultiplied(11, 15, 22, 238),
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(5),
        Stroke::new(1.1, border_accent),
        egui::StrokeKind::Inside,
    );

    let x0 = rect.left() + pad.x;
    let mut y = rect.top() + pad.y;

    // Header.
    let tw = title_g.size().x;
    painter.galley(
        Pos2::new(x0, y + (header_h - title_g.size().y) * 0.5),
        title_g,
        title_color,
    );
    if let Some(sg) = sub_g {
        painter.galley(
            Pos2::new(x0 + tw + 10.0 * s, y + (header_h - sg.size().y) * 0.5),
            sg,
            muted_color,
        );
    }
    y += header_h;

    // Cluster members.
    if !member_rows.is_empty() {
        y += 5.0 * s;
        for (g, color) in member_rows {
            let h = g.size().y;
            painter.galley(Pos2::new(x0, y), g, color);
            y += h + 2.0 * s;
        }
    }

    // Threat callout table.
    if !threat_rows.is_empty() {
        y += 3.5 * s;
        painter.line_segment(
            [Pos2::new(x0, y), Pos2::new(rect.right() - pad.x, y)],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(110, 132, 160, 75)),
        );
        y += 4.5 * s;

        let mut col_x = [0.0_f32; 7];
        col_x[0] = x0;
        for i in 1..7 {
            col_x[i] = col_x[i - 1] + col_w[i - 1] + col_gap;
        }

        // Column headers.
        for (i, hg) in threat_hdrs.into_iter().enumerate() {
            let hx = if i == 0 {
                col_x[0] + (rank_d - hg.size().x) * 0.5
            } else {
                col_x[i]
            };
            painter.galley(Pos2::new(hx, y), hg, hdr_color);
        }
        y += table_hdr_h + 4.0 * s;

        let rank_font = FontId::monospace((9.8 * hud_scale).clamp(6.5, 36.0));
        for row in threat_rows {
            let cy = y + row.row_h * 0.5;
            let (tier_fg, pill_bg, badge_bg) = tier_colors(row.tier);

            // Col 0: numbered rank circle matching map badge.
            let badge_center = Pos2::new(col_x[0] + rank_d * 0.5, cy);
            painter.circle_filled(badge_center, rank_d * 0.5, badge_bg);
            let rg = painter.layout_no_wrap(format!("{}", row.rank), rank_font.clone(), Color32::WHITE);
            painter.galley(badge_center - rg.size() * 0.5, rg, Color32::WHITE);

            // Col 1: THR pill + optional red LCK pill.
            let pill_size = row.thr_g.size() + thr_pad * 2.0;
            let pill_rect = Rect::from_min_size(
                Pos2::new(col_x[1], cy - pill_size.y * 0.5),
                pill_size,
            );
            painter.rect_filled(pill_rect, CornerRadius::same(3), pill_bg);
            painter.rect_stroke(
                pill_rect,
                CornerRadius::same(3),
                Stroke::new(0.9, tier_fg),
                egui::StrokeKind::Inside,
            );
            painter.galley(pill_rect.min + thr_pad, row.thr_g, tier_fg);

            if let Some(lg) = row.lck_g {
                let lck_pad = Vec2::new(thr_pad.x * 0.7, thr_pad.y);
                let lck_size = lg.size() + lck_pad * 2.0;
                let lck_rect = Rect::from_min_size(
                    Pos2::new(pill_rect.right() + lck_gap, cy - lck_size.y * 0.5),
                    lck_size,
                );
                painter.rect_filled(
                    lck_rect,
                    CornerRadius::same(3),
                    Color32::from_rgb(0xc8, 0x22, 0x22),
                );
                painter.galley(
                    lck_rect.min + lck_pad,
                    lg,
                    Color32::from_rgb(0xff, 0xee, 0xee),
                );
            }

            // Col 2: GROUP.
            painter.galley(
                Pos2::new(col_x[2], cy - row.grp_g.size().y * 0.5),
                row.grp_g,
                title_color,
            );

            // Col 3: FL.
            painter.galley(
                Pos2::new(col_x[3], cy - row.fl_g.size().y * 0.5),
                row.fl_g,
                Color32::from_rgb(0xd4, 0xe0, 0xee),
            );

            // Col 4: 360° rotated aspect vector arrow + brevity.
            let arrow_center = Pos2::new(col_x[4] + arrow_r, cy);
            draw_aspect_arrow(
                painter,
                arrow_center,
                arrow_r,
                row.aspect_rel_deg,
                row.aspect_color,
            );
            painter.galley(
                Pos2::new(
                    col_x[4] + arrow_r * 2.0 + 5.0 * s,
                    cy - row.asp_g.size().y * 0.5,
                ),
                row.asp_g,
                row.aspect_color,
            );

            // Col 5: BRAA.
            painter.galley(
                Pos2::new(col_x[5], cy - row.braa_g.size().y * 0.5),
                row.braa_g,
                Color32::from_rgb(0xf4, 0xd8, 0x9c),
            );

            // Col 6: optional BE.
            if let Some(bg) = row.be_g {
                painter.galley(
                    Pos2::new(col_x[6], cy - bg.size().y * 0.5),
                    bg,
                    muted_color,
                );
            }

            y += row.row_h + 3.5 * s;
        }
    }
}

/// Draws a compact dark-outlined chevron orbiting just outside the cursor pointing toward bullseye.
fn draw_cursor_be_pointer(painter: &Painter, cursor: Pos2, be_pos: Pos2) {
    let delta = be_pos - cursor;
    let dist = delta.length();
    if dist < 24.0 {
        return;
    }
    let dir = delta / dist;
    let perp = Vec2::new(-dir.y, dir.x);
    let fade = ((dist - 24.0) / 18.0).clamp(0.0, 1.0);

    let tip = cursor + dir * 24.0;
    let wing_l = cursor + dir * 14.5 + perp * 4.8;
    let wing_r = cursor + dir * 14.5 - perp * 4.8;
    let notch = cursor + dir * 17.2;

    let fill = Color32::from_rgba_unmultiplied(0xd4, 0xeb, 0xff, (230.0 * fade) as u8);
    let halo = Color32::from_rgba_unmultiplied(10, 14, 22, (235.0 * fade) as u8);
    draw_chevron(painter, tip, wing_l, notch, wing_r, fill, halo);
}

/// Draws a directional arrow and distance badge along the window boundary when bullseye is offscreen.
fn draw_edge_be_pointer(
    painter: &Painter,
    screen: Rect,
    be_pos: Pos2,
    dist_nm: f64,
    hud_scale: f32,
) {
    let safe = Rect::from_min_max(
        Pos2::new(screen.left() + 14.0, screen.top() + 34.0),
        Pos2::new(screen.right() - 14.0, screen.bottom() - 36.0),
    );
    if !safe.is_positive() || safe.contains(be_pos) {
        return;
    }
    let Some((tip, dir)) = intersect_rect_edge(safe, be_pos) else {
        return;
    };
    let perp = Vec2::new(-dir.y, dir.x);

    let wing_l = tip - dir * 13.0 + perp * 6.5;
    let wing_r = tip - dir * 13.0 - perp * 6.5;
    let notch = tip - dir * 9.5;
    let fill = Color32::from_rgb(0xdc, 0xf0, 0xff);
    let halo = Color32::from_rgba_unmultiplied(10, 14, 22, 240);
    draw_chevron(painter, tip, wing_l, notch, wing_r, fill, halo);

    // Compact BE badge tucked inward behind the edge arrow, clamped inside safe rect.
    let text = format!("BE {:.0}", dist_nm);
    let font = FontId::monospace((11.5 * hud_scale).clamp(6.0, 96.0));
    let galley = painter.layout_no_wrap(text, font, fill);
    let pad = Vec2::new(5.5, 2.5) * hud_scale.clamp(0.7, 2.0);
    let size = galley.size() + pad * 2.0;
    let desired_center = tip - dir * (16.0 + size.x.max(size.y) * 0.45);
    let clamped_min = Pos2::new(
        (desired_center.x - size.x * 0.5).clamp(safe.left() + 2.0, safe.right() - size.x - 2.0),
        (desired_center.y - size.y * 0.5).clamp(safe.top() + 2.0, safe.bottom() - size.y - 2.0),
    );
    let bg_rect = Rect::from_min_size(clamped_min, size);
    painter.rect_filled(
        bg_rect,
        CornerRadius::same(4),
        Color32::from_rgba_unmultiplied(12, 16, 22, 220),
    );
    painter.rect_stroke(
        bg_rect,
        CornerRadius::same(4),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(110, 145, 185, 140)),
        egui::StrokeKind::Inside,
    );
    painter.galley(clamped_min + pad, galley, fill);
}

fn draw_chevron(
    painter: &Painter,
    tip: Pos2,
    wing_l: Pos2,
    notch: Pos2,
    wing_r: Pos2,
    fill: Color32,
    halo: Color32,
) {
    // Dark outline behind the two triangles for crisp contrast on bright charts.
    painter.add(Shape::closed_line(
        vec![tip, wing_l, notch, wing_r],
        Stroke::new(2.4, halo),
    ));
    painter.add(Shape::convex_polygon(
        vec![tip, wing_l, notch],
        fill,
        Stroke::NONE,
    ));
    painter.add(Shape::convex_polygon(
        vec![tip, notch, wing_r],
        fill,
        Stroke::NONE,
    ));
}

/// Intersects the ray from `rect.center()` toward `target` with `rect`'s boundary,
/// returning `(edge_point, unit_direction)`.
pub(crate) fn intersect_rect_edge(rect: Rect, target: Pos2) -> Option<(Pos2, Vec2)> {
    let center = rect.center();
    let delta = target - center;
    let len = delta.length();
    if len < 1e-4 {
        return None;
    }
    let tx = if delta.x > 0.0 {
        (rect.right() - center.x) / delta.x
    } else if delta.x < 0.0 {
        (rect.left() - center.x) / delta.x
    } else {
        f32::INFINITY
    };
    let ty = if delta.y > 0.0 {
        (rect.bottom() - center.y) / delta.y
    } else if delta.y < 0.0 {
        (rect.top() - center.y) / delta.y
    } else {
        f32::INFINITY
    };
    let t = tx.min(ty);
    if !t.is_finite() || t <= 0.0 {
        return None;
    }
    Some((center + delta * t, delta / len))
}

/// Picks a clean nautical-mile step whose logical width falls near `[70, 180]` px.
pub(crate) fn pick_scale_bar(logical_px_per_m: f64) -> Option<(f64, f32)> {
    if !logical_px_per_m.is_finite() || logical_px_per_m <= 0.0 {
        return None;
    }
    let mut best = None;
    let target = 120.0;
    for &nm in SCALE_STEPS_NM {
        let width = nm * NM_TO_METERS * logical_px_per_m;
        if (48.0..=220.0).contains(&width) {
            let err = (width - target).abs();
            if best.is_none_or(|(_, _, best_err)| err < best_err) {
                best = Some((nm, width as f32, err));
            }
        }
    }
    best.map(|(nm, w, _)| (nm, w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_bar_picks_clean_steps_across_zooms() {
        let (nm, px) = pick_scale_bar(0.002).unwrap();
        assert_eq!(nm, 20.0);
        assert!((48.0..=220.0).contains(&px));

        let (nm_far, _) = pick_scale_bar(0.0002).unwrap();
        assert_eq!(nm_far, 200.0);
    }

    #[test]
    fn edge_intersection_clamps_offscreen_bullseye_to_boundary() {
        let rect = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(110.0, 120.0));
        // Straight right of center (60, 70) -> hits right edge (110, 70).
        let (edge, dir) = intersect_rect_edge(rect, Pos2::new(500.0, 70.0)).unwrap();
        assert!((edge.x - 110.0).abs() < 1e-3 && (edge.y - 70.0).abs() < 1e-3);
        assert!((dir.x - 1.0).abs() < 1e-3 && dir.y.abs() < 1e-3);

        // Straight above center -> hits top edge (60, 20).
        let (edge, dir) = intersect_rect_edge(rect, Pos2::new(60.0, -200.0)).unwrap();
        assert!((edge.x - 60.0).abs() < 1e-3 && (edge.y - 20.0).abs() < 1e-3);
        assert!(dir.x.abs() < 1e-3 && (dir.y + 1.0).abs() < 1e-3);
    }
}
