//! Parser for Tacview ACMI 2.x text telemetry (files and real-time streams).
//!
//! [`parse_line`] turns one logical line into a [`Record`] without allocating: text values are
//! slices of the line, still escaped (see [`unescape`]). [`Lines`] reads logical lines from a
//! reader, joining multi-line values. [`Record::to_owned`] makes a compact copy that can cross
//! threads; only lines that carry text or lock fields allocate.
//!
//! Object lines are deltas: a property that is absent, or a `T=` component that is empty, means
//! "unchanged". [`Delta::present`] says which fields a line actually carries.
//!
//! Note that `T=` longitude/latitude are offsets from the global `ReferenceLongitude` /
//! `ReferenceLatitude`; this crate reports them as written.

mod lines;
mod parse;

use std::{borrow::Cow, fmt};

pub use lines::Lines;
pub use parse::parse_line;

/// A Tacview object id (hexadecimal in the file). `0` is the global object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct ObjectId(pub u64);

impl ObjectId {
    pub const GLOBAL: ObjectId = ObjectId(0);

    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        u64::from_str_radix(s, 16).ok().map(ObjectId)
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:x}", self.0)
    }
}

/// Set of fields carried by a [`Delta`].
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Fields(pub u64);

macro_rules! fields {
    ($($name:ident = $bit:expr;)*) => {
        impl Fields {
            $(pub const $name: Fields = Fields(1 << $bit);)*
        }
        const FIELD_NAMES: &[(Fields, &str)] = &[$((Fields::$name, stringify!($name)),)*];
    };
}

fields! {
    LON = 0; LAT = 1; ALT = 2; ROLL = 3; PITCH = 4; YAW = 5; U = 6; V = 7; HEADING = 8;
    AOA = 9; AOS = 10; IAS = 11; CAS = 12; TAS = 13; MACH = 14; FUEL_WEIGHT = 15; HEALTH = 16;
    NAME = 17; PILOT = 18; CALLSIGN = 19; GROUP = 20; TYPE = 21; COALITION = 22; COLOR = 23;
    COUNTRY = 24; LOCKS = 25;
}

impl Fields {
    pub const NONE: Fields = Fields(0);
    /// Any text property.
    pub const TEXT: Fields = Fields(0xff << 17);
    /// Fields that live in [`Extra`] rather than [`Numbers`].
    pub const EXTRA: Fields = Fields(Self::TEXT.0 | Self::LOCKS.0);

    pub fn contains(self, other: Fields) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn intersects(self, other: Fields) -> bool {
        self.0 & other.0 != 0
    }

    pub fn insert(&mut self, other: Fields) {
        self.0 |= other.0;
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for Fields {
    type Output = Fields;
    fn bitor(self, rhs: Fields) -> Fields {
        Fields(self.0 | rhs.0)
    }
}

impl fmt::Debug for Fields {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = FIELD_NAMES.iter().filter(|(b, _)| self.contains(*b)).map(|(_, n)| n);
        f.debug_set().entries(names).finish()
    }
}

/// Numeric values of a delta. Only the fields in [`Delta::present`] are meaningful.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Numbers {
    /// Degrees, relative to the global reference longitude.
    pub lon: f64,
    /// Degrees, relative to the global reference latitude.
    pub lat: f64,
    /// Flat-world easting, meters.
    pub u: f64,
    /// Flat-world northing, meters.
    pub v: f64,
    /// Meters above sea level.
    pub alt: f32,
    /// Degrees.
    pub roll: f32,
    pub pitch: f32,
    pub yaw: f32,
    pub heading: f32,
    pub aoa: f32,
    pub aos: f32,
    /// Meters per second.
    pub ias: f32,
    pub cas: f32,
    pub tas: f32,
    pub mach: f32,
    /// Kilograms.
    pub fuel_weight: f32,
    /// 0.0 ..= 1.0.
    pub health: f32,
}

/// Text properties, still escaped as written. Only those in [`Delta::present`] are set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Text<S> {
    pub name: Option<S>,
    pub pilot: Option<S>,
    pub callsign: Option<S>,
    pub group: Option<S>,
    /// Tacview class tags, e.g. `Air+FixedWing`.
    pub type_tags: Option<S>,
    pub coalition: Option<S>,
    pub color: Option<S>,
    pub country: Option<S>,
}

impl<S: AsRef<str>> Text<S> {
    fn to_boxed(&self) -> Text<Box<str>> {
        let b = |s: &Option<S>| s.as_ref().map(|s| Box::from(s.as_ref()));
        Text {
            name: b(&self.name),
            pilot: b(&self.pilot),
            callsign: b(&self.callsign),
            group: b(&self.group),
            type_tags: b(&self.type_tags),
            coalition: b(&self.coalition),
            color: b(&self.color),
            country: b(&self.country),
        }
    }
}

/// `LockedTarget`, `LockedTarget1` .. `LockedTarget9`, by index.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Locks {
    /// Bit `i` set: slot `i` was written by this delta.
    pub present: u16,
    /// Target per slot; `ObjectId(0)` means no lock.
    pub targets: [ObjectId; 10],
}

/// The rarely present part of a delta: text and lock fields (about 0.1% of updates).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Extra<S> {
    pub text: Text<S>,
    pub locks: Locks,
}

/// One object line.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Delta<'a> {
    pub present: Fields,
    pub num: Numbers,
    pub extra: Extra<&'a str>,
    /// Properties that couldn't be parsed and were skipped.
    pub malformed: u8,
}

/// A [`Delta`] that owns its data, for sending across threads. Text and locks are boxed so the
/// common position-only update stays small.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OwnedDelta {
    pub present: Fields,
    pub num: Numbers,
    pub extra: Option<Box<Extra<Box<str>>>>,
    pub malformed: u8,
}

impl Delta<'_> {
    pub fn to_owned(&self) -> OwnedDelta {
        let extra = self.present.intersects(Fields::EXTRA).then(|| {
            Box::new(Extra {
                text: self.extra.text.to_boxed(),
                locks: self.extra.locks,
            })
        });
        OwnedDelta {
            present: self.present,
            num: self.num,
            extra,
            malformed: self.malformed,
        }
    }

    pub fn extra(&self) -> Option<&Extra<&str>> {
        self.present.intersects(Fields::EXTRA).then_some(&self.extra)
    }
}

impl OwnedDelta {
    pub fn extra(&self) -> Option<&Extra<Box<str>>> {
        self.extra.as_deref()
    }
}

/// `Event=` on the global object: `Name|id|id|...|text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event<S> {
    pub name: S,
    /// `|`-separated hexadecimal object ids; see [`Event::object_ids`].
    pub objects: S,
    pub text: S,
}

impl<S: AsRef<str>> Event<S> {
    pub fn object_ids(&self) -> impl Iterator<Item = ObjectId> + '_ {
        self.objects.as_ref().split('|').filter_map(ObjectId::parse)
    }
}

/// Properties of the global object (id 0) that orng uses. Others are ignored.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Global<S> {
    pub reference_time: Option<S>,
    pub reference_lon: Option<f64>,
    pub reference_lat: Option<f64>,
    pub data_recorder: Option<S>,
    pub event: Option<Event<S>>,
    pub malformed: u8,
}

impl<S: AsRef<str>> Global<S> {
    fn to_boxed(&self) -> Global<Box<str>> {
        let b = |s: &S| Box::from(s.as_ref());
        Global {
            reference_time: self.reference_time.as_ref().map(b),
            reference_lon: self.reference_lon,
            reference_lat: self.reference_lat,
            data_recorder: self.data_recorder.as_ref().map(b),
            event: self.event.as_ref().map(|e| Event {
                name: b(&e.name),
                objects: b(&e.objects),
                text: b(&e.text),
            }),
            malformed: self.malformed,
        }
    }
}

/// One parsed logical line.
// A short-lived stack value; boxing the delta would allocate on every line. The compact form
// that gets stored or queued is `OwnedRecord`.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Record<'a> {
    /// `FileType=...` / `FileVersion=...`.
    Header { key: &'a str, value: &'a str },
    /// `#<seconds>`: following records happen at this time, relative to `ReferenceTime`.
    Frame(f64),
    /// `-<id>`: the object left the battlefield.
    Remove(ObjectId),
    Global(Global<&'a str>),
    Update(ObjectId, Delta<'a>),
}

/// A [`Record`] that owns its data.
#[derive(Debug, Clone, PartialEq)]
pub enum OwnedRecord {
    Header { key: Box<str>, value: Box<str> },
    Frame(f64),
    Remove(ObjectId),
    Global(Box<Global<Box<str>>>),
    Update(ObjectId, OwnedDelta),
}

impl Record<'_> {
    pub fn to_owned(&self) -> OwnedRecord {
        match self {
            Record::Header { key, value } => OwnedRecord::Header {
                key: (*key).into(),
                value: (*value).into(),
            },
            Record::Frame(t) => OwnedRecord::Frame(*t),
            Record::Remove(id) => OwnedRecord::Remove(*id),
            Record::Global(g) => OwnedRecord::Global(Box::new(g.to_boxed())),
            Record::Update(id, d) => OwnedRecord::Update(*id, d.to_owned()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    BadObjectId,
    BadFrameTime,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ParseError::BadObjectId => "bad object id",
            ParseError::BadFrameTime => "bad frame time",
        })
    }
}

impl std::error::Error for ParseError {}

/// Resolves ACMI escapes in a text value: `\,` becomes `,` and a backslash before a line break
/// (a multi-line value joined by [`Lines`]) becomes the line break.
pub fn unescape(s: &str) -> Cow<'_, str> {
    if !s.contains('\\') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(next) => out.push(next),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests;
