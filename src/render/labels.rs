//! Draws tactical datablocks beside visible entities and range labels along bullseye rings.

use glam::DVec2;
use orng_gpu::{Pass, VulkanCore};
use orng_text::{Style, Text};
use orng_world::World;

use super::bullseye::BullseyeGrid;
use super::markers;
use crate::bms_ini::MissionAnnotations;
use crate::config::{Layers, Radar};
use crate::tactical::{self, Category};
use crate::view::Camera;

/// Space between a marker and the box behind its label, in pixels.
const GAP_PX: f32 = 5.0;

/// Padding of the box to the left of the text, in ems. Matches `orng_text`.
const BOX_PADDING_EMS: f32 = 0.4;

/// Appearance of map labels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LabelStyle {
    /// Text size, in physical pixels.
    pub size: f32,
    /// sRGB with straight alpha.
    pub color: [u8; 4],
    /// Color of the box behind the text: sRGB with straight alpha.
    pub background: [u8; 4],
}

impl LabelStyle {
    fn text(&self) -> Style {
        Style {
            color: self.color,
            background: (self.background[3] > 0).then_some(self.background),
        }
    }
}

pub(super) struct Labels {
    text: Text,
    style: Style,
}

impl Labels {
    /// `font` is the contents of the label font's file.
    pub fn new(core: &mut VulkanCore, font: Vec<u8>, style: LabelStyle) -> Self {
        Self {
            text: Text::new(core, font, style.size),
            style: style.text(),
        }
    }

    /// Applies `style` from the next frame. A new size stretches the existing glyphs until
    /// [`Labels::sharpen`] is called.
    pub fn set_style(&mut self, style: LabelStyle) {
        self.text.set_size(style.size);
        self.style = style.text();
    }

    /// Starts rasterizing glyphs at the current size; see [`Text::rebuild`].
    pub fn sharpen(&mut self) {
        self.text.rebuild();
    }

    /// Resets per-frame text state and applies finished glyph pages. Call once per frame
    /// before preparing annotation or entity labels.
    pub fn begin_frame(&mut self, core: &mut VulkanCore) {
        self.text.update(core);
    }

    /// Lays out centered labels for BMS `.ini` PPT threat rings.
    pub fn prepare_annotations(
        &mut self,
        annotations: &MissionAnnotations,
        camera: &Camera,
        color_rgb: [u8; 3],
    ) {
        let viewport = camera.viewport();
        let style = Style {
            color: [color_rgb[0], color_rgb[1], color_rgb[2], 0xf0],
            background: Some([0x10, 0x14, 0x18, 0xa8]),
        };
        for threat in &annotations.threats {
            if threat.name.is_empty() {
                continue;
            }
            let screen = camera.world_to_screen(DVec2::from(threat.center.map(f64::from)));
            if screen.x > -60.0
                && screen.x < viewport.x + 60.0
                && screen.y > -30.0
                && screen.y < viewport.y + 30.0
            {
                self.text
                    .add_centered(&threat.name, [screen.x as f32, screen.y as f32], &style);
            }
        }
    }

    /// Lays out tactical datablocks and bullseye ring/radial labels for this frame.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_world(
        &mut self,
        world: &World,
        camera: &Camera,
        bullseye_grid: Option<&BullseyeGrid>,
        layers: &Layers,
        radar: &Radar,
        scale_factor: f64,
    ) {
        let viewport = camera.viewport();

        // 1. World-anchored bullseye range-ring and radial-bearing labels.
        // Anchoring labels at fixed world intersections (never viewport-relative fallbacks) keeps
        // them completely rigid during panning and glides them smoothly across screen edges.
        if let Some(grid) = bullseye_grid {
            let margin_x = 48.0 * scale_factor;
            let margin_y = 28.0 * scale_factor;
            let visible_on_screen = |s: DVec2| {
                s.x > -margin_x
                    && s.x < viewport.x + margin_x
                    && s.y > -margin_y
                    && s.y < viewport.y + margin_y
            };
            let ring_style = Style {
                color: [0xe0, 0xea, 0xf6, 0xd8],
                background: Some([0x0c, 0x10, 0x16, 0x98]),
            };
            let spoke_style = Style {
                color: [0x9e, 0xc4, 0xe8, 0xc8],
                background: Some([0x0c, 0x10, 0x16, 0x88]),
            };

            let logical_scale = camera.scale() / scale_factor.max(1e-3);
            for ring in &grid.rings {
                if !ring.is_major {
                    continue;
                }
                let ring_px = ring.radius_m * logical_scale;
                let label = format!("{:.0}", ring.radius_nm);

                // Pick a fixed angular spacing around this ring so adjacent labels stay ~300+ px
                // apart along the arc: North-only when small, cardinals at mid radius, and 30°
                // (or 10°) spoke intersections when zoomed into large off-center rings.
                let angle_step_deg: u32 = if ring_px < 110.0 {
                    360
                } else if !layers.bullseye_spokes || ring_px < 460.0 {
                    90
                } else if ring_px < 1400.0 {
                    30
                } else {
                    10
                };

                let mut deg = 0u32;
                while deg < 360 {
                    let (s, c) = (deg as f64 + grid.mag_var_deg).to_radians().sin_cos();
                    let screen =
                        camera.world_to_screen(grid.center + DVec2::new(s, c) * ring.radius_m);
                    if visible_on_screen(screen) {
                        self.text.add_centered(
                            &label,
                            [screen.x as f32, screen.y as f32],
                            &ring_style,
                        );
                    }
                    deg += angle_step_deg;
                }
            }

            // World-anchored 30° radial bearing tags placed cleanly halfway between major rings
            // (every other band: 1.5, 3.5, 5.5, ... major steps) so they never collide with ring
            // range labels and stay visible when zoomed in or when bullseye is offscreen.
            if layers.bullseye_spokes && grid.major_step_m > 0.0 {
                let mut band = 1u32;
                loop {
                    let r_m = (band as f64 + 0.5) * grid.major_step_m;
                    if r_m > grid.grid_outer_m {
                        break;
                    }
                    if r_m * logical_scale >= 120.0 {
                        for spoke in &grid.spokes {
                            if !spoke.mag_deg.is_multiple_of(30) {
                                continue;
                            }
                            if r_m < spoke.inner_m {
                                continue;
                            }
                            let screen = camera.world_to_screen(grid.center + spoke.dir * r_m);
                            if visible_on_screen(screen) {
                                let tag = format!("{:03}\u{00b0}", spoke.mag_deg);
                                self.text.add_centered(
                                    &tag,
                                    [screen.x as f32, screen.y as f32],
                                    &spoke_style,
                                );
                            }
                        }
                    }
                    band += 2;
                }
            }
        }

        // 2. Entity tactical datablocks.
        let entities = world.entities();
        let radius_px = markers::base_radius_px(radar, scale_factor);
        let offset = radius_px + GAP_PX + BOX_PADDING_EMS * self.text.size();
        // Labels extend right from their marker, so one whose marker is left of the frame may
        // still be visible.
        let margin = DVec2::new(
            40.0 * self.text.size() as f64,
            4.0 * self.text.size() as f64,
        );
        let primary_color = self.style.color;
        let secondary_color = [
            (primary_color[0] as f32 * 0.80) as u8,
            (primary_color[1] as f32 * 0.85) as u8,
            (primary_color[2] as f32 * 0.90) as u8,
            primary_color[3],
        ];

        let kinematics = entities.kinematics();
        let visuals = entities.visual();
        let flights = entities.flight();
        let metas = entities.meta();

        for (((kin, vis), flight), meta) in kinematics
            .iter()
            .zip(visuals)
            .zip(flights)
            .zip(metas)
        {
            if !tactical::is_visible(vis.kind, layers) {
                continue;
            }
            let category = tactical::classify_kind(vis.kind);
            match category {
                Category::FixedWing | Category::RotaryWing | Category::Missile => (),
                Category::Bullseye => continue,
                Category::Ground | Category::Sea | Category::Other => {
                    if !layers.surface_labels {
                        continue;
                    }
                }
            }

            let marker = camera.world_to_screen(DVec2::from(kin.pos.map(f64::from)));
            let visible = marker.x > -margin.x
                && marker.x < viewport.x
                && marker.y > -margin.y
                && marker.y < viewport.y + margin.y;
            if !visible {
                continue;
            }

            let line1 = tactical::display_name(world, meta);
            if line1.is_empty() {
                continue;
            }
            let anchor = [marker.x as f32 + offset, marker.y as f32];

            if matches!(category, Category::FixedWing | Category::RotaryWing)
                && let Some(line2) = tactical::air_telemetry_line(kin, flight)
            {
                self.text.add_block(
                    &[(&line1, primary_color), (&line2, secondary_color)],
                    anchor,
                    self.style.background,
                );
            } else {
                self.text.add(&line1, anchor, &self.style);
            }
        }
    }

    /// Draws the labels laid out by [`Labels::prepare`].
    pub fn draw(&mut self, pass: &mut Pass) {
        self.text.draw(pass);
    }
}
