//! Sticky hover and OS cursor-following logic for tracking moving contacts on the radar scope.
//!
//! - [`HoverFollow::Off`]: fixed-radius picking every frame.
//! - [`HoverFollow::Sticky`]: latches the hovered track or cluster while the mouse stays still so
//!   hover brackets, hover-only labels, and threat callouts keep following it even after it flies
//!   past the pick radius.
//! - [`HoverFollow::Cursor`]: additionally nudges the OS cursor by the contact's world-motion
//!   screen delta (ignoring camera pan/zoom) with sub-pixel accumulation, instant breakaway on
//!   real user mouse movement, and automatic fallback to sticky hover if cursor warping is
//!   unsupported (e.g. Wayland).

use glam::DVec2;
use orng_world::{ObjectId, World};
use winit::event::{ElementState, WindowEvent};

use crate::cluster::{DisplayPicture, PickTarget};
use crate::config::HoverFollow;
use crate::view::Camera;

/// Pointer pick radius around contacts in logical pixels.
pub const PICK_RADIUS_LOGICAL_PX: f64 = 40.0;

/// Real user pointer movement (logical pixels) required to break a sticky/cursor hover latch.
const BREAKAWAY_LOGICAL_PX: f64 = 6.0;

/// Tolerance (logical pixels) when matching a synthetic `CursorMoved` event produced by our warp.
const SYNTHETIC_WARP_TOLERANCE_LOGICAL_PX: f64 = 2.5;

/// Single-frame screen jump (logical pixels) above which we drop the latch (e.g. replay seek).
const MAX_STEP_LOGICAL_PX: f64 = 120.0;

/// Safe logical-pixel insets from window edges when warping the OS cursor so we never drag it
/// into the top menu bar, bottom status/replay bar, or off-window.
const WARP_MARGIN_X_LOGICAL: f64 = 16.0;
const WARP_MARGIN_TOP_LOGICAL: f64 = 40.0;
const WARP_MARGIN_BOTTOM_LOGICAL: f64 = 48.0;

/// Per-frame scope inputs needed to update hover picking and cursor-following.
pub struct HoverContext<'a> {
    pub mode: HoverFollow,
    pub world: Option<&'a World>,
    pub picture: &'a DisplayPicture,
    pub camera: &'a Camera,
    pub cursor: Option<DVec2>,
    pub scale_factor: f64,
}

/// Result of updating hover state for one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HoverUpdate {
    pub hovered: Option<PickTarget>,
    /// Physical pixel position to pass to `Window::set_cursor_position`, if cursor-follow moved.
    pub warp_to: Option<DVec2>,
}

struct HoverLatch {
    anchor_ids: Vec<ObjectId>,
    last_world_pos: DVec2,
    cursor_anchor: DVec2,
    warp_accum: DVec2,
}

pub struct HoverFollowTracker {
    latch: Option<HoverLatch>,
    buttons_held: u32,
    /// Maximum consecutive frames to wait for a synthetic `CursorMoved` event after warping before
    /// assuming the OS dropped/clamped it and allowing the next warp.
    pending_warp: Option<(DVec2, u8)>,
    warp_supported: bool,
}

const MAX_PENDING_WARP_FRAMES: u8 = 4;

impl Default for HoverFollowTracker {
    fn default() -> Self {
        Self {
            latch: None,
            buttons_held: 0,
            pending_warp: None,
            warp_supported: true,
        }
    }
}

impl HoverFollowTracker {
    pub fn clear(&mut self) {
        self.latch = None;
        self.buttons_held = 0;
        self.pending_warp = None;
    }

    /// Processes pointer and focus events to detect real user mouse motion vs. our own warps.
    pub fn on_window_event(&mut self, event: &WindowEvent, scale_factor: f64) {
        let sf = scale_factor.max(0.25);
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let pos = DVec2::new(position.x, position.y);
                if let Some((expected, _)) = self.pending_warp
                    && pos.distance(expected) <= SYNTHETIC_WARP_TOLERANCE_LOGICAL_PX * sf
                {
                    self.pending_warp = None;
                    if let Some(latch) = &mut self.latch {
                        latch.cursor_anchor = pos;
                    }
                    return;
                }
                self.pending_warp = None;
                if let Some(latch) = &self.latch
                    && pos.distance(latch.cursor_anchor) >= BREAKAWAY_LOGICAL_PX * sf
                {
                    self.latch = None;
                }
            }
            WindowEvent::MouseInput { state, .. } => match state {
                ElementState::Pressed => {
                    self.buttons_held = self.buttons_held.saturating_add(1);
                    if let Some(latch) = &mut self.latch {
                        latch.warp_accum = DVec2::ZERO;
                    }
                }
                ElementState::Released => {
                    self.buttons_held = self.buttons_held.saturating_sub(1);
                }
            },
            WindowEvent::CursorLeft { .. } | WindowEvent::Focused(false) => {
                self.clear();
            }
            _ => {}
        }
    }

    /// Records the result of calling `Window::set_cursor_position(target_px)`.
    pub fn record_warp_result(&mut self, target_px: DVec2, succeeded: bool) {
        if succeeded {
            self.pending_warp = Some((target_px, 0));
            if let Some(latch) = &mut self.latch {
                latch.cursor_anchor = target_px;
            }
            return;
        }
        if self.warp_supported {
            log::debug!(
                "OS cursor warp unavailable on this platform; falling back to sticky hover"
            );
        }
        self.warp_supported = false;
        self.pending_warp = None;
    }

    /// Computes this frame's hovered target and optional OS cursor warp destination.
    pub fn update(&mut self, ctx: &HoverContext<'_>, window_focused: bool) -> HoverUpdate {
        let sf = ctx.scale_factor.max(0.25);
        let (Some(world), Some(cursor)) = (ctx.world, ctx.cursor) else {
            self.latch = None;
            self.pending_warp = None;
            return HoverUpdate {
                hovered: None,
                warp_to: None,
            };
        };

        let pick_radius = PICK_RADIUS_LOGICAL_PX * sf;
        if ctx.mode == HoverFollow::Off {
            self.latch = None;
            self.pending_warp = None;
            return HoverUpdate {
                hovered: ctx.picture.pick_nearest(world, ctx.camera, cursor, pick_radius),
                warp_to: None,
            };
        }

        if let Some(update) = self.update_latched(ctx, world, cursor, sf, window_focused) {
            return update;
        }

        let picked = ctx.picture.pick_nearest(world, ctx.camera, cursor, pick_radius);
        self.latch = picked.and_then(|target| {
            let (anchor_ids, world_pos) = describe_target(world, ctx.picture, target)?;
            Some(HoverLatch {
                anchor_ids,
                last_world_pos: world_pos,
                cursor_anchor: cursor,
                warp_accum: DVec2::ZERO,
            })
        });
        HoverUpdate {
            hovered: picked,
            warp_to: None,
        }
    }

    fn update_latched(
        &mut self,
        ctx: &HoverContext<'_>,
        world: &World,
        cursor: DVec2,
        sf: f64,
        window_focused: bool,
    ) -> Option<HoverUpdate> {
        let latch = self.latch.as_mut()?;
        let Some((target, next_ids, cur_world, cur_screen)) =
            resolve_latched(world, ctx.picture, ctx.camera, &latch.anchor_ids)
        else {
            self.latch = None;
            return None;
        };

        let viewport = ctx.camera.viewport();
        let onscreen = cur_screen.x >= 0.0
            && cur_screen.x <= viewport.x
            && cur_screen.y >= 0.0
            && cur_screen.y <= viewport.y;
        if !onscreen {
            self.latch = None;
            return None;
        }

        // Measure only the contact's world-space motion projected through the *current* camera,
        // so camera pan/zoom never causes spurious cursor warps.
        let prev_in_cur_view = ctx.camera.world_to_screen(latch.last_world_pos);
        let delta = cur_screen - prev_in_cur_view;
        if delta.length() > MAX_STEP_LOGICAL_PX * sf {
            self.latch = None;
            return None;
        }

        latch.anchor_ids = next_ids;
        latch.last_world_pos = cur_world;

        let warp_to = if ctx.mode == HoverFollow::Cursor
            && self.warp_supported
            && window_focused
            && self.buttons_held == 0
        {
            // Keep accumulating sub-pixel contact motion even while waiting for the OS to deliver
            // the synthetic `CursorMoved` event from our previous warp.
            latch.warp_accum += delta;
            if let Some((_, age)) = &mut self.pending_warp {
                *age = age.saturating_add(1);
                if *age >= MAX_PENDING_WARP_FRAMES {
                    self.pending_warp = None;
                }
            }
            if self.pending_warp.is_none() {
                compute_warp_step(latch, cursor, viewport, sf)
            } else {
                None
            }
        } else {
            latch.warp_accum = DVec2::ZERO;
            None
        };

        Some(HoverUpdate {
            hovered: Some(target),
            warp_to,
        })
    }
}

fn compute_warp_step(
    latch: &mut HoverLatch,
    cursor: DVec2,
    viewport: DVec2,
    sf: f64,
) -> Option<DVec2> {
    let step = DVec2::new(latch.warp_accum.x.trunc(), latch.warp_accum.y.trunc());
    if step.x == 0.0 && step.y == 0.0 {
        return None;
    }

    let candidate = cursor + step;
    let min_x = WARP_MARGIN_X_LOGICAL * sf;
    let max_x = (viewport.x - WARP_MARGIN_X_LOGICAL * sf).max(min_x);
    let min_y = WARP_MARGIN_TOP_LOGICAL * sf;
    let max_y = (viewport.y - WARP_MARGIN_BOTTOM_LOGICAL * sf).max(min_y);
    let in_safe_area = candidate.x >= min_x
        && candidate.x <= max_x
        && candidate.y >= min_y
        && candidate.y <= max_y;
    if !in_safe_area {
        latch.warp_accum = DVec2::ZERO;
        return None;
    }

    latch.warp_accum -= step;
    Some(candidate)
}

fn describe_target(
    world: &World,
    picture: &DisplayPicture,
    target: PickTarget,
) -> Option<(Vec<ObjectId>, DVec2)> {
    match target {
        PickTarget::Track(id) => {
            let row = world.entities().row_of(id)?;
            let pos = world.display_kinematics()[row].pos;
            Some((vec![id], DVec2::new(pos[0] as f64, pos[1] as f64)))
        }
        PickTarget::Group(idx) => {
            let group = picture.groups.get(idx)?;
            Some((
                group.members.clone(),
                DVec2::new(group.pos[0] as f64, group.pos[1] as f64),
            ))
        }
    }
}

fn resolve_latched(
    world: &World,
    picture: &DisplayPicture,
    camera: &Camera,
    anchor_ids: &[ObjectId],
) -> Option<(PickTarget, Vec<ObjectId>, DVec2, DVec2)> {
    if anchor_ids.is_empty() {
        return None;
    }

    // 1. Single-track latch still rendered individually.
    if anchor_ids.len() == 1 {
        let id = anchor_ids[0];
        if let Some(row) = world.entities().row_of(id)
            && picture.single_rows.contains(&row)
        {
            let pos = world.display_kinematics()[row].pos;
            let world_pos = DVec2::new(pos[0] as f64, pos[1] as f64);
            let screen = camera.world_to_screen(world_pos);
            return Some((PickTarget::Track(id), vec![id], world_pos, screen));
        }
    }

    // 2. Match the cluster with the largest overlap (handles cluster motion and track->cluster merges).
    let best_group = picture
        .groups
        .iter()
        .enumerate()
        .filter_map(|(idx, group)| {
            let overlap = group
                .members
                .iter()
                .filter(|id| anchor_ids.contains(id))
                .count();
            (overlap > 0).then_some((idx, overlap))
        })
        .max_by_key(|&(_, overlap)| overlap);

    if let Some((idx, _)) = best_group {
        let group = &picture.groups[idx];
        let world_pos = DVec2::new(group.pos[0] as f64, group.pos[1] as f64);
        return Some((
            PickTarget::Group(idx),
            group.members.clone(),
            world_pos,
            group.screen_px,
        ));
    }

    // 3. Fallback when a hovered cluster splits back into individual tracks.
    for &id in anchor_ids {
        if let Some(row) = world.entities().row_of(id)
            && picture.single_rows.contains(&row)
        {
            let pos = world.display_kinematics()[row].pos;
            let world_pos = DVec2::new(pos[0] as f64, pos[1] as f64);
            let screen = camera.world_to_screen(world_pos);
            return Some((PickTarget::Track(id), vec![id], world_pos, screen));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use winit::dpi::PhysicalPosition;

    use super::*;
    use crate::cluster::ClusterState;
    use crate::config::{Clustering, Controller, Layers, Radar};
    use crate::tactical::ContactOverrides;

    fn world_with_plane(x_m: f64, y_m: f64) -> World {
        let mut world = World::new();
        let line = format!(
            "#1\n1,T=0|0|7620|0|0|0|{x_m}|{y_m}|90,Type=Air+FixedWing,Name=F-16C,CallSign=Viper11,Coalition=U.S.,Color=Blue\n"
        );
        for l in line.lines() {
            if let Some(rec) = orng_acmi::parse_line(l).unwrap() {
                world.apply(&rec);
            }
        }
        world
    }

    fn move_plane(world: &mut World, t: f64, x_m: f64, y_m: f64) {
        let lines = format!("#{t}\n1,T=0|0|7620|0|0|0|{x_m}|{y_m}|90\n");
        for l in lines.lines() {
            if let Some(rec) = orng_acmi::parse_line(l).unwrap() {
                world.apply(&rec);
            }
        }
    }

    fn build_picture(world: &World, camera: &Camera) -> DisplayPicture {
        let mut clusters = ClusterState::default();
        let layers = Layers {
            clustering: false,
            ..Default::default()
        };
        let radar = Radar::default();
        let cfg = Clustering::default();
        let controller = Controller::default();
        let overrides = ContactOverrides::default();
        clusters.build(&crate::cluster::ClusterContext {
            world,
            camera,
            layers: &layers,
            radar: &radar,
            cfg: &cfg,
            controller: &controller,
            overrides: &overrides,
            scale_factor: 1.0,
        })
    }

    fn camera_at(center_x: f64, center_y: f64) -> Camera {
        let mut cam = Camera::new(DVec2::new(1000.0, 800.0));
        // 1 pixel = 100 meters so small world moves produce clean pixel deltas.
        cam.zoom_about(DVec2::ZERO, 0.01_f64.ln());
        cam.set_center(DVec2::new(center_x, center_y));
        cam
    }

    fn ctx<'a>(
        mode: HoverFollow,
        world: &'a World,
        picture: &'a DisplayPicture,
        camera: &'a Camera,
        cursor: DVec2,
    ) -> HoverContext<'a> {
        HoverContext {
            mode,
            world: Some(world),
            picture,
            camera,
            cursor: Some(cursor),
            scale_factor: 1.0,
        }
    }

    #[test]
    fn sticky_mode_keeps_track_latched_past_pick_radius_until_mouse_moves() {
        let mut world = world_with_plane(50_000.0, 40_000.0);
        let cam = camera_at(50_000.0, 40_000.0);
        let mut tracker = HoverFollowTracker::default();
        let cursor = DVec2::new(500.0, 400.0);

        let pic0 = build_picture(&world, &cam);
        let u0 = tracker.update(&ctx(HoverFollow::Sticky, &world, &pic0, &cam, cursor), true);
        assert_eq!(u0.hovered, Some(PickTarget::Track(ObjectId(1))));
        assert_eq!(u0.warp_to, None);

        // Fly 80 px east (well past the 40 px pick radius) while mouse stays still.
        move_plane(&mut world, 2.0, 58_000.0, 40_000.0);
        let pic1 = build_picture(&world, &cam);
        let u1 = tracker.update(&ctx(HoverFollow::Sticky, &world, &pic1, &cam, cursor), true);
        assert_eq!(u1.hovered, Some(PickTarget::Track(ObjectId(1))));
        assert_eq!(u1.warp_to, None);

        // Moving the real mouse >= 6 px breaks the latch and drops the distant contact.
        let moved = DVec2::new(510.0, 400.0);
        tracker.on_window_event(
            &WindowEvent::CursorMoved {
                device_id: winit::event::DeviceId::dummy(),
                position: PhysicalPosition::new(moved.x, moved.y),
            },
            1.0,
        );
        let u2 = tracker.update(&ctx(HoverFollow::Sticky, &world, &pic1, &cam, moved), true);
        assert_eq!(u2.hovered, None);
    }

    #[test]
    fn cursor_mode_accumulates_subpixels_ignores_camera_pan_and_falls_back_on_error() {
        let mut world = world_with_plane(50_000.0, 40_000.0);
        let mut cam = camera_at(50_000.0, 40_000.0);
        let mut tracker = HoverFollowTracker::default();
        let mut cursor = DVec2::new(500.0, 400.0);

        let pic0 = build_picture(&world, &cam);
        let u0 = tracker.update(&ctx(HoverFollow::Cursor, &world, &pic0, &cam, cursor), true);
        assert_eq!(u0.hovered, Some(PickTarget::Track(ObjectId(1))));
        assert_eq!(u0.warp_to, None);

        // Move 0.6 px east (60 m): sub-pixel only, no warp yet.
        move_plane(&mut world, 1.5, 50_060.0, 40_000.0);
        let pic1 = build_picture(&world, &cam);
        let u1 = tracker.update(&ctx(HoverFollow::Cursor, &world, &pic1, &cam, cursor), true);
        assert_eq!(u1.warp_to, None);

        // Move another 0.6 px east (total 1.2 px): warps by +1 px, leaving 0.2 px remainder.
        move_plane(&mut world, 2.0, 50_120.0, 40_000.0);
        let pic2 = build_picture(&world, &cam);
        let u2 = tracker.update(&ctx(HoverFollow::Cursor, &world, &pic2, &cam, cursor), true);
        let warp = u2.warp_to.expect("expected 1px warp after subpixel accumulation");
        assert!((warp.x - 501.0).abs() < 1e-6 && (warp.y - 400.0).abs() < 1e-6);

        // Confirm synthetic CursorMoved does NOT break the latch.
        tracker.record_warp_result(warp, true);
        cursor = warp;
        tracker.on_window_event(
            &WindowEvent::CursorMoved {
                device_id: winit::event::DeviceId::dummy(),
                position: PhysicalPosition::new(cursor.x, cursor.y),
            },
            1.0,
        );

        // Pan camera without moving the plane: must NOT trigger any cursor warp.
        cam.set_center(DVec2::new(55_000.0, 40_000.0));
        let pic3 = build_picture(&world, &cam);
        let u3 = tracker.update(&ctx(HoverFollow::Cursor, &world, &pic3, &cam, cursor), true);
        assert_eq!(u3.hovered, Some(PickTarget::Track(ObjectId(1))));
        assert_eq!(u3.warp_to, None);

        // Simulate Wayland failure: falls back cleanly to Sticky hover with no further warps.
        move_plane(&mut world, 3.0, 51_000.0, 40_000.0);
        let pic4 = build_picture(&world, &cam);
        let u4 = tracker.update(&ctx(HoverFollow::Cursor, &world, &pic4, &cam, cursor), true);
        let failed_warp = u4.warp_to.expect("should attempt warp before failure");
        tracker.record_warp_result(failed_warp, false);

        move_plane(&mut world, 4.0, 52_000.0, 40_000.0);
        let pic5 = build_picture(&world, &cam);
        let u5 = tracker.update(&ctx(HoverFollow::Cursor, &world, &pic5, &cam, cursor), true);
        assert_eq!(u5.hovered, Some(PickTarget::Track(ObjectId(1))));
        assert_eq!(u5.warp_to, None);
    }

    #[test]
    fn cursor_mode_preserves_subpixel_deltas_while_warp_is_pending() {
        let mut world = world_with_plane(50_000.0, 40_000.0);
        let cam = camera_at(50_000.0, 40_000.0);
        let mut tracker = HoverFollowTracker::default();
        let mut cursor = DVec2::new(500.0, 400.0);

        let pic0 = build_picture(&world, &cam);
        tracker.update(&ctx(HoverFollow::Cursor, &world, &pic0, &cam, cursor), true);

        // Move 1.4 px east -> triggers a +1 px warp with 0.4 px remainder, now pending.
        move_plane(&mut world, 1.5, 50_140.0, 40_000.0);
        let pic1 = build_picture(&world, &cam);
        let u1 = tracker.update(&ctx(HoverFollow::Cursor, &world, &pic1, &cam, cursor), true);
        let warp1 = u1.warp_to.expect("expected initial +1px warp");
        assert!((warp1.x - 501.0).abs() < 1e-6);
        tracker.record_warp_result(warp1, true);

        // While synthetic CursorMoved has not arrived yet, plane moves another 0.7 px east.
        // Delta must be accumulated rather than wiped!
        move_plane(&mut world, 2.0, 50_210.0, 40_000.0);
        let pic2 = build_picture(&world, &cam);
        let u2 = tracker.update(&ctx(HoverFollow::Cursor, &world, &pic2, &cam, cursor), true);
        assert_eq!(u2.warp_to, None, "must wait for pending warp ack before warping again");

        // Now synthetic CursorMoved arrives for warp1 -> next tick immediately warps by +1 px
        // from the preserved 0.4 + 0.7 = 1.1 px accumulator!
        cursor = warp1;
        tracker.on_window_event(
            &WindowEvent::CursorMoved {
                device_id: winit::event::DeviceId::dummy(),
                position: PhysicalPosition::new(cursor.x, cursor.y),
            },
            1.0,
        );
        let u3 = tracker.update(&ctx(HoverFollow::Cursor, &world, &pic2, &cam, cursor), true);
        let warp2 = u3.warp_to.expect("preserved accumulator should immediately emit next +1px warp");
        assert!((warp2.x - 502.0).abs() < 1e-6);
    }
}
