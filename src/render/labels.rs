//! Draws tactical datablocks beside visible entities and range labels along bullseye rings.

use glam::DVec2;
use orng_gpu::{Pass, VulkanCore};
use orng_text::{Style, Text};
use orng_world::World;

use super::markers;
use crate::bms_ini::MissionAnnotations;
use crate::config::{Layers, Radar};
use crate::tactical::{self, Category, NM_TO_METERS};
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

    /// Lays out tactical datablocks and bullseye ring labels for this frame.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_world(
        &mut self,
        world: &World,
        camera: &Camera,
        layers: &Layers,
        radar: &Radar,
        mag_var_deg: f64,
        scale_factor: f64,
    ) {
        let viewport = camera.viewport();

        // 1. Subtle bullseye range-ring distance labels along the magnetic north radial.
        if layers.bullseye
            && let Some(center) = tactical::find_bullseye(world)
        {
            let step_m = radar.bullseye_ring_nm * NM_TO_METERS;
            if step_m * camera.scale() >= 28.0 * scale_factor {
                let rad = mag_var_deg.to_radians();
                let (s, c) = rad.sin_cos();
                let ring_style = Style {
                    color: [0xd4, 0xde, 0xeb, 0xb8],
                    background: Some([0x10, 0x14, 0x18, 0x70]),
                };
                for i in 1..=radar.bullseye_rings {
                    let dist_m = step_m * i as f64;
                    let world_pos = DVec2::new(
                        center[0] as f64 + dist_m * s,
                        center[1] as f64 + dist_m * c,
                    );
                    let screen = camera.world_to_screen(world_pos);
                    if screen.x > -40.0
                        && screen.x < viewport.x + 40.0
                        && screen.y > -20.0
                        && screen.y < viewport.y + 20.0
                    {
                        let nm = (radar.bullseye_ring_nm * i as f64).round() as i64;
                        let label = format!("{nm}");
                        self.text
                            .add_centered(&label, [screen.x as f32, screen.y as f32], &ring_style);
                    }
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
