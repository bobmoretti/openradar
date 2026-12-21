//! User settings, read from a TOML file into typed structs.
//!
//! [`Config`] is the whole file; every field has a default, so a file only needs the settings
//! it changes. The same structs produce a JSON Schema that editors use for completion and
//! validation. The file is found by [`locate`], read by [`open`] at startup and re-read by
//! [`watch`] whenever it is saved; [`save`] writes changes made in the app back to it.

mod load;
mod save;
mod schema;
mod template;
mod types;
mod watch;

pub use load::{locate, open};
pub use save::save;
pub use schema::{
    Action, Annotations, Camera, CategoryLabels, Clustering, Config, Controller, FlyTo, Keys,
    LabelGroup, LabelSlot, LabelSlotConfig, LabelsConfig, Layers, MapInfo, Mouse, Radar,
    RadarColors, Server, Text, TextScale, Threats, Trails,
};
pub use types::{
    AlertBeacons, BullseyeLabelMode, BullseyePointer, Color, ColorMode, HoverFollow, IconSet,
    KeyChord, MouseButton, NorthMode, TrailScope, TrailStyle, Vsync,
};
pub use watch::watch;
