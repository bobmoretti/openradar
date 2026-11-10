//! Turns pointer and keyboard input into camera motion: eased wheel zoom about the cursor,
//! grab-and-fling panning, keyboard zoom and pan, and animated flights between views.

use std::collections::VecDeque;

use glam::DVec2;

use super::camera::{Camera, Rect, ScreenQuad};
use super::fly_to::{FlyTo, View};
use crate::config;
use crate::theater::BMS_FT_PER_M;

/// Notches closer together than this (seconds) count as one fast spin.
const WHEEL_RAMP_WINDOW: f64 = 0.06;
const WHEEL_RAMP_PER_NOTCH: f64 = 0.08;

/// Closest zoom: 4 pixels per BMS foot.
const MAX_SCALE: f64 = 4.0 * BMS_FT_PER_M;

/// Release velocity is measured over this much of the end of the drag, seconds.
const FLING_WINDOW: f64 = 0.05;
const FLING_STOP_SPEED: f64 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum ZoomAnchor {
    Cursor,
    Center,
}

struct Drag {
    press: DVec2,
    last: DVec2,
    active: bool,
    samples: VecDeque<(f64, DVec2)>,
}

pub struct Controller {
    cfg: config::Camera,
    camera: Camera,
    theater: Rect,
    target_log_zoom: f64,
    anchor: ZoomAnchor,
    cursor: Option<DVec2>,
    last_notch: Option<(f64, f64)>,
    notch_streak: u32,
    drag: Option<Drag>,
    fling: DVec2,
    key_pan: DVec2,
    key_pan_velocity: DVec2,
    key_zoom: f64,
    flight: Option<FlyTo>,
}

impl Controller {
    /// A controller showing the whole theater.
    pub fn new(viewport: DVec2, theater: Rect, cfg: config::Camera) -> Self {
        let mut camera = Camera::new(viewport);
        camera.fit(theater, cfg.fit_margin);
        Self {
            cfg,
            camera,
            theater,
            target_log_zoom: camera.log_zoom(),
            anchor: ZoomAnchor::Cursor,
            cursor: None,
            last_notch: None,
            notch_streak: 0,
            drag: None,
            fling: DVec2::ZERO,
            key_pan: DVec2::ZERO,
            key_pan_velocity: DVec2::ZERO,
            key_zoom: 0.0,
            flight: None,
        }
    }

    /// Changes how the camera feels from here on; the view itself stays put.
    pub fn set_config(&mut self, cfg: config::Camera) {
        self.cfg = cfg;
    }

    pub fn camera(&self) -> &Camera {
        &self.camera
    }

    /// Where the theater map lands on screen, if any of it is visible.
    pub fn theater_quad(&self) -> Option<ScreenQuad> {
        self.camera.screen_quad(self.theater)
    }

    /// Switches theaters. A theater of a different size is fitted to the window; the same one
    /// keeps the current view.
    pub fn set_theater(&mut self, theater: Rect) {
        if theater == self.theater {
            return;
        }
        self.theater = theater;
        self.stop();
        self.camera.fit(theater, self.cfg.fit_margin);
        self.target_log_zoom = self.camera.log_zoom();
    }

    /// `lines` wheel notches (positive zooms in) with the cursor at `cursor`; `time` is in
    /// seconds on any monotonic clock.
    pub fn wheel_lines(&mut self, lines: f64, cursor: DVec2, time: f64) {
        self.cancel_flight();
        self.cursor = Some(cursor);
        self.anchor = ZoomAnchor::Cursor;
        let whole_notch = lines.abs() >= 0.99;
        if whole_notch {
            let quick = self.last_notch.is_some_and(|(t, dir)| {
                time - t < WHEEL_RAMP_WINDOW && dir.signum() == lines.signum()
            });
            self.notch_streak = if quick { self.notch_streak + 1 } else { 0 };
            self.last_notch = Some((time, lines));
        }
        let step = if whole_notch {
            (self.cfg.wheel_step * (1.0 + WHEEL_RAMP_PER_NOTCH * self.notch_streak as f64))
                .min(self.cfg.wheel_step_max)
        } else {
            self.cfg.wheel_step
        };
        self.set_target(self.target_log_zoom + lines * step.ln());
    }

    /// Touchpad scroll in pixels (positive zooms in). Applied immediately: the fingers already
    /// move smoothly.
    pub fn wheel_pixels(&mut self, pixels: f64, cursor: DVec2) {
        let per_pixel = std::f64::consts::LN_2 / self.cfg.scroll_pixels_per_doubling;
        self.zoom_now(pixels * per_pixel, cursor);
    }

    /// Pinch gesture; `delta` is the change in magnification (0.1 is 10% bigger).
    pub fn pinch(&mut self, delta: f64, cursor: DVec2) {
        self.zoom_now((1.0 + delta).max(0.01).ln(), cursor);
    }

    /// Pointer moved, in screen pixels.
    pub fn cursor_moved(&mut self, cursor: DVec2, time: f64) {
        self.cursor = Some(cursor);
        let Some(drag) = &mut self.drag else { return };
        if !drag.active && cursor.distance(drag.press) >= self.cfg.drag_threshold {
            drag.active = true;
        }
        if drag.active {
            self.camera.pan_px(cursor - drag.last);
            drag.last = cursor;
            drag.samples.push_back((time, cursor));
            while drag
                .samples
                .front()
                .is_some_and(|&(t, _)| time - t > FLING_WINDOW * 2.0)
            {
                drag.samples.pop_front();
            }
        }
    }

    pub fn cursor(&self) -> Option<DVec2> {
        self.cursor
    }

    pub fn cursor_left(&mut self) {
        self.cursor = None;
    }

    /// A pan button went down at the current cursor position.
    pub fn drag_begin(&mut self, time: f64) {
        let Some(cursor) = self.cursor else { return };
        self.stop();
        self.drag = Some(Drag {
            press: cursor,
            last: cursor,
            active: false,
            samples: VecDeque::from([(time, cursor)]),
        });
    }

    /// The pan button was released. Returns false if the pointer never moved far enough to
    /// count as a drag, i.e. this was a click.
    pub fn drag_end(&mut self, time: f64) -> bool {
        let Some(drag) = self.drag.take() else {
            return false;
        };
        if !drag.active {
            return false;
        }
        let recent: Vec<_> = drag
            .samples
            .iter()
            .filter(|&&(t, _)| time - t <= FLING_WINDOW)
            .collect();
        if let (Some(&&(t0, p0)), Some(&&(t1, p1))) = (recent.first(), recent.last())
            && t1 - t0 > 1e-3
        {
            let velocity = (p1 - p0) / (t1 - t0);
            if velocity.length() >= self.cfg.fling.min_speed {
                self.fling = velocity.clamp_length_max(self.cfg.fling.max_speed);
            }
        }
        true
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.active)
    }

    /// Held pan keys, as a screen-space direction (+x right, +y down); zero when released.
    pub fn key_pan(&mut self, direction: DVec2) {
        if direction != DVec2::ZERO {
            self.cancel_flight();
            self.fling = DVec2::ZERO;
        }
        self.key_pan = direction.normalize_or_zero();
    }

    /// Held zoom keys: 1 zooms in, -1 out, 0 when released. Zooms about the viewport center.
    pub fn key_zoom(&mut self, direction: f64) {
        if direction != 0.0 {
            self.cancel_flight();
            self.anchor = ZoomAnchor::Center;
        }
        self.key_zoom = direction.clamp(-1.0, 1.0);
    }

    /// Animates to a view of the whole theater.
    pub fn fit_theater(&mut self) {
        let zoom = self.camera.fit_log_zoom(self.theater, self.cfg.fit_margin);
        self.fly_to(self.theater.center(), zoom);
    }

    /// Animates to `center` at `log_zoom`, zooming out on the way if it's far.
    pub fn fly_to(&mut self, center: DVec2, log_zoom: f64) {
        self.stop();
        let width = |lz: f64| self.camera.viewport().x / lz.exp();
        let from = View {
            center: self.camera.center(),
            width: width(self.camera.log_zoom()),
        };
        let to = View {
            center,
            width: width(log_zoom),
        };
        self.flight = Some(FlyTo::new(from, to, &self.cfg.fly_to));
    }

    /// The window was resized to `viewport` pixels and its top-left corner moved by
    /// `top_left_shift` pixels on screen.
    pub fn resized(&mut self, viewport: DVec2, top_left_shift: DVec2) {
        self.camera.set_viewport(viewport, top_left_shift);
    }

    /// The window was resized for a reason other than its edges being dragged (e.g. it moved
    /// to a monitor with a different scale): keep the same world point centered.
    pub fn resized_keep_center(&mut self, viewport: DVec2) {
        let center = self.camera.center();
        self.camera.set_viewport(viewport, DVec2::ZERO);
        self.camera.set_center(center);
    }

    /// The display scale changed by `ratio`. Scales the zoom so the map keeps its physical
    /// size.
    pub fn rescale(&mut self, ratio: f64) {
        let center = self.camera.center();
        let delta = ratio.ln();
        self.camera
            .zoom_about(DVec2::ZERO, self.camera.log_zoom() + delta);
        self.camera.set_center(center);
        self.target_log_zoom += delta;
    }

    /// Advances animations by `dt` seconds.
    pub fn update(&mut self, dt: f64) {
        if let Some(flight) = &mut self.flight {
            let (view, arrived) = flight.advance(dt);
            let log_zoom = (self.camera.viewport().x / view.width).ln();
            self.camera.zoom_about(DVec2::ZERO, log_zoom);
            self.camera.set_center(view.center);
            self.target_log_zoom = log_zoom;
            if arrived {
                self.flight = None;
            }
            return;
        }

        if self.key_zoom != 0.0 {
            self.set_target(self.target_log_zoom + self.key_zoom * self.cfg.key_zoom_rate.ln() * dt);
        }
        let current = self.camera.log_zoom();
        if current != self.target_log_zoom {
            let mut next = current + (self.target_log_zoom - current) * smoothing(dt, self.cfg.zoom_tau);
            if (self.target_log_zoom - next).abs() < 1e-4 {
                next = self.target_log_zoom;
            }
            let anchor = match (self.anchor, self.cursor) {
                (ZoomAnchor::Cursor, Some(cursor)) => cursor,
                _ => self.camera.viewport() * 0.5,
            };
            self.camera.zoom_about(anchor, next);
        }

        if self.fling != DVec2::ZERO {
            let tau = self.cfg.fling.tau;
            let decay = (-dt / tau).exp();
            self.camera.pan_px(self.fling * tau * (1.0 - decay));
            self.fling *= decay;
            if self.fling.length() < FLING_STOP_SPEED {
                self.fling = DVec2::ZERO;
            }
        }

        let speed = self.cfg.key_pan_speed * self.camera.viewport().min_element();
        let wanted = self.key_pan * speed;
        self.key_pan_velocity += (wanted - self.key_pan_velocity) * smoothing(dt, self.cfg.key_pan_tau);
        if wanted == DVec2::ZERO && self.key_pan_velocity.length() < 1.0 {
            self.key_pan_velocity = DVec2::ZERO;
        }
        self.camera.pan_px(-self.key_pan_velocity * dt);
    }

    fn zoom_now(&mut self, delta: f64, cursor: DVec2) {
        self.cancel_flight();
        self.cursor = Some(cursor);
        self.anchor = ZoomAnchor::Cursor;
        self.set_target(self.target_log_zoom + delta);
        self.camera.zoom_about(cursor, self.target_log_zoom);
    }

    /// Sets the zoom target, held between the furthest and closest zoom. A view that is already
    /// beyond a limit (say the window grew) is never pulled back by zooming the other way.
    fn set_target(&mut self, log_zoom: f64) {
        let current = self.camera.log_zoom();
        let min = self
            .camera
            .fit_log_zoom(self.theater, self.cfg.zoom_out_margin)
            .min(current);
        let max = MAX_SCALE.ln().max(current);
        self.target_log_zoom = log_zoom.clamp(min, max);
    }

    fn cancel_flight(&mut self) {
        if self.flight.take().is_some() {
            self.target_log_zoom = self.camera.log_zoom();
        }
    }

    fn stop(&mut self) {
        self.cancel_flight();
        self.fling = DVec2::ZERO;
        self.key_pan_velocity = DVec2::ZERO;
        self.target_log_zoom = self.camera.log_zoom();
    }
}

/// Fraction of the remaining distance an exponential ease covers in `dt`; independent of
/// frame rate.
fn smoothing(dt: f64, tau: f64) -> f64 {
    1.0 - (-dt / tau).exp()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KTO: Rect = Rect {
        min: DVec2::ZERO,
        max: DVec2::splat(1_024_000.0),
    };
    const VIEWPORT: DVec2 = DVec2::new(1600.0, 900.0);
    const WHEEL_STEP: f64 = 1.25;
    const WHEEL_STEP_MAX: f64 = 1.6;
    const ZOOM_OUT_MARGIN: f64 = 0.2;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    impl Controller {
        fn is_animating(&self) -> bool {
            self.flight.is_some()
                || self.camera.log_zoom() != self.target_log_zoom
                || self.fling != DVec2::ZERO
                || self.key_pan_velocity != DVec2::ZERO
                || self.key_zoom != 0.0
        }
    }

    fn run(ctl: &mut Controller, seconds: f64, hz: f64) {
        for _ in 0..(seconds * hz).round() as usize {
            ctl.update(1.0 / hz);
        }
    }

    #[test]
    fn wheel_zoom_settles_on_target() {
        let mut ctl = Controller::new(VIEWPORT, KTO, config::Camera::default());
        let start = ctl.camera().log_zoom();
        ctl.wheel_lines(1.0, DVec2::new(400.0, 300.0), 0.0);
        run(&mut ctl, 0.2, 144.0);
        assert!(close(
            ctl.camera().log_zoom(),
            start + WHEEL_STEP.ln(),
            1e-12
        ));
        assert!(!ctl.is_animating());
    }

    #[test]
    fn zoom_is_frame_rate_independent() {
        let cursor = DVec2::new(1200.0, 200.0);
        let mut slow = Controller::new(VIEWPORT, KTO, config::Camera::default());
        let mut fast = Controller::new(VIEWPORT, KTO, config::Camera::default());
        slow.wheel_lines(3.0, cursor, 0.0);
        fast.wheel_lines(3.0, cursor, 0.0);
        run(&mut slow, 0.05, 60.0);
        run(&mut fast, 0.05, 240.0);
        assert!(close(
            slow.camera().log_zoom(),
            fast.camera().log_zoom(),
            1e-9
        ));
        assert!((slow.camera().center() - fast.camera().center()).length() < 1e-6);
    }

    #[test]
    fn anchor_is_exact_on_every_frame() {
        let mut ctl = Controller::new(VIEWPORT, KTO, config::Camera::default());
        let cursor = DVec2::new(1337.0, 123.0);
        ctl.wheel_lines(4.0, cursor, 0.0);
        let under = ctl.camera().screen_to_world(cursor);
        for _ in 0..30 {
            ctl.update(1.0 / 144.0);
            let now = ctl.camera().screen_to_world(cursor);
            assert!((now - under).length() < 1e-6, "{now} {under}");
        }
    }

    #[test]
    fn cursor_moving_mid_zoom_reanchors() {
        let mut ctl = Controller::new(VIEWPORT, KTO, config::Camera::default());
        ctl.wheel_lines(4.0, DVec2::new(100.0, 100.0), 0.0);
        ctl.update(1.0 / 144.0);
        let moved = DVec2::new(900.0, 600.0);
        ctl.cursor_moved(moved, 0.01);
        let under = ctl.camera().screen_to_world(moved);
        run(&mut ctl, 0.2, 144.0);
        assert!((ctl.camera().screen_to_world(moved) - under).length() < 1e-6);
    }

    #[test]
    fn zoom_target_is_clamped() {
        let mut ctl = Controller::new(VIEWPORT, KTO, config::Camera::default());
        let cursor = VIEWPORT * 0.5;
        ctl.wheel_lines(1000.0, cursor, 0.0);
        run(&mut ctl, 1.0, 60.0);
        assert!(close(ctl.camera().scale(), MAX_SCALE, 1e-9));
        ctl.wheel_lines(-1000.0, cursor, 2.0);
        run(&mut ctl, 1.0, 60.0);
        let min = ctl.camera().fit_log_zoom(KTO, ZOOM_OUT_MARGIN);
        assert!(close(ctl.camera().log_zoom(), min, 1e-9));
    }

    #[test]
    fn fast_notches_ramp_up_to_cap() {
        let mut ctl = Controller::new(VIEWPORT, KTO, config::Camera::default());
        let mut last = ctl.target_log_zoom;
        let mut steps = Vec::new();
        for i in 0..20 {
            ctl.wheel_lines(1.0, VIEWPORT * 0.5, i as f64 * 0.01);
            steps.push(ctl.target_log_zoom - last);
            last = ctl.target_log_zoom;
        }
        assert!(close(steps[0], WHEEL_STEP.ln(), 1e-12));
        assert!(steps.windows(2).all(|w| w[1] >= w[0] - 1e-12));
        assert!(steps.iter().all(|&s| s <= WHEEL_STEP_MAX.ln() + 1e-12));
        assert!(close(*steps.last().unwrap(), WHEEL_STEP_MAX.ln(), 1e-12));

        ctl.wheel_lines(1.0, VIEWPORT * 0.5, 10.0);
        assert!(close(ctl.target_log_zoom - last, WHEEL_STEP.ln(), 1e-12));
    }

    #[test]
    fn drag_grabs_one_to_one() {
        let mut ctl = Controller::new(VIEWPORT, KTO, config::Camera::default());
        let press = DVec2::new(500.0, 500.0);
        ctl.cursor_moved(press, 0.0);
        let grabbed = ctl.camera().screen_to_world(press);
        ctl.drag_begin(0.0);
        ctl.cursor_moved(press + DVec2::new(2.0, 1.0), 0.01);
        assert!(!ctl.is_dragging());
        let end = DVec2::new(800.0, 350.0);
        ctl.cursor_moved(end, 0.02);
        assert!(ctl.is_dragging());
        assert!((ctl.camera().screen_to_world(end) - grabbed).length() < 1e-6);
    }

    #[test]
    fn click_is_not_a_drag() {
        let mut ctl = Controller::new(VIEWPORT, KTO, config::Camera::default());
        ctl.cursor_moved(DVec2::new(10.0, 10.0), 0.0);
        let before = *ctl.camera();
        ctl.drag_begin(0.0);
        ctl.cursor_moved(DVec2::new(13.0, 12.0), 0.05);
        assert!(!ctl.drag_end(0.1));
        assert_eq!(*ctl.camera(), before);
    }

    fn fling_from(ctl: &mut Controller, release_time: f64) {
        ctl.cursor_moved(DVec2::new(100.0, 400.0), 0.0);
        ctl.drag_begin(0.0);
        for i in 1..=10 {
            ctl.cursor_moved(DVec2::new(100.0 + 30.0 * i as f64, 400.0), i as f64 * 0.01);
        }
        assert!(ctl.drag_end(release_time));
    }

    #[test]
    fn fast_release_flings_and_decays() {
        let mut ctl = Controller::new(VIEWPORT, KTO, config::Camera::default());
        fling_from(&mut ctl, 0.1);
        assert!(ctl.is_animating());
        let before = ctl.camera().center();
        run(&mut ctl, 2.0, 144.0);
        assert!(!ctl.is_animating());
        assert!(
            ctl.camera().center().x < before.x,
            "content kept moving right"
        );
    }

    #[test]
    fn stationary_release_does_not_fling() {
        let mut ctl = Controller::new(VIEWPORT, KTO, config::Camera::default());
        fling_from(&mut ctl, 0.5);
        assert!(!ctl.is_animating());
    }

    #[test]
    fn fling_is_frame_rate_independent() {
        let mut slow = Controller::new(VIEWPORT, KTO, config::Camera::default());
        let mut fast = Controller::new(VIEWPORT, KTO, config::Camera::default());
        fling_from(&mut slow, 0.1);
        fling_from(&mut fast, 0.1);
        run(&mut slow, 0.1, 60.0);
        run(&mut fast, 0.1, 240.0);
        assert!((slow.camera().center() - fast.camera().center()).length() < 1e-6);
    }

    #[test]
    fn fit_theater_flies_home_and_input_cancels() {
        let mut ctl = Controller::new(VIEWPORT, KTO, config::Camera::default());
        let home = *ctl.camera();
        ctl.fly_to(DVec2::new(200_000.0, 700_000.0), 1.0);
        run(&mut ctl, 2.0, 60.0);
        assert!(close(ctl.camera().log_zoom(), 1.0, 1e-9));

        ctl.fit_theater();
        run(&mut ctl, 2.0, 60.0);
        assert!(close(ctl.camera().log_zoom(), home.log_zoom(), 1e-9));
        assert!((ctl.camera().center() - home.center()).length() < 1e-6);

        ctl.fly_to(DVec2::new(200_000.0, 700_000.0), 1.0);
        ctl.update(0.1);
        ctl.wheel_lines(1.0, VIEWPORT * 0.5, 5.0);
        assert!(ctl.flight.is_none());
    }

    #[test]
    fn key_pan_moves_view_and_stops() {
        let mut ctl = Controller::new(VIEWPORT, KTO, config::Camera::default());
        let start = ctl.camera().center();
        ctl.key_pan(DVec2::new(1.0, 0.0));
        run(&mut ctl, 0.5, 60.0);
        assert!(ctl.camera().center().x > start.x);
        ctl.key_pan(DVec2::ZERO);
        run(&mut ctl, 1.0, 60.0);
        assert!(!ctl.is_animating());
    }

    #[test]
    fn rescale_keeps_physical_size_and_center() {
        let mut ctl = Controller::new(VIEWPORT, KTO, config::Camera::default());
        let (center, scale) = (ctl.camera().center(), ctl.camera().scale());
        ctl.rescale(1.5);
        ctl.resized_keep_center(VIEWPORT * 1.5);
        assert!(close(ctl.camera().scale(), scale * 1.5, 1e-12));
        assert!((ctl.camera().center() - center).length() < 1e-6);
        assert!(!ctl.is_animating());
    }

    #[test]
    fn same_theater_keeps_view() {
        let mut ctl = Controller::new(VIEWPORT, KTO, config::Camera::default());
        ctl.wheel_lines(3.0, DVec2::new(10.0, 10.0), 0.0);
        run(&mut ctl, 0.5, 60.0);
        let view = *ctl.camera();
        ctl.set_theater(KTO);
        assert_eq!(*ctl.camera(), view);
        ctl.set_theater(Rect::new(DVec2::ZERO, DVec2::splat(2_048_000.0)));
        assert_ne!(*ctl.camera(), view);
    }
}
