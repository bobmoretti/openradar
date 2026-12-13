//! Dynamic bullseye polar grid planner: computes visible concentric rings, magnetic radial
//! spokes, and world-anchored range/bearing label placements for the current camera view.

use glam::DVec2;

use super::circles::CircleInstance;
use super::lines::LineInstance;
use crate::config::{Layers, Radar};
use crate::tactical::NM_TO_METERS;
use crate::view::Camera;

/// Aviation-standard major ring spacings, in nautical miles.
const MAJOR_STEPS_NM: &[f64] = &[1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0];

/// Maximum dynamic grid radius from bullseye (covers a 2048 km theater corner-to-corner).
const MAX_DYNAMIC_NM: f64 = 1200.0;

/// One visible bullseye concentric ring.
#[derive(Clone, Copy, Debug)]
pub(super) struct RingSpec {
    pub radius_nm: f64,
    pub radius_m: f64,
    pub is_major: bool,
    /// `1.0` for major rings; smoothly fades `0.0..=1.0` for subdividing minor rings.
    pub alpha_scale: f32,
}

/// One magnetic radial spoke radiating outward from bullseye.
#[derive(Clone, Copy, Debug)]
pub(super) struct SpokeSpec {
    /// Unit direction vector in world space `(east, north)`.
    pub dir: DVec2,
    pub inner_m: f64,
    pub outer_m: f64,
    pub is_cardinal: bool,
    pub alpha_scale: f32,
}

/// Planned bullseye grid geometry and metadata for one frame.
pub(super) struct BullseyeGrid {
    pub center: DVec2,
    pub mag_var_deg: f64,
    pub rings: Vec<RingSpec>,
    pub spokes: Vec<SpokeSpec>,
}

impl BullseyeGrid {
    /// Computes the bullseye grid for the current camera viewport and config.
    pub fn build(
        center: [f32; 2],
        camera: &Camera,
        layers: &Layers,
        radar: &Radar,
        mag_var_deg: f64,
        scale_factor: f64,
    ) -> Self {
        let center = DVec2::new(center[0] as f64, center[1] as f64);
        let viewport = camera.viewport();
        let top_left = camera.screen_to_world(DVec2::ZERO);
        let bottom_right = camera.screen_to_world(viewport);
        let min_w = DVec2::new(top_left.x.min(bottom_right.x), top_left.y.min(bottom_right.y));
        let max_w = DVec2::new(top_left.x.max(bottom_right.x), top_left.y.max(bottom_right.y));

        // Distance interval from bullseye to the visible viewport rectangle.
        let closest = center.clamp(min_w, max_w);
        let min_dist_m = center.distance(closest);
        let max_dist_m = [
            DVec2::new(min_w.x, min_w.y),
            DVec2::new(max_w.x, min_w.y),
            DVec2::new(min_w.x, max_w.y),
            DVec2::new(max_w.x, max_w.y),
        ]
        .into_iter()
        .map(|corner| center.distance(corner))
        .fold(0.0_f64, f64::max);

        let logical_px_per_m = camera.scale() / scale_factor.max(1e-3);
        let logical_px_per_nm = logical_px_per_m * NM_TO_METERS;

        let mut rings = Vec::new();
        let (major_nm, grid_outer_m) = if radar.bullseye_dynamic_grid {
            let major_nm = pick_major_step_nm(logical_px_per_nm);
            // Only subdivide halfway on even aviation steps, and only once the minor spacing
            // is wide enough (~85+ logical px) to keep the scope clean and airy.
            let minor_nm = minor_step_for(major_nm);
            let minor_fade = minor_nm.map_or(0.0_f32, |m| {
                let minor_px = m * logical_px_per_nm;
                ((minor_px - 85.0) / 45.0).clamp(0.0, 1.0) as f32
            });

            let max_nm = (max_dist_m / NM_TO_METERS).ceil().min(MAX_DYNAMIC_NM);
            let min_nm = (min_dist_m / NM_TO_METERS).floor().max(0.0);

            let step_nm = match minor_nm {
                Some(m) if minor_fade > 0.02 => m,
                _ => major_nm,
            };
            let start_idx = ((min_nm / step_nm).floor() as u64).max(1);
            let end_idx = ((max_nm / step_nm).ceil() as u64).min(start_idx + 96);

            for idx in start_idx..=end_idx {
                let r_nm = idx as f64 * step_nm;
                if r_nm > MAX_DYNAMIC_NM {
                    break;
                }
                let ratio = r_nm / major_nm;
                let is_major = (ratio - ratio.round()).abs() < 1e-4;
                if !is_major && minor_fade <= 0.02 {
                    continue;
                }
                rings.push(RingSpec {
                    radius_nm: r_nm,
                    radius_m: r_nm * NM_TO_METERS,
                    is_major,
                    alpha_scale: if is_major { 1.0 } else { minor_fade },
                });
            }
            let outer_m = ((max_nm / major_nm).ceil() * major_nm + major_nm)
                .min(MAX_DYNAMIC_NM)
                * NM_TO_METERS;
            (major_nm, outer_m)
        } else {
            let step_nm = radar.bullseye_ring_nm.max(1.0);
            for i in 1..=radar.bullseye_rings {
                let r_nm = step_nm * i as f64;
                rings.push(RingSpec {
                    radius_nm: r_nm,
                    radius_m: r_nm * NM_TO_METERS,
                    is_major: true,
                    alpha_scale: 1.0,
                });
            }
            let outer_m = step_nm * (radar.bullseye_rings + 1) as f64 * NM_TO_METERS;
            (step_nm, outer_m)
        };

        let major_step_m = major_nm * NM_TO_METERS;
        // Keep the bullseye center clean: cardinals clear the reticle, 30-degree spokes begin at
        // the first major ring (or >= 95 logical px), and 10-degree spokes appear only far out
        // when zoomed in closely.
        let reticle_clear_m = 18.0 / logical_px_per_m.max(1e-9);
        let spoke_30_inner_m = major_step_m.max(95.0 / logical_px_per_m.max(1e-9));
        let spoke_10_inner_m = (major_step_m * 2.0).max(240.0 / logical_px_per_m.max(1e-9));

        // Only introduce subtle 10-degree intermediate spokes when zoomed well into a tactical
        // area (major ring step <= 10 NM), so theater-wide and medium views stay clean with 12
        // 30-degree radials.
        let minor_spoke_fade = if radar.bullseye_dynamic_grid && major_nm <= 10.0 {
            ((logical_px_per_nm - 16.0) / 14.0).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        let mut spokes = Vec::new();
        let step_deg: u32 = if !layers.bullseye_spokes {
            90
        } else if minor_spoke_fade > 0.02 {
            10
        } else {
            30
        };

        let mut mag_deg = 0u32;
        while mag_deg < 360 {
            let is_cardinal = mag_deg.is_multiple_of(90);
            let is_major_30 = mag_deg.is_multiple_of(30);
            let (inner_m, alpha_scale) = if is_cardinal {
                (reticle_clear_m, 1.0)
            } else if is_major_30 {
                (spoke_30_inner_m, 0.62)
            } else {
                (spoke_10_inner_m, 0.36 * minor_spoke_fade)
            };

            if alpha_scale > 0.02 && inner_m < grid_outer_m {
                let true_rad = (mag_deg as f64 + mag_var_deg).to_radians();
                let (s, c) = true_rad.sin_cos();
                spokes.push(SpokeSpec {
                    dir: DVec2::new(s, c),
                    inner_m,
                    outer_m: grid_outer_m,
                    is_cardinal,
                    alpha_scale,
                });
            }
            mag_deg += step_deg;
        }

        Self {
            center,
            mag_var_deg,
            rings,
            spokes,
        }
    }

    /// Picks a single collinear ray from bullseye through the visible viewport that maximizes
    /// the number of visible major rings along one straight line (preferring cardinal/30° spokes
    /// when they cover just as many rings). Returns `(unit_dir, t_enter_m, t_exit_m)` in world
    /// meters, or `None` if no major rings intersect the inset viewport.
    pub fn label_ray(
        &self,
        camera: &Camera,
        layers: &Layers,
        scale_factor: f64,
    ) -> Option<(DVec2, f64, f64)> {
        let viewport = camera.viewport();
        let pad_x = (44.0 * scale_factor).min(viewport.x * 0.25);
        let pad_y = (40.0 * scale_factor).min(viewport.y * 0.25);
        let top_left = camera.screen_to_world(DVec2::new(pad_x, pad_y));
        let bottom_right = camera.screen_to_world(DVec2::new(viewport.x - pad_x, viewport.y - pad_y));
        let min_w = DVec2::new(top_left.x.min(bottom_right.x), top_left.y.min(bottom_right.y));
        let max_w = DVec2::new(top_left.x.max(bottom_right.x), top_left.y.max(bottom_right.y));

        let min_label_r_m = 26.0 * scale_factor / camera.scale().max(1e-9);
        let major_radii: Vec<f64> = self
            .rings
            .iter()
            .filter(|r| r.is_major && r.radius_m >= min_label_r_m)
            .map(|r| r.radius_m)
            .collect();
        if major_radii.is_empty() {
            return None;
        }

        // Deterministic candidate list: cardinals first, then 30° spokes (when spokes are on),
        // then viewport center and the 4 inset corners so every visible ring can be shown
        // collinearly even on wide aspect ratios or when bullseye is offscreen.
        let mut candidates: Vec<DVec2> = Vec::with_capacity(18);
        let cardinal_degs: [u32; 4] = [0, 90, 180, 270];
        for deg in cardinal_degs {
            let (s, c) = (deg as f64 + self.mag_var_deg).to_radians().sin_cos();
            candidates.push(DVec2::new(s, c));
        }
        if layers.bullseye_spokes {
            for deg in [60u32, 30, 300, 330, 120, 150, 240, 210] {
                let (s, c) = (deg as f64 + self.mag_var_deg).to_radians().sin_cos();
                candidates.push(DVec2::new(s, c));
            }
        }
        let view_center = (min_w + max_w) * 0.5;
        let corners = [
            view_center,
            DVec2::new(max_w.x, max_w.y), // NE
            DVec2::new(min_w.x, max_w.y), // NW
            DVec2::new(max_w.x, min_w.y), // SE
            DVec2::new(min_w.x, min_w.y), // SW
        ];
        for pt in corners {
            let dir = (pt - self.center).normalize_or_zero();
            if dir.length_squared() > 0.5 {
                candidates.push(dir);
            }
        }

        let mut best: Option<(usize, DVec2, f64, f64)> = None;
        for dir in candidates {
            let Some((t_enter, t_exit)) = ray_aabb_interval(self.center, dir, min_w, max_w) else {
                continue;
            };
            let count = major_radii
                .iter()
                .filter(|&&r| r >= t_enter && r <= t_exit)
                .count();
            if count == 0 {
                continue;
            }
            // Strictly greater count wins; ties preserve our deterministic priority order
            // (cardinals -> 30° spokes -> viewport center -> corners) so panning stays steady.
            if best.is_none_or(|(best_count, ..)| count > best_count) {
                best = Some((count, dir, t_enter, t_exit));
                if count == major_radii.len() {
                    break;
                }
            }
        }
        best.map(|(_, dir, t_enter, t_exit)| (dir, t_enter, t_exit))
    }

    /// Emits GPU circle and line instances with balanced dark casing so the grid stays legible
    /// on both bright charts and dark AWACS maps without visually cluttering contacts.
    pub fn emit_geometry(
        &self,
        scale_factor: f64,
        circles: &mut Vec<CircleInstance>,
        lines: &mut Vec<LineInstance>,
    ) {
        let px = scale_factor as f32;
        let center = self.center.as_vec2().to_array();

        for ring in &self.rings {
            let (alpha, width_px, halo_alpha) = if ring.is_major {
                (0.36, 1.2 * px, 0.44)
            } else {
                (0.18 * ring.alpha_scale, 1.0 * px, 0.24 * ring.alpha_scale)
            };
            circles.push(CircleInstance {
                color: [0.88, 0.94, 1.0, alpha],
                center,
                radius_m: ring.radius_m as f32,
                width_px,
                halo_alpha,
                fill_alpha: 0.0,
                stroke_px: 1.25 * px,
                padding: 0,
            });
        }

        for spoke in &self.spokes {
            let a = (self.center + spoke.dir * spoke.inner_m)
                .as_vec2()
                .to_array();
            let b = (self.center + spoke.dir * spoke.outer_m)
                .as_vec2()
                .to_array();
            let (alpha, width_px, stroke_alpha) = if spoke.is_cardinal {
                (0.40, 1.2 * px, 0.46)
            } else {
                (0.24 * spoke.alpha_scale, 1.0 * px, 0.34 * spoke.alpha_scale)
            };
            lines.push(LineInstance {
                color: [0.88, 0.94, 1.0, alpha],
                a,
                b,
                width_px,
                flags: 0,
                stroke_px: 1.2 * px,
                stroke_alpha,
            });
        }
    }
}

/// Intersects the ray `origin + t * dir` (`t >= 0`) with the axis-aligned box `[min, max]`,
/// returning `Some((t_enter, t_exit))` clamped to `t >= 0` if the ray hits the box.
fn ray_aabb_interval(origin: DVec2, dir: DVec2, min: DVec2, max: DVec2) -> Option<(f64, f64)> {
    let mut t_min = 0.0_f64;
    let mut t_max = f64::INFINITY;
    for axis in 0..2 {
        let o = origin[axis];
        let d = dir[axis];
        let lo = min[axis];
        let hi = max[axis];
        if d.abs() < 1e-12 {
            if o < lo || o > hi {
                return None;
            }
        } else {
            let mut t1 = (lo - o) / d;
            let mut t2 = (hi - o) / d;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            t_min = t_min.max(t1);
            t_max = t_max.min(t2);
            if t_min > t_max {
                return None;
            }
        }
    }
    (t_max >= t_min).then_some((t_min, t_max))
}

/// Picks the smallest aviation NM step whose logical spacing is at least ~180 px.
pub(crate) fn pick_major_step_nm(logical_px_per_nm: f64) -> f64 {
    if !logical_px_per_nm.is_finite() || logical_px_per_nm <= 0.0 {
        return 50.0;
    }
    for &step in MAJOR_STEPS_NM {
        if step * logical_px_per_nm >= 180.0 {
            return step;
        }
    }
    *MAJOR_STEPS_NM.last().unwrap()
}

/// Clean halfway minor ring step for even major steps (keeps every ring a round aviation number).
fn minor_step_for(major_nm: f64) -> Option<f64> {
    if major_nm >= 200.0 {
        Some(100.0)
    } else if major_nm >= 100.0 {
        Some(50.0)
    } else if major_nm >= 20.0 && major_nm < 50.0 {
        Some(10.0)
    } else if major_nm >= 10.0 && major_nm < 20.0 {
        Some(5.0)
    } else if major_nm >= 2.0 && major_nm < 5.0 {
        Some(1.0)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_grid_refines_cleanly_across_zooms() {
        assert_eq!(pick_major_step_nm(1.0), 200.0);
        assert_eq!(pick_major_step_nm(2.0), 100.0);
        assert_eq!(pick_major_step_nm(4.0), 50.0);
        assert_eq!(pick_major_step_nm(10.0), 20.0);
        assert_eq!(pick_major_step_nm(20.0), 10.0);
        assert_eq!(pick_major_step_nm(40.0), 5.0);
        assert_eq!(pick_major_step_nm(100.0), 2.0);
        assert_eq!(pick_major_step_nm(200.0), 1.0);
    }

    #[test]
    fn spokes_toggle_between_cardinals_and_radials() {
        let mut cam = Camera::new(DVec2::new(1600.0, 900.0));
        cam.fit(
            crate::view::Rect::new(DVec2::ZERO, DVec2::splat(1_024_000.0)),
            0.02,
        );
        let mut layers = Layers::default();
        let radar = Radar::default();

        layers.bullseye_spokes = false;
        let cardinals_only =
            BullseyeGrid::build([512_000.0, 512_000.0], &cam, &layers, &radar, -7.5, 1.0);
        assert_eq!(cardinals_only.spokes.len(), 4);

        layers.bullseye_spokes = true;
        let with_spokes =
            BullseyeGrid::build([512_000.0, 512_000.0], &cam, &layers, &radar, -7.5, 1.0);
        assert_eq!(with_spokes.spokes.len(), 12);
    }

    #[test]
    fn label_ray_picks_collinear_angle_covering_wide_viewport_rings() {
        let mut cam = Camera::new(DVec2::new(1920.0, 800.0));
        cam.fit(
            crate::view::Rect::new(DVec2::ZERO, DVec2::splat(1_024_000.0)),
            0.02,
        );
        let layers = Layers::default();
        let radar = Radar::default();
        let grid = BullseyeGrid::build([512_000.0, 512_000.0], &cam, &layers, &radar, 0.0, 1.0);
        let (dir, t_enter, t_exit) = grid.label_ray(&cam, &layers, 1.0).unwrap();
        // On a wide 1920x800 viewport centered on BE, North is short while a horizontal/diagonal
        // ray covers more rings collinearly (|dir.x| > 0).
        assert!(dir.x.abs() > 0.4, "expected wide-axis ray, got {dir:?}");
        assert!(t_exit > t_enter);
    }
}
