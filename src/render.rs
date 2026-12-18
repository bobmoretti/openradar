//! Renders the theater map, tactical overlays, entity symbols, labels, and interface.

use std::collections::HashSet;
use std::path::Path;

use orng_gpu::ash::vk;
use orng_gpu::{PresentMode, Texture, TextureHandle, VulkanCore};
use orng_world::{ObjectId, World};
use winit::raw_window_handle::{DisplayHandle, WindowHandle};

mod bullseye;
mod circles;
mod gui;
mod labels;
mod lines;
mod map;
mod markers;

use bullseye::BullseyeGrid;
use circles::{CircleInstance, Circles};
pub use gui::GuiFrame;
use gui::GuiRenderer;
pub use labels::LabelStyle;
use labels::Labels;
use lines::{FLAG_PULSE, FLAG_SCREEN_OFFSET, LineInstance, Lines};
use map::MapPipeline;
pub use map::Quad;
use markers::Markers;

use crate::bms_ini::MissionAnnotations;
use crate::cluster::{DisplayPicture, GroupKind, PickTarget};
use crate::config::{Annotations, Controller, Layers, Radar, Vsync};
use crate::tactical::{self, Category, ContactOverrides};
use crate::view::Camera;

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
    pub controller: &'a Controller,
    /// Effective magnetic variation in degrees (positive East, negative West; 0 for true north).
    pub mag_var_deg: f64,
    pub scale_factor: f64,
    /// Elapsed wall time in seconds, for radar lock pulse animation.
    pub time_s: f32,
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
    map: MapPipeline,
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

impl Renderer {
    pub fn new(
        window: WindowHandle,
        display: DisplayHandle,
        width: u32,
        height: u32,
        clear_color: [f32; 4],
        vsync: Vsync,
        label_font: Vec<u8>,
        label_style: LabelStyle,
    ) -> Self {
        let mut core = VulkanCore::new(window, display, width, height, present_mode(vsync));
        let map = MapPipeline::new(&mut core);
        let circles = Circles::new(&mut core);
        let lines = Lines::new(&mut core);
        let markers = Markers::new(&mut core);
        let labels = Labels::new(&mut core, label_font, label_style);
        let gui = GuiRenderer::new(&core);
        Self {
            gui,
            map,
            circles,
            lines,
            markers,
            labels,
            clear_color,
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
            gui.update_textures(core.device(), &mut frame.textures);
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
            build_tactical_overlays(
                world,
                picture,
                bullseye_grid.as_ref(),
                &view.layers,
                &view.radar,
                view.controller,
                view.overrides,
                view.scale_factor,
                circle_buf,
                line_buf,
            );
            labels.prepare_world(
                world,
                picture,
                camera,
                bullseye_grid.as_ref(),
                &view.layers,
                &view.radar,
                view.overrides,
                view.scale_factor,
            );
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
                markers.draw(
                    pass,
                    world,
                    picture,
                    camera,
                    &view.radar,
                    view.controller,
                    view.overrides,
                    view.scale_factor,
                    view.hovered,
                    view.selected_ids,
                );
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
    let mut color = style.color.to_linear();
    color[3] = 0.88;
    let line_width_px = (style.line_width * scale_factor) as f32;
    let line_stroke_px = (style.line_stroke_width * scale_factor) as f32;
    let line_stroke_alpha = if style.line_stroke_width > 0.0 { 0.88 } else { 0.0 };

    for poly in &annotations.lines {
        for pair in poly.windows(2) {
            lines.push(LineInstance {
                color,
                a: pair[0],
                b: pair[1],
                width_px: line_width_px,
                flags: 0,
                stroke_px: line_stroke_px,
                stroke_alpha: line_stroke_alpha,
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

/// Populates bullseye grid, radar lock lines, and airborne velocity vectors.
#[allow(clippy::too_many_arguments)]
fn build_tactical_overlays(
    world: &mut World,
    picture: &DisplayPicture,
    bullseye_grid: Option<&BullseyeGrid>,
    layers: &Layers,
    radar: &Radar,
    controller: &Controller,
    overrides: &ContactOverrides,
    scale_factor: f64,
    circles: &mut Vec<CircleInstance>,
    lines: &mut Vec<LineInstance>,
) {
    let px = scale_factor as f32;

    // 1. Dynamic bullseye range rings and magnetic radial spokes.
    if let Some(grid) = bullseye_grid {
        grid.emit_geometry(scale_factor, circles, lines);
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
        let kinematics = entities.kinematics();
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
