//! Dynamic bullseye polar grid planner: computes visible concentric rings, magnetic radial
//! spokes, and world-anchored range/bearing label placements for the current camera view.

use glam::DVec2;

use super::circles::CircleInstance;
use super::lines::LineInstance;
use crate::config::{BullseyeLabelMode, Layers, Radar};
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
    /// Magnetic bearing in degrees `[0, 360)`.
    pub mag_deg: u32,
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
                    mag_deg,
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

    /// Picks a single collinear ray from bullseye for range-ring labels according to `mode`.
    /// In [`BullseyeLabelMode::Sticky`], remembers and holds the chosen discrete magnetic radial
    /// in `sticky_mag_deg` across frames until it leaves the viewport or another radial clearly
    /// covers more visible major rings.
    pub fn resolve_label_ray(
        &self,
        camera: &Camera,
        layers: &Layers,
        mode: BullseyeLabelMode,
        scale_factor: f64,
        sticky_mag_deg: &mut Option<u32>,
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

        let eval = |dir: DVec2| -> Option<(usize, f64, f64)> {
            let (t_enter, t_exit) = ray_aabb_interval(self.center, dir, min_w, max_w)?;
            let count = major_radii
                .iter()
                .filter(|&&r| r >= t_enter && r <= t_exit)
                .count();
            (count > 0).then_some((count, t_enter, t_exit))
        };

        let mag_dir = |deg: u32| -> DVec2 {
            let (s, c) = (deg as f64 + self.mag_var_deg).to_radians().sin_cos();
            DVec2::new(s, c)
        };

        match mode {
            BullseyeLabelMode::North => {
                let dir = mag_dir(0);
                let (_, t_enter, t_exit) = eval(dir)?;
                Some((dir, t_enter, t_exit))
            }
            BullseyeLabelMode::Dynamic => {
                let mut candidates: Vec<DVec2> = Vec::with_capacity(18);
                for deg in [0u32, 90, 180, 270] {
                    candidates.push(mag_dir(deg));
                }
                if layers.bullseye_spokes {
                    for deg in [60u32, 30, 300, 330, 120, 150, 240, 210] {
                        candidates.push(mag_dir(deg));
                    }
                }
                let view_center = (min_w + max_w) * 0.5;
                for pt in [
                    view_center,
                    DVec2::new(max_w.x, max_w.y),
                    DVec2::new(min_w.x, max_w.y),
                    DVec2::new(max_w.x, min_w.y),
                    DVec2::new(min_w.x, min_w.y),
                ] {
                    let dir = (pt - self.center).normalize_or_zero();
                    if dir.length_squared() > 0.5 {
                        candidates.push(dir);
                    }
                }

                let mut best: Option<(usize, DVec2, f64, f64)> = None;
                for dir in candidates {
                    let Some((count, t_enter, t_exit)) = eval(dir) else {
                        continue;
                    };
                    if best.is_none_or(|(best_count, ..)| count > best_count) {
                        best = Some((count, dir, t_enter, t_exit));
                        if count == major_radii.len() {
                            break;
                        }
                    }
                }
                best.map(|(_, dir, t_enter, t_exit)| (dir, t_enter, t_exit))
            }
            BullseyeLabelMode::Sticky => {
                let current = sticky_mag_deg.and_then(|deg| {
                    let dir = mag_dir(deg);
                    eval(dir).map(|(count, t_enter, t_exit)| (deg, dir, count, t_enter, t_exit))
                });

                // Evaluate discrete world radials in priority order: cardinals first, then 30°
                // radials, falling back to 10° and then snapped 1° only when zoomed deep into an
                // off-axis sector that no coarser radial intersects.
                let mut best: Option<(u32, DVec2, usize, f64, f64)> = None;
                let consider =
                    |best: &mut Option<(u32, DVec2, usize, f64, f64)>, deg: u32| {
                        let dir = mag_dir(deg);
                        let Some((count, t_enter, t_exit)) = eval(dir) else {
                            return;
                        };
                        let span = t_exit - t_enter;
                        let better = match *best {
                            None => true,
                            Some((_, _, b_count, b_enter, b_exit)) => {
                                count > b_count
                                    || (count == b_count && span > (b_exit - b_enter) * 1.15)
                            }
                        };
                        if better {
                            *best = Some((deg, dir, count, t_enter, t_exit));
                        }
                    };

                for deg in [0u32, 90, 180, 270] {
                    consider(&mut best, deg);
                }
                for deg in [60u32, 30, 300, 330, 120, 150, 240, 210] {
                    consider(&mut best, deg);
                }
                if best.is_none() {
                    for step in 0..36u32 {
                        consider(&mut best, step * 10);
                    }
                }
                if best.is_none() {
                    let view_center = (min_w + max_w) * 0.5;
                    let delta = view_center - self.center;
                    if delta.length_squared() > 1.0 {
                        let true_deg = delta.x.atan2(delta.y).to_degrees();
                        let mag = (true_deg - self.mag_var_deg).rem_euclid(360.0).round() as u32
                            % 360;
                        consider(&mut best, mag);
                    }
                }

                match (current, best) {
                    (Some((cur_deg, cur_dir, cur_count, cur_enter, cur_exit)), Some((best_deg, best_dir, best_count, best_enter, best_exit))) => {
                        let cur_span = (cur_exit - cur_enter).max(0.0);
                        let best_span = (best_exit - best_enter).max(0.0);
                        let should_switch = best_deg != cur_deg
                            && (best_count >= cur_count + 2
                                || (cur_count == 1
                                    && best_count >= 2
                                    && best_span > cur_span * 1.4));
                        if should_switch {
                            *sticky_mag_deg = Some(best_deg);
                            Some((best_dir, best_enter, best_exit))
                        } else {
                            Some((cur_dir, cur_enter, cur_exit))
                        }
                    }
                    (Some((_, cur_dir, _, cur_enter, cur_exit)), None) => {
                        Some((cur_dir, cur_enter, cur_exit))
                    }
                    (None, Some((best_deg, best_dir, _, best_enter, best_exit))) => {
                        *sticky_mag_deg = Some(best_deg);
                        Some((best_dir, best_enter, best_exit))
                    }
                    (None, None) => {
                        *sticky_mag_deg = None;
                        None
                    }
                }
            }
        }
    }

    /// Computes one clean bearing label placement per visible spoke, anchored at the outer
    /// visible end of each spoke inside the inset viewport (keeping the map interior uncluttered
    /// while remaining visible when zoomed in). Returns `(mag_deg, screen_px)`.
    pub fn spoke_labels(
        &self,
        camera: &Camera,
        scale_factor: f64,
        avoid_screen: &[DVec2],
    ) -> Vec<(u32, DVec2)> {
        let viewport = camera.viewport();
        let pad_left = (40.0 * scale_factor).min(viewport.x * 0.25);
        let pad_right = pad_left;
        let pad_top = (42.0 * scale_factor).min(viewport.y * 0.25);
        let pad_bottom = (46.0 * scale_factor).min(viewport.y * 0.25);
        let top_left = camera.screen_to_world(DVec2::new(pad_left, pad_top));
        let bottom_right =
            camera.screen_to_world(DVec2::new(viewport.x - pad_right, viewport.y - pad_bottom));
        let min_w = DVec2::new(top_left.x.min(bottom_right.x), top_left.y.min(bottom_right.y));
        let max_w = DVec2::new(top_left.x.max(bottom_right.x), top_left.y.max(bottom_right.y));

        let scale = camera.scale().max(1e-9);
        let logical_scale = scale / scale_factor.max(1e-3);
        let min_seg_px = 42.0;
        let min_sep_px = 44.0 * scale_factor;
        let avoid_sep_px = 38.0 * scale_factor;
        let nudge_m = 30.0 * scale_factor / scale;

        // Place higher-priority spokes first (cardinals -> 30° -> 10°) so major bearings win if
        // two spokes converge near a corner.
        let mut order: Vec<usize> = (0..self.spokes.len()).collect();
        order.sort_by_key(|&i| {
            let s = &self.spokes[i];
            if s.is_cardinal {
                (0u8, s.mag_deg)
            } else if s.mag_deg.is_multiple_of(30) {
                (1u8, s.mag_deg)
            } else {
                (2u8, s.mag_deg)
            }
        });

        let mut placed: Vec<(u32, DVec2)> = Vec::new();
        for idx in order {
            let spoke = &self.spokes[idx];
            if spoke.alpha_scale < 0.14 {
                continue;
            }
            let Some((t_enter, t_exit)) = ray_aabb_interval(self.center, spoke.dir, min_w, max_w)
            else {
                continue;
            };
            let lo = t_enter.max(spoke.inner_m);
            let hi = t_exit.min(spoke.outer_m);
            if hi <= lo || (hi - lo) * logical_scale < min_seg_px {
                continue;
            }

            let mut t = hi;
            let mut screen = camera.world_to_screen(self.center + spoke.dir * t);
            if avoid_screen
                .iter()
                .any(|p| p.distance(screen) < avoid_sep_px)
                && t - nudge_m >= lo
            {
                t -= nudge_m;
                screen = camera.world_to_screen(self.center + spoke.dir * t);
            }

            if placed.iter().any(|(_, p)| p.distance(screen) < min_sep_px) {
                continue;
            }
            placed.push((spoke.mag_deg, screen));
        }
        placed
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
        let mut sticky = None;
        let (dir, t_enter, t_exit) = grid
            .resolve_label_ray(&cam, &layers, BullseyeLabelMode::Dynamic, 1.0, &mut sticky)
            .unwrap();
        // On a wide 1920x800 viewport centered on BE, North is short while a horizontal/diagonal
        // ray covers more rings collinearly (|dir.x| > 0).
        assert!(dir.x.abs() > 0.4, "expected wide-axis ray, got {dir:?}");
        assert!(t_exit > t_enter);
    }

    #[test]
    fn sticky_label_ray_holds_radial_across_small_pans_and_switches_when_offscreen() {
        let mut cam = Camera::new(DVec2::new(1600.0, 900.0));
        cam.fit(
            crate::view::Rect::new(DVec2::ZERO, DVec2::splat(1_024_000.0)),
            0.02,
        );
        let layers = Layers::default();
        let radar = Radar::default();
        let be = [512_000.0, 512_000.0];

        // Pick an initial radial, then nudge the camera slightly: sticky mode holds it.
        let mut sticky = None;
        let grid1 = BullseyeGrid::build(be, &cam, &layers, &radar, 0.0, 1.0);
        grid1
            .resolve_label_ray(&cam, &layers, BullseyeLabelMode::Sticky, 1.0, &mut sticky)
            .unwrap();
        let initial = sticky.expect("sticky radial should be recorded");

        cam.pan_px(DVec2::new(40.0, -25.0));
        let grid2 = BullseyeGrid::build(be, &cam, &layers, &radar, 0.0, 1.0);
        grid2
            .resolve_label_ray(&cam, &layers, BullseyeLabelMode::Sticky, 1.0, &mut sticky)
            .unwrap();
        assert_eq!(sticky, Some(initial), "small pan should not switch radial");

        // Pan far so the initial radial leaves the viewport: sticky mode switches cleanly.
        let (s, c) = (initial as f64).to_radians().sin_cos();
        // Pan the camera in the opposite direction of the initial radial (moving BE off-edge
        // along +initial so only the opposite hemisphere remains visible).
        cam.pan_px(DVec2::new(s * 1400.0, -c * 1400.0));
        let grid3 = BullseyeGrid::build(be, &cam, &layers, &radar, 0.0, 1.0);
        let res =
            grid3.resolve_label_ray(&cam, &layers, BullseyeLabelMode::Sticky, 1.0, &mut sticky);
        assert!(res.is_some());
        assert_ne!(
            sticky,
            Some(initial),
            "far pan off original radial should switch to a visible radial"
        );
    }

    #[test]
    fn north_label_mode_always_uses_magnetic_north() {
        let mut cam = Camera::new(DVec2::new(1920.0, 800.0));
        cam.fit(
            crate::view::Rect::new(DVec2::ZERO, DVec2::splat(1_024_000.0)),
            0.02,
        );
        let layers = Layers::default();
        let radar = Radar::default();
        let grid = BullseyeGrid::build([512_000.0, 512_000.0], &cam, &layers, &radar, -7.5, 1.0);
        let mut sticky = None;
        let (dir, ..) = grid
            .resolve_label_ray(&cam, &layers, BullseyeLabelMode::North, 1.0, &mut sticky)
            .unwrap();
        let expected = DVec2::new((-7.5_f64).to_radians().sin(), (-7.5_f64).to_radians().cos());
        assert!(dir.distance(expected) < 1e-6);
    }

    #[test]
    fn spoke_labels_cover_visible_bearings_including_zoomed_in_views() {
        let mut cam = Camera::new(DVec2::new(1600.0, 900.0));
        cam.fit(
            crate::view::Rect::new(DVec2::ZERO, DVec2::splat(1_024_000.0)),
            0.02,
        );
        let layers = Layers::default();
        let radar = Radar::default();
        let be = [512_000.0, 512_000.0];

        // Full theater view: 12 30° spokes -> up to 12 unique bearing labels along the perimeter.
        let grid = BullseyeGrid::build(be, &cam, &layers, &radar, 0.0, 1.0);
        let labels = grid.spoke_labels(&cam, 1.0, &[]);
        assert_eq!(labels.len(), 12);

        // Zoom in 16x on a sector ~61 NM northeast of bullseye -> 10° spokes appear and get labeled.
        let sector = DVec2::new(512_000.0 + 80_000.0, 512_000.0 + 80_000.0);
        cam.set_center(sector);
        cam.zoom_about(DVec2::new(800.0, 450.0), cam.log_zoom() + (16.0_f64).ln());
        let zoomed_grid = BullseyeGrid::build(be, &cam, &layers, &radar, 0.0, 1.0);
        let zoomed_labels = zoomed_grid.spoke_labels(&cam, 1.0, &[]);
        assert!(
            zoomed_labels.iter().any(|&(deg, _)| deg == 40)
                && zoomed_labels.iter().any(|&(deg, _)| deg == 50),
            "zoomed-in off-BE view should label visible 040° and 050° lines of bearing: {zoomed_labels:?}"
        );
        // Check all returned labels stay inside the viewport.
        for (_, pos) in &zoomed_labels {
            assert!(pos.x >= 39.0 && pos.x <= 1561.0 && pos.y >= 41.0 && pos.y <= 855.0);
        }
    }
}
