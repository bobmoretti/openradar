//! Feeds winit window events to the [`Controller`].

use std::time::Instant;

use glam::DVec2;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};
use winit::window::Window;

use super::Controller;

#[derive(Default)]
struct Held {
    left: bool,
    right: bool,
    up: bool,
    down: bool,
    zoom_in: bool,
    zoom_out: bool,
}

impl Held {
    fn pan(&self) -> DVec2 {
        let axis = |neg: bool, pos: bool| pos as i8 as f64 - neg as i8 as f64;
        DVec2::new(axis(self.left, self.right), axis(self.up, self.down))
    }

    fn zoom(&self) -> f64 {
        self.zoom_in as i8 as f64 - self.zoom_out as i8 as f64
    }
}

pub struct Input {
    epoch: Instant,
    scale_factor: f64,
    /// Last non-empty inner size and its screen position. The position is `None` where the
    /// platform doesn't report one (Wayland); resizes then keep the top-left fixed instead.
    size: DVec2,
    position: Option<DVec2>,
    /// The next resize comes from a display scale change, not from dragging an edge.
    rescaled: bool,
    pan_buttons: u8,
    held: Held,
}

impl Input {
    pub fn new(window: &Window) -> Self {
        Self {
            epoch: Instant::now(),
            scale_factor: window.scale_factor(),
            size: size_of(window),
            position: position_of(window),
            rescaled: false,
            pan_buttons: 0,
            held: Held::default(),
        }
    }

    pub fn window_event(&mut self, ctl: &mut Controller, window: &Window, event: &WindowEvent) {
        let now = self.epoch.elapsed().as_secs_f64();
        match event {
            WindowEvent::MouseWheel { delta, .. } => {
                let cursor = ctl.cursor().unwrap_or(ctl.camera().viewport() * 0.5);
                match *delta {
                    MouseScrollDelta::LineDelta(_, lines) => {
                        ctl.wheel_lines(lines as f64, cursor, now)
                    }
                    MouseScrollDelta::PixelDelta(pixels) => ctl.wheel_pixels(pixels.y, cursor),
                }
            }
            WindowEvent::PinchGesture { delta, .. } => {
                let cursor = ctl.cursor().unwrap_or(ctl.camera().viewport() * 0.5);
                ctl.pinch(*delta, cursor);
            }
            WindowEvent::CursorMoved { position, .. } => {
                ctl.cursor_moved(DVec2::new(position.x, position.y), now);
            }
            WindowEvent::CursorLeft { .. } if !ctl.is_dragging() => ctl.cursor_left(),
            WindowEvent::MouseInput { state, button, .. } => {
                let bit = match button {
                    MouseButton::Right => 1,
                    MouseButton::Middle => 2,
                    _ => return,
                };
                let was_down = self.pan_buttons != 0;
                match state {
                    ElementState::Pressed => self.pan_buttons |= bit,
                    ElementState::Released => self.pan_buttons &= !bit,
                }
                match (was_down, self.pan_buttons != 0) {
                    (false, true) => ctl.drag_begin(now),
                    (true, false) => {
                        ctl.drag_end(now);
                    }
                    _ => (),
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let pressed = event.state == ElementState::Pressed;
                let held = &mut self.held;
                let flag = match event.physical_key {
                    PhysicalKey::Code(KeyCode::ArrowLeft | KeyCode::KeyA) => &mut held.left,
                    PhysicalKey::Code(KeyCode::ArrowRight | KeyCode::KeyD) => &mut held.right,
                    PhysicalKey::Code(KeyCode::ArrowUp | KeyCode::KeyW) => &mut held.up,
                    PhysicalKey::Code(KeyCode::ArrowDown | KeyCode::KeyS) => &mut held.down,
                    PhysicalKey::Code(KeyCode::NumpadAdd) => &mut held.zoom_in,
                    PhysicalKey::Code(KeyCode::NumpadSubtract) => &mut held.zoom_out,
                    _ => match event.logical_key.as_ref() {
                        Key::Character("+" | "=") => &mut held.zoom_in,
                        Key::Character("-" | "_") => &mut held.zoom_out,
                        Key::Named(NamedKey::Home) => {
                            if pressed && !event.repeat {
                                ctl.fit_theater();
                            }
                            return;
                        }
                        _ => return,
                    },
                };
                *flag = pressed;
                ctl.key_pan(self.held.pan());
                ctl.key_zoom(self.held.zoom());
            }
            WindowEvent::Focused(false) => {
                self.held = Held::default();
                ctl.key_pan(DVec2::ZERO);
                ctl.key_zoom(0.0);
                if self.pan_buttons != 0 {
                    self.pan_buttons = 0;
                    ctl.drag_end(now);
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                ctl.rescale(scale_factor / self.scale_factor);
                self.scale_factor = *scale_factor;
                self.rescaled = true;
            }
            WindowEvent::Resized(_) => {
                self.window_rect_changed(ctl, window);
                self.rescaled = false;
            }
            WindowEvent::Moved(_) => self.window_rect_changed(ctl, window),
            _ => (),
        }
    }

    /// Keeps the map fixed on the monitor while an edge is dragged: if the size changed, the
    /// top-left moved because the left or top edge did. A move without a resize carries the
    /// map along. Size and position are read from the window rather than the event, so the
    /// order in which platforms deliver `Moved` and `Resized` doesn't matter.
    fn window_rect_changed(&mut self, ctl: &mut Controller, window: &Window) {
        let size = size_of(window);
        if size.x == 0.0 || size.y == 0.0 {
            return;
        }
        let position = position_of(window);
        if size != self.size {
            if self.rescaled {
                ctl.resized_keep_center(size);
            } else {
                let shift = match (position, self.position) {
                    (Some(new), Some(old)) => new - old,
                    _ => DVec2::ZERO,
                };
                ctl.resized(size, shift);
            }
        }
        self.size = size;
        self.position = position;
    }
}

fn size_of(window: &Window) -> DVec2 {
    let size = window.inner_size();
    DVec2::new(size.width as f64, size.height as f64)
}

fn position_of(window: &Window) -> Option<DVec2> {
    let pos = window.inner_position().ok()?;
    Some(DVec2::new(pos.x as f64, pos.y as f64))
}
