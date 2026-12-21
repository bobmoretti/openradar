//! Draws anti-aliased SDF tactical symbols at each visible entity's map position.

use bytemuck::{Pod, Zeroable};
use glam::DVec2;
use etch_gpu::ash::vk;
use etch_gpu::{Blend, GpuSlice, Pass, PipelineDesc, PipelineHandle, VulkanCore, shader};
use orng_world::{ObjectId, World};

use crate::cluster::{DisplayPicture, GroupKind, PickTarget};
use crate::config::{Controller, Radar};
use crate::tactical::{self, Category, ContactOverrides};
use crate::view::Camera;

const FLAG_AIR_DEFENSE: u32 = 1 << 6;
const FLAG_HOVERED: u32 = 1 << 7;
const FLAG_SELECTED: u32 = 1 << 8;
const FLAG_STACKED: u32 = 1 << 9;

/// `MarkerInstance` in `shaders/markers.slang`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MarkerInstance {
    color: [f32; 4],
    pos: [f32; 2],
    heading_rad: f32,
    scale: f32,
    shape: u32,
    padding: [u32; 3],
}

/// `Markers` in `shaders/markers.slang`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct PushConstants {
    instances: GpuSlice<MarkerInstance>,
    origin: [f32; 2],
    world_to_ndc: [f32; 2],
    px_to_ndc: [f32; 2],
    radius_px: f32,
    line_px: f32,
    stroke_px: f32,
    icon_set: u32,
}

/// Relative symbol scale per tactical category so air tracks and missiles lead visually while
/// ground clutter stays compact.
pub(crate) fn category_scale(category: Category) -> f32 {
    match category {
        Category::FixedWing | Category::RotaryWing => 1.0,
        Category::Bullseye => 1.05,
        Category::Sea => 0.95,
        Category::Missile => 0.95,
        Category::Ground => 0.82,
        Category::Other => 0.65,
    }
}

/// Base half-size in physical pixels for an icon at `radar.icon_size` and display `scale_factor`.
pub(super) fn base_radius_px(radar: &Radar, scale_factor: f64) -> f32 {
    (0.5 * radar.icon_size * scale_factor) as f32
}

pub(super) struct Markers {
    pipeline: PipelineHandle<PushConstants>,
    /// Instance buffer reused between frames.
    instances: Vec<MarkerInstance>,
}

impl Markers {
    pub fn new(core: &mut VulkanCore) -> Self {
        let pipeline = core.create_pipeline(&PipelineDesc {
            name: "markers",
            spirv: shader!("markers"),
            topology: vk::PrimitiveTopology::TRIANGLE_STRIP,
            blend: Blend::Premultiplied,
        });
        Self {
            pipeline,
            instances: Vec::new(),
        }
    }

    /// Draws visible individual entity symbols and stacked kinematic formation clusters.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        pass: &mut Pass,
        world: &World,
        picture: &DisplayPicture,
        camera: &Camera,
        radar: &Radar,
        controller: &Controller,
        overrides: &ContactOverrides,
        scale_factor: f64,
        hovered: Option<PickTarget>,
        selected_ids: &[ObjectId],
    ) {
        let entities = world.entities();
        if entities.is_empty() {
            return;
        }
        let radius_px = base_radius_px(radar, scale_factor);
        let line_px = (radar.line_width * scale_factor) as f32;
        let stroke_px = (radar.stroke_width * scale_factor) as f32;
        let viewport = camera.viewport();
        let cull_margin = (radius_px as f64) * 2.2 + (line_px + stroke_px) as f64 + 20.0;

        self.instances.clear();
        // Draw lower-priority layers (ground/other/sea/bullseye) first so air tracks, formations,
        // and missiles always sit cleanly on top.
        let ids = entities.ids();
        let kinematics = world.display_kinematics();
        let visuals = entities.visual();

        for pass_order in 0..2 {
            for &row in &picture.single_rows {
                let id = ids[row];
                let kin = kinematics[row];
                let vis = visuals[row];
                let (category, affiliation, color) = tactical::resolve_visual_with(
                    world,
                    id,
                    vis,
                    radar,
                    controller,
                    overrides,
                );
                let is_hovered = hovered == Some(PickTarget::Track(id));
                let is_selected = selected_ids.len() == 1 && selected_ids[0] == id;
                let is_foreground = matches!(
                    category,
                    Category::FixedWing | Category::RotaryWing | Category::Missile
                ) || is_selected
                    || is_hovered;
                if (pass_order == 1) != is_foreground {
                    continue;
                }
                let screen = camera.world_to_screen(DVec2::from(kin.pos.map(f64::from)));
                if screen.x < -cull_margin
                    || screen.x > viewport.x + cull_margin
                    || screen.y < -cull_margin
                    || screen.y > viewport.y + cull_margin
                {
                    continue;
                }
                let mut shape = (category as u32) | ((affiliation as u32) << 4);
                if category == Category::Ground && tactical::is_air_defense(vis.kind) {
                    shape |= FLAG_AIR_DEFENSE;
                }
                if is_hovered {
                    shape |= FLAG_HOVERED;
                }
                if is_selected {
                    shape |= FLAG_SELECTED;
                }
                self.instances.push(MarkerInstance {
                    color,
                    pos: kin.pos,
                    heading_rad: kin.heading.to_radians(),
                    scale: category_scale(category),
                    shape,
                    padding: [0; 3],
                });
            }

            // Kinematic formation clusters draw in the foreground pass with stacked double frames.
            if pass_order == 1 {
                for (idx, group) in picture.groups.iter().enumerate() {
                    let GroupKind::Kinematic(g) = &group.kind else {
                        continue;
                    };
                    if group.screen_px.x < -cull_margin
                        || group.screen_px.x > viewport.x + cull_margin
                        || group.screen_px.y < -cull_margin
                        || group.screen_px.y > viewport.y + cull_margin
                    {
                        continue;
                    }
                    let is_hovered = hovered == Some(PickTarget::Group(idx));
                    let is_selected = !selected_ids.is_empty()
                        && group.members.iter().any(|m| selected_ids.contains(m));
                    let mut shape = (g.category as u32) | ((g.affiliation as u32) << 4) | FLAG_STACKED;
                    if is_hovered {
                        shape |= FLAG_HOVERED;
                    }
                    if is_selected {
                        shape |= FLAG_SELECTED;
                    }
                    self.instances.push(MarkerInstance {
                        color: g.color,
                        pos: group.pos,
                        heading_rad: g.heading_rad,
                        scale: 1.15,
                        shape,
                        padding: [0; 3],
                    });
                }
            }
        }

        if self.instances.is_empty() {
            return;
        }
        let Some(instances) = pass.write_transient(&self.instances) else {
            return;
        };

        let origin = camera.screen_to_world(DVec2::ZERO);
        let world_to_ndc = DVec2::new(2.0, -2.0) * camera.scale() / viewport;
        let px_to_ndc = DVec2::new(2.0, 2.0) / viewport;
        let constants = PushConstants {
            instances,
            origin: origin.as_vec2().to_array(),
            world_to_ndc: world_to_ndc.as_vec2().to_array(),
            px_to_ndc: px_to_ndc.as_vec2().to_array(),
            radius_px,
            line_px,
            stroke_px,
            icon_set: radar.icon_set.as_u32(),
        };
        pass.bind(self.pipeline, &constants);
        pass.draw(4, self.instances.len() as u32);
    }
}
