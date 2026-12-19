//! Feeds winit window events to the [`Controller`].

use std::time::Instant;

use glam::DVec2;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::Window;

use super::Controller;
use crate::config::{self, Action, KeyChord};

pub struct Bindings {
    keys: Vec<(KeyChord, Action)>,
    pan_buttons: Vec<MouseButton>,
}

impl Bindings {
    pub fn new(keys: &config::Keys, mouse: &config::Mouse) -> Self {
        let mut pan_buttons = Vec::new();
        for button in &mouse.pan_buttons {
            let button = match button {
                config::MouseButton::Left => MouseButton::Left,
                config::MouseButton::Right => MouseButton::Right,
                config::MouseButton::Middle => MouseButton::Middle,
                config::MouseButton::Back => MouseButton::Back,
                config::MouseButton::Forward => MouseButton::Forward,
            };
            if !pan_buttons.contains(&button) {
                pan_buttons.push(button);
            }
        }
        Self {
            keys: keys.bindings().collect(),
            pan_buttons,
        }
    }

    /// The action `key` triggers when pressed with exactly `mods` held.
    fn pressed(&self, mods: ModifiersState, key: KeyCode) -> Option<Action> {
        let chord = KeyChord { mods, key };
        self.keys
            .iter()
            .find(|(bound, _)| *bound == chord)
            .map(|&(_, action)| action)
    }

    /// Ignore modifiers on release. If Shift+W starts a pan and the user lets go of
    /// Shift first, releasing W still needs to stop the pan.
    fn released(&self, key: KeyCode) -> impl Iterator<Item = Action> + '_ {
        self.keys
            .iter()
            .filter(move |(bound, _)| bound.key == key)
            .map(|&(_, action)| action)
    }

    /// Give each mouse button used to drag the map its own bit. If two are held,
    /// the drag ends when the user releases the last one.
    fn pan_bit(&self, button: MouseButton) -> Option<u8> {
        let index = self.pan_buttons.iter().position(|&b| b == button)?;
        Some(1 << index)
    }
}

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

    /// Moving or zooming the map continues while the key is down. Actions like
    /// toggling the map happen once per press, so they have no flag to update.
    fn flag(&mut self, action: Action) -> Option<&mut bool> {
        match action {
            Action::PanLeft => Some(&mut self.left),
            Action::PanRight => Some(&mut self.right),
            Action::PanUp => Some(&mut self.up),
            Action::PanDown => Some(&mut self.down),
            Action::ZoomIn => Some(&mut self.zoom_in),
            Action::ZoomOut => Some(&mut self.zoom_out),
            Action::FitTheater
            | Action::ToggleMap
            | Action::ToggleSettings
            | Action::ToggleNotepad
            | Action::ToggleLabelEditor
            | Action::TogglePause
            | Action::ToggleClustering
            | Action::ToggleTrails
            | Action::CycleAlertBeacons
            | Action::SeekBack
            | Action::SeekForward
            | Action::SeekBackLarge
            | Action::SeekForwardLarge => None,
        }
    }
}

pub struct Input {
    epoch: Instant,
    scale_factor: f64,
    /// Size of the window's drawing area in pixels. Ignore resizes to zero width or height.
    size: DVec2,
    /// Screen position of the drawing area's top-left corner, when available.
    /// Without it, dragging an edge leaves the same map point in that corner.
    position: Option<DVec2>,
    /// The next resize comes from a display scale change, not from dragging an edge.
    rescaled: bool,
    bindings: Bindings,
    mods: ModifiersState,
    pan_buttons: u8,
    held: Held,
}

impl Input {
    pub fn new(window: &Window, bindings: Bindings) -> Self {
        Self {
            epoch: Instant::now(),
            scale_factor: window.scale_factor(),
            size: size_of(window),
            position: position_of(window),
            rescaled: false,
            bindings,
            mods: ModifiersState::empty(),
            pan_buttons: 0,
            held: Held::default(),
        }
    }

    /// Releases all held inputs, then replaces the bindings.
    pub fn set_bindings(&mut self, ctl: &mut Controller, bindings: Bindings) {
        self.release_all(ctl);
        self.bindings = bindings;
    }

    /// Handles camera input. Returns other triggered actions for the caller to execute.
    pub fn window_event(
        &mut self,
        ctl: &mut Controller,
        window: &Window,
        event: &WindowEvent,
    ) -> Option<Action> {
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
                let bit = self.bindings.pan_bit(*button)?;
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
            WindowEvent::ModifiersChanged(mods) => self.mods = mods.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(key) = event.physical_key else {
                    return None;
                };
                if event.state == ElementState::Pressed {
                    let action = self.bindings.pressed(self.mods, key)?;
                    match self.held.flag(action) {
                        Some(flag) => *flag = true,
                        None if event.repeat
                            && !matches!(
                                action,
                                Action::SeekBack
                                    | Action::SeekForward
                                    | Action::SeekBackLarge
                                    | Action::SeekForwardLarge
                            ) =>
                        {
                            return None;
                        }
                        None if action == Action::FitTheater => {
                            ctl.fit_theater();
                            return None;
                        }
                        None => return Some(action),
                    }
                } else {
                    let mut any = false;
                    for action in self.bindings.released(key) {
                        if let Some(flag) = self.held.flag(action) {
                            *flag = false;
                            any = true;
                        }
                    }
                    if !any {
                        return None;
                    }
                }
                ctl.key_pan(self.held.pan());
                ctl.key_zoom(self.held.zoom());
            }
            WindowEvent::Focused(false) => self.release_all(ctl),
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
        None
    }

    /// Releases all held keys and pan buttons, including on focus loss.
    fn release_all(&mut self, ctl: &mut Controller) {
        self.held = Held::default();
        ctl.key_pan(DVec2::ZERO);
        ctl.key_zoom(0.0);
        if self.pan_buttons != 0 {
            self.pan_buttons = 0;
            ctl.drag_end(self.epoch.elapsed().as_secs_f64());
        }
    }

    /// Compensates for window position changes during edge resizing to keep the map fixed
    /// on the monitor. Moving without resizing leaves the camera unchanged.
    /// Reads current window geometry to handle either `Moved`/`Resized` event order.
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
