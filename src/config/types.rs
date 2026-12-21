//! Setting values that are written as strings in the file.

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::IntoDeserializer;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use winit::keyboard::{KeyCode, ModifiersState};

/// An sRGB color, written `"#rrggbb"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub [u8; 3]);

impl Color {
    /// Linear RGBA, as an sRGB render target expects its clear value.
    pub fn to_linear(self) -> [f32; 4] {
        let linear = |c: u8| {
            let c = c as f32 / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let [r, g, b] = self.0;
        [linear(r), linear(g), linear(b), 1.0]
    }
}

impl FromStr for Color {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let err = || format!("{s:?} isn't a color like \"#1a2b3c\"");
        let hex = s.strip_prefix('#').ok_or_else(err)?;
        if hex.len() != 6 || !hex.is_ascii() {
            return Err(err());
        }
        let mut rgb = [0; 3];
        for (i, channel) in rgb.iter_mut().enumerate() {
            *channel = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| err())?;
        }
        Ok(Self(rgb))
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "#{r:02x}{g:02x}{b:02x}")
    }
}

impl JsonSchema for Color {
    fn schema_name() -> Cow<'static, str> {
        "Color".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": "^#[0-9a-fA-F]{6}$",
            "description": "An sRGB color, written \"#rrggbb\".",
        })
    }
}

/// A key with the modifiers held alongside it, written like `"Ctrl+Shift+KeyW"`.
///
/// Keys are named by their position on the keyboard, not the character they type, so a
/// binding stays on the same physical key in every layout. The names are the W3C key codes:
/// `KeyA`, `Digit1`, `ArrowLeft`, `NumpadAdd`, `Minus`, `Home`, `F5`, ...
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyChord {
    pub mods: ModifiersState,
    pub key: KeyCode,
}

const MODIFIERS: [(&str, ModifiersState); 4] = [
    ("Ctrl", ModifiersState::CONTROL),
    ("Shift", ModifiersState::SHIFT),
    ("Alt", ModifiersState::ALT),
    ("Super", ModifiersState::SUPER),
];

impl FromStr for KeyChord {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let mut parts = s.split('+').map(str::trim).rev();
        let name = parts.next().unwrap_or_default();
        let key = KeyCode::deserialize(name.into_deserializer()).map_err(
            |_: serde::de::value::Error| {
                format!("{name:?} isn't a key name (expected one like KeyA, ArrowLeft or F5)")
            },
        )?;
        let mut mods = ModifiersState::empty();
        for part in parts {
            let (_, modifier) = MODIFIERS
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(part))
                .ok_or_else(|| {
                    format!("{part:?} isn't a modifier (expected Ctrl, Shift, Alt or Super)")
                })?;
            mods |= *modifier;
        }
        Ok(Self { mods, key })
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (name, modifier) in MODIFIERS {
            if self.mods.contains(modifier) {
                write!(f, "{name}+")?;
            }
        }
        write!(f, "{:?}", self.key)
    }
}

impl JsonSchema for KeyChord {
    fn schema_name() -> Cow<'static, str> {
        "KeyChord".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "A key, optionally with modifiers: \"KeyW\", \"Ctrl+Home\", \
                \"Shift+ArrowLeft\". Keys are named by position using W3C key codes (KeyA, \
                Digit1, ArrowLeft, NumpadAdd, Minus, Equal, Home, F5, ...); modifiers are \
                Ctrl, Shift, Alt and Super.",
        })
    }
}

macro_rules! string_serde {
    ($($ty:ty),*) => {$(
        impl Serialize for $ty {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $ty {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = Cow::<str>::deserialize(deserializer)?;
                text.parse().map_err(serde::de::Error::custom)
            }
        }
    )*};
}

string_serde!(Color, KeyChord);

/// How frames are paced against the display.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Vsync {
    /// Synchronized, but a frame that misses its refresh is shown at once rather than waiting
    /// for the next one. Falls back to `on` where the display doesn't support it.
    #[default]
    Relaxed,
    /// Always synchronized; never tears.
    On,
    /// Frames are shown as soon as they're drawn. May tear.
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// Bearing reference for bullseye radials, cursor readouts, and track headings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum NorthMode {
    /// Follow the recording's simulator version (magnetic for BMS 4.38+, true for BMS 4.37).
    #[default]
    Auto,
    /// Apply theater magnetic variation.
    Magnetic,
    /// Always use true north.
    True,
}

/// Directional indicator pointing toward the bullseye origin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum BullseyePointer {
    /// Disabled.
    Off,
    /// Subtle directional chevron beside the cursor pointing toward bullseye.
    Cursor,
    /// Arrow clamped along the window edge when bullseye is offscreen.
    Edge,
    /// Both the cursor pointer and the offscreen window-edge arrow.
    #[default]
    Both,
}

/// How contact colors are chosen on the scope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ColorMode {
    /// MIL-STD-2525 affiliation colors (Friendly blue, Hostile red, Neutral green, Unknown yellow).
    #[default]
    Affiliation,
    /// Raw per-team Tacview color strings (e.g. Green for U.S., Blue for ROK, Red for DPRK).
    Tacview,
}

/// How the collinear line of bullseye range-ring labels chooses its radial angle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum BullseyeLabelMode {
    /// Lock onto a fixed radial and stay on it while panning until it leaves the screen or
    /// another radial covers significantly more visible rings.
    #[default]
    Sticky,
    /// Continuously pick whichever ray (including corners and viewport center) fits the most
    /// visible rings collinearly.
    Dynamic,
    /// Always place labels along magnetic north (000°), omitting rings outside the viewport.
    North,
}

/// Where flashing/pulsating priority alert beacons are drawn on the scope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AlertBeacons {
    /// No alert beacons on the scope or screen borders (the GCI Threat Alerts panel still updates).
    Off,
    /// Only draw flashing directional priority beacons along the screen borders for offscreen threats.
    #[default]
    Edge,
    /// Draw priority beacons both around onscreen threatened friendlies and along the screen borders.
    All,
}

impl AlertBeacons {
    /// Cycles through `Off -> Edge -> All -> Off`.
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Edge,
            Self::Edge => Self::All,
            Self::All => Self::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Edge => "Screen Borders Only",
            Self::All => "Everywhere",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Off => "OFF",
            Self::Edge => "EDGE",
            Self::All => "ALL",
        }
    }
}

/// Visual rendering style for contact history trails.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TrailStyle {
    /// Smooth fading polyline behind each contact.
    #[default]
    Line,
    /// Discrete timed radar phosphor breadcrumb dots fading with age.
    Dots,
}

impl TrailStyle {
    pub fn label(self) -> &'static str {
        match self {
            Self::Line => "Fading Line",
            Self::Dots => "Radar Dots",
        }
    }
}

/// Which airborne/missile contacts display history trails when the Trails layer is enabled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrailScope {
    /// Fixed-wing, rotorcraft, and missiles (using a single lead trail for clustered formations).
    #[default]
    AllAirAndMissiles,
    /// Fixed-wing and rotorcraft only (no missile trails).
    AllAir,
    /// Only currently selected or hovered contacts draw trails.
    SelectedOnly,
}

impl TrailScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::AllAirAndMissiles => "All Air & Missiles",
            Self::AllAir => "All Air",
            Self::SelectedOnly => "Selected / Hovered Only",
        }
    }
}

/// Tactical contact symbology set rendered on the radar scope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum IconSet {
    /// MIL-STD-2525 / Link-16 framed symbology with translucent fills.
    #[default]
    Modern,
    /// Naval Tactical Data System (NTDS) high-contrast upper-half air and full-frame surface symbology.
    Ntds,
    /// Classic OpenRadar geometric plots (squares for air, small diamonds for missiles, circles for ground, ship hulls).
    Classic,
}

impl IconSet {
    pub const ALL: [Self; 3] = [Self::Modern, Self::Ntds, Self::Classic];

    pub fn label(self) -> &'static str {
        match self {
            Self::Modern => "Modern (MIL-STD-2525)",
            Self::Ntds => "NTDS (Naval Tactical)",
            Self::Classic => "Classic OpenRadar",
        }
    }

    pub fn as_u32(self) -> u32 {
        match self {
            Self::Modern => 0,
            Self::Ntds => 1,
            Self::Classic => 2,
        }
    }
}

/// How hovering a moving contact behaves as the contact moves across the scope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HoverFollow {
    /// Standard fixed-radius picking; hover drops once the contact leaves the pick radius.
    #[default]
    Off,
    /// Keep the hovered contact latched while the mouse is still so labels and threat callouts follow it.
    Sticky,
    /// Move the OS cursor along with the hovered contact (falls back to `sticky` if cursor warp is unsupported).
    Cursor,
}

impl HoverFollow {
    pub const ALL: [Self; 3] = [Self::Off, Self::Sticky, Self::Cursor];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Sticky => "Sticky Hover",
            Self::Cursor => "Follow with Cursor",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_round_trips() {
        let color: Color = "#3F3f50".parse().unwrap();
        assert_eq!(color, Color([0x3f, 0x3f, 0x50]));
        assert_eq!(color.to_string(), "#3f3f50");
        for bad in ["3f3f50", "#3f3f5", "#3f3f5g", "#3f3f50ff", "#€3f5"] {
            assert!(bad.parse::<Color>().is_err(), "{bad}");
        }
    }

    #[test]
    fn color_converts_to_linear() {
        assert_eq!(Color([0, 0, 0]).to_linear(), [0.0, 0.0, 0.0, 1.0]);
        let [r, g, b, _] = Color([255, 128, 0x3f]).to_linear();
        assert_eq!(r, 1.0);
        assert!((g - 0.2158).abs() < 1e-3);
        assert!((b - 0.05).abs() < 1e-3);
    }

    #[test]
    fn chord_round_trips() {
        let chord: KeyChord = "shift + ctrl+KeyW".parse().unwrap();
        assert_eq!(
            chord,
            KeyChord {
                mods: ModifiersState::CONTROL | ModifiersState::SHIFT,
                key: KeyCode::KeyW,
            }
        );
        assert_eq!(chord.to_string(), "Ctrl+Shift+KeyW");
        assert_eq!(
            "NumpadAdd".parse::<KeyChord>().unwrap().to_string(),
            "NumpadAdd"
        );
    }

    #[test]
    fn bad_chords_say_what_is_wrong() {
        assert!("W".parse::<KeyChord>().unwrap_err().contains("key name"));
        assert!(
            "Hyper+KeyW"
                .parse::<KeyChord>()
                .unwrap_err()
                .contains("modifier")
        );
        assert!("".parse::<KeyChord>().is_err());
        assert!("Ctrl+".parse::<KeyChord>().is_err());
    }

    #[test]
    fn icon_set_serializes_and_maps_to_shader_ids() {
        for (idx, set) in IconSet::ALL.into_iter().enumerate() {
            assert_eq!(set.as_u32(), idx as u32);
            let json = serde_json::to_string(&set).unwrap();
            let back: IconSet = serde_json::from_str(&json).unwrap();
            assert_eq!(back, set);
        }
        assert_eq!(serde_json::to_string(&IconSet::Modern).unwrap(), "\"modern\"");
        assert_eq!(serde_json::to_string(&IconSet::Ntds).unwrap(), "\"ntds\"");
        assert_eq!(serde_json::to_string(&IconSet::Classic).unwrap(), "\"classic\"");
    }
}
