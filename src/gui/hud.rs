//! Non-interactive scope HUD overlays: cursor bullseye / BRAA readout, bullseye directional
//! pointers (cursor chevron and offscreen window-edge arrow), and dynamic NM scale bar.

use egui::{
    Color32, CornerRadius, FontId, LayerId, Order, Painter, Pos2, Rect, Shape, Stroke, Ui, Vec2,
};

use super::Status;
use crate::config::BullseyePointer;
use crate::tactical::NM_TO_METERS;

const SCALE_STEPS_NM: &[f64] = &[1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0];

pub fn show(ui: &mut Ui, status: &Status) {
    let ctx = ui.ctx();
    let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::new("scope hud")));
    let screen = ctx.content_rect();
    let hud_scale = status.config.text.scale.hud as f32;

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
