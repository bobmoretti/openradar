//! Theaters and the map images that show them. World space is meters from the theater's
//! south-west corner, x east and y north, matching Tacview's U/V coordinates.

use std::collections::BTreeMap;

use glam::DVec2;

use crate::config::MapInfo;
use crate::view::Rect;

/// BMS feet per meter. BMS rounds a kilometer to 3279.98 feet, so its feet are slightly longer
/// than real ones; use this for anything read from or shown as BMS feet.
pub const BMS_FT_PER_M: f64 = 3.27998;

/// Default side length for theaters without size metadata.
const DEFAULT_SIZE_KM: f64 = 1024.0;

/// The maps that ship with the app: file name, theater, style, theater size in kilometers,
/// and magnetic variation in degrees (positive East, negative West).
const KNOWN_MAPS: &[(&str, &str, &str, f64, f64)] = &[
    ("balkans_4k_airbases.png", "Balkans", "Airbases", 1024.0, 4.0),
    (
        "Balkans_4k_Skyvector_38.png",
        "Balkans",
        "Skyvector",
        1024.0,
        4.0,
    ),
    ("Balkans_2_color_38.png", "Balkans", "Two color", 1024.0, 4.0),
    ("BalticMap.jpg", "Baltic", "Standard", 1024.0, 6.0),
    ("BalticWhite.png", "Baltic", "White", 1024.0, 6.0),
    ("GeorgiaMap.png", "Georgia", "Standard", 1024.0, 4.0),
    ("GeorgiaWhite.png", "Georgia", "White", 1024.0, 4.0),
    ("Gibraltar.png", "Gibraltar", "Standard", 2048.0, -1.5),
    ("GibraltarMap.png", "Gibraltar", "Chart", 2048.0, -1.5),
    ("GibraltarWhite.png", "Gibraltar", "White", 2048.0, -1.5),
    ("Hellas_4k_Skyvector_38.png", "Hellas", "Skyvector", 1024.0, 4.0),
    ("Hellas_2_color_38.png", "Hellas", "Two color", 1024.0, 4.0),
    ("Israel.jpg", "Israel", "Standard", 1024.0, 4.0),
    ("ITO_4k_skyvector_38.png", "Israel", "Skyvector", 1024.0, 4.0),
    ("ITO_2_color_38.png", "Israel", "Two color", 1024.0, 4.0),
    ("Korea.jpg", "Korea", "Standard", 1024.0, -7.5),
    ("Korea_Blue_AWACS_Map_8k.png", "Korea", "Blue AWACS", 1024.0, -7.5),
    ("KTO_4k_Skyvector_38.png", "Korea", "Skyvector", 1024.0, -7.5),
    ("Korea_4k_2_color_38.png", "Korea", "Two color", 1024.0, -7.5),
    ("MidEast128Map.png", "Middle East", "Standard", 1024.0, 3.0),
];

/// Map image metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct MapEntry {
    /// Asset path used in the configuration.
    pub path: String,
    /// Display name.
    pub name: String,
    pub size_km: f64,
    pub magnetic_variation_deg: f64,
}

impl MapEntry {
    /// Default human-friendly display name derived from a map path (handles `/` and `\`).
    pub fn default_name_for_path(path: &str) -> String {
        let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
        stem.replace('_', " ")
    }

    /// Resolves map metadata from user overrides, then built-in metadata.
    /// Falls back to the file name and default theater size.
    pub fn new(path: &str, overrides: &BTreeMap<String, MapInfo>) -> Self {
        let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let known = KNOWN_MAPS.iter().find(|(known, ..)| *known == file);
        let user = overrides.get(path);
        let name = user
            .and_then(|info| info.name.clone())
            .or_else(|| known.map(|(_, theater, style, ..)| format!("{theater} \u{2013} {style}")))
            .unwrap_or_else(|| Self::default_name_for_path(path));
        let size_km = user
            .and_then(|info| info.size_km)
            .or(known.map(|&(_, _, _, km, _)| km))
            .unwrap_or(DEFAULT_SIZE_KM);
        let magnetic_variation_deg = user
            .and_then(|info| info.magnetic_variation_deg)
            .or(known.map(|&(.., mag)| mag))
            .unwrap_or(0.0);
        Self {
            path: path.to_owned(),
            name,
            size_km,
            magnetic_variation_deg,
        }
    }

    pub fn theater(&self) -> Theater {
        Theater {
            size_m: self.size_km * 1000.0,
            magnetic_variation_deg: self.magnetic_variation_deg,
        }
    }
}

/// Returns named map choices: built-in maps, any custom entries in `overrides`, and `current`
/// even if unavailable.
pub fn catalog(
    available: &[String],
    current: &str,
    overrides: &BTreeMap<String, MapInfo>,
) -> Vec<MapEntry> {
    let mut maps: Vec<_> = available
        .iter()
        .map(|path| MapEntry::new(path, overrides))
        .collect();
    for path in overrides.keys() {
        if !maps.iter().any(|m| m.path == *path) {
            maps.push(MapEntry::new(path, overrides));
        }
    }
    if !maps.iter().any(|m| m.path == current) {
        maps.push(MapEntry::new(current, overrides));
    }
    maps.sort_by(|a, b| a.name.cmp(&b.name));
    maps
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theater {
    pub size_m: f64,
    pub magnetic_variation_deg: f64,
}

impl Theater {
    /// The theater a map image covers. Map images span the whole square theater.
    pub fn for_map(path: &str, overrides: &BTreeMap<String, MapInfo>) -> Self {
        MapEntry::new(path, overrides).theater()
    }

    pub fn rect(&self) -> Rect {
        Rect::new(DVec2::ZERO, DVec2::splat(self.size_m))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_maps_have_names_and_sizes() {
        let none = BTreeMap::new();
        let korea = MapEntry::new("maps/Korea_Blue_AWACS_Map_8k.png", &none);
        assert_eq!(korea.name, "Korea \u{2013} Blue AWACS");
        assert_eq!(korea.theater().size_m, 1_024_000.0);
        let gibraltar = Theater::for_map("maps/GibraltarWhite.png", &none);
        assert_eq!(gibraltar.size_m, 2_048_000.0);
    }

    #[test]
    fn unknown_maps_are_named_after_their_file() {
        let entry = MapEntry::new("maps/My_New_Theater.png", &BTreeMap::new());
        assert_eq!(entry.name, "My New Theater");
        assert_eq!(entry.size_km, 1024.0);

        let win = MapEntry::new(r"C:\Charts\Sinai_4k_Chart.png", &BTreeMap::new());
        assert_eq!(win.name, "Sinai 4k Chart");
        assert_eq!(win.size_km, 1024.0);
    }

    #[test]
    fn config_overrides_what_is_built_in() {
        let overrides = BTreeMap::from([
            (
                "maps/Korea.jpg".to_owned(),
                MapInfo {
                    name: Some("KTO".into()),
                    size_km: None,
                    magnetic_variation_deg: None,
                },
            ),
            (
                "maps/Nevada.png".to_owned(),
                MapInfo {
                    name: None,
                    size_km: Some(512.0),
                    magnetic_variation_deg: Some(11.5),
                },
            ),
        ]);
        let korea = MapEntry::new("maps/Korea.jpg", &overrides);
        assert_eq!((korea.name.as_str(), korea.size_km), ("KTO", 1024.0));
        let nevada = MapEntry::new("maps/Nevada.png", &overrides);
        assert_eq!((nevada.name.as_str(), nevada.size_km), ("Nevada", 512.0));
    }

    #[test]
    fn catalog_is_sorted_and_includes_the_current_map() {
        let available = ["maps/Korea.jpg".to_owned(), "maps/BalticMap.jpg".to_owned()];
        let maps = catalog(&available, "maps/Gone.png", &BTreeMap::new());
        let names: Vec<_> = maps.iter().map(|map| map.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Baltic \u{2013} Standard",
                "Gone",
                "Korea \u{2013} Standard"
            ]
        );
        assert_eq!(
            catalog(&available, "maps/Korea.jpg", &BTreeMap::new()).len(),
            2
        );

        let custom = BTreeMap::from([(
            r"C:\Maps\Sinai.png".to_owned(),
            MapInfo {
                name: Some("Sinai Custom".into()),
                size_km: Some(2048.0),
                magnetic_variation_deg: Some(4.5),
            },
        )]);
        let with_custom = catalog(&available, "maps/Korea.jpg", &custom);
        assert_eq!(with_custom.len(), 3);
        assert!(with_custom.iter().any(|m| m.name == "Sinai Custom" && m.size_km == 2048.0));
    }
}
