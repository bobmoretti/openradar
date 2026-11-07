//! Placing spherical-world objects (longitude/latitude only) on orng's flat map plane.

/// Mean Earth radius (IUGG), meters.
const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// Azimuthal equidistant projection on a sphere: distance and bearing from the center are exact,
/// which keeps bullseye/BRAA readouts right. x is east, y north, in meters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Projection {
    lon0: f64,
    lat0: f64,
    sin_lat0: f64,
    cos_lat0: f64,
}

impl Projection {
    pub fn new(center_lon_deg: f64, center_lat_deg: f64) -> Self {
        let lat0 = center_lat_deg.to_radians();
        Self {
            lon0: center_lon_deg.to_radians(),
            lat0,
            sin_lat0: lat0.sin(),
            cos_lat0: lat0.cos(),
        }
    }

    pub fn project(&self, lon_deg: f64, lat_deg: f64) -> [f64; 2] {
        let lat = lat_deg.to_radians();
        let dlon = lon_deg.to_radians() - self.lon0;
        let (sin_lat, cos_lat) = lat.sin_cos();
        // Great-circle distance (haversine, stable for small distances) and initial bearing.
        let hav = ((lat - self.lat0) / 2.0).sin().powi(2)
            + self.cos_lat0 * cos_lat * (dlon / 2.0).sin().powi(2);
        let distance = 2.0 * EARTH_RADIUS_M * hav.sqrt().min(1.0).asin();
        let bearing = f64::atan2(
            dlon.sin() * cos_lat,
            self.cos_lat0 * sin_lat - self.sin_lat0 * cos_lat * dlon.cos(),
        );
        [distance * bearing.sin(), distance * bearing.cos()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One degree of arc on the mean sphere.
    const DEG_M: f64 = EARTH_RADIUS_M * std::f64::consts::PI / 180.0;

    fn close(a: [f64; 2], b: [f64; 2]) -> bool {
        (a[0] - b[0]).abs() < 0.01 && (a[1] - b[1]).abs() < 0.01
    }

    #[test]
    fn exact_along_axes_from_center() {
        let p = Projection::new(0.0, 0.0);
        assert!(close(p.project(0.0, 0.0), [0.0, 0.0]));
        assert!(close(p.project(0.0, 1.0), [0.0, DEG_M]));
        assert!(close(p.project(1.0, 0.0), [DEG_M, 0.0]));
        assert!(close(p.project(-1.0, 0.0), [-DEG_M, 0.0]));
    }

    #[test]
    fn distance_from_center_is_great_circle() {
        let p = Projection::new(127.0, 37.5);
        // 2 degrees due north of the center is exactly 2 degrees of arc away.
        let [x, y] = p.project(127.0, 39.5);
        assert!(x.abs() < 0.01 && (y - 2.0 * DEG_M).abs() < 0.01, "{x} {y}");
        // Due east at high latitude: shorter than a degree of arc, and slightly north of the
        // center's east line because a great circle bends toward the pole.
        let [x, y] = p.project(128.0, 37.5);
        assert!(x > 0.0 && x < DEG_M && y > 0.0, "{x} {y}");
    }
}
