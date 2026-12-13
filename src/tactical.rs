//! Tactical classification, affiliation, and color mapping shared across rendering, labels,
//! inspection, and future live GCI overrides.

use orng_world::{Kind, Visual, World};

use crate::config::{Color, Layers, RadarColors};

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
}
