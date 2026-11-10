//! Theater geometry. World space is meters from the theater's south-west corner, x east and
//! y north, matching Tacview's U/V coordinates.

use glam::DVec2;

use crate::config;
use crate::view::Rect;

/// BMS feet per meter. BMS rounds a kilometer to 3279.98 feet, so its feet are slightly longer
/// than real ones; use this for anything read from or shown as BMS feet.
pub const BMS_FT_PER_M: f64 = 3.27998;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theater {
    pub size_m: f64,
}

impl Theater {
    /// The theater a map image covers. Map images span the whole square theater.
    pub fn for_map(path: &str, theaters: &config::Theaters) -> Self {
        let name = path.rsplit('/').next().unwrap_or(path);
        let km = theaters
            .size_km
            .iter()
            .find(|(prefix, _)| name.starts_with(prefix.as_str()))
            .map_or(theaters.default_size_km, |(_, &km)| km);
        Self {
            size_m: km * 1000.0,
        }
    }

    pub fn rect(&self) -> Rect {
        Rect::new(DVec2::ZERO, DVec2::splat(self.size_m))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        let theaters = config::Theaters::default();
        assert_eq!(
            Theater::for_map("maps/Korea_Blue_AWACS_Map_8k.png", &theaters).size_m,
            1_024_000.0
        );
        assert_eq!(
            Theater::for_map("maps/GibraltarWhite.png", &theaters).size_m,
            2_048_000.0
        );
    }
}
