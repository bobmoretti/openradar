//! The shape of the config file. Doc comments here become the descriptions editors show.

use std::collections::BTreeMap;

use garde::Validate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use winit::keyboard::KeyCode;

use super::types::{Color, KeyChord, MouseButton, Vsync};

/// OpenRadar NG settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Config {
    #[garde(dive)]
    pub window: Window,
    #[garde(dive)]
    pub map: Map,
    #[garde(dive)]
    pub graphics: Graphics,
    #[garde(dive)]
    pub camera: Camera,
    #[garde(dive)]
    pub keys: Keys,
    #[garde(dive)]
    pub mouse: Mouse,
    #[garde(dive)]
    pub theaters: Theaters,
}

impl Config {
    pub fn json_schema() -> schemars::Schema {
        schemars::schema_for!(Config)
    }

    /// Checks the rules that span more than one setting, after the per-field ranges.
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
        for (name, km) in &self.theaters.size_km {
            if km.is_nan() || *km < 1.0 {
                return Err(format!("theaters.size_km.{name}: lower than 1"));
            }
        }
        Ok(())
    }
}

/// The application window. Read at startup only.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Window {
    /// Width and height of the window's contents, in pixels before display scaling. Left
    /// out, the system picks a size.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[garde(skip)]
    pub size: Option<[u32; 2]>,
    /// Start maximized.
    #[garde(skip)]
    pub maximized: bool,
}

/// The theater map.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Map {
    /// Asset path of the map shown at startup.
    #[garde(length(min = 1))]
    pub default: String,
    /// Color behind and around the map.
    #[garde(skip)]
    pub background: Color,
}

impl Default for Map {
    fn default() -> Self {
        Self {
            default: "maps/Korea_Blue_AWACS_Map_8k.png".into(),
            background: Color([0x3f, 0x3f, 0x50]),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Graphics {
    /// How frames are paced against the display: "relaxed", "on" or "off".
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

/// The glide after the map is released mid-drag.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Fling {
    /// Slowest release, in pixels per second, that still starts a glide.
    #[garde(range(min = 0.0, max = 100000.0))]
    pub min_speed: f64,
    /// Fastest glide, in pixels per second.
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

/// Something a key can be bound to.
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
}

/// Keyboard bindings. Each action takes a list of keys, any of which triggers it; an empty
/// list unbinds it.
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
                    mods: Default::default(),
                    key,
                })
                .collect()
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
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Mouse {
    /// Buttons that drag the map: "left", "right", "middle", "back", "forward".
    #[garde(skip)]
    pub pan_buttons: Vec<MouseButton>,
}

impl Default for Mouse {
    fn default() -> Self {
        Self {
            pan_buttons: vec![MouseButton::Right, MouseButton::Middle],
        }
    }
}

/// How much ground each theater's map covers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Validate)]
#[serde(default)]
#[schemars(deny_unknown_fields)]
pub struct Theaters {
    /// Side length, in kilometers, of every theater not listed in `size_km`.
    #[garde(range(min = 1.0))]
    pub default_size_km: f64,
    /// Side length in kilometers, by the start of the map's file name.
    #[garde(skip)]
    pub size_km: BTreeMap<String, f64>,
}

impl Default for Theaters {
    fn default() -> Self {
        Self {
            default_size_km: 1024.0,
            size_km: BTreeMap::from([("Gibraltar".into(), 2048.0)]),
        }
    }
}
