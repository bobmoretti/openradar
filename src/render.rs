//! Renders the theater map, tactical overlays, entity symbols, labels, and interface.

use std::path::Path;

use orng_gpu::ash::vk;
use orng_gpu::{PresentMode, Texture, TextureHandle, VulkanCore};
use orng_world::{ObjectId, World};
use winit::raw_window_handle::{DisplayHandle, WindowHandle};

mod circles;
mod gui;
mod labels;
mod lines;
mod map;
mod markers;

use circles::{CircleInstance, Circles};
pub use gui::GuiFrame;
use gui::GuiRenderer;
pub use labels::LabelStyle;
use labels::Labels;
use lines::{FLAG_HALO, FLAG_PULSE, FLAG_SCREEN_OFFSET, LineInstance, Lines};
use map::MapPipeline;
pub use map::Quad;
use markers::Markers;

use crate::bms_ini::MissionAnnotations;
use crate::config::{Annotations, Layers, Radar, Vsync};
use crate::tactical::{self, Category, NM_TO_METERS};
use crate::view::Camera;

/// Content to render in one frame.
pub struct FrameView<'a> {
    /// Theater map texture, screen rectangle, and opacity (`0..=1`).
    pub map: Option<(TextureHandle, Quad, f32)>,
    /// World whose entities to render, and the camera used to project them.
    pub entities: Option<(&'a mut World, Camera)>,
    /// Optional Falcon BMS `.ini` mission annotations (steerpoint lines and PPT rings).
    pub annotations: Option<&'a MissionAnnotations>,
    pub annotation_style: Annotations,
    /// Camera used for map-space overlays (e.g. annotations and BRAA ruler) even without a world.
    pub camera: Camera,
    pub layers: Layers,
    pub radar: Radar,
    /// Effective magnetic variation in degrees (positive East, negative West; 0 for true north).
    pub mag_var_deg: f64,
    pub scale_factor: f64,
    /// Elapsed wall time in seconds, for radar lock pulse animation.
    pub time_s: f32,
    pub hovered: Option<ObjectId>,
    pub selected: Option<ObjectId>,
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

        if let Some((world, camera)) = &mut view.entities {
            build_tactical_overlays(
                world,
                &view.layers,
                &view.radar,
                view.mag_var_deg,
                view.scale_factor,
                circle_buf,
                line_buf,
            );
            labels.prepare_world(
                world,
                camera,
                &view.layers,
                &view.radar,
                view.mag_var_deg,
                view.scale_factor,
            );
        }

        if let Some((start, end)) = view.braa_ruler {
            line_buf.push(LineInstance {
                color: [1.0, 0.36, 0.04, 0.95],
                a: start,
                b: end,
                width_px: 2.0 * view.scale_factor as f32,
                flags: FLAG_HALO,
                padding: [0; 2],
            });
        }

        core.render_frame(self.clear_color, |pass| {
            if let Some((texture, quad, opacity)) = view.map {
                map.draw(pass, quad, texture, opacity);
            }
            circles.draw(pass, circle_buf, &view.camera);
            lines.draw(pass, line_buf, &view.camera, view.time_s);
            if let Some((world, camera)) = &view.entities {
                markers.draw(
                    pass,
                    world,
                    camera,
                    &view.layers,
                    &view.radar,
                    view.scale_factor,
                    view.hovered,
                    view.selected,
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
    color[3] = 0.80;
    let width_px = (style.line_width * scale_factor) as f32;

    for poly in &annotations.lines {
        for pair in poly.windows(2) {
            lines.push(LineInstance {
                color,
                a: pair[0],
                b: pair[1],
                width_px,
                flags: FLAG_HALO,
                padding: [0; 2],
            });
        }
    }

    let mut ring_color = style.color.to_linear();
    ring_color[3] = 0.72;
    for threat in &annotations.threats {
        if threat.radius_m > 0.0 {
            circles.push(CircleInstance {
                color: ring_color,
                center: threat.center,
                radius_m: threat.radius_m,
                width_px,
            });
        }
    }
}

/// Populates bullseye range rings/crosshairs, radar lock lines, and airborne velocity vectors.
fn build_tactical_overlays(
    world: &mut World,
    layers: &Layers,
    radar: &Radar,
    mag_var_deg: f64,
    scale_factor: f64,
    circles: &mut Vec<CircleInstance>,
    lines: &mut Vec<LineInstance>,
) {
    let px = scale_factor as f32;

    // 1. Bullseye range rings and magnetic-rotated crosshairs.
    if layers.bullseye
        && let Some(center) = tactical::find_bullseye(world)
    {
        let step_m = (radar.bullseye_ring_nm * NM_TO_METERS) as f32;
        for i in 1..=radar.bullseye_rings {
            let alpha = if i % 2 == 0 { 0.34 } else { 0.20 };
            circles.push(CircleInstance {
                color: [0.85, 0.90, 0.96, alpha],
                center,
                radius_m: step_m * i as f32,
                width_px: 1.15 * px,
            });
        }
        let half_len = step_m * (radar.bullseye_rings + 1) as f32;
        let rad = (mag_var_deg as f32).to_radians();
        let (s, c) = rad.sin_cos();
        // Magnetic North-South axis (rotated by mag_var_deg from true north).
        let ns_dx = half_len * s;
        let ns_dy = half_len * c;
        // Perpendicular Magnetic East-West axis.
        let ew_dx = half_len * c;
        let ew_dy = -half_len * s;
        let axis_color = [0.90, 0.94, 1.0, 0.36];
        lines.push(LineInstance {
            color: axis_color,
            a: [center[0] - ns_dx, center[1] - ns_dy],
            b: [center[0] + ns_dx, center[1] + ns_dy],
            width_px: 1.2 * px,
            flags: 0,
            padding: [0; 2],
        });
        lines.push(LineInstance {
            color: axis_color,
            a: [center[0] - ew_dx, center[1] - ew_dy],
            b: [center[0] + ew_dx, center[1] + ew_dy],
            width_px: 1.2 * px,
            flags: 0,
            padding: [0; 2],
        });
    }

    // 2. Radar lock lines (animated pulse from locker to target).
    if layers.lock_lines {
        let edges: Vec<(u32, u32)> = world.lock_edges().to_vec();
        let entities = world.entities();
        let kinematics = entities.kinematics();
        let visuals = entities.visual();
        for (src, dst) in edges {
            let (s, d) = (src as usize, dst as usize);
            if !tactical::is_visible(visuals[s].kind, layers)
                || !tactical::is_visible(visuals[d].kind, layers)
            {
                continue;
            }
            let (_, _, mut color) = tactical::resolve_visual(world, visuals[s], &radar.colors);
            color[3] = 0.88;
            lines.push(LineInstance {
                color,
                a: kinematics[s].pos,
                b: kinematics[d].pos,
                width_px: 2.0 * px,
                flags: FLAG_PULSE | FLAG_HALO,
                padding: [0; 2],
            });
        }
    }

    // 3. Velocity / heading vectors for airborne tracks.
    if layers.velocity_vectors {
        let radius_px = markers::base_radius_px(radar, scale_factor);
        let entities = world.entities();
        let kinematics = entities.kinematics();
        let visuals = entities.visual();
        for (kin, vis) in kinematics.iter().zip(visuals) {
            if kin.cas <= 5.0 || !tactical::is_visible(vis.kind, layers) {
                continue;
            }
            let (category, _, mut color) = tactical::resolve_visual(world, *vis, &radar.colors);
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
                width_px: (radar.stroke_width as f32 * 0.95) * px,
                flags: FLAG_SCREEN_OFFSET | FLAG_HALO,
                padding: [0; 2],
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
