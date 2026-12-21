//! Renders the theater map, tactical overlays, entity symbols, labels, and interface.

use std::collections::HashSet;
use std::path::Path;

use etch_2d::{CircleInstance, Circles, FLAG_PULSE, FLAG_SCREEN_OFFSET, LineInstance, Lines, Quads};
pub use etch_2d::Quad;
pub use etch_egui::GuiFrame;
use etch_egui::GuiRenderer;
use etch_gpu::ash::vk;
use etch_gpu::{PresentMode, Texture, TextureHandle, Validation, VulkanCore};
use orng_world::{ObjectId, World};
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};

mod bullseye;
mod labels;
mod markers;

use bullseye::BullseyeGrid;
pub use labels::LabelStyle;
use labels::Labels;
use markers::Markers;

use crate::bms_ini::MissionAnnotations;
use crate::cluster::{DisplayPicture, GroupKind, PickTarget};
use crate::config::{
    Annotations, Controller, LabelsConfig, Layers, Radar, TrailScope, TrailStyle, Trails, Vsync,
};
use crate::tactical::{self, Category, ContactOverrides};
use crate::view::Camera;

/// Shared per-frame inputs for tactical overlays, markers, and world labels.
struct WorldRenderContext<'a> {
    pub picture: &'a DisplayPicture,
    pub camera: &'a Camera,
    pub bullseye_grid: Option<&'a BullseyeGrid>,
    pub layers: &'a Layers,
    pub radar: &'a Radar,
    pub labels: &'a LabelsConfig,
    pub trails: &'a Trails,
    pub controller: &'a Controller,
    pub overrides: &'a ContactOverrides,
    pub mag_var_deg: f64,
    pub scale_factor: f64,
    pub sim_moving: bool,
    pub hovered: Option<PickTarget>,
    pub selected_ids: &'a [ObjectId],
}

/// Content to render in one frame.
pub struct FrameView<'a> {
    /// Theater map texture, screen rectangle, and opacity (`0..=1`).
    pub map: Option<(TextureHandle, Quad, f32)>,
    /// World and clustered display picture to render, plus the camera used to project them.
    pub entities: Option<(&'a mut World, &'a DisplayPicture, Camera)>,
    /// Optional Falcon BMS `.ini` mission annotations (steerpoint lines and PPT rings).
    pub annotations: Option<&'a MissionAnnotations>,
    pub annotation_style: Annotations,
    /// Camera used for map-space overlays (e.g. annotations and BRAA ruler) even without a world.
    pub camera: Camera,
    pub layers: Layers,
    pub radar: Radar,
    pub labels: &'a LabelsConfig,
    pub trails: Trails,
    pub controller: &'a Controller,
    /// Effective magnetic variation in degrees (positive East, negative West; 0 for true north).
    pub mag_var_deg: f64,
    pub scale_factor: f64,
    /// Elapsed wall time in seconds, for radar lock pulse animation.
    pub time_s: f32,
    /// True when the active telemetry session is advancing (replay playing or live stream active),
    /// allowing moving track labels to render with sub-pixel positioning instead of pixel-snapping.
    pub sim_moving: bool,
    pub hovered: Option<PickTarget>,
    pub selected_ids: &'a [ObjectId],
    pub overrides: &'a ContactOverrides,
    /// Active BRAA ruler endpoints `(start_world_m, end_world_m)`.
    pub braa_ruler: Option<([f32; 2], [f32; 2])>,
    /// Interface overlay.
    pub gui: Option<GuiFrame>,
}

pub struct Renderer {
    // Drop before `core` while the Vulkan device is still valid.
    gui: GuiRenderer,
    map: Quads,
    circles: Circles,
    lines: Lines,
    markers: Markers,
    labels: Labels,
    /// Linear RGBA the frame is cleared to before the map is drawn.
    clear_color: [f32; 4],
    /// Reusable overlay geometry buffers.
    circle_buf: Vec<CircleInstance>,
    line_buf: Vec<LineInstance>,
    core: VulkanCore,
}

/// Configuration passed when creating a [`Renderer`].
pub struct RendererConfig {
    pub clear_color: [f32; 4],
    pub vsync: Vsync,
    pub validation: Validation,
    pub label_font: Vec<u8>,
    pub label_style: LabelStyle,
}

impl Renderer {
    pub fn new<W>(window: W, extent: [u32; 2], config: RendererConfig) -> Self
    where
        W: HasWindowHandle + HasDisplayHandle + Send + 'static,
    {
        let mut core = VulkanCore::new(
            window,
            extent[0],
            extent[1],
            present_mode(config.vsync),
            config.validation,
        );
        let map = Quads::new(&mut core);
        let circles = Circles::new(&mut core);
        let lines = Lines::new(&mut core);
        let markers = Markers::new(&mut core);
        let labels = Labels::new(&mut core, config.label_font, config.label_style);
        let gui = GuiRenderer::new(&mut core);
        Self {
            gui,
            map,
            circles,
            lines,
            markers,
            labels,
            clear_color: config.clear_color,
            circle_buf: Vec::new(),
            line_buf: Vec::new(),
            core,
        }
    }

    /// Records the new window size; see [`VulkanCore::resize`].
    pub fn resize(&mut self, width: u32, height: u32) {
        self.core.resize(width, height);
    }

    pub fn set_clear_color(&mut self, linear_rgba: [f32; 4]) {
        self.clear_color = linear_rgba;
    }

    pub fn set_vsync(&mut self, vsync: Vsync) {
        self.core.set_present_mode(present_mode(vsync));
    }

    /// Applies `style` to map labels. A new size takes effect at once with the existing
    /// glyphs stretched to fit; [`Renderer::sharpen_labels`] replaces them.
    pub fn set_label_style(&mut self, style: LabelStyle) {
        self.labels.set_style(style);
    }

    /// Starts rasterizing label glyphs at the current size in the background. The labels
    /// switch to them once all are ready.
    pub fn sharpen_labels(&mut self) {
        self.labels.sharpen();
    }

    /// Starts loading a KTX2 texture in the background; see [`Renderer::texture`].
    pub fn load_texture(&mut self, path: &Path, name: &str) -> TextureHandle {
        self.core.load_texture(path, name)
    }

    /// Returns the texture if loading has completed.
    pub fn texture(&self, handle: TextureHandle) -> Option<&Texture> {
        self.core.texture(handle)
    }

    pub fn unload_texture(&mut self, handle: TextureHandle) {
        self.core.unload_texture(handle);
    }

    /// Draws and presents `view`; see [`VulkanCore::render_frame`].
    pub fn render_frame(&mut self, view: &mut FrameView) -> Result<(), vk::Result> {
        let Self {
            gui,
            map,
            circles,
            lines,
            markers,
            labels,
            circle_buf,
            line_buf,
            core,
            ..
        } = self;

        // Apply egui's texture changes before calling core.render_frame(). It
        // may return without drawing if no swapchain image is available
        // (minimized etc.)
        if let Some(frame) = &mut view.gui {
            gui.update_textures(core, &mut frame.textures);
        }

        circle_buf.clear();
        line_buf.clear();
        labels.begin_frame(core);

        if view.layers.annotations
            && let Some(annotations) = view.annotations
        {
            build_annotations(
                annotations,
                &view.annotation_style,
                view.scale_factor,
                circle_buf,
                line_buf,
            );
            labels.prepare_annotations(annotations, &view.camera, view.annotation_style.color.0);
        }

        if let Some((world, picture, camera)) = &mut view.entities {
            let bullseye_grid = if view.layers.bullseye {
                tactical::find_bullseye(world).map(|center| {
                    BullseyeGrid::build(
                        center,
                        camera,
                        &view.layers,
                        &view.radar,
                        view.mag_var_deg,
                        view.scale_factor,
                    )
                })
            } else {
                None
            };
            let ctx = WorldRenderContext {
                picture,
                camera,
                bullseye_grid: bullseye_grid.as_ref(),
                layers: &view.layers,
                radar: &view.radar,
                labels: view.labels,
                trails: &view.trails,
                controller: view.controller,
                overrides: view.overrides,
                mag_var_deg: view.mag_var_deg,
                scale_factor: view.scale_factor,
                sim_moving: view.sim_moving,
                hovered: view.hovered,
                selected_ids: view.selected_ids,
            };
            build_tactical_overlays(world, &ctx, circle_buf, line_buf);
            labels.prepare_world(world, &ctx);
        }

        if let Some((start, end)) = view.braa_ruler {
            let px = view.scale_factor as f32;
            line_buf.push(LineInstance {
                color: [1.0, 0.36, 0.04, 0.95],
                a: start,
                b: end,
                width_px: 2.0 * px,
                flags: 0,
                stroke_px: 1.5 * px,
                stroke_alpha: 0.85,
            });
        }

        core.render_frame(self.clear_color, |pass| {
            if let Some((texture, quad, opacity)) = view.map {
                map.draw(pass, quad, texture, opacity);
            }
            circles.draw(pass, circle_buf, &view.camera);
            lines.draw(pass, line_buf, &view.camera, view.time_s);
            if let Some((world, picture, camera)) = &view.entities {
                let ctx = WorldRenderContext {
                    picture,
                    camera,
                    bullseye_grid: None,
                    layers: &view.layers,
                    radar: &view.radar,
                    labels: view.labels,
                    trails: &view.trails,
                    controller: view.controller,
                    overrides: view.overrides,
                    mag_var_deg: view.mag_var_deg,
                    scale_factor: view.scale_factor,
                    sim_moving: view.sim_moving,
                    hovered: view.hovered,
                    selected_ids: view.selected_ids,
                };
                markers.draw(pass, world, &ctx);
            }
            labels.draw(pass);
            if let Some(frame) = &view.gui {
                gui.draw(pass, frame);
            }
        })
    }
}

/// Populates Falcon BMS `.ini` steerpoint polylines and PPT threat circles.
fn build_annotations(
    annotations: &MissionAnnotations,
    style: &Annotations,
    scale_factor: f64,
    circles: &mut Vec<CircleInstance>,
    lines: &mut Vec<LineInstance>,
) {
    let line_width_px = (style.line_width * scale_factor) as f32;
    let line_stroke_px = (style.line_stroke_width * scale_factor) as f32;

    // Draw connected steerpoint polylines in two passes (all outer borders first, then all inner
    // fills on top) so round segment caps join seamlessly without dark borders cutting across
    // interior vertices.
    if line_stroke_px > 0.0 {
        let border_color = [0.008, 0.012, 0.020, 0.88];
        let border_width_px = line_width_px + 2.0 * line_stroke_px;
        for poly in &annotations.lines {
            for pair in poly.windows(2) {
                lines.push(LineInstance {
                    color: border_color,
                    a: pair[0],
                    b: pair[1],
                    width_px: border_width_px,
                    flags: 0,
                    stroke_px: 0.0,
                    stroke_alpha: 0.0,
                });
            }
        }
    }

    let mut fill_color = style.color.to_linear();
    // Use opaque fill over the border pass so overlapping round caps at vertices don't double-blend.
    fill_color[3] = if line_stroke_px > 0.0 { 1.0 } else { 0.88 };
    for poly in &annotations.lines {
        for pair in poly.windows(2) {
            lines.push(LineInstance {
                color: fill_color,
                a: pair[0],
                b: pair[1],
                width_px: line_width_px,
                flags: 0,
                stroke_px: 0.0,
                stroke_alpha: 0.0,
            });
        }
    }

    let mut ring_color = style.color.to_linear();
    ring_color[3] = 0.94;
    let threat_line_px = (style.threat_line_width * scale_factor) as f32;
    let threat_stroke_px = (style.threat_stroke_width * scale_factor) as f32;
    let threat_halo_alpha = if style.threat_stroke_width > 0.0 { 0.88 } else { 0.0 };
    let fill_alpha = style.threat_fill_opacity as f32;
    for threat in &annotations.threats {
        if threat.radius_m > 0.0 {
            circles.push(CircleInstance {
                color: ring_color,
                center: threat.center,
                radius_m: threat.radius_m,
                width_px: threat_line_px,
                halo_alpha: threat_halo_alpha,
                fill_alpha,
                stroke_px: threat_stroke_px,
                padding: 0,
            });
        }
    }
}

/// Populates bullseye grid, track history trails, radar lock lines, and airborne velocity vectors.
fn build_tactical_overlays(
    world: &mut World,
    ctx: &WorldRenderContext<'_>,
    circles: &mut Vec<CircleInstance>,
    lines: &mut Vec<LineInstance>,
) {
    let WorldRenderContext {
        picture,
        bullseye_grid,
        layers,
        radar,
        controller,
        overrides,
        scale_factor,
        ..
    } = *ctx;
    let px = scale_factor as f32;

    // 1. Dynamic bullseye range rings and magnetic radial spokes.
    if let Some(grid) = bullseye_grid {
        grid.emit_geometry(scale_factor, circles, lines);
    }

    // 1b. Historical flight trails (fading polyline or timed radar breadcrumb dots).
    if layers.trails {
        emit_track_trails(world, ctx, circles, lines);
    }

    // 2. Radar lock lines (animated pulse routed cleanly through displayed cluster positions).
    let contact_stroke_px = (radar.stroke_width * scale_factor) as f32;
    let contact_stroke_alpha = if radar.stroke_width > 0.0 { 0.86 } else { 0.0 };
    if layers.lock_lines {
        let edges: Vec<(u32, u32)> = world.lock_edges().to_vec();
        let entities = world.entities();
        let ids = entities.ids();
        let visuals = entities.visual();
        let mut seen_pairs: HashSet<([u32; 2], [u32; 2])> = HashSet::new();
        for (src, dst) in edges {
            let (s, d) = (src as usize, dst as usize);
            if !tactical::is_visible(visuals[s].kind, layers)
                || !tactical::is_visible(visuals[d].kind, layers)
            {
                continue;
            }
            let a = picture.display_pos(world, s);
            let b = picture.display_pos(world, d);
            if a == b {
                continue;
            }
            let key = ([a[0].to_bits(), a[1].to_bits()], [b[0].to_bits(), b[1].to_bits()]);
            if !seen_pairs.insert(key) {
                continue;
            }
            let (_, _, mut color) = tactical::resolve_visual_with(
                world,
                ids[s],
                visuals[s],
                radar,
                controller,
                overrides,
            );
            color[3] = 0.88;
            lines.push(LineInstance {
                color,
                a,
                b,
                width_px: (radar.line_width as f32 * 0.95) * px,
                flags: FLAG_PULSE,
                stroke_px: contact_stroke_px,
                stroke_alpha: contact_stroke_alpha,
            });
        }
    }

    // 3. Velocity / heading vectors for unclustered airborne tracks and kinematic formations.
    if layers.velocity_vectors {
        let radius_px = markers::base_radius_px(radar, scale_factor);
        let entities = world.entities();
        let ids = entities.ids();
        let kinematics = world.display_kinematics();
        let visuals = entities.visual();
        for &row in &picture.single_rows {
            let kin = kinematics[row];
            if kin.cas <= 5.0 {
                continue;
            }
            let (category, _, mut color) = tactical::resolve_visual_with(
                world,
                ids[row],
                visuals[row],
                radar,
                controller,
                overrides,
            );
            if !matches!(category, Category::FixedWing | Category::RotaryWing) {
                continue;
            }
            color[3] = 0.92;
            let len_px = radius_px * 0.65 + (kin.cas / 500.0).clamp(0.15, 1.0) * 52.0 * px;
            let (s, c) = kin.heading.to_radians().sin_cos();
            lines.push(LineInstance {
                color,
                a: kin.pos,
                b: [s * len_px, c * len_px],
                width_px: (radar.line_width as f32 * 0.95) * px,
                flags: FLAG_SCREEN_OFFSET,
                stroke_px: contact_stroke_px,
                stroke_alpha: contact_stroke_alpha,
            });
        }

        for group in &picture.groups {
            let GroupKind::Kinematic(g) = &group.kind else {
                continue;
            };
            if g.cas <= 5.0 {
                continue;
            }
            let mut color = g.color;
            color[3] = 0.92;
            let len_px = radius_px * 0.80 + (g.cas / 500.0).clamp(0.15, 1.0) * 52.0 * px;
            let (s, c) = g.heading_rad.sin_cos();
            lines.push(LineInstance {
                color,
                a: group.pos,
                b: [s * len_px, c * len_px],
                width_px: (radar.line_width as f32 * 0.95) * px,
                flags: FLAG_SCREEN_OFFSET,
                stroke_px: contact_stroke_px,
                stroke_alpha: contact_stroke_alpha,
            });
        }
    }
}

/// Emits fading line or timed radar breadcrumb trails behind eligible airborne/missile contacts.
fn emit_track_trails(
    world: &World,
    ctx: &WorldRenderContext<'_>,
    circles: &mut Vec<CircleInstance>,
    lines: &mut Vec<LineInstance>,
) {
    let WorldRenderContext {
        picture,
        camera,
        radar,
        trails,
        controller,
        overrides,
        hovered,
        selected_ids,
        scale_factor,
        ..
    } = *ctx;
    let now = world.display_time();
    if !now.is_finite() {
        return;
    }
    let duration = trails.duration_s.clamp(10.0, 600.0);
    let cutoff = now - duration;
    let px = scale_factor as f32;
    let scale = camera.scale();
    if scale <= 0.0 {
        return;
    }

    let entities = world.entities();
    let ids = entities.ids();
    let kinematics = world.display_kinematics();
    let visuals = entities.visual();

    let mut emit_for = |id: ObjectId,
                        live_pos: [f32; 2],
                        offset: [f32; 2],
                        color: [f32; 4],
                        is_missile: bool,
                        emphasized: bool| {
        let Some(samples) = world.trails().get(id) else {
            return;
        };
        if samples.is_empty() {
            return;
        }
        let max_alpha = if emphasized {
            (trails.opacity as f32 * 1.2).min(1.0)
        } else if is_missile {
            (trails.opacity as f32 * 1.05).min(0.95)
        } else {
            trails.opacity as f32
        };

        match trails.style {
            TrailStyle::Line => {
                let base_width = (trails.line_width as f32)
                    * px
                    * if is_missile { 0.82 } else { 1.0 }
                    * if emphasized { 1.25 } else { 1.0 };

                let mut prev: Option<(f64, [f32; 2])> = None;
                if let Some(first) = samples.front()
                    && first.time < cutoff
                    && let Some(tail) = orng_world::sample_position_at(samples, live_pos, now, cutoff)
                {
                    prev = Some((cutoff, [tail[0] + offset[0], tail[1] + offset[1]]));
                }

                let mut push_seg = |t0: f64, p0: [f32; 2], t1: f64, p1: [f32; 2]| {
                    let mid_t = 0.5 * (t0 + t1);
                    let freshness = ((mid_t - cutoff) / duration).clamp(0.0, 1.0) as f32;
                    let alpha = max_alpha * freshness.powf(1.35);
                    if alpha < 0.02 {
                        return;
                    }
                    let mut seg_color = color;
                    seg_color[3] = alpha;
                    lines.push(LineInstance {
                        color: seg_color,
                        a: p0,
                        b: p1,
                        width_px: base_width * (0.45 + 0.55 * freshness),
                        flags: 0,
                        stroke_px: 0.0,
                        stroke_alpha: 0.0,
                    });
                };

                for s in samples {
                    if s.time < cutoff {
                        continue;
                    }
                    if s.time > now {
                        break;
                    }
                    let pt = [s.pos[0] + offset[0], s.pos[1] + offset[1]];
                    if let Some((t0, p0)) = prev {
                        push_seg(t0, p0, s.time, pt);
                    }
                    prev = Some((s.time, pt));
                }

                let head = [live_pos[0] + offset[0], live_pos[1] + offset[1]];
                if let Some((t0, p0)) = prev {
                    push_seg(t0, p0, now, head);
                }
            }
            TrailStyle::Dots => {
                let step = if is_missile {
                    trails.dot_interval_s.clamp(0.5, 2.0)
                } else {
                    trails.dot_interval_s.max(1.0)
                };
                let base_radius_px = (trails.dot_size as f32 * 0.5)
                    * px
                    * if is_missile { 0.85 } else { 1.0 }
                    * if emphasized { 1.2 } else { 1.0 };

                let mut t = now - step;
                let max_dots = 256;
                for _ in 0..max_dots {
                    if t < cutoff {
                        break;
                    }
                    let Some(pos) = orng_world::sample_position_at(samples, live_pos, now, t) else {
                        break;
                    };
                    let freshness = ((t - cutoff) / duration).clamp(0.0, 1.0) as f32;
                    let alpha = max_alpha * (0.15 + 0.85 * freshness.powf(1.2));
                    if alpha >= 0.03 {
                        let radius_px = (base_radius_px * (0.65 + 0.35 * freshness)).max(0.75);
                        let radius_m = (radius_px as f64 / scale) as f32;
                        circles.push(CircleInstance {
                            color: [color[0], color[1], color[2], 0.0],
                            center: [pos[0] + offset[0], pos[1] + offset[1]],
                            radius_m,
                            width_px: 0.0,
                            halo_alpha: alpha * 0.5,
                            fill_alpha: alpha,
                            stroke_px: 0.85 * px,
                            padding: 0,
                        });
                    }
                    t -= step;
                }
            }
        }
    };

    // Individual unclustered contacts (air + missiles).
    for &row in &picture.single_rows {
        let id = ids[row];
        let (category, _, color) = tactical::resolve_visual_with(
            world,
            id,
            visuals[row],
            radar,
            controller,
            overrides,
        );
        let is_missile = matches!(category, Category::Missile);
        let is_air = matches!(category, Category::FixedWing | Category::RotaryWing);
        if !is_air && !is_missile {
            continue;
        }
        let is_focused = selected_ids.contains(&id)
            || matches!(hovered, Some(PickTarget::Track(h)) if h == id);
        let eligible = match trails.scope {
            TrailScope::AllAirAndMissiles => true,
            TrailScope::AllAir => is_air || is_focused,
            TrailScope::SelectedOnly => is_focused,
        };
        if !eligible {
            continue;
        }
        emit_for(id, kinematics[row].pos, [0.0, 0.0], color, is_missile, is_focused);
    }

    // Clustered kinematic formations: draw a single lead trail aligned to the group centroid.
    // Theater summary / furball pills intentionally omit trails to keep low-zoom scopes clean.
    for (group_idx, group) in picture.groups.iter().enumerate() {
        let GroupKind::Kinematic(g) = &group.kind else {
            continue;
        };
        let is_focused = matches!(hovered, Some(PickTarget::Group(idx)) if idx == group_idx)
            || group.members.iter().any(|id| selected_ids.contains(id));
        if trails.scope == TrailScope::SelectedOnly && !is_focused {
            continue;
        }
        let lead_id = group
            .members
            .iter()
            .copied()
            .find(|id| selected_ids.contains(id))
            .or_else(|| group.members.first().copied());
        let Some(lead_id) = lead_id else {
            continue;
        };
        let Some(lead_row) = entities.row_of(lead_id) else {
            continue;
        };
        let lead_pos = kinematics[lead_row].pos;
        let offset = [group.pos[0] - lead_pos[0], group.pos[1] - lead_pos[1]];
        emit_for(lead_id, lead_pos, offset, g.color, false, is_focused);
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // Wait for pending GUI draws to finish before dropping any resources they use
        self.core.wait_idle();
    }
}

fn present_mode(vsync: Vsync) -> PresentMode {
    match vsync {
        Vsync::On => PresentMode::Vsync,
        Vsync::Relaxed => PresentMode::RelaxedVsync,
        Vsync::Off => PresentMode::Immediate,
    }
}
