use std::fmt;

/// Object classification from Tacview `Type` tags (e.g. `Air+FixedWing`), as bit flags so a
/// layer filter is one AND.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Kind(pub u32);

macro_rules! kinds {
    ($($name:ident = $bit:expr, $tag:literal;)*) => {
        impl Kind {
            $(pub const $name: Kind = Kind(1 << $bit);)*
        }
        const TAGS: &[(&str, Kind)] = &[$(($tag, Kind::$name),)*];
    };
}

kinds! {
    AIR = 0, "Air";
    GROUND = 1, "Ground";
    SEA = 2, "Sea";
    WEAPON = 3, "Weapon";
    SENSOR = 4, "Sensor";
    NAVAID = 5, "Navaid";
    MISC = 6, "Misc";
    STATIC = 7, "Static";
    FIXED_WING = 8, "FixedWing";
    ROTORCRAFT = 9, "Rotorcraft";
    VEHICLE = 10, "Vehicle";
    WATERCRAFT = 11, "Watercraft";
    HUMAN = 12, "Human";
    MISSILE = 13, "Missile";
    ROCKET = 14, "Rocket";
    BOMB = 15, "Bomb";
    PROJECTILE = 16, "Projectile";
    DECOY = 17, "Decoy";
    FLARE = 18, "Flare";
    CHAFF = 19, "Chaff";
    EXPLOSION = 20, "Explosion";
    PARACHUTIST = 21, "Parachutist";
    BULLSEYE = 22, "Bullseye";
    BUILDING = 23, "Building";
    AERODROME = 24, "Aerodrome";
    ARMOR = 25, "Armor";
    ANTI_AIRCRAFT = 26, "AntiAircraft";
}

impl Kind {
    pub const NONE: Kind = Kind(0);

    /// Parses `+`-separated tags; unknown tags are ignored.
    pub fn from_tags(tags: &str) -> Kind {
        let mut kind = Kind::NONE;
        for tag in tags.split('+') {
            if let Some((_, k)) = TAGS.iter().find(|(t, _)| *t == tag.trim()) {
                kind.0 |= k.0;
            }
        }
        kind
    }

    pub fn contains(self, other: Kind) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn intersects(self, other: Kind) -> bool {
        self.0 & other.0 != 0
    }

    /// The most specific tag, for display (e.g. `FixedWing` rather than `Air`).
    pub fn label(self) -> &'static str {
        TAGS.iter()
            .rev()
            .find(|(_, k)| self.contains(*k))
            .map_or("?", |(t, _)| t)
    }
}

impl fmt::Debug for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tags = TAGS.iter().filter(|(_, k)| self.contains(*k)).map(|(t, _)| t);
        f.debug_set().entries(tags).finish()
    }
}

impl std::ops::BitOr for Kind {
    type Output = Kind;
    fn bitor(self, rhs: Kind) -> Kind {
        Kind(self.0 | rhs.0)
    }
}

#[cfg(test)]
mod tests {
    use super::Kind;

    #[test]
    fn tags() {
        let k = Kind::from_tags("Air+FixedWing");
        assert!(k.contains(Kind::AIR | Kind::FIXED_WING));
        assert_eq!(k.label(), "FixedWing");
        let p = Kind::from_tags("Ground+Air+Light+Human+Parachutist");
        assert!(p.contains(Kind::PARACHUTIST) && p.contains(Kind::AIR));
        assert_eq!(p.label(), "Parachutist");
        assert_eq!(Kind::from_tags("Navaid+Static+Bullseye").label(), "Bullseye");
        assert_eq!(Kind::from_tags("Nonsense"), Kind::NONE);
        assert_eq!(Kind::NONE.label(), "?");
    }
}
