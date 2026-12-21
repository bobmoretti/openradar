//! Tactical classification, affiliation, and color mapping shared across rendering, labels,
//! inspection, and future live GCI overrides.

use std::collections::{BTreeMap, HashMap};

use glam::DVec2;
use orng_world::{Flight, Kind, Kinematics, Meta, ObjectId, Visual, World};

use crate::config::{Color, ColorMode, Controller, Layers, NorthMode, Radar, RadarColors};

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
            && !kind.intersects(
                Kind::BUILDING
                    | Kind::AERODROME
                    | Kind::MISC
                    | Kind::PARACHUTIST
                    | Kind::HUMAN
                    | Kind::DECOY
                    | Kind::FLARE
                    | Kind::CHAFF
                    | Kind::EXPLOSION,
            ))
    {
        Category::Ground
    } else {
        Category::Other
    }
}

/// Returns whether `kind` should be displayed under the current layer toggles.
pub fn is_visible(kind: Kind, layers: &Layers) -> bool {
    if kind.contains(Kind::PARACHUTIST) {
        return false;
    }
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

/// Normalizes a coalition name for case- and punctuation-insensitive comparison
/// (e.g. `"U.S."` -> `"us"`).
pub fn normalize_coalition(name: &str) -> String {
    name.trim()
        .chars()
        .filter(|&c| c != '.')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Built-in default side (`Some(true)` = Blufor/Allies, `Some(false)` = Redfor/Opfor, `None` = other).
fn default_coalition_bloc(normalized: &str) -> Option<bool> {
    if matches!(
        normalized,
        "blufor"
            | "blue"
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
        Some(true)
    } else if matches!(
        normalized,
        "redfor"
            | "red"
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
        Some(false)
    } else {
        None
    }
}

fn is_neutral_coalition(normalized: &str) -> bool {
    matches!(normalized, "neutral" | "civilian" | "civilians" | "none")
}

/// Infers tactical affiliation from Tacview's `Coalition` and `Color` relative to the configured
/// [`Controller`] side (`"blufor"`, `"redfor"`, or a specific coalition name + optional `allies`/`hostiles`).
pub fn classify_affiliation_for(
    coalition: &str,
    color: &str,
    controller: &Controller,
) -> Affiliation {
    let ctrl_norm = normalize_coalition(&controller.coalition);
    let ent_norm = normalize_coalition(coalition);

    // 1. Explicit per-coalition ally / neutral / hostile lists always take priority over heuristics.
    if !ent_norm.is_empty() {
        if controller
            .hostiles
            .iter()
            .any(|h| normalize_coalition(h) == ent_norm)
        {
            return Affiliation::Hostile;
        }
        if controller
            .allies
            .iter()
            .any(|a| normalize_coalition(a) == ent_norm)
        {
            return Affiliation::Friendly;
        }
        if controller
            .neutrals
            .iter()
            .any(|n| normalize_coalition(n) == ent_norm)
        {
            return Affiliation::Neutral;
        }
    }

    // 2. Direct match with a specific controlled coalition name (e.g. "DPRK", "U.S.", "TeamAlpha").
    let is_generic_side = matches!(ctrl_norm.as_str(), "" | "blufor" | "redfor");
    if !is_generic_side && !ent_norm.is_empty() && ent_norm == ctrl_norm {
        return Affiliation::Friendly;
    }

    // 3. Neutral / civilian contacts stay Neutral unless explicitly claimed above.
    if !ent_norm.is_empty() && is_neutral_coalition(&ent_norm) {
        return Affiliation::Neutral;
    }

    // 4. Determine whether controller perspective is Blufor (true), Redfor (false), or Custom (None).
    let ctrl_bloc = if ctrl_norm.is_empty() || ctrl_norm == "blufor" {
        Some(true)
    } else if ctrl_norm == "redfor" {
        Some(false)
    } else {
        default_coalition_bloc(&ctrl_norm)
    };

    if !ent_norm.is_empty() {
        match (ctrl_bloc, default_coalition_bloc(&ent_norm)) {
            (Some(cb), Some(eb)) => {
                return if cb == eb {
                    Affiliation::Friendly
                } else {
                    Affiliation::Hostile
                };
            }
            // Custom unknown controller coalition: any other named non-neutral coalition is Hostile.
            (None, _) => return Affiliation::Hostile,
            (Some(_), None) => (),
        }
    }

    // 5. Fallback to Tacview team Color (inverted when controlling Redfor).
    let invert = ctrl_bloc == Some(false);
    match color.trim().to_ascii_lowercase().as_str() {
        "blue" | "cyan" | "green" => {
            if invert {
                Affiliation::Hostile
            } else {
                Affiliation::Friendly
            }
        }
        "red" | "orange" | "brown" => {
            if invert {
                Affiliation::Friendly
            } else {
                Affiliation::Hostile
            }
        }
        "white" => Affiliation::Neutral,
        _ => Affiliation::Unknown,
    }
}

/// Infers tactical affiliation under the default Blufor controller perspective.
pub fn classify_affiliation(coalition: &str, color: &str) -> Affiliation {
    classify_affiliation_for(coalition, color, &Controller::default())
}

/// Returns the non-empty coalitions currently present in `world`, sorted by descending entity count.
pub fn list_world_coalitions(world: &World) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for vis in world.entities().visual() {
        let name = world.str(vis.coalition).trim();
        if !name.is_empty() {
            *counts.entry(name.to_owned()).or_insert(0) += 1;
        }
    }
    let mut list: Vec<(String, usize)> = counts.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    list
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
            "blue" => return palette.blue,
            "cyan" => return palette.cyan,
            "red" => return palette.red,
            "green" => return palette.green,
            "yellow" => return palette.yellow,
            "orange" => return palette.orange,
            "violet" | "purple" => return palette.violet,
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

/// User-applied session-scoped overrides for a single contact (callsign, color, affiliation).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContactOverride {
    pub callsign: Option<String>,
    pub color: Option<Color>,
    pub affiliation: Option<Affiliation>,
}

impl ContactOverride {
    pub fn is_empty(&self) -> bool {
        self.callsign.is_none() && self.color.is_none() && self.affiliation.is_none()
    }
}

/// Session-scoped per-contact tactical overrides keyed by Tacview [`ObjectId`].
#[derive(Clone, Debug, Default)]
pub struct ContactOverrides {
    by_id: HashMap<ObjectId, ContactOverride>,
}

impl ContactOverrides {
    pub fn get(&self, id: ObjectId) -> Option<&ContactOverride> {
        self.by_id.get(&id)
    }

    pub fn set_callsign(&mut self, id: ObjectId, callsign: Option<String>) {
        let cleaned = callsign
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let entry = self.by_id.entry(id).or_default();
        entry.callsign = cleaned;
        if entry.is_empty() {
            self.by_id.remove(&id);
        }
    }

    pub fn set_color(&mut self, id: ObjectId, color: Option<Color>) {
        let entry = self.by_id.entry(id).or_default();
        entry.color = color;
        if entry.is_empty() {
            self.by_id.remove(&id);
        }
    }

    pub fn set_affiliation(&mut self, id: ObjectId, affiliation: Option<Affiliation>) {
        let entry = self.by_id.entry(id).or_default();
        entry.affiliation = affiliation;
        if entry.is_empty() {
            self.by_id.remove(&id);
        }
    }

    pub fn clear_contact(&mut self, id: ObjectId) {
        self.by_id.remove(&id);
    }

    pub fn clear_all(&mut self) {
        self.by_id.clear();
    }
}

/// Resolves effective affiliation for `id`, applying any user declaration override first.
pub fn resolve_affiliation(
    world: &World,
    id: ObjectId,
    visual: Visual,
    controller: &Controller,
    overrides: &ContactOverrides,
) -> Affiliation {
    if let Some(aff) = overrides.get(id).and_then(|ov| ov.affiliation) {
        return aff;
    }
    classify_affiliation_for(
        world.str(visual.coalition),
        world.str(visual.color),
        controller,
    )
}

/// Resolves category, effective affiliation, and sRGB display color with user overrides applied.
pub fn resolve_contact_color(
    world: &World,
    id: ObjectId,
    visual: Visual,
    radar: &Radar,
    controller: &Controller,
    overrides: &ContactOverrides,
) -> (Category, Affiliation, Color) {
    let category = classify_kind(visual.kind);
    let affiliation = resolve_affiliation(world, id, visual, controller, overrides);
    let color = if let Some(custom) = overrides.get(id).and_then(|ov| ov.color) {
        custom
    } else {
        contact_color(
            category,
            affiliation,
            world.str(visual.color),
            radar.color_mode,
            &radar.colors,
        )
    };
    (category, affiliation, color)
}

/// Convenience helper resolving category, affiliation, and linear RGBA color with user overrides.
pub fn resolve_visual_with(
    world: &World,
    id: ObjectId,
    visual: Visual,
    radar: &Radar,
    controller: &Controller,
    overrides: &ContactOverrides,
) -> (Category, Affiliation, [f32; 4]) {
    let (category, affiliation, color) =
        resolve_contact_color(world, id, visual, radar, controller, overrides);
    (category, affiliation, color.to_linear())
}

/// Finds the active bullseye world position, preferring Falcon BMS's canonical ID.
pub fn find_bullseye(world: &World) -> Option<[f32; 2]> {
    let entities = world.entities();
    let kinematics = world.display_kinematics();
    if let Some(row) = entities.row_of(BMS_BULLSEYE_ID)
        && entities.visual()[row].kind.contains(Kind::BULLSEYE)
    {
        return Some(kinematics[row].pos);
    }
    entities
        .visual()
        .iter()
        .enumerate()
        .find(|(_, v)| v.kind.contains(Kind::BULLSEYE))
        .map(|(row, _)| kinematics[row].pos)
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

/// Human-readable contact display name, honoring any user callsign override first.
pub fn display_name_with(
    world: &World,
    id: ObjectId,
    meta: &Meta,
    overrides: &ContactOverrides,
) -> String {
    if let Some(custom) = overrides.get(id).and_then(|ov| ov.callsign.as_deref()) {
        return custom.to_owned();
    }
    display_name(world, meta)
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
    pub overrides: ContactOverride,
}

/// Builds a [`TrackSnapshot`] for `id` if it is currently alive in `world`.
pub fn snapshot_track(
    world: &World,
    id: ObjectId,
    mag_var_deg: f64,
    radar: &Radar,
    controller: &Controller,
    overrides: &ContactOverrides,
) -> Option<TrackSnapshot> {
    let entities = world.entities();
    let row = entities.row_of(id)?;
    let kin = world.display_kinematics()[row];
    let vis = entities.visual()[row];
    let flight = entities.flight()[row];
    let meta = entities.meta()[row];

    let (category, affiliation, color) =
        resolve_contact_color(world, id, vis, radar, controller, overrides);
    let coalition_str = world.str(vis.coalition);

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
            let name = display_name_with(world, target_id, &entities.meta()[t_row], overrides);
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
        display_name: display_name_with(world, id, &meta, overrides),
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
        overrides: overrides.get(id).cloned().unwrap_or_default(),
    })
}

/// Formats decimal degrees as F-16 DED/ICP degrees + decimal minutes
/// (e.g. `N 37° 33.900'`, `E 126° 58.680'`).
pub fn format_ddm(lat: f64, lon: f64) -> (String, String) {
    fn axis(value: f64, pos: char, neg: char, width: usize) -> String {
        let hemi = if value < 0.0 { neg } else { pos };
        let total_milli_min = (value.abs() * 60_000.0).round() as u64;
        let deg = total_milli_min / 60_000;
        let rem = total_milli_min % 60_000;
        format!(
            "{hemi} {deg:0width$}\u{00b0} {:02}.{:03}'",
            rem / 1000,
            rem % 1000
        )
    }
    (axis(lat, 'N', 'S', 2), axis(lon, 'E', 'W', 3))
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
        let chute = Kind::from_tags("Ground+Air+Light+Human+Parachutist");
        assert_eq!(classify_kind(chute), Category::Other);
        assert!(!is_visible(chute, &Layers::default()));
        let all_on = Layers {
            other: true,
            ..Default::default()
        };
        assert!(!is_visible(chute, &all_on));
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

    #[test]
    fn contact_overrides_update_callsign_color_and_affiliation_and_reset_cleanly() {
        let mut world = World::new();
        for line in "#1\n1,T=0|0|7620|0|0|0|500000|500000|90,Type=Air+FixedWing,Name=F-16C,Coalition=Neutral,Color=White\n".lines() {
            if let Some(rec) = orng_acmi::parse_line(line).unwrap() {
                world.apply(&rec);
            }
        }
        let id = ObjectId(1);
        let radar = Radar::default();
        let ctrl = Controller::default();
        let mut overrides = ContactOverrides::default();

        // Baseline: Neutral with aircraft name.
        let base = snapshot_track(&world, id, 0.0, &radar, &ctrl, &overrides).unwrap();
        assert_eq!(base.display_name, "F-16C");
        assert_eq!(base.affiliation, Affiliation::Neutral);
        assert!(base.overrides.is_empty());

        // Apply custom callsign, affiliation, and color.
        overrides.set_callsign(id, Some("  Bogey 1  ".into()));
        overrides.set_affiliation(id, Some(Affiliation::Hostile));
        overrides.set_color(id, Some(Color([0xe8, 0x5c, 0xd8])));
        let snap = snapshot_track(&world, id, 0.0, &radar, &ctrl, &overrides).unwrap();
        assert_eq!(snap.display_name, "Bogey 1");
        assert_eq!(snap.affiliation, Affiliation::Hostile);
        assert_eq!(snap.color, Color([0xe8, 0x5c, 0xd8]));
        assert!(!snap.overrides.is_empty());

        // Blank callsign clears only callsign; clearing color falls back to Hostile red.
        overrides.set_callsign(id, Some("   ".into()));
        overrides.set_color(id, None);
        let snap2 = snapshot_track(&world, id, 0.0, &radar, &ctrl, &overrides).unwrap();
        assert_eq!(snap2.display_name, "F-16C");
        assert_eq!(snap2.affiliation, Affiliation::Hostile);
        assert_eq!(snap2.color, radar.colors.red);

        // Full reset removes entry completely.
        overrides.clear_contact(id);
        assert!(overrides.get(id).is_none());
    }

    #[test]
    fn controller_coalition_supports_redfor_specific_and_custom_allegiances() {
        // Redfor inverts Blufor/Redfor and team color fallbacks.
        let redfor = Controller {
            coalition: "redfor".into(),
            ..Default::default()
        };
        assert_eq!(classify_affiliation_for("DPRK", "Red", &redfor), Affiliation::Friendly);
        assert_eq!(classify_affiliation_for("Russia", "Red", &redfor), Affiliation::Friendly);
        assert_eq!(classify_affiliation_for("U.S.", "Green", &redfor), Affiliation::Hostile);
        assert_eq!(classify_affiliation_for("", "Red", &redfor), Affiliation::Friendly);
        assert_eq!(classify_affiliation_for("", "Blue", &redfor), Affiliation::Hostile);
        assert_eq!(classify_affiliation_for("Neutral", "White", &redfor), Affiliation::Neutral);

        // Selecting a specific Redfor coalition ("DPRK") treats DPRK & Red bloc as Friendly, U.S. as Hostile.
        let dprk = Controller {
            coalition: "DPRK".into(),
            ..Default::default()
        };
        assert_eq!(classify_affiliation_for("DPRK", "Red", &dprk), Affiliation::Friendly);
        assert_eq!(classify_affiliation_for("U.S.", "Green", &dprk), Affiliation::Hostile);

        // Same-bloc theater rivalry (e.g. Hellas: Greece vs Turkey) via explicit hostiles & neutrals lists.
        let hellas = Controller {
            coalition: "Greece".into(),
            allies: vec![],
            neutrals: vec!["NATO".into()],
            hostiles: vec!["Turkey".into()],
        };
        assert_eq!(classify_affiliation_for("Greece", "Blue", &hellas), Affiliation::Friendly);
        assert_eq!(classify_affiliation_for("Turkey", "Red", &hellas), Affiliation::Hostile);
        assert_eq!(classify_affiliation_for("NATO", "Blue", &hellas), Affiliation::Neutral);

        // Custom unknown PvP coalition names work without hardcoding.
        let alpha = Controller {
            coalition: "TeamAlpha".into(),
            allies: vec!["TeamCharlie".into()],
            neutrals: vec!["TeamDelta".into()],
            hostiles: vec![],
        };
        assert_eq!(classify_affiliation_for("TeamAlpha", "", &alpha), Affiliation::Friendly);
        assert_eq!(classify_affiliation_for("TeamCharlie", "", &alpha), Affiliation::Friendly);
        assert_eq!(classify_affiliation_for("TeamDelta", "", &alpha), Affiliation::Neutral);
        assert_eq!(classify_affiliation_for("TeamBravo", "", &alpha), Affiliation::Hostile);
    }

    #[test]
    fn tacview_colors_include_cyan_and_violet() {
        let palette = RadarColors::default();
        assert_eq!(
            contact_color(Category::FixedWing, Affiliation::Friendly, "Cyan", ColorMode::Tacview, &palette),
            palette.cyan
        );
        assert_eq!(
            contact_color(Category::FixedWing, Affiliation::Unknown, "Violet", ColorMode::Tacview, &palette),
            palette.violet
        );
    }

    #[test]
    fn formats_f16_ddm_coordinates_with_rollover() {
        assert_eq!(
            format_ddm(37.565, 126.978),
            ("N 37\u{00b0} 33.900'".into(), "E 126\u{00b0} 58.680'".into())
        );
        assert_eq!(
            format_ddm(-5.0, -7.25),
            ("S 05\u{00b0} 00.000'".into(), "W 007\u{00b0} 15.000'".into())
        );
        assert_eq!(
            format_ddm(37.9999999, -126.9999999),
            ("N 38\u{00b0} 00.000'".into(), "W 127\u{00b0} 00.000'".into())
        );
    }
}
