//! Smooth zoom-and-pan between two views along the path from van Wijk & Nuij, "Smooth and
//! efficient zooming and panning" (2003): zoom out, travel, zoom back in, at a perceptually
//! constant speed.

use glam::DVec2;

use crate::config;

/// A view in fly-to terms: the world point at the viewport center and how many meters the
/// viewport spans.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub center: DVec2,
    pub width: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct FlyTo {
    from: View,
    to: View,
    rho: f64,
    /// Length of the path, in units of the starting view width.
    length: f64,
    r0: f64,
    distance: f64,
    pure_zoom: bool,
    duration: f64,
    elapsed: f64,
}

impl FlyTo {
    pub fn new(from: View, to: View, cfg: &config::FlyTo) -> Self {
        let (w0, w1) = (from.width, to.width);
        let distance = from.center.distance(to.center);
        let rho = cfg.rho;
        let rho2 = rho * rho;
        let pure_zoom = distance < 1e-9 * w0.max(w1);
        let (length, r0) = if pure_zoom {
            ((w1 / w0).ln().abs() / rho, 0.0)
        } else {
            let b = |w: f64, sign: f64| {
                (w1 * w1 - w0 * w0 + sign * rho2 * rho2 * distance * distance)
                    / (2.0 * w * rho2 * distance)
            };
            let r = |b: f64| ((b * b + 1.0).sqrt() - b).ln();
            let (r0, r1) = (r(b(w0, 1.0)), r(b(w1, -1.0)));
            ((r1 - r0) / rho, r0)
        };
        Self {
            from,
            to,
            rho,
            length,
            r0,
            distance,
            pure_zoom,
            duration: length.clamp(cfg.min_seconds, cfg.max_seconds),
            elapsed: 0.0,
        }
    }

    /// Advances by `dt` seconds and returns the view to show, plus whether the flight has
    /// arrived.
    pub fn advance(&mut self, dt: f64) -> (View, bool) {
        self.elapsed = (self.elapsed + dt).min(self.duration);
        if self.elapsed >= self.duration {
            return (self.to, true);
        }
        (self.at(ease(self.elapsed / self.duration)), false)
    }

    fn at(&self, t: f64) -> View {
        let s = t * self.length;
        let (w0, w1) = (self.from.width, self.to.width);
        if self.pure_zoom {
            let width = w0 * (w1 / w0).powf(t);
            return View {
                center: self.from.center,
                width,
            };
        }
        let (rho, r0) = (self.rho, self.r0);
        let u = w0 / (rho * rho) * (r0.cosh() * (rho * s + r0).tanh() - r0.sinh());
        let width = w0 * r0.cosh() / (rho * s + r0).cosh();
        let dir = (self.to.center - self.from.center) / self.distance;
        View {
            center: self.from.center + dir * u,
            width,
        }
    }
}

fn ease(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(x: f64, y: f64, width: f64) -> View {
        View {
            center: DVec2::new(x, y),
            width,
        }
    }

    fn fly_to(from: View, to: View) -> FlyTo {
        FlyTo::new(from, to, &config::FlyTo::default())
    }

    fn fly(mut f: FlyTo, dt: f64) -> Vec<View> {
        let mut views = Vec::new();
        loop {
            let (v, done) = f.advance(dt);
            views.push(v);
            if done {
                return views;
            }
        }
    }

    #[test]
    fn ends_exactly_on_target() {
        let to = view(900_000.0, 100_000.0, 2_000.0);
        let views = fly(
            fly_to(view(100_000.0, 800_000.0, 50_000.0), to),
            1.0 / 60.0,
        );
        assert_eq!(*views.last().unwrap(), to);
    }

    #[test]
    fn starts_at_origin_and_moves_monotonically() {
        let from = view(0.0, 0.0, 10_000.0);
        let to = view(500_000.0, 0.0, 10_000.0);
        let mut f = fly_to(from, to);
        let (first, _) = f.advance(1e-6);
        assert!(first.center.distance(from.center) < 1.0);
        assert!((first.width - from.width).abs() < 1.0);
        let views = fly(f, 1.0 / 144.0);
        for pair in views.windows(2) {
            assert!(pair[1].center.x >= pair[0].center.x - 1e-6);
        }
        let widest = views.iter().map(|v| v.width).fold(0.0, f64::max);
        assert!(
            widest > from.width * 2.0,
            "long moves zoom out on the way: {widest}"
        );
    }

    #[test]
    fn pure_zoom() {
        let views = fly(
            fly_to(view(5.0, 5.0, 1_000.0), view(5.0, 5.0, 64_000.0)),
            1.0 / 60.0,
        );
        assert!(views.iter().all(|v| v.center == DVec2::new(5.0, 5.0)));
        for pair in views.windows(2) {
            assert!(pair[1].width >= pair[0].width);
        }
    }

    #[test]
    fn duration_is_bounded() {
        let near = fly_to(view(0.0, 0.0, 1e4), view(1.0, 0.0, 1e4));
        let far = fly_to(view(0.0, 0.0, 10.0), view(1e6, 1e6, 10.0));
        let cfg = config::FlyTo::default();
        assert_eq!(near.duration, cfg.min_seconds);
        assert_eq!(far.duration, cfg.max_seconds);
    }
}
