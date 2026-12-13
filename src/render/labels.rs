//! Draws each entity's callsign beside its marker.

use glam::DVec2;
use orng_gpu::{Pass, VulkanCore};
use orng_text::{Style, Text};
use orng_world::World;

use super::markers;
use crate::config::{Layers, Radar};
use crate::tactical;
use crate::view::Camera;

/// Space between a marker and the box behind its label, in pixels.
const GAP_PX: f32 = 4.0;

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

    /// Lays out the labels of the visible entities in `world` as `camera` sees them. Call once per
    /// frame, before the frame is recorded.
    pub fn prepare(
        &mut self,
        core: &mut VulkanCore,
        world: &World,
        camera: &Camera,
        layers: &Layers,
        radar: &Radar,
        scale_factor: f64,
    ) {
        self.text.update(core);
        let entities = world.entities();
        let viewport = camera.viewport();
        let radius_px = markers::base_radius_px(radar, scale_factor);
        let offset = radius_px + GAP_PX + BOX_PADDING_EMS * self.text.size();
        // Labels extend right from their marker, so one whose marker is left of the frame may
        // still be visible.
        let margin = DVec2::new(
            40.0 * self.text.size() as f64,
            2.0 * self.text.size() as f64,
        );
        let kinematics = entities.kinematics();
        let visuals = entities.visual();
        let metas = entities.meta();
        for ((kinematics, visual), meta) in kinematics.iter().zip(visuals).zip(metas) {
            if !tactical::is_visible(visual.kind, layers) {
                continue;
            }
            let name = match world.str(meta.callsign) {
                "" => world.str(meta.name),
                callsign => callsign,
            };
            if name.is_empty() {
                continue;
            }
            let marker = camera.world_to_screen(DVec2::from(kinematics.pos.map(f64::from)));
            let visible = marker.x > -margin.x
                && marker.x < viewport.x
                && marker.y > -margin.y
                && marker.y < viewport.y + margin.y;
            if visible {
                let anchor = [marker.x as f32 + offset, marker.y as f32];
                self.text.add(name, anchor, &self.style);
            }
        }
    }

    /// Draws the labels laid out by [`Labels::prepare`].
    pub fn draw(&mut self, pass: &mut Pass) {
        self.text.draw(pass);
    }
}
