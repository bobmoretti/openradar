//! Tactical classification, affiliation, and color mapping shared across rendering, labels,
//! inspection, and future live GCI overrides.

use glam::DVec2;
use orng_world::{Flight, Kind, Kinematics, Meta, ObjectId, Visual, World};

use crate::config::{Color, Layers, NorthMode, RadarColors};

pub const NM_TO_METERS: f64 = 1852.0;
pub const METERS_TO_FT: f64 = 3.28084;
pub const MPS_TO_KNOTS: f64 = 1.94384;

/// Falcon BMS writes the theater bullseye under this canonical Tacview object ID.
const BMS_BULLSEYE_ID: ObjectId = ObjectId(0x7fff_ffff_ffff_ffff);

/// High-level radar layer category for an entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum Category {
    FixedWing = 0,
    RotaryWing = 1,
    Missile = 2,
    Ground = 3,
    Sea = 4,
    Bullseye = 5,
    Other = 6,
}

/// Tactical affiliation used to pick MIL-STD-2525 / Link-16 frame geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum Affiliation {
    Friendly = 0,
    Hostile = 1,
    Neutral = 2,
    Unknown = 3,
}

/// Classifies an entity's [`Kind`] bitflags into its primary radar layer category.
pub fn classify_kind(kind: Kind) -> Category {
    if kind.contains(Kind::BULLSEYE) {
        Category::Bullseye
    } else if kind.contains(Kind::FIXED_WING) {
        Category::FixedWing
    } else if kind.contains(Kind::ROTORCRAFT) {
        Category::RotaryWing
    } else if kind.contains(Kind::MISSILE) {
        Category::Missile
    } else if kind.intersects(Kind::SEA | Kind::WATERCRAFT) {
        Category::Sea
    } else if kind.intersects(Kind::VEHICLE | Kind::ARMOR | Kind::ANTI_AIRCRAFT)
        || (kind.contains(Kind::GROUND)
            && !kind.intersects(Kind::BUILDING | Kind::AERODROME | Kind::MISC))
    {
        Category::Ground
    } else {
        Category::Other
    }
}

/// Returns whether `kind` should be displayed under the current layer toggles.
pub fn is_visible(kind: Kind, layers: &Layers) -> bool {
    match classify_kind(kind) {
        Category::FixedWing => layers.fixed_wing,
        Category::RotaryWing => layers.rotary_wing,
        Category::Missile => layers.missiles,
        Category::Ground => layers.ground,
        Category::Sea => layers.sea,
        Category::Bullseye => layers.bullseye,
        Category::Other => layers.other,
    }
}

/// Returns true if a ground contact has air-defense or radar/sensor capability.
pub fn is_air_defense(kind: Kind) -> bool {
    kind.intersects(Kind::ANTI_AIRCRAFT | Kind::SENSOR)
}

/// Infers tactical affiliation from Tacview's `Coalition` string, falling back to `Color`.
pub fn classify_affiliation(coalition: &str, color: &str) -> Affiliation {
    if !coalition.is_empty() {
        let lower = coalition.trim().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "blue" | "allies" | "allied" | "friendly" | "us" | "usa" | "nato" | "rok" | "israel"
        ) {
            return Affiliation::Friendly;
        }
        if matches!(
            lower.as_str(),
            "red" | "enemies" | "enemy" | "hostile" | "opfor" | "dprk" | "cis" | "russia" | "axis"
        ) {
            return Affiliation::Hostile;
        }
        if matches!(lower.as_str(), "neutral" | "civilian" | "green") {
            return Affiliation::Neutral;
        }
    }
    match color.trim().to_ascii_lowercase().as_str() {
        "blue" | "cyan" => Affiliation::Friendly,
        "red" | "orange" => Affiliation::Hostile,
        "green" => Affiliation::Neutral,
        _ => Affiliation::Unknown,
    }
}

/// Resolves the sRGB display color for a contact from its Tacview `Color` and `Affiliation`.
pub fn contact_color(
    category: Category,
    affiliation: Affiliation,
    tacview_color: &str,
    palette: &RadarColors,
) -> Color {
    if category == Category::Bullseye {
        return palette.white;
    }
    match tacview_color.trim().to_ascii_lowercase().as_str() {
        "blue" | "cyan" => palette.blue,
        "red" => palette.red,
        "green" => palette.green,
        "yellow" => palette.yellow,
        "orange" => palette.orange,
        "white" => palette.white,
        "brown" => palette.brown,
        "black" => palette.black,
        _ => match affiliation {
            Affiliation::Friendly => palette.blue,
            Affiliation::Hostile => palette.red,
            Affiliation::Neutral => palette.green,
            Affiliation::Unknown => palette.yellow,
        },
    }
}

/// Convenience helper resolving category, affiliation, and linear RGBA color for a world entity.
pub fn resolve_visual(world: &World, visual: Visual, palette: &RadarColors) -> (Category, Affiliation, [f32; 4]) {
    let category = classify_kind(visual.kind);
    let coalition = world.str(visual.coalition);
    let color_name = world.str(visual.color);
    let affiliation = classify_affiliation(coalition, color_name);
    let color = contact_color(category, affiliation, color_name, palette).to_linear();
    (category, affiliation, color)
}

/// Finds the active bullseye world position, preferring Falcon BMS's canonical ID.
pub fn find_bullseye(world: &World) -> Option<[f32; 2]> {
    let entities = world.entities();
    if let Some(row) = entities.row_of(BMS_BULLSEYE_ID)
        && entities.visual()[row].kind.contains(Kind::BULLSEYE)
    {
        return Some(entities.kinematics()[row].pos);
    }
    entities
        .visual()
        .iter()
        .enumerate()
        .find(|(_, v)| v.kind.contains(Kind::BULLSEYE))
        .map(|(row, _)| entities.kinematics()[row].pos)
}

/// Effective magnetic variation in degrees (positive East, negative West), or `0.0` when true north
/// is active.
pub fn effective_mag_var_deg(
    mode: NorthMode,
    theater_mag_var: f64,
    data_recorder: &str,
) -> f64 {
    match mode {
        NorthMode::True => 0.0,
        NorthMode::Magnetic => theater_mag_var,
        NorthMode::Auto => {
            if data_recorder.starts_with("Falcon BMS 4.37") {
                0.0
            } else {
                theater_mag_var
            }
        }
    }
}

/// Distance between two world-space points (meters) in nautical miles.
pub fn world_distance_nm(a: DVec2, b: DVec2) -> f64 {
    a.distance(b) / NM_TO_METERS
}

/// Bearing from `from` to `to` in degrees `[0, 360)`, adjusted by `mag_var_deg` (positive East,
/// negative West).
pub fn world_bearing_deg(from: DVec2, to: DVec2, mag_var_deg: f64) -> f64 {
    let delta = to - from;
    let true_deg = delta.x.atan2(delta.y).to_degrees();
    (true_deg - mag_var_deg).rem_euclid(360.0)
}

/// Human-readable contact display name matching Falcon BMS / OpenRadar conventions.
pub fn display_name(world: &World, meta: &Meta) -> String {
    let callsign = world.str(meta.callsign);
    let pilot = world.str(meta.pilot);
    let name = world.str(meta.name);
    if !callsign.is_empty() && !pilot.is_empty() && callsign != pilot {
        format!("{callsign} ({pilot})")
    } else if !callsign.is_empty() {
        callsign.to_owned()
    } else if !pilot.is_empty() {
        pilot.to_owned()
    } else if !name.is_empty() {
        name.to_owned()
    } else {
        world.str(meta.type_tags).to_owned()
    }
}

/// Second datablock line for airborne contacts: altitude (nearest 100 ft) + Mach or CAS knots.
pub fn air_telemetry_line(kin: &Kinematics, flight: &Flight) -> Option<String> {
    let alt_ft = ((kin.alt as f64 * METERS_TO_FT) / 100.0).round() as i64 * 100;
    if flight.mach > 0.05 {
        Some(format!("{alt_ft}ft M{:.2}", flight.mach))
    } else if kin.cas > 5.0 {
        let kt = (kin.cas as f64 * MPS_TO_KNOTS).round() as i64;
        Some(format!("{alt_ft}ft {kt}kt"))
    } else if alt_ft > 0 {
        Some(format!("{alt_ft}ft"))
    } else {
        None
    }
}

/// Converts a true heading (degrees) to magnetic heading given `mag_var_deg`.
#[allow(dead_code)]
pub fn apply_mag_var(true_deg: f64, mag_var_deg: f64) -> f64 {
    (true_deg - mag_var_deg).rem_euclid(360.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_classification_separates_tactical_and_clutter() {
        assert_eq!(
            classify_kind(Kind::from_tags("Air+FixedWing")),
            Category::FixedWing
        );
        assert_eq!(
            classify_kind(Kind::from_tags("Air+Rotorcraft")),
            Category::RotaryWing
        );
        assert_eq!(
            classify_kind(Kind::from_tags("Weapon+Missile")),
            Category::Missile
        );
        assert_eq!(
            classify_kind(Kind::from_tags("Ground+Heavy+Armor+Vehicle+Tank")),
            Category::Ground
        );
        assert_eq!(
            classify_kind(Kind::from_tags("Ground+Static+AntiAircraft")),
            Category::Ground
        );
        assert_eq!(
            classify_kind(Kind::from_tags("Sea+Watercraft")),
            Category::Sea
        );
        assert_eq!(
            classify_kind(Kind::from_tags("Navaid+Static+Bullseye")),
            Category::Bullseye
        );
        assert_eq!(
            classify_kind(Kind::from_tags("Misc+Decoy+Chaff")),
            Category::Other
        );
        assert_eq!(
            classify_kind(Kind::from_tags("Ground+Static+Building")),
            Category::Other
        );
        assert_eq!(
            classify_kind(Kind::from_tags("Ground+Static+Aerodrome")),
            Category::Other
        );
    }

    #[test]
    fn affiliation_prefers_coalition_and_falls_back_to_color() {
        assert_eq!(classify_affiliation("Allies", "Red"), Affiliation::Friendly);
        assert_eq!(classify_affiliation("OPFOR", "Blue"), Affiliation::Hostile);
        assert_eq!(classify_affiliation("Neutral", ""), Affiliation::Neutral);
        assert_eq!(classify_affiliation("", "Blue"), Affiliation::Friendly);
        assert_eq!(classify_affiliation("", "Red"), Affiliation::Hostile);
        assert_eq!(classify_affiliation("", "Orange"), Affiliation::Hostile);
        assert_eq!(classify_affiliation("", "Green"), Affiliation::Neutral);
        assert_eq!(classify_affiliation("", "Yellow"), Affiliation::Unknown);
    }

    #[test]
    fn bearings_distances_and_mag_var() {
        let origin = DVec2::ZERO;
        let north = DVec2::new(0.0, NM_TO_METERS * 10.0);
        let east = DVec2::new(NM_TO_METERS * 10.0, 0.0);
        assert!((world_distance_nm(origin, north) - 10.0).abs() < 1e-6);
        assert!((world_bearing_deg(origin, north, 0.0) - 0.0).abs() < 1e-6);
        assert!((world_bearing_deg(origin, east, 0.0) - 90.0).abs() < 1e-6);
        // West variation (-7.5 deg in KTO): true north is 007.5 deg magnetic ("West is best").
        assert!((world_bearing_deg(origin, north, -7.5) - 7.5).abs() < 1e-6);
        // East variation (+4.0 deg in Balkans): true north is 356 deg magnetic ("East is least").
        assert!((world_bearing_deg(origin, north, 4.0) - 356.0).abs() < 1e-6);
        assert_eq!(
            effective_mag_var_deg(NorthMode::Auto, -7.5, "Falcon BMS 4.37.4"),
            0.0
        );
        assert_eq!(
            effective_mag_var_deg(NorthMode::Auto, -7.5, "Falcon BMS 4.38.0"),
            -7.5
        );
        assert_eq!(
            effective_mag_var_deg(NorthMode::True, -7.5, "Falcon BMS 4.38.0"),
            0.0
        );
    }

    #[test]
    fn air_telemetry_line_formats_alt_mach_and_knots() {
        let kin = Kinematics {
            pos: [0.0, 0.0],
            alt: 7620.0, // ~25,000 ft
            heading: 90.0,
            cas: 220.0,
        };
        let flight = Flight {
            mach: 0.85,
            ..Default::default()
        };
        assert_eq!(
            air_telemetry_line(&kin, &flight).as_deref(),
            Some("25000ft M0.85")
        );
        let helo_flight = Flight::default();
        let helo_kin = Kinematics {
            alt: 305.0, // ~1,000 ft
            cas: 60.0,  // ~117 kt
            ..kin
        };
        assert_eq!(
            air_telemetry_line(&helo_kin, &helo_flight).as_deref(),
            Some("1000ft 117kt")
        );
    }
}
