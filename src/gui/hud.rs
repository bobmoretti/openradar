//! Non-interactive scope HUD overlays: cursor bullseye / BRAA readout and dynamic NM scale bar.

use egui::{Align2, Color32, CornerRadius, FontId, LayerId, Order, Pos2, Rect, Stroke, Ui, Vec2};

use super::Status;
use crate::tactical::NM_TO_METERS;

const SCALE_STEPS_NM: &[f64] = &[1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0];

pub fn show(ui: &mut Ui, status: &Status) {
    let ctx = ui.ctx();
    let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::new("scope hud")));

    // 1. Cursor BRAA or Bullseye polar readout.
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
            let font = FontId::monospace(12.5);
            let galley = painter.layout_no_wrap(text, font, accent);
            let pad = Vec2::new(7.0, 3.5);
            let cursor = Pos2::new(readout.cursor_logical[0], readout.cursor_logical[1]);
            let screen = ctx.content_rect();
            let mut pos = cursor + Vec2::new(16.0, -galley.size().y - 12.0);
            if pos.x + galley.size().x + pad.x * 2.0 > screen.right() - 8.0 {
                pos.x = cursor.x - galley.size().x - pad.x * 2.0 - 16.0;
            }
            if pos.y < screen.top() + 30.0 {
                pos.y = cursor.y + 18.0;
            }
            let bg_rect = Rect::from_min_size(pos, galley.size() + pad * 2.0);
            painter.rect_filled(
                bg_rect,
                CornerRadius::same(4),
                Color32::from_rgba_unmultiplied(12, 16, 22, 210),
            );
            painter.rect_stroke(
                bg_rect,
                CornerRadius::same(4),
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(90, 110, 135, 110)),
                egui::StrokeKind::Inside,
            );
            painter.galley(pos + pad, galley, accent);
        }
    }

    // 2. Dynamic nautical-mile scale bar (bottom-left above the status bar).
    if status.pixels_per_meter > 0.0
        && let Some((nm, bar_px)) = pick_scale_bar(status.pixels_per_meter)
    {
        let screen = ctx.content_rect();
        let pad = Vec2::new(10.0, 6.0);
        let box_w = bar_px + pad.x * 2.0;
        let box_h = 30.0;
        // Sit neatly in the bottom-left above the playback/status bar.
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

        let left_x = min.x + pad.x;
        let right_x = left_x + bar_px;
        let mid_x = (left_x + right_x) * 0.5;
        let y = bg_rect.bottom() - 7.0;
        let stroke = Stroke::new(1.5, Color32::from_rgb(0xd8, 0xe4, 0xf2));
        painter.line_segment([Pos2::new(left_x, y), Pos2::new(right_x, y)], stroke);
        painter.line_segment([Pos2::new(left_x, y - 5.0), Pos2::new(left_x, y + 1.0)], stroke);
        painter.line_segment([Pos2::new(right_x, y - 5.0), Pos2::new(right_x, y + 1.0)], stroke);
        painter.line_segment(
            [Pos2::new(mid_x, y - 3.0), Pos2::new(mid_x, y + 1.0)],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(216, 228, 242, 160)),
        );

        painter.text(
            Pos2::new(mid_x, bg_rect.top() + 9.0),
            Align2::CENTER_CENTER,
            format!("{nm:.0} NM"),
            FontId::monospace(11.5),
            Color32::from_rgb(0xe2, 0xec, 0xf8),
        );
    }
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
}
