//! Theater geometry. World space is meters from the theater's south-west corner, x east and
//! y north, matching Tacview's U/V coordinates.

use glam::DVec2;

use crate::view::Rect;

/// BMS feet per meter. BMS rounds a kilometer to 3279.98 feet, so its feet are slightly longer
/// than real ones; use this for anything read from or shown as BMS feet.
pub const BMS_FT_PER_M: f64 = 3.27998;

/// Theater sizes in kilometers, by map file name prefix. Every theater not listed is 1024 km.
const SIZES_KM: &[(&str, f64)] = &[("Gibraltar", 2048.0)];
const DEFAULT_SIZE_KM: f64 = 1024.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theater {
    pub size_m: f64,
}

impl Theater {
    /// The theater a map image covers. Map images span the whole square theater.
    pub fn for_map(path: &str) -> Self {
        let name = path.rsplit('/').next().unwrap_or(path);
        let km = SIZES_KM
            .iter()
            .find(|(prefix, _)| name.starts_with(prefix))
            .map_or(DEFAULT_SIZE_KM, |&(_, km)| km);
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
        assert_eq!(
            Theater::for_map("maps/Korea_Blue_AWACS_Map_8k.png").size_m,
            1_024_000.0
        );
        assert_eq!(
            Theater::for_map("maps/GibraltarWhite.png").size_m,
            2_048_000.0
        );
    }
}
