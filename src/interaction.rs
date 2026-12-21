//! Radar scope pointer interaction: left-click track/group selection, left-drag BRAA ruler,
//! sticky/cursor hover following, and right-click (click-vs-drag) contact context menu triggering.

mod hover_follow;

use glam::DVec2;
use orng_world::{ObjectId, World};
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::window::Window;

pub use self::hover_follow::HoverContext;
use self::hover_follow::{HoverFollowTracker, PICK_RADIUS_LOGICAL_PX};
use crate::{cluster, config, gui, scope_view, tactical, view};

#[derive(Default)]
pub struct ScopeInteraction {
    /// Contact or cluster currently under the cursor.
    pub hovered: Option<cluster::PickTarget>,
    /// Selected track ID (len == 1) or group member IDs (len >= 2).
    pub selected: Vec<ObjectId>,
    /// Sticky hover and OS cursor-following state.
    hover_follow: HoverFollowTracker,
    /// Left-button press origin `(screen_px, world_m)` for click-to-select vs drag BRAA ruler.
    left_press: Option<(DVec2, DVec2)>,
    /// True once left-button movement exceeds drag threshold (active BRAA ruler).
    ruler_active: bool,
    /// Right-button press origin (screen px) to distinguish right-click context menu from map pan.
    right_press: Option<DVec2>,
    /// True once right-button movement exceeds drag threshold (map pan rather than context click).
    right_dragged: bool,
}

impl ScopeInteraction {
    pub fn clear(&mut self) {
        self.hovered = None;
        self.selected.clear();
        self.hover_follow.clear();
        self.left_press = None;
        self.ruler_active = false;
        self.right_press = None;
        self.right_dragged = false;
    }

    /// Feeds pointer/focus window events into the hover-follow tracker before per-frame picking.
    pub fn handle_hover_event(&mut self, event: &WindowEvent, scale_factor: f64) {
        self.hover_follow.on_window_event(event, scale_factor);
    }

    /// Updates `self.hovered` according to `ctx.mode`, applies any OS cursor warp on `window`, and
    /// returns the effective cursor position (reflecting an applied warp on the same frame).
    pub fn update_hover(&mut self, window: &Window, ctx: HoverContext<'_>) -> Option<DVec2> {
        let update = self.hover_follow.update(&ctx, window.has_focus());
        self.hovered = update.hovered;
        if let Some(warp_px) = update.warp_to {
            let ok = window
                .set_cursor_position(PhysicalPosition::new(warp_px.x, warp_px.y))
                .is_ok();
            self.hover_follow.record_warp_result(warp_px, ok);
            if ok {
                return Some(warp_px);
            }
        }
        ctx.cursor
    }

    pub fn select_track(&mut self, id: Option<ObjectId>) -> bool {
        self.selected.clear();
        let Some(id) = id else {
            return false;
        };
        self.selected.push(id);
        true
    }

    pub fn select_ids(&mut self, ids: Vec<ObjectId>) -> bool {
        self.selected = ids;
        !self.selected.is_empty()
    }

    /// Returns `(start_world_m, end_world_m)` while the user is actively dragging the BRAA ruler.
    pub fn active_braa_ruler(
        &self,
        camera: &view::Camera,
        cursor_px: Option<DVec2>,
    ) -> Option<(DVec2, DVec2)> {
        if !self.ruler_active {
            return None;
        }
        let (_, start_w) = self.left_press?;
        let end_w = camera.screen_to_world(cursor_px?);
        Some((start_w, end_w))
    }

    /// Handles left-button click-to-select and drag-to-measure BRAA ruler.
    /// Returns `true` when a track or group was selected (caller should open Track Information).
    pub fn handle_left_event(
        &mut self,
        event: &WindowEvent,
        ui_consumed: bool,
        left_is_pan: bool,
        drag_threshold: f64,
        view: &view::Controller,
        picture: &cluster::DisplayPicture,
    ) -> bool {
        if left_is_pan {
            return false;
        }
        match event {
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } if !ui_consumed => {
                let Some(cursor) = view.cursor() else {
                    return false;
                };
                let world = view.camera().screen_to_world(cursor);
                self.left_press = Some((cursor, world));
                self.ruler_active = false;
                false
            }
            WindowEvent::CursorMoved { position, .. } => {
                let Some((start_px, _)) = self.left_press else {
                    return false;
                };
                let cur = DVec2::new(position.x, position.y);
                if cur.distance(start_px) >= drag_threshold {
                    self.ruler_active = true;
                }
                false
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => self.finish_left_release(ui_consumed, picture),
            WindowEvent::Focused(false) => {
                self.left_press = None;
                self.ruler_active = false;
                false
            }
            _ => false,
        }
    }

    fn finish_left_release(
        &mut self,
        ui_consumed: bool,
        picture: &cluster::DisplayPicture,
    ) -> bool {
        if self.left_press.take().is_none() {
            return false;
        }
        let was_ruler = std::mem::take(&mut self.ruler_active);
        if was_ruler || ui_consumed {
            return false;
        }
        self.selected.clear();
        match self.hovered {
            Some(cluster::PickTarget::Track(id)) => {
                self.selected.push(id);
                true
            }
            Some(cluster::PickTarget::Group(idx)) => {
                let Some(group) = picture.groups.get(idx) else {
                    return false;
                };
                self.selected.extend_from_slice(&group.members);
                true
            }
            None => false,
        }
    }

    /// Handles right-button click-vs-pan detection to trigger the per-contact context menu.
    #[allow(clippy::too_many_arguments)]
    pub fn handle_right_event(
        &mut self,
        event: &WindowEvent,
        ui_consumed: bool,
        drag_threshold: f64,
        scale_factor: f64,
        view: &view::Controller,
        world: Option<&World>,
        picture: &cluster::DisplayPicture,
        config: &config::Config,
        overrides: &tactical::ContactOverrides,
    ) -> Option<gui::ContextTarget> {
        match event {
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } if !ui_consumed => {
                self.right_press = view.cursor();
                self.right_dragged = false;
                None
            }
            WindowEvent::CursorMoved { position, .. } => {
                let start_px = self.right_press?;
                let cur = DVec2::new(position.x, position.y);
                if cur.distance(start_px) >= drag_threshold {
                    self.right_dragged = true;
                }
                None
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Right,
                ..
            } => self.finish_right_release(
                ui_consumed,
                scale_factor,
                view,
                world,
                picture,
                config,
                overrides,
            ),
            WindowEvent::Focused(false) => {
                self.right_press = None;
                self.right_dragged = false;
                None
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_right_release(
        &mut self,
        ui_consumed: bool,
        scale_factor: f64,
        view: &view::Controller,
        world: Option<&World>,
        picture: &cluster::DisplayPicture,
        config: &config::Config,
        overrides: &tactical::ContactOverrides,
    ) -> Option<gui::ContextTarget> {
        let press_px = self.right_press.take()?;
        let was_drag = std::mem::take(&mut self.right_dragged);
        if was_drag || ui_consumed {
            return None;
        }
        let world = world?;
        let cursor_px = view.cursor().unwrap_or(press_px);
        let pos_logical = [
            (cursor_px.x / scale_factor) as f32,
            (cursor_px.y / scale_factor) as f32,
        ];
        let target = self.hovered.or_else(|| {
            picture.pick_nearest(
                world,
                view.camera(),
                cursor_px,
                PICK_RADIUS_LOGICAL_PX * scale_factor,
            )
        })?;
        scope_view::build_context_target(
            world,
            picture,
            target,
            pos_logical,
            &config.radar,
            &config.controller,
            overrides,
        )
    }
}
