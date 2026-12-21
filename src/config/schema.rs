//! Configuration schema. Doc comments provide descriptions in editors and the settings UI.

use std::collections::BTreeMap;

use garde::Validate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use winit::keyboard::{KeyCode, ModifiersState};

use super::types::{
    AlertBeacons, BullseyeLabelMode, BullseyePointer, Color, ColorMode, HoverFollow, IconSet,
    KeyChord, MouseButton, NorthMode, TrailScope, TrailStyle, Vsync,
};

/// OpenRadar NG settings. Changes apply as soon as this file is saved, and changes made in
/// the app's settings window are written back here.
/// Every setting is optional; delete a line to go back to its built-in default.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Config {
    #[garde(dive)]
    pub server: Server,
    #[garde(dive)]
    pub controller: Controller,
    #[garde(dive)]
    pub map: Map,
    #[garde(dive)]
    pub layers: Layers,
    #[garde(dive)]
    pub radar: Radar,
    #[garde(dive)]
    pub trails: Trails,
    #[garde(dive)]
    pub clustering: Clustering,
    #[garde(dive)]
    pub threats: Threats,
    #[garde(dive)]
    pub annotations: Annotations,
    #[garde(dive)]
    pub notepad: Notepad,
    #[garde(dive)]
    pub navigation: Navigation,
    #[garde(dive)]
    pub text: Text,
    #[garde(dive)]
    pub labels: LabelsConfig,
    #[garde(dive)]
    pub graphics: Graphics,
    #[garde(dive)]
    pub camera: Camera,
    #[garde(dive)]
    pub keys: Keys,
    #[garde(dive)]
    pub mouse: Mouse,
    /// Map names and theater sizes, keyed by asset path.
    /// Use for custom maps or to override built-in metadata, for example:
    ///
    /// [maps."maps/Nevada.png"]
    /// name = "Nevada (my chart)"
    /// size_km = 1024.0
    #[garde(skip)]
    pub maps: BTreeMap<String, MapInfo>,
}

impl Config {
    pub fn json_schema() -> schemars::Schema {
        schemars::schema_for!(Config)
    }

    /// Validates field ranges, then checks constraints between settings.
    pub fn check(&self) -> Result<(), String> {
        self.validate().map_err(|report| {
            let problems: Vec<_> = report
                .iter()
                .map(|(path, error)| format!("{path}: {error}"))
                .collect();
            problems.join("; ")
        })?;
        let ordered = |low: &str, high: &str, a: f64, b: f64| {
            if a <= b {
                Ok(())
            } else {
                Err(format!("{low} ({a}) is greater than {high} ({b})"))
            }
        };
        let camera = &self.camera;
        ordered(
            "camera.wheel_step",
            "camera.wheel_step_max",
            camera.wheel_step,
            camera.wheel_step_max,
        )?;
        ordered(
            "camera.fling.min_speed",
            "camera.fling.max_speed",
            camera.fling.min_speed,
            camera.fling.max_speed,
        )?;
        ordered(
            "camera.fly_to.min_seconds",
            "camera.fly_to.max_seconds",
            camera.fly_to.min_seconds,
            camera.fly_to.max_seconds,
        )?;
        ordered(
            "clustering.summary_below_px_per_nm",
            "clustering.kinematic_below_px_per_nm",
            self.clustering.summary_below_px_per_nm,
            self.clustering.kinematic_below_px_per_nm,
        )?;
        for (path, info) in &self.maps {
            if info.size_km.is_some_and(|km| km.is_nan() || km < 1.0) {
                return Err(format!("maps.\"{path}\".size_km: lower than 1"));
            }
            if info
                .name
                .as_ref()
                .is_some_and(|name| name.trim().is_empty())
            {
                return Err(format!("maps.\"{path}\".name: empty"));
            }
        }
        Ok(())
    }
}

/// Tacview Real-Time Telemetry (TRTT) server settings for live GCI operations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Server {
    /// Hostname or IP address of the Tacview Real-Time Telemetry server.
    #[garde(length(min = 1))]
    pub address: String,
    /// TCP port of the telemetry server (Tacview default: 42674).
    #[garde(range(min = 1, max = 65535))]
    pub port: u16,
    /// Optional password for protected telemetry servers (leave blank if none).
    #[garde(skip)]
    pub password: String,
    /// Client username sent during the Tacview handshake.
    #[garde(length(min = 1))]
    pub client_name: String,
    /// Connection retry attempts after an initial failure (`0` = unlimited retries).
    #[garde(range(min = 0, max = 100))]
    pub retries: u32,
    /// Automatically connect to the server on startup (skipped when `--replay` is used).
    #[garde(skip)]
    pub autoconnect: bool,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            address: "localhost".into(),
            port: orng_world::DEFAULT_TRTT_PORT,
            password: String::new(),
            client_name: "orng".into(),
            retries: 3,
            autoconnect: false,
        }
    }
}

/// GCI controller side and coalition allegiance rules.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Controller {
    /// Controlled coalition or side: "blufor" (Western/Allies), "redfor" (Opfor/Red),
    /// or a specific Tacview coalition name (e.g. "U.S.", "DPRK", "Russia", "Greece").
    #[garde(length(min = 1))]
    pub coalition: String,
    /// Additional coalition names treated as Friendly alongside `coalition` (e.g. ["ROK", "Japan"]).
    #[garde(skip)]
    pub allies: Vec<String>,
    /// Coalition names explicitly treated as Neutral (overrides built-in bloc defaults).
    #[garde(skip)]
    pub neutrals: Vec<String>,
    /// Coalition names explicitly treated as Hostile (overrides built-in bloc defaults).
    #[garde(skip)]
    pub hostiles: Vec<String>,
}

impl Default for Controller {
    fn default() -> Self {
        Self {
            coalition: "blufor".into(),
            allies: Vec::new(),
            neutrals: Vec::new(),
            hostiles: Vec::new(),
        }
    }
}

/// The theater map.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Map {
    /// Asset path of the map to show.
    #[garde(length(min = 1))]
    pub current: String,
    /// Color behind and around the map.
    #[garde(skip)]
    pub background: Color,
    /// Opacity of the map image over the background, from 0 (hidden) to 1 (full brightness).
    #[garde(range(min = 0.0, max = 1.0))]
    pub opacity: f64,
}

impl Default for Map {
    fn default() -> Self {
        Self {
            current: "maps/Korea_Blue_AWACS_Map_8k.png".into(),
            background: Color([0x3f, 0x3f, 0x50]),
            opacity: 1.0,
        }
    }
}

/// Which entity categories and tactical overlays are visible on the scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Layers {
    /// Fixed-wing aircraft.
    #[garde(skip)]
    pub fixed_wing: bool,
    /// Helicopters and other rotorcraft.
    #[garde(skip)]
    pub rotary_wing: bool,
    /// Missiles in flight.
    #[garde(skip)]
    pub missiles: bool,
    /// Ground vehicles, armor, and air-defense units.
    #[garde(skip)]
    pub ground: bool,
    /// Ships and naval units.
    #[garde(skip)]
    pub sea: bool,
    /// Bullseye marker and range rings.
    #[garde(skip)]
    pub bullseye: bool,
    /// Radial bearing spokes radiating from the bullseye.
    #[garde(skip)]
    pub bullseye_spokes: bool,
    /// Heading and speed vectors for airborne contacts.
    #[garde(skip)]
    pub velocity_vectors: bool,
    /// Historical flight trails behind airborne and missile contacts.
    #[garde(skip)]
    pub trails: bool,
    /// Radar lock lines between locking units and their targets.
    #[garde(skip)]
    pub lock_lines: bool,
    /// Show text labels on ground and naval units (air and missile labels stay on).
    #[garde(skip)]
    pub surface_labels: bool,
    /// Falcon BMS `.ini` mission lines and pre-planned threat rings.
    #[garde(skip)]
    pub annotations: bool,
    /// Group nearby airborne contacts into formation or furball clusters when zoomed out.
    #[garde(skip)]
    pub clustering: bool,
    /// Chaff, flares, bombs, buildings, and other non-tactical objects.
    #[garde(skip)]
    pub other: bool,
}

impl Default for Layers {
    fn default() -> Self {
        Self {
            fixed_wing: true,
            rotary_wing: true,
            missiles: true,
            ground: true,
            sea: true,
            bullseye: true,
            bullseye_spokes: true,
            velocity_vectors: true,
            trails: true,
            lock_lines: true,
            surface_labels: false,
            annotations: true,
            clustering: true,
            other: false,
        }
    }
}

/// Appearance of tactical contacts on the radar scope.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Radar {
    /// Contact symbol size, in pixels before display scaling.
    #[garde(range(min = 4.0, max = 128.0))]
    pub icon_size: f64,
    /// Line thickness of contact symbols and vectors, in pixels before display scaling.
    #[garde(range(min = 0.5, max = 32.0))]
    pub line_width: f64,
    /// Contrast border thickness around contact symbols and vectors, in pixels before display
    /// scaling (0 disables the border).
    #[garde(range(min = 0.0, max = 24.0))]
    pub stroke_width: f64,
    /// Dynamically refine bullseye ring spacing and radial spokes as you zoom.
    #[garde(skip)]
    pub bullseye_dynamic_grid: bool,
    /// Number of concentric range rings around bullseye (used when dynamic grid is off).
    #[garde(range(min = 1, max = 100))]
    pub bullseye_rings: u32,
    /// Spacing between concentric bullseye rings, in nautical miles (used when dynamic grid is off).
    #[garde(range(min = 1.0, max = 500.0))]
    pub bullseye_ring_nm: f64,
    /// Directional pointer toward bullseye: "off", "cursor", "edge", or "both".
    #[garde(skip)]
    pub bullseye_pointer: BullseyePointer,
    /// Placement strategy for bullseye range labels: "sticky", "dynamic", or "north".
    #[garde(skip)]
    pub bullseye_labels: BullseyeLabelMode,
    /// Contact color scheme: "affiliation" (MIL-STD-2525) or "tacview" (per-team ACMI colors).
    #[garde(skip)]
    pub color_mode: ColorMode,
    /// Contact symbology set: "modern" (MIL-STD-2525), "ntds" (Naval Tactical), or "classic" (OpenRadar).
    #[garde(skip)]
    pub icon_set: IconSet,
    /// High-contrast tactical color palette mapped from Tacview contact colors.
    #[garde(dive)]
    pub colors: RadarColors,
}

/// Track history trail appearance and filtering (active in both live telemetry and replay).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Trails {
    /// Rendering style: "line" (fading polyline) or "dots" (timed radar breadcrumbs).
    #[garde(skip)]
    pub style: TrailStyle,
    /// Which contacts draw trails: "all_air_and_missiles", "all_air", or "selected_only".
    #[garde(skip)]
    pub scope: TrailScope,
    /// Trail length in seconds of flight history (10 to 600).
    #[garde(range(min = 10.0, max = 600.0))]
    pub duration_s: f64,
    /// Line thickness for polyline trails, in pixels before display scaling.
    #[garde(range(min = 0.5, max = 8.0))]
    pub line_width: f64,
    /// Time spacing between radar breadcrumb dots, in seconds (used when style = "dots").
    #[garde(range(min = 1.0, max = 30.0))]
    pub dot_interval_s: f64,
    /// Diameter of radar breadcrumb dots, in pixels before display scaling.
    #[garde(range(min = 1.5, max = 10.0))]
    pub dot_size: f64,
    /// Maximum opacity at the head of each trail (0.1 to 1.0), fading smoothly to 0 at the tail.
    #[garde(range(min = 0.1, max = 1.0))]
    pub opacity: f64,
}

impl Default for Trails {
    fn default() -> Self {
        Self {
            style: TrailStyle::default(),
            scope: TrailScope::default(),
            duration_s: 60.0,
            line_width: 1.6,
            dot_interval_s: 5.0,
            dot_size: 3.0,
            opacity: 0.75,
        }
    }
}

impl Default for Radar {
    fn default() -> Self {
        Self {
            icon_size: 20.0,
            line_width: 2.2,
            stroke_width: 1.8,
            bullseye_dynamic_grid: true,
            bullseye_rings: 6,
            bullseye_ring_nm: 20.0,
            bullseye_pointer: BullseyePointer::default(),
            bullseye_labels: BullseyeLabelMode::default(),
            color_mode: ColorMode::default(),
            icon_set: IconSet::default(),
            colors: RadarColors::default(),
        }
    }
}

/// Heuristic clustering of airborne contacts at medium and theater-wide zoom levels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Clustering {
    /// Zoom threshold (logical pixels per NM) below which same-heading/speed flights cluster.
    #[garde(range(min = 1.0, max = 100.0))]
    pub kinematic_below_px_per_nm: f64,
    /// Zoom threshold (logical pixels per NM) below which nearby aircraft collapse into
    /// affiliation count badges or mixed furball pills.
    #[garde(range(min = 0.2, max = 30.0))]
    pub summary_below_px_per_nm: f64,
    /// Merge radius in logical pixels for kinematic formation clusters.
    #[garde(range(min = 10.0, max = 150.0))]
    pub radius_px: f64,
    /// Merge radius in logical pixels for theater-wide summary / furball clusters.
    #[garde(range(min = 12.0, max = 200.0))]
    pub summary_radius_px: f64,
    /// Maximum heading difference (degrees) to cluster contacts into one formation.
    #[garde(range(min = 5.0, max = 180.0))]
    pub max_heading_diff_deg: f64,
    /// Maximum speed difference (CAS knots) to cluster contacts into one formation.
    #[garde(range(min = 10.0, max = 500.0))]
    pub max_speed_diff_kt: f64,
    /// Keep high and low flights in separate clusters when their altitudes differ.
    #[garde(skip)]
    pub split_by_altitude: bool,
    /// Maximum altitude difference (feet) when `split_by_altitude` is enabled.
    #[garde(range(min = 500.0, max = 50000.0))]
    pub max_altitude_diff_ft: f64,
}

impl Default for Clustering {
    fn default() -> Self {
        Self {
            kinematic_below_px_per_nm: 14.0,
            summary_below_px_per_nm: 2.5,
            radius_px: 38.0,
            summary_radius_px: 54.0,
            max_heading_diff_deg: 25.0,
            max_speed_diff_kt: 60.0,
            split_by_altitude: true,
            max_altitude_diff_ft: 5000.0,
        }
    }
}

/// Mouseover threat callout table and global GCI threat warning alerts.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Threats {
    /// Show top hostile fixed-wing threat groups on mouseover of friendly/neutral/unknown units.
    #[garde(skip)]
    pub enabled: bool,
    /// Maximum number of threat groups listed in the hover callout table.
    #[garde(range(min = 1, max = 8))]
    pub max_groups: u32,
    /// Maximum range (nautical miles) to consider hostile groups as threats.
    #[garde(range(min = 10.0, max = 500.0))]
    pub max_range_nm: f64,
    /// World-space radius (nautical miles) used to group hostile fixed-wing contacts into a flight.
    #[garde(range(min = 0.5, max = 20.0))]
    pub group_radius_nm: f64,
    /// Include a Bullseye bearing/range column alongside BRAA in the threat table.
    #[garde(skip)]
    pub show_bullseye: bool,
    /// Draw numbered leader lines on the map linking the hovered unit to its top threat groups.
    #[garde(skip)]
    pub show_map_links: bool,
    /// Show a global GCI warning panel for friendlies under high/critical threat.
    #[garde(skip)]
    pub alerts_enabled: bool,
    /// Minimum Dynamic Threat Index (0 to 100) required to trigger a global GCI alert.
    #[garde(range(min = 20, max = 95))]
    pub alert_threshold: u32,
    /// Maximum number of simultaneous GCI alerts shown in the warning panel.
    #[garde(range(min = 1, max = 20))]
    pub max_alerts: u32,
    /// Where flashing priority alert beacons are drawn: "off", "edge" (screen borders only), or "all".
    #[garde(skip)]
    pub alert_beacons: AlertBeacons,
}

impl Default for Threats {
    fn default() -> Self {
        Self {
            enabled: true,
            max_groups: 3,
            max_range_nm: 120.0,
            group_radius_nm: 3.5,
            show_bullseye: false,
            show_map_links: true,
            alerts_enabled: true,
            alert_threshold: 65,
            max_alerts: 8,
            alert_beacons: AlertBeacons::default(),
        }
    }
}

/// Appearance of Falcon BMS `.ini` mission annotations (steerpoint lines and PPT rings).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Annotations {
    /// Color of steerpoint lines and threat rings.
    #[garde(skip)]
    pub color: Color,
    /// Steerpoint line thickness, in pixels before display scaling.
    #[garde(range(min = 0.5, max = 32.0))]
    pub line_width: f64,
    /// Contrast border thickness around steerpoint lines, in pixels before display scaling (0 disables).
    #[garde(range(min = 0.0, max = 24.0))]
    pub line_stroke_width: f64,
    /// PPT threat circle line thickness, in pixels before display scaling.
    #[garde(range(min = 0.5, max = 32.0))]
    pub threat_line_width: f64,
    /// Contrast border thickness around PPT threat circles, in pixels before display scaling (0 disables).
    #[garde(range(min = 0.0, max = 24.0))]
    pub threat_stroke_width: f64,
    /// Subtle translucent fill opacity inside PPT threat circles, from 0 (outline only) to 1.
    #[garde(range(min = 0.0, max = 1.0))]
    pub threat_fill_opacity: f64,
}

impl Default for Annotations {
    fn default() -> Self {
        Self {
            color: Color([0xf5, 0x9e, 0x0b]),
            line_width: 2.2,
            line_stroke_width: 1.5,
            threat_line_width: 2.5,
            threat_stroke_width: 1.5,
            threat_fill_opacity: 0.06,
        }
    }
}

/// Bearing reference and magnetic variation settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Navigation {
    /// North reference: "auto" (BMS 4.38 magnetic / 4.37 true), "magnetic", or "true".
    #[garde(skip)]
    pub north: NorthMode,
}

/// Display colors mapped from Tacview's color names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct RadarColors {
    #[garde(skip)]
    pub blue: Color,
    #[garde(skip)]
    pub cyan: Color,
    #[garde(skip)]
    pub red: Color,
    #[garde(skip)]
    pub green: Color,
    #[garde(skip)]
    pub yellow: Color,
    #[garde(skip)]
    pub orange: Color,
    #[garde(skip)]
    pub violet: Color,
    #[garde(skip)]
    pub white: Color,
    #[garde(skip)]
    pub brown: Color,
    #[garde(skip)]
    pub black: Color,
}

impl Default for RadarColors {
    fn default() -> Self {
        Self {
            blue: Color([0x42, 0xb8, 0xff]),
            cyan: Color([0x00, 0xe6, 0xff]),
            red: Color([0xff, 0x4b, 0x55]),
            green: Color([0x4b, 0xe0, 0x8a]),
            yellow: Color([0xff, 0xc9, 0x47]),
            orange: Color([0xff, 0x8c, 0x38]),
            violet: Color([0xa0, 0x5c, 0xff]),
            white: Color([0xe8, 0xee, 0xf5]),
            brown: Color([0xc4, 0x8f, 0x65]),
            black: Color([0x8a, 0x93, 0xa6]),
        }
    }
}

/// Persistent GCI scratchpad notes (callsigns, frequencies, CAP stations, bogey dope).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Notepad {
    /// Free-form multiline notes saved automatically to the config file.
    #[garde(skip)]
    pub notes: String,
}

/// Labels on the map.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Text {
    /// Base text size, in pixels before display scaling.
    #[garde(range(min = 6.0, max = 96.0))]
    pub size: f64,
    /// Text color.
    #[garde(skip)]
    pub color: Color,
    /// Color of the box behind the text.
    #[garde(skip)]
    pub background: Color,
    /// Opacity of the box behind the text, from 0 (hidden) to 1 (solid).
    #[garde(range(min = 0.0, max = 1.0))]
    pub background_opacity: f64,
    /// Independent size multipliers for each label type.
    #[garde(dive)]
    pub scale: TextScale,
}

impl Default for Text {
    fn default() -> Self {
        Self {
            size: 13.0,
            color: Color([0xf2, 0xf2, 0xf2]),
            background: Color([0x10, 0x14, 0x18]),
            background_opacity: 0.6,
            scale: TextScale::default(),
        }
    }
}

/// Independent size multipliers applied to `text.size` per label type.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct TextScale {
    /// Fixed-wing and rotary-wing tactical datablocks.
    #[garde(range(min = 0.25, max = 6.0))]
    pub aircraft: f64,
    /// Missiles in flight.
    #[garde(range(min = 0.25, max = 6.0))]
    pub missiles: f64,
    /// Ground, naval, and other entity labels.
    #[garde(range(min = 0.25, max = 6.0))]
    pub surface: f64,
    /// Bullseye range-ring distance labels.
    #[garde(range(min = 0.25, max = 6.0))]
    pub bullseye: f64,
    /// Falcon BMS `.ini` PPT threat ring names.
    #[garde(range(min = 0.25, max = 6.0))]
    pub annotations: f64,
    /// Scope HUD overlays (cursor BE/BRAA readout, offscreen BE badge, and scale bar).
    #[garde(range(min = 0.25, max = 6.0))]
    pub hud: f64,
}

impl Default for TextScale {
    fn default() -> Self {
        Self {
            aircraft: 1.0,
            missiles: 0.9,
            surface: 0.85,
            bullseye: 0.9,
            annotations: 1.15,
            hud: 1.0,
        }
    }
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// One of the 8 surrounding anchor slots in the 3x3 label grid around a contact icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LabelSlot {
    TopLeft,
    Top,
    TopRight,
    Left,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl LabelSlot {
    pub const ALL: [Self; 8] = [
        Self::TopLeft,
        Self::Top,
        Self::TopRight,
        Self::Left,
        Self::Right,
        Self::BottomLeft,
        Self::Bottom,
        Self::BottomRight,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::TopLeft => "Top-Left",
            Self::Top => "Top",
            Self::TopRight => "Top-Right",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::BottomLeft => "Bottom-Left",
            Self::Bottom => "Bottom",
            Self::BottomRight => "Bottom-Right",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::TopLeft => "TL",
            Self::Top => "Top",
            Self::TopRight => "TR",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::BottomLeft => "BL",
            Self::Bottom => "Bot",
            Self::BottomRight => "BR",
        }
    }

    /// Returns `(dx_sign, dy_sign, align_x, align_y)` relative to the contact marker center.
    pub fn anchor_layout(self) -> (f32, f32, f32, f32) {
        match self {
            Self::TopLeft => (-1.0, -0.85, 1.0, 1.0),
            Self::Top => (0.0, -1.0, 0.5, 1.0),
            Self::TopRight => (1.0, -0.85, 0.0, 1.0),
            Self::Left => (-1.0, 0.0, 1.0, 0.5),
            Self::Right => (1.0, 0.0, 0.0, 0.5),
            Self::BottomLeft => (-1.0, 0.85, 1.0, 0.0),
            Self::Bottom => (0.0, 1.0, 0.5, 0.0),
            Self::BottomRight => (1.0, 0.85, 0.0, 0.0),
        }
    }
}

/// Which category / affiliation bucket owns a 3x3 label layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LabelGroup {
    FixedWingFriendly,
    FixedWingHostile,
    RotaryWing,
    Missile,
    Ground,
    Sea,
    Other,
}

impl LabelGroup {
    pub const ALL: [Self; 7] = [
        Self::FixedWingFriendly,
        Self::FixedWingHostile,
        Self::RotaryWing,
        Self::Missile,
        Self::Ground,
        Self::Sea,
        Self::Other,
    ];

    pub fn index(self) -> usize {
        match self {
            Self::FixedWingFriendly => 0,
            Self::FixedWingHostile => 1,
            Self::RotaryWing => 2,
            Self::Missile => 3,
            Self::Ground => 4,
            Self::Sea => 5,
            Self::Other => 6,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::FixedWingFriendly => "Air (Friendly)",
            Self::FixedWingHostile => "Air (Hostile/Other)",
            Self::RotaryWing => "Rotary",
            Self::Missile => "Missile",
            Self::Ground => "Ground",
            Self::Sea => "Sea",
            Self::Other => "Other",
        }
    }

    pub fn for_contact(
        category: crate::tactical::Category,
        affiliation: crate::tactical::Affiliation,
    ) -> Self {
        use crate::tactical::{Affiliation, Category};
        match category {
            Category::FixedWing => match affiliation {
                Affiliation::Friendly => Self::FixedWingFriendly,
                Affiliation::Hostile | Affiliation::Neutral | Affiliation::Unknown => {
                    Self::FixedWingHostile
                }
            },
            Category::RotaryWing => Self::RotaryWing,
            Category::Missile => Self::Missile,
            Category::Ground => Self::Ground,
            Category::Sea => Self::Sea,
            Category::Bullseye | Category::Other => Self::Other,
        }
    }
}

/// One anchor slot in a category's 3x3 contact datablock.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct LabelSlotConfig {
    /// Multiline template string (tokens like `{name}`, `{fl}`, `{spd}`, `{?be:BE {be}}`).
    #[garde(skip)]
    pub format: String,
    /// When true, this slot is only rendered while the contact is hovered or selected.
    #[garde(skip)]
    #[serde(default, skip_serializing_if = "is_false")]
    pub hover_only: bool,
}

impl LabelSlotConfig {
    pub fn is_empty(&self) -> bool {
        self.format.is_empty() && !self.hover_only
    }
}

/// 8 surrounding label slots around a contact icon.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct CategoryLabels {
    #[garde(dive)]
    #[serde(default, skip_serializing_if = "LabelSlotConfig::is_empty")]
    pub top_left: LabelSlotConfig,
    #[garde(dive)]
    #[serde(default, skip_serializing_if = "LabelSlotConfig::is_empty")]
    pub top: LabelSlotConfig,
    #[garde(dive)]
    #[serde(default, skip_serializing_if = "LabelSlotConfig::is_empty")]
    pub top_right: LabelSlotConfig,
    #[garde(dive)]
    #[serde(default, skip_serializing_if = "LabelSlotConfig::is_empty")]
    pub left: LabelSlotConfig,
    #[garde(dive)]
    #[serde(default, skip_serializing_if = "LabelSlotConfig::is_empty")]
    pub right: LabelSlotConfig,
    #[garde(dive)]
    #[serde(default, skip_serializing_if = "LabelSlotConfig::is_empty")]
    pub bottom_left: LabelSlotConfig,
    #[garde(dive)]
    #[serde(default, skip_serializing_if = "LabelSlotConfig::is_empty")]
    pub bottom: LabelSlotConfig,
    #[garde(dive)]
    #[serde(default, skip_serializing_if = "LabelSlotConfig::is_empty")]
    pub bottom_right: LabelSlotConfig,
}

impl CategoryLabels {
    pub fn slot(&self, slot: LabelSlot) -> &LabelSlotConfig {
        match slot {
            LabelSlot::TopLeft => &self.top_left,
            LabelSlot::Top => &self.top,
            LabelSlot::TopRight => &self.top_right,
            LabelSlot::Left => &self.left,
            LabelSlot::Right => &self.right,
            LabelSlot::BottomLeft => &self.bottom_left,
            LabelSlot::Bottom => &self.bottom,
            LabelSlot::BottomRight => &self.bottom_right,
        }
    }

    pub fn slot_mut(&mut self, slot: LabelSlot) -> &mut LabelSlotConfig {
        match slot {
            LabelSlot::TopLeft => &mut self.top_left,
            LabelSlot::Top => &mut self.top,
            LabelSlot::TopRight => &mut self.top_right,
            LabelSlot::Left => &mut self.left,
            LabelSlot::Right => &mut self.right,
            LabelSlot::BottomLeft => &mut self.bottom_left,
            LabelSlot::Bottom => &mut self.bottom,
            LabelSlot::BottomRight => &mut self.bottom_right,
        }
    }
}

/// Custom per-category contact label templates (edited visually in View -> Label Editor).
/// Slots: top_left, top, top_right, left, right, bottom_left, bottom, bottom_right.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct LabelsConfig {
    /// Friendly fixed-wing aircraft.
    #[garde(dive)]
    pub fixed_wing_friendly: CategoryLabels,
    /// Hostile, neutral, and unknown fixed-wing aircraft.
    #[garde(dive)]
    pub fixed_wing_hostile: CategoryLabels,
    /// Rotary-wing aircraft (helicopters).
    #[garde(dive)]
    pub rotary_wing: CategoryLabels,
    /// Missiles and munitions in flight.
    #[garde(dive)]
    pub missile: CategoryLabels,
    /// Ground units and SAM sites.
    #[garde(dive)]
    pub ground: CategoryLabels,
    /// Naval vessels.
    #[garde(dive)]
    pub sea: CategoryLabels,
    /// Other entities.
    #[garde(dive)]
    pub other: CategoryLabels,
}

impl LabelsConfig {
    pub fn group(&self, group: LabelGroup) -> &CategoryLabels {
        match group {
            LabelGroup::FixedWingFriendly => &self.fixed_wing_friendly,
            LabelGroup::FixedWingHostile => &self.fixed_wing_hostile,
            LabelGroup::RotaryWing => &self.rotary_wing,
            LabelGroup::Missile => &self.missile,
            LabelGroup::Ground => &self.ground,
            LabelGroup::Sea => &self.sea,
            LabelGroup::Other => &self.other,
        }
    }

    pub fn group_mut(&mut self, group: LabelGroup) -> &mut CategoryLabels {
        match group {
            LabelGroup::FixedWingFriendly => &mut self.fixed_wing_friendly,
            LabelGroup::FixedWingHostile => &mut self.fixed_wing_hostile,
            LabelGroup::RotaryWing => &mut self.rotary_wing,
            LabelGroup::Missile => &mut self.missile,
            LabelGroup::Ground => &mut self.ground,
            LabelGroup::Sea => &mut self.sea,
            LabelGroup::Other => &mut self.other,
        }
    }
}

impl Default for LabelsConfig {
    fn default() -> Self {
        let right_only = |fmt: &str| CategoryLabels {
            right: LabelSlotConfig {
                format: fmt.to_owned(),
                hover_only: false,
            },
            ..CategoryLabels::default()
        };
        Self {
            fixed_wing_friendly: right_only("{name}\n{fl} {spd}"),
            fixed_wing_hostile: right_only("{name}\n{fl} {spd}"),
            rotary_wing: right_only("{name}\n{fl} {spd}"),
            missile: right_only("{name}"),
            ground: right_only("{name}"),
            sea: right_only("{name}"),
            other: right_only("{name}"),
        }
    }
}

/// Graphics and display synchronization settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Graphics {
    /// Display synchronization mode: "relaxed", "on" or "off".
    #[garde(skip)]
    pub vsync: Vsync,
}

/// How the map responds to zooming and panning.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Camera {
    /// Zoom factor per mouse wheel notch.
    #[garde(range(min = 1.01, max = 4.0))]
    pub wheel_step: f64,
    /// Largest zoom factor per notch when the wheel is spun quickly.
    #[garde(range(min = 1.01, max = 8.0))]
    pub wheel_step_max: f64,
    /// Time constant of the wheel zoom easing, in seconds. The zoom settles in about five
    /// times this.
    #[garde(range(min = 0.001, max = 1.0))]
    pub zoom_tau: f64,
    /// Touchpad scroll distance, in pixels, that doubles the zoom.
    #[garde(range(min = 10.0, max = 10000.0))]
    pub scroll_pixels_per_doubling: f64,
    /// Zoom factor per second while a zoom key is held.
    #[garde(range(min = 1.01, max = 100.0))]
    pub key_zoom_rate: f64,
    /// Keyboard pan speed, in viewports (shorter side) per second.
    #[garde(range(min = 0.01, max = 10.0))]
    pub key_pan_speed: f64,
    /// Time constant of keyboard pan acceleration, in seconds.
    #[garde(range(min = 0.001, max = 1.0))]
    pub key_pan_tau: f64,
    /// Pointer travel, in pixels, before a press becomes a drag.
    #[garde(range(min = 0.0, max = 100.0))]
    pub drag_threshold: f64,
    /// Fraction of the viewport left around the theater when fitting it.
    #[garde(range(min = 0.0, max = 0.45))]
    pub fit_margin: f64,
    /// Fraction of the viewport left around the theater at the furthest zoom.
    #[garde(range(min = 0.0, max = 0.45))]
    pub zoom_out_margin: f64,
    #[garde(dive)]
    pub fling: Fling,
    #[garde(dive)]
    pub fly_to: FlyTo,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            wheel_step: 1.25,
            wheel_step_max: 1.6,
            zoom_tau: 0.022,
            scroll_pixels_per_doubling: 250.0,
            key_zoom_rate: 4.0,
            key_pan_speed: 0.9,
            key_pan_tau: 0.08,
            drag_threshold: 5.0,
            fit_margin: 0.02,
            zoom_out_margin: 0.2,
            fling: Fling::default(),
            fly_to: FlyTo::default(),
        }
    }
}

/// Inertial panning after a drag ends.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Fling {
    /// Minimum release speed that starts inertial panning, in pixels per second.
    #[garde(range(min = 0.0, max = 100000.0))]
    pub min_speed: f64,
    /// Maximum inertial pan speed, in pixels per second.
    #[garde(range(min = 0.0, max = 100000.0))]
    pub max_speed: f64,
    /// Time constant of the glide's decay, in seconds.
    #[garde(range(min = 0.001, max = 5.0))]
    pub tau: f64,
}

impl Default for Fling {
    fn default() -> Self {
        Self {
            min_speed: 100.0,
            max_speed: 8000.0,
            tau: 0.15,
        }
    }
}

/// Animated flights between views, such as fitting the theater.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct FlyTo {
    /// Trade-off between zooming and panning; larger values zoom out further on long moves.
    #[garde(range(min = 0.1, max = 5.0))]
    pub rho: f64,
    /// Shortest flight, in seconds.
    #[garde(range(min = 0.0, max = 10.0))]
    pub min_seconds: f64,
    /// Longest flight, in seconds.
    #[garde(range(min = 0.0, max = 10.0))]
    pub max_seconds: f64,
}

impl Default for FlyTo {
    fn default() -> Self {
        Self {
            rho: 1.4,
            min_seconds: 0.4,
            max_seconds: 1.5,
        }
    }
}

/// Action available for keyboard binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    PanLeft,
    PanRight,
    PanUp,
    PanDown,
    ZoomIn,
    ZoomOut,
    FitTheater,
    ToggleMap,
    ToggleSettings,
    ToggleNotepad,
    ToggleLabelEditor,
    TogglePause,
    ToggleClustering,
    ToggleTrails,
    CycleAlertBeacons,
    SeekBack,
    SeekForward,
    SeekBackLarge,
    SeekForwardLarge,
}

/// Keyboard bindings. Each action takes a list of keys, any of which triggers it; an empty
/// list unbinds it. Keys use W3C key codes (KeyA, Digit1, ArrowLeft, NumpadAdd, Minus, Equal,
/// Home, F5, ...) and can carry modifiers ("Ctrl+Home", "Shift+ArrowLeft").
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Keys {
    /// Pan the map while held.
    #[garde(skip)]
    pub pan_left: Vec<KeyChord>,
    #[garde(skip)]
    pub pan_right: Vec<KeyChord>,
    #[garde(skip)]
    pub pan_up: Vec<KeyChord>,
    #[garde(skip)]
    pub pan_down: Vec<KeyChord>,
    /// Zoom about the middle of the window while held.
    #[garde(skip)]
    pub zoom_in: Vec<KeyChord>,
    #[garde(skip)]
    pub zoom_out: Vec<KeyChord>,
    /// Fly to a view of the whole theater.
    #[garde(skip)]
    pub fit_theater: Vec<KeyChord>,
    /// Unload or reload the map texture.
    #[garde(skip)]
    pub toggle_map: Vec<KeyChord>,
    /// Show or hide the settings window.
    #[garde(skip)]
    pub toggle_settings: Vec<KeyChord>,
    /// Show or hide the GCI scratchpad window.
    #[garde(skip)]
    pub toggle_notepad: Vec<KeyChord>,
    /// Show or hide the label editor window.
    #[garde(skip)]
    pub toggle_label_editor: Vec<KeyChord>,
    /// Pause or resume replay playback.
    #[garde(skip)]
    pub toggle_pause: Vec<KeyChord>,
    /// Toggle air contact clustering on or off.
    #[garde(skip)]
    pub toggle_clustering: Vec<KeyChord>,
    /// Toggle track history trails on or off.
    #[garde(skip)]
    pub toggle_trails: Vec<KeyChord>,
    /// Cycle threat alert beacons between off, screen borders only, and everywhere.
    #[garde(skip)]
    pub cycle_alert_beacons: Vec<KeyChord>,
    /// Jump backward 10 seconds in replay playback.
    #[garde(skip)]
    pub seek_back: Vec<KeyChord>,
    /// Jump forward 10 seconds in replay playback.
    #[garde(skip)]
    pub seek_forward: Vec<KeyChord>,
    /// Jump backward 60 seconds in replay playback.
    #[garde(skip)]
    pub seek_back_large: Vec<KeyChord>,
    /// Jump forward 60 seconds in replay playback.
    #[garde(skip)]
    pub seek_forward_large: Vec<KeyChord>,
}

impl Keys {
    pub fn bindings(&self) -> impl Iterator<Item = (KeyChord, Action)> + '_ {
        [
            (&self.pan_left, Action::PanLeft),
            (&self.pan_right, Action::PanRight),
            (&self.pan_up, Action::PanUp),
            (&self.pan_down, Action::PanDown),
            (&self.zoom_in, Action::ZoomIn),
            (&self.zoom_out, Action::ZoomOut),
            (&self.fit_theater, Action::FitTheater),
            (&self.toggle_map, Action::ToggleMap),
            (&self.toggle_settings, Action::ToggleSettings),
            (&self.toggle_notepad, Action::ToggleNotepad),
            (&self.toggle_label_editor, Action::ToggleLabelEditor),
            (&self.toggle_pause, Action::TogglePause),
            (&self.toggle_clustering, Action::ToggleClustering),
            (&self.toggle_trails, Action::ToggleTrails),
            (&self.cycle_alert_beacons, Action::CycleAlertBeacons),
            (&self.seek_back, Action::SeekBack),
            (&self.seek_forward, Action::SeekForward),
            (&self.seek_back_large, Action::SeekBackLarge),
            (&self.seek_forward_large, Action::SeekForwardLarge),
        ]
        .into_iter()
        .flat_map(|(chords, action)| chords.iter().map(move |&chord| (chord, action)))
    }
}

impl Default for Keys {
    fn default() -> Self {
        let keys = |codes: &[KeyCode]| {
            codes
                .iter()
                .map(|&key| KeyChord {
                    mods: ModifiersState::empty(),
                    key,
                })
                .collect()
        };
        let shift = |key: KeyCode| {
            vec![KeyChord {
                mods: ModifiersState::SHIFT,
                key,
            }]
        };
        Self {
            pan_left: keys(&[KeyCode::ArrowLeft, KeyCode::KeyA]),
            pan_right: keys(&[KeyCode::ArrowRight, KeyCode::KeyD]),
            pan_up: keys(&[KeyCode::ArrowUp, KeyCode::KeyW]),
            pan_down: keys(&[KeyCode::ArrowDown, KeyCode::KeyS]),
            zoom_in: keys(&[KeyCode::NumpadAdd, KeyCode::Equal]),
            zoom_out: keys(&[KeyCode::NumpadSubtract, KeyCode::Minus]),
            fit_theater: keys(&[KeyCode::Home]),
            toggle_map: keys(&[KeyCode::KeyT]),
            toggle_settings: keys(&[KeyCode::F1]),
            toggle_notepad: keys(&[KeyCode::KeyN]),
            toggle_label_editor: keys(&[KeyCode::KeyL]),
            toggle_pause: keys(&[KeyCode::Space]),
            toggle_clustering: keys(&[KeyCode::KeyC]),
            toggle_trails: keys(&[KeyCode::KeyH]),
            cycle_alert_beacons: keys(&[KeyCode::KeyB]),
            seek_back: keys(&[KeyCode::BracketLeft]),
            seek_forward: keys(&[KeyCode::BracketRight]),
            seek_back_large: shift(KeyCode::BracketLeft),
            seek_forward_large: shift(KeyCode::BracketRight),
        }
    }
}

/// Mouse interaction and contact hover behavior.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Mouse {
    /// Buttons that drag the map: "left", "right", "middle", "back", "forward".
    #[garde(skip)]
    pub pan_buttons: Vec<MouseButton>,
    /// How hovering follows a moving contact: "off", "sticky", or "cursor".
    #[garde(skip)]
    pub hover_follow: HoverFollow,
}

impl Default for Mouse {
    fn default() -> Self {
        Self {
            pan_buttons: vec![MouseButton::Right, MouseButton::Middle],
            hover_follow: HoverFollow::default(),
        }
    }
}

/// User-defined map name and theater size.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct MapInfo {
    /// Name shown in the list of maps.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[garde(skip)]
    pub name: Option<String>,
    /// Side length, in kilometers, of the square theater the image covers.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[garde(skip)]
    pub size_km: Option<f64>,
    /// Magnetic variation in degrees (positive East, negative West).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[garde(skip)]
    pub magnetic_variation_deg: Option<f64>,
}
