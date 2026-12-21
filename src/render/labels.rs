//! Draws tactical datablocks beside visible entities, bullseye range labels, and BMS `.ini`
//! threat labels with independent per-category scaling and crisp per-size glyph rasterization.

use glam::DVec2;
use etch_gpu::{Pass, VulkanCore};
use etch_text::{Style, Text};
use orng_world::{ObjectId, World};

use super::bullseye::BullseyeGrid;
use super::markers;
use crate::bms_ini::MissionAnnotations;
use crate::cluster::{DisplayPicture, GroupKind, PickTarget};
use crate::config::{Controller, LabelsConfig, Layers, Radar, TextScale};
use crate::label_template::{CompiledLabelSet, LabelContext};
use crate::tactical::{self, Category, ContactOverrides};
use crate::view::Camera;

/// Space between a marker and the box behind its label, in pixels.
const GAP_PX: f32 = 5.0;

/// Padding of the box to the left of the text, in ems. Matches `etch_text`.
const BOX_PADDING_EMS: f32 = 0.4;

/// Appearance of map labels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LabelStyle {
    /// Base text size, in physical pixels.
    pub size: f32,
    /// Per-label-type size multipliers.
    pub scale: TextScale,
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

    fn size_for(&self, bucket: Bucket) -> f32 {
        let factor = match bucket {
            Bucket::Bullseye => self.scale.bullseye,
            Bucket::Annotations => self.scale.annotations,
            Bucket::Surface => self.scale.surface,
            Bucket::Missiles => self.scale.missiles,
            Bucket::Aircraft => self.scale.aircraft,
        };
        (self.size * factor as f32).clamp(4.0, 256.0)
    }
}

/// Label buckets ordered back-to-front so aircraft datablocks draw cleanly above background labels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
enum Bucket {
    Bullseye = 0,
    Annotations = 1,
    Surface = 2,
    Missiles = 3,
    Aircraft = 4,
}

const BUCKETS: [Bucket; 5] = [
    Bucket::Bullseye,
    Bucket::Annotations,
    Bucket::Surface,
    Bucket::Missiles,
    Bucket::Aircraft,
];

pub(super) struct Labels {
    texts: [Text; 5],
    style: Style,
    /// Remembered magnetic radial (degrees `0..360`) for [`BullseyeLabelMode::Sticky`].
    sticky_be_deg: Option<u32>,
    /// Cached label config so templates are only recompiled when edited.
    cached_labels_cfg: Option<LabelsConfig>,
    compiled_labels: CompiledLabelSet,
}

impl Labels {
    /// `font` is the contents of the label font's file.
    pub fn new(core: &mut VulkanCore, font: Vec<u8>, style: LabelStyle) -> Self {
        let texts = BUCKETS.map(|bucket| Text::new(core, font.clone(), style.size_for(bucket)));
        let default_cfg = LabelsConfig::default();
        let compiled_labels = CompiledLabelSet::compile(&default_cfg);
        Self {
            texts,
            style: style.text(),
            sticky_be_deg: None,
            cached_labels_cfg: Some(default_cfg),
            compiled_labels,
        }
    }

    /// Applies `style` from the next frame. Any size or scale change stretches existing glyphs
    /// immediately until [`Labels::sharpen`] re-rasterizes them.
    pub fn set_style(&mut self, style: LabelStyle) {
        for bucket in BUCKETS {
            self.texts[bucket as usize].set_size(style.size_for(bucket));
        }
        self.style = style.text();
    }

    /// Starts rasterizing glyphs at the current sizes in the background; see [`Text::rebuild`].
    pub fn sharpen(&mut self) {
        for text in &mut self.texts {
            text.rebuild();
        }
    }

    /// Resets per-frame text state and applies finished glyph pages. Call once per frame
    /// before preparing annotation or entity labels.
    pub fn begin_frame(&mut self, core: &mut VulkanCore) {
        for text in &mut self.texts {
            text.update(core);
        }
    }

    /// Lays out centered labels for BMS `.ini` PPT threat rings.
    pub fn prepare_annotations(
        &mut self,
        annotations: &MissionAnnotations,
        camera: &Camera,
        color_rgb: [u8; 3],
    ) {
        let text = &mut self.texts[Bucket::Annotations as usize];
        let viewport = camera.viewport();
        let margin_x = (12.0 * text.size()).max(60.0) as f64;
        let margin_y = (3.0 * text.size()).max(30.0) as f64;
        let style = Style {
            color: [color_rgb[0], color_rgb[1], color_rgb[2], 0xf0],
            background: Some([0x10, 0x14, 0x18, 0xa8]),
        };
        for threat in &annotations.threats {
            if threat.name.is_empty() {
                continue;
            }
            let screen = camera.world_to_screen(DVec2::from(threat.center.map(f64::from)));
            if screen.x > -margin_x
                && screen.x < viewport.x + margin_x
                && screen.y > -margin_y
                && screen.y < viewport.y + margin_y
            {
                text.add_centered(&threat.name, [screen.x as f32, screen.y as f32], &style);
            }
        }
    }

    /// Lays out tactical datablocks (individual tracks and kinematic groups) and bullseye labels.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_world(
        &mut self,
        world: &World,
        picture: &DisplayPicture,
        camera: &Camera,
        bullseye_grid: Option<&BullseyeGrid>,
        layers: &Layers,
        radar: &Radar,
        labels_cfg: &LabelsConfig,
        controller: &Controller,
        mag_var_deg: f64,
        hovered: Option<PickTarget>,
        selected_ids: &[ObjectId],
        overrides: &ContactOverrides,
        scale_factor: f64,
        sim_moving: bool,
    ) {
        if self.cached_labels_cfg.as_ref() != Some(labels_cfg) {
            self.compiled_labels = CompiledLabelSet::compile(labels_cfg);
            self.cached_labels_cfg = Some(labels_cfg.clone());
        }
        let viewport = camera.viewport();

        // 1. Single collinear line of bullseye range-ring labels + outer-edge radial bearing tags.
        if let Some(grid) = bullseye_grid {
            let text = &mut self.texts[Bucket::Bullseye as usize];
            let mut ring_label_positions = Vec::new();
            if let Some((dir, t_enter, t_exit)) = grid.resolve_label_ray(
                camera,
                layers,
                radar.bullseye_labels,
                scale_factor,
                &mut self.sticky_be_deg,
            ) {
                let ring_style = Style {
                    color: [0xe0, 0xea, 0xf6, 0xd8],
                    background: Some([0x0c, 0x10, 0x16, 0x98]),
                };
                for ring in &grid.rings {
                    if !ring.is_major || ring.radius_m < t_enter || ring.radius_m > t_exit {
                        continue;
                    }
                    let label = format!("{:.0}", ring.radius_nm);
                    let screen = camera.world_to_screen(grid.center + dir * ring.radius_m);
                    ring_label_positions.push(screen);
                    text.add_centered(&label, [screen.x as f32, screen.y as f32], &ring_style);
                }
            }

            let spoke_style = Style {
                color: [0xa8, 0xcf, 0xf2, 0xd4],
                background: Some([0x0c, 0x10, 0x16, 0x96]),
            };
            for (mag_deg, screen) in
                grid.spoke_labels(camera, scale_factor, &ring_label_positions)
            {
                let label = format!("{mag_deg:03}\u{00b0}");
                text.add_centered(&label, [screen.x as f32, screen.y as f32], &spoke_style);
            }
        }

        // 2. Entity tactical datablocks (8-slot custom templates).
        let bullseye_world = bullseye_grid
            .map(|g| g.center)
            .or_else(|| tactical::find_bullseye(world).map(|be| DVec2::from(be.map(f64::from))));
        let entities = world.entities();
        let radius_px = markers::base_radius_px(radar, scale_factor);
        let extra_border = ((radar.line_width * 0.5 + radar.stroke_width) * scale_factor) as f32;
        let base_offset = radius_px + extra_border + GAP_PX;

        let primary_color = self.style.color;
        let secondary_color = [
            (primary_color[0] as f32 * 0.80) as u8,
            (primary_color[1] as f32 * 0.85) as u8,
            (primary_color[2] as f32 * 0.90) as u8,
            primary_color[3],
        ];

        let ids = entities.ids();
        let kinematics = world.display_kinematics();
        let visuals = entities.visual();
        let flights = entities.flight();
        let locks = entities.locks();

        for &row in &picture.single_rows {
            let id = ids[row];
            let kin = kinematics[row];
            let vis = visuals[row];
            let category = tactical::classify_kind(vis.kind);
            let bucket = match category {
                Category::FixedWing | Category::RotaryWing => Bucket::Aircraft,
                Category::Missile => Bucket::Missiles,
                Category::Bullseye => continue,
                Category::Ground | Category::Sea | Category::Other => {
                    if !layers.surface_labels {
                        continue;
                    }
                    Bucket::Surface
                }
            };

            let is_moving = sim_moving
                && matches!(
                    category,
                    Category::FixedWing | Category::RotaryWing | Category::Missile
                )
                && (category == Category::Missile
                    || kin.cas > 2.0
                    || flights[row].tas > 2.0
                    || flights[row].mach > 0.02
                    || kin.alt > 20.0);

            let text = &mut self.texts[bucket as usize];
            text.set_pixel_snap(!is_moving);
            let size = text.size();
            let margin = DVec2::new(40.0 * size as f64, 6.0 * size as f64);
            let marker = camera.world_to_screen(DVec2::from(kin.pos.map(f64::from)));
            let visible = marker.x > -margin.x
                && marker.x < viewport.x + margin.x
                && marker.y > -margin.y
                && marker.y < viewport.y + margin.y;
            if !visible {
                continue;
            }

            let affiliation = tactical::resolve_affiliation(world, id, vis, controller, overrides);
            let slots = self.compiled_labels.slots_for(category, affiliation);
            if slots.is_empty() {
                continue;
            }
            let is_focused = selected_ids.contains(&id)
                || matches!(hovered, Some(PickTarget::Track(h)) if h == id);
            if !is_focused && slots.iter().all(|s| s.hover_only) {
                continue;
            }

            let locked = locks[row]
                .iter()
                .any(|t| t.0 != 0 && entities.row_of(*t).is_some());
            let ctx = LabelContext::from_world(
                world,
                row,
                affiliation,
                bullseye_world,
                mag_var_deg,
                overrides,
                locked,
            );

            for cs in slots {
                if cs.hover_only && !is_focused {
                    continue;
                }
                let lines = cs.template.render(&ctx);
                if lines.is_empty() {
                    continue;
                }
                let (dx_s, dy_s, align_x, align_y) = cs.slot.anchor_layout();
                let anchor = [
                    marker.x as f32 + dx_s * base_offset,
                    marker.y as f32 + dy_s * base_offset,
                ];
                let styled: Vec<(&str, [u8; 4])> = lines
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let color = if i == 0 {
                            primary_color
                        } else {
                            secondary_color
                        };
                        (s.as_str(), color)
                    })
                    .collect();
                text.add_block_aligned(&styled, anchor, align_x, align_y, self.style.background);
            }
        }

        // 3. Kinematic formation group counts (inside stacked icon) and 2-line datablocks.
        let air_text = &mut self.texts[Bucket::Aircraft as usize];
        let air_size = air_text.size();
        let air_margin = DVec2::new(40.0 * air_size as f64, 4.0 * air_size as f64);
        let group_offset = radius_px * 1.15 + extra_border + GAP_PX + BOX_PADDING_EMS * air_size;
        let count_style = Style {
            color: [0xff, 0xff, 0xff, 0xff],
            background: None,
        };

        for group in &picture.groups {
            let GroupKind::Kinematic(g) = &group.kind else {
                continue;
            };
            let marker = group.screen_px;
            let visible = marker.x > -air_margin.x
                && marker.x < viewport.x + air_margin.x
                && marker.y > -air_margin.y
                && marker.y < viewport.y + air_margin.y;
            if !visible {
                continue;
            }

            let is_moving = sim_moving && (g.cas > 2.0 || g.mean_mach > 0.02 || g.max_alt_m > 20.0);
            air_text.set_pixel_snap(!is_moving);

            let count_str = format!("{}", group.members.len());
            air_text.add_centered(&count_str, [marker.x as f32, marker.y as f32], &count_style);

            let anchor = [marker.x as f32 + group_offset, marker.y as f32];
            if let Some(line2) = g.telemetry_line() {
                air_text.add_block(
                    &[(&g.title, primary_color), (&line2, secondary_color)],
                    anchor,
                    self.style.background,
                );
            } else {
                air_text.add(&g.title, anchor, &self.style);
            }
        }
        air_text.set_pixel_snap(true);
        self.texts[Bucket::Missiles as usize].set_pixel_snap(true);
    }

    /// Draws all label buckets back-to-front.
    pub fn draw(&mut self, pass: &mut Pass) {
        for text in &mut self.texts {
            text.draw(pass);
        }
    }
}
