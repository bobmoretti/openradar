//! Tactical classification, affiliation, and color mapping shared across rendering, labels,
//! inspection, and future live GCI overrides.

use glam::DVec2;
use orng_world::{Flight, Kind, Kinematics, Meta, ObjectId, Visual, World};

use crate::config::{Color, ColorMode, Layers, NorthMode, Radar, RadarColors};
use crate::view::Camera;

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
/// Handles Falcon BMS theater coalition names (such as `"U.S."`, `"ROK"`, `"Japan"`, `"DPRK"`)
/// and BMS team color conventions (where Green is Team 2 / U.S. Friendly).
pub fn classify_affiliation(coalition: &str, color: &str) -> Affiliation {
    if !coalition.is_empty() {
        let normalized: String = coalition
            .trim()
            .chars()
            .filter(|&c| c != '.')
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if matches!(
            normalized.as_str(),
            "blue"
                | "allies"
                | "allied"
                | "friendly"
                | "us"
                | "usa"
                | "united states"
                | "nato"
                | "rok"
                | "south korea"
                | "korea"
                | "japan"
                | "israel"
                | "idf"
                | "greece"
                | "hellas"
                | "turkey"
                | "uk"
                | "coalition"
                | "un"
                | "eu"
        ) {
            return Affiliation::Friendly;
        }
        if matches!(
            normalized.as_str(),
            "red"
                | "enemies"
                | "enemy"
                | "hostile"
                | "opfor"
                | "dprk"
                | "north korea"
                | "cis"
                | "russia"
                | "ussr"
                | "china"
                | "prc"
                | "axis"
                | "serbia"
                | "yugoslavia"
                | "syria"
                | "iran"
                | "iraq"
                | "egypt"
                | "libya"
                | "terrorist"
                | "rebel"
        ) {
            return Affiliation::Hostile;
        }
        if matches!(normalized.as_str(), "neutral" | "civilian" | "civilians" | "none") {
            return Affiliation::Neutral;
        }
    }
    match color.trim().to_ascii_lowercase().as_str() {
        "blue" | "cyan" | "green" => Affiliation::Friendly,
        "red" | "orange" | "brown" => Affiliation::Hostile,
        "white" => Affiliation::Neutral,
        _ => Affiliation::Unknown,
    }
}

/// Resolves the sRGB display color for a contact from its `Affiliation`, Tacview `Color`, and
/// configured [`ColorMode`].
pub fn contact_color(
    category: Category,
    affiliation: Affiliation,
    tacview_color: &str,
    mode: ColorMode,
    palette: &RadarColors,
) -> Color {
    if category == Category::Bullseye {
        return palette.white;
    }
    if mode == ColorMode::Tacview {
        match tacview_color.trim().to_ascii_lowercase().as_str() {
            "blue" | "cyan" => return palette.blue,
            "red" => return palette.red,
            "green" => return palette.green,
            "yellow" => return palette.yellow,
            "orange" => return palette.orange,
            "white" => return palette.white,
            "brown" => return palette.brown,
            "black" => return palette.black,
            _ => (),
        }
    }
    match affiliation {
        Affiliation::Friendly => palette.blue,
        Affiliation::Hostile => palette.red,
        Affiliation::Neutral => palette.green,
        Affiliation::Unknown => palette.yellow,
    }
}

/// Convenience helper resolving category, affiliation, and linear RGBA color for a world entity.
pub fn resolve_visual(world: &World, visual: Visual, radar: &Radar) -> (Category, Affiliation, [f32; 4]) {
    let category = classify_kind(visual.kind);
    let coalition = world.str(visual.coalition);
    let color_name = world.str(visual.color);
    let affiliation = classify_affiliation(coalition, color_name);
    let color = contact_color(category, affiliation, color_name, radar.color_mode, &radar.colors)
        .to_linear();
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

/// Second datablock line for airborne contacts: flight-level equivalent (altitude in hundreds of
/// feet, 3 digits, no unit suffix) + Mach or CAS knots.
pub fn air_telemetry_line(kin: &Kinematics, flight: &Flight) -> Option<String> {
    let alt_hundreds = ((kin.alt as f64 * METERS_TO_FT) / 100.0).round().max(0.0) as u64;
    if flight.mach > 0.05 {
        Some(format!("{alt_hundreds:03} M{:.2}", flight.mach))
    } else if kin.cas > 5.0 {
        let kt = (kin.cas as f64 * MPS_TO_KNOTS).round() as i64;
        Some(format!("{alt_hundreds:03} {kt}kt"))
    } else if alt_hundreds > 0 {
        Some(format!("{alt_hundreds:03}"))
    } else {
        None
    }
}

/// Converts a true heading (degrees) to magnetic heading given `mag_var_deg`.
pub fn apply_mag_var(true_deg: f64, mag_var_deg: f64) -> f64 {
    (true_deg - mag_var_deg).rem_euclid(360.0)
}

/// Finds the nearest visible entity to `cursor_px` within `max_dist_px`, slightly preferring
/// airborne tracks and missiles over ground clutter when icons overlap.
pub fn pick_nearest(
    world: &World,
    camera: &Camera,
    cursor_px: DVec2,
    layers: &Layers,
    max_dist_px: f64,
) -> Option<ObjectId> {
    let entities = world.entities();
    let ids = entities.ids();
    let kinematics = entities.kinematics();
    let visuals = entities.visual();

    let mut best: Option<(ObjectId, f64)> = None;
    for ((&id, kin), vis) in ids.iter().zip(kinematics).zip(visuals) {
        if !is_visible(vis.kind, layers) {
            continue;
        }
        let screen = camera.world_to_screen(DVec2::from(kin.pos.map(f64::from)));
        let dist = screen.distance(cursor_px);
        if dist > max_dist_px {
            continue;
        }
        let category = classify_kind(vis.kind);
        let priority_bias = match category {
            Category::FixedWing | Category::RotaryWing | Category::Missile => 0.0,
            Category::Sea | Category::Bullseye => 4.0,
            Category::Ground | Category::Other => 8.0,
        };
        let score = dist + priority_bias;
        if best.is_none_or(|(_, best_score)| score < best_score) {
            best = Some((id, score));
        }
    }
    best.map(|(id, _)| id)
}

/// Resolved target entry shown in the Track Information panel.
pub struct LockedTargetInfo {
    pub id: ObjectId,
    pub label: String,
}

/// Snapshot of a selected track's telemetry and metadata for the Track Information window.
pub struct TrackSnapshot {
    pub id: ObjectId,
    pub display_name: String,
    pub category: Category,
    pub affiliation: Affiliation,
    pub color: Color,
    pub callsign: String,
    pub pilot: String,
    pub aircraft_name: String,
    pub group: String,
    pub coalition: String,
    pub country: String,
    pub alt_ft: f64,
    pub alt_m: f32,
    pub heading_true: f64,
    pub heading_mag: Option<f64>,
    pub cas_kt: f64,
    pub ias_kt: f64,
    pub tas_kt: f64,
    pub mach: f32,
    pub fuel_weight: f32,
    pub aoa: f32,
    pub health: f32,
    pub lon: f64,
    pub lat: f64,
    pub bullseye: Option<(f64, f64)>,
    pub locked_targets: Vec<LockedTargetInfo>,
}

/// Builds a [`TrackSnapshot`] for `id` if it is currently alive in `world`.
pub fn snapshot_track(
    world: &World,
    id: ObjectId,
    mag_var_deg: f64,
    radar: &Radar,
) -> Option<TrackSnapshot> {
    let entities = world.entities();
    let row = entities.row_of(id)?;
    let kin = entities.kinematics()[row];
    let vis = entities.visual()[row];
    let flight = entities.flight()[row];
    let meta = entities.meta()[row];

    let category = classify_kind(vis.kind);
    let coalition_str = world.str(vis.coalition);
    let color_str = world.str(vis.color);
    let affiliation = classify_affiliation(coalition_str, color_str);
    let color = contact_color(category, affiliation, color_str, radar.color_mode, &radar.colors);

    let heading_true = (kin.heading as f64).rem_euclid(360.0);
    let heading_mag = (mag_var_deg.abs() > 1e-3).then(|| apply_mag_var(heading_true, mag_var_deg));

    let bullseye = find_bullseye(world).map(|be| {
        let be_pos = DVec2::from(be.map(f64::from));
        let pos = DVec2::from(kin.pos.map(f64::from));
        (
            world_bearing_deg(be_pos, pos, mag_var_deg),
            world_distance_nm(be_pos, pos),
        )
    });

    let mut locked_targets = Vec::new();
    for target_id in entities.locks()[row].iter().copied().filter(|t| t.0 != 0) {
        let label = if let Some(t_row) = entities.row_of(target_id) {
            let name = display_name(world, &entities.meta()[t_row]);
            if name.is_empty() {
                format!("{target_id}")
            } else {
                name
            }
        } else {
            format!("{target_id}")
        };
        locked_targets.push(LockedTargetInfo {
            id: target_id,
            label,
        });
    }

    Some(TrackSnapshot {
        id,
        display_name: display_name(world, &meta),
        category,
        affiliation,
        color,
        callsign: world.str(meta.callsign).to_owned(),
        pilot: world.str(meta.pilot).to_owned(),
        aircraft_name: world.str(meta.name).to_owned(),
        group: world.str(meta.group).to_owned(),
        coalition: coalition_str.to_owned(),
        country: world.str(meta.country).to_owned(),
        alt_ft: kin.alt as f64 * METERS_TO_FT,
        alt_m: kin.alt,
        heading_true,
        heading_mag,
        cas_kt: kin.cas as f64 * MPS_TO_KNOTS,
        ias_kt: flight.ias as f64 * MPS_TO_KNOTS,
        tas_kt: flight.tas as f64 * MPS_TO_KNOTS,
        mach: flight.mach,
        fuel_weight: flight.fuel_weight,
        aoa: flight.aoa,
        health: flight.health,
        lon: flight.lon,
        lat: flight.lat,
        bullseye,
        locked_targets,
    })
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
        assert_eq!(classify_affiliation("U.S.", "Green"), Affiliation::Friendly);
        assert_eq!(classify_affiliation("Japan", "Cyan"), Affiliation::Friendly);
        assert_eq!(classify_affiliation("DPRK", "Red"), Affiliation::Hostile);
        assert_eq!(classify_affiliation("OPFOR", "Blue"), Affiliation::Hostile);
        assert_eq!(classify_affiliation("Neutral", ""), Affiliation::Neutral);
        assert_eq!(classify_affiliation("", "Blue"), Affiliation::Friendly);
        assert_eq!(classify_affiliation("", "Green"), Affiliation::Friendly);
        assert_eq!(classify_affiliation("", "Red"), Affiliation::Hostile);
        assert_eq!(classify_affiliation("", "Orange"), Affiliation::Hostile);
        assert_eq!(classify_affiliation("", "White"), Affiliation::Neutral);
        assert_eq!(classify_affiliation("", "Yellow"), Affiliation::Unknown);

        let palette = RadarColors::default();
        assert_eq!(
            contact_color(
                Category::FixedWing,
                Affiliation::Friendly,
                "Green",
                ColorMode::Affiliation,
                &palette,
            ),
            palette.blue
        );
        assert_eq!(
            contact_color(
                Category::FixedWing,
                Affiliation::Friendly,
                "Green",
                ColorMode::Tacview,
                &palette,
            ),
            palette.green
        );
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
            Some("250 M0.85")
        );
        let helo_flight = Flight::default();
        let helo_kin = Kinematics {
            alt: 305.0, // ~1,000 ft
            cas: 60.0,  // ~117 kt
            ..kin
        };
        assert_eq!(
            air_telemetry_line(&helo_kin, &helo_flight).as_deref(),
            Some("010 117kt")
        );
    }
}
