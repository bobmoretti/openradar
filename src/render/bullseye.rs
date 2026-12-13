//! Dynamic bullseye polar grid planner: computes visible concentric rings, magnetic radial
//! spokes, and non-cluttered range/bearing label placements for the current camera view.

use glam::DVec2;

use super::circles::CircleInstance;
use super::lines::{FLAG_SOFT_HALO, LineInstance};
use crate::config::{Layers, Radar};
use crate::tactical::NM_TO_METERS;
use crate::view::Camera;

/// Aviation-standard major ring spacings, in nautical miles.
const MAJOR_STEPS_NM: &[f64] = &[1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0];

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

/// Planned bullseye grid geometry and label anchors for one frame.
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
            let minor_nm = minor_step_for(major_nm);
            let minor_px = minor_nm * logical_px_per_nm;
            let minor_fade = ((minor_px - 24.0) / 28.0).clamp(0.0, 1.0) as f32;

            let max_nm = (max_dist_m / NM_TO_METERS).ceil().min(MAX_DYNAMIC_NM);
            let min_nm = (min_dist_m / NM_TO_METERS).floor().max(0.0);

            let step_nm = if minor_fade > 0.02 { minor_nm } else { major_nm };
            let start_idx = ((min_nm / step_nm).floor() as u64).max(1);
            let end_idx = ((max_nm / step_nm).ceil() as u64).min(start_idx + 128);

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

        // Keep bullseye reticle clean in the center by starting spokes just outside the reticle.
        let reticle_clear_m = 16.0 / logical_px_per_m.max(1e-9);
        let spoke_30_inner_m = (major_nm * NM_TO_METERS).max(46.0 / logical_px_per_m.max(1e-9));
        let spoke_10_inner_m = (major_nm * 2.0 * NM_TO_METERS).max(125.0 / logical_px_per_m.max(1e-9));

        // Smoothly fade 10-degree intermediate spokes in once the outer arc spacing is wide enough.
        let ref_r_px = (max_dist_m.min(grid_outer_m) * logical_px_per_m).max(120.0);
        let arc_10_px = ref_r_px * (10.0_f64).to_radians();
        let minor_spoke_fade = if radar.bullseye_dynamic_grid {
            ((arc_10_px - 38.0) / 36.0).clamp(0.0, 1.0) as f32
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
                (spoke_30_inner_m, 0.72)
            } else {
                (spoke_10_inner_m, 0.48 * minor_spoke_fade)
            };

            if alpha_scale > 0.02 && inner_m < grid_outer_m {
                // Convert magnetic radial bearing to true world angle:
                // true_deg = mag_deg + mag_var_deg (so mag 000 points along mag_var_deg).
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

    /// Emits GPU circle and line instances with balanced high-contrast dark casing so the grid
    /// stays legible on both bright charts and dark AWACS maps without overpowering contacts.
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
                (0.46, 1.25 * px, 0.56)
            } else {
                (0.24 * ring.alpha_scale, 1.0 * px, 0.34 * ring.alpha_scale)
            };
            circles.push(CircleInstance {
                color: [0.88, 0.94, 1.0, alpha],
                center,
                radius_m: ring.radius_m as f32,
                width_px,
                halo_alpha,
                fill_alpha: 0.0,
                padding: [0; 2],
            });
        }

        for spoke in &self.spokes {
            let a = (self.center + spoke.dir * spoke.inner_m)
                .as_vec2()
                .to_array();
            let b = (self.center + spoke.dir * spoke.outer_m)
                .as_vec2()
                .to_array();
            let (alpha, width_px) = if spoke.is_cardinal {
                (0.48, 1.25 * px)
            } else {
                (0.30 * spoke.alpha_scale, 1.0 * px)
            };
            lines.push(LineInstance {
                color: [0.88, 0.94, 1.0, alpha],
                a,
                b,
                width_px,
                flags: FLAG_SOFT_HALO,
                padding: [0; 2],
            });
        }
    }
}

/// Picks the smallest aviation NM step whose logical spacing is at least ~85 px.
pub(crate) fn pick_major_step_nm(logical_px_per_nm: f64) -> f64 {
    if !logical_px_per_nm.is_finite() || logical_px_per_nm <= 0.0 {
        return 20.0;
    }
    for &step in MAJOR_STEPS_NM {
        if step * logical_px_per_nm >= 85.0 {
            return step;
        }
    }
    *MAJOR_STEPS_NM.last().unwrap()
}

fn minor_step_for(major_nm: f64) -> f64 {
    if major_nm >= 100.0 {
        50.0
    } else if major_nm >= 20.0 {
        10.0
    } else if major_nm >= 10.0 {
        5.0
    } else if major_nm >= 2.0 {
        1.0
    } else {
        0.5
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_grid_refines_cleanly_across_zooms() {
        assert_eq!(pick_major_step_nm(1.0), 100.0);
        assert_eq!(pick_major_step_nm(2.0), 50.0);
        assert_eq!(pick_major_step_nm(5.0), 20.0);
        assert_eq!(pick_major_step_nm(10.0), 10.0);
        assert_eq!(pick_major_step_nm(20.0), 5.0);
        assert_eq!(pick_major_step_nm(50.0), 2.0);
        assert_eq!(pick_major_step_nm(100.0), 1.0);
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
        let cardinals_only = BullseyeGrid::build([512_000.0, 512_000.0], &cam, &layers, &radar, -7.5, 1.0);
        assert_eq!(cardinals_only.spokes.len(), 4);

        layers.bullseye_spokes = true;
        let with_spokes = BullseyeGrid::build([512_000.0, 512_000.0], &cam, &layers, &radar, -7.5, 1.0);
        assert!(with_spokes.spokes.len() >= 12);
    }
}
